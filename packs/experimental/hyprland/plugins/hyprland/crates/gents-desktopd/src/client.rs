//! Minimal HTTP/1.1 client for the CLI subcommands and `attach`.

use std::time::Duration;

use axum::http::{Request, StatusCode, header};
use desktop_core::protocol::ErrorBody;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde::Serialize;
use serde::de::DeserializeOwned;
use thiserror::Error;
use tokio::net::TcpStream;

/// Why a call to the daemon failed.
#[derive(Debug, Error)]
pub enum ClientError {
    /// The URL is not `http://host:port`.
    #[error("unsupported daemon url {0:?}")]
    Url(String),
    /// Nothing answers at the address.
    #[error("daemon not reachable at {url}: {err}")]
    Connect {
        /// Base URL.
        url: String,
        /// OS error.
        err: String,
    },
    /// HTTP-level failure.
    #[error("HTTP error talking to the daemon: {0}")]
    Http(String),
    /// The daemon answered with an error body.
    #[error("daemon returned {status}: {} ({:?})", body.message, body.code)]
    Api {
        /// HTTP status.
        status: StatusCode,
        /// Protocol error.
        body: ErrorBody,
    },
    /// Unparsable reply.
    #[error("unexpected reply ({status}): {err}")]
    Decode {
        /// HTTP status.
        status: StatusCode,
        /// Parser error.
        err: String,
    },
    /// The call took too long.
    #[error("daemon did not answer within {0:?}")]
    Timeout(Duration),
}

/// `POST {base}{path}` with a JSON body and Bearer token; decodes the reply.
pub async fn post<Req: Serialize, Resp: DeserializeOwned>(
    base: &str,
    path: &str,
    token: &str,
    req: &Req,
    limit: Duration,
) -> Result<Resp, ClientError> {
    tokio::time::timeout(limit, post_inner(base, path, token, req))
        .await
        .map_err(|_| ClientError::Timeout(limit))?
}

async fn post_inner<Req: Serialize, Resp: DeserializeOwned>(
    base: &str,
    path: &str,
    token: &str,
    req: &Req,
) -> Result<Resp, ClientError> {
    let authority = base
        .strip_prefix("http://")
        .map(|s| s.trim_end_matches('/'))
        .filter(|s| !s.is_empty() && !s.contains('/'))
        .ok_or_else(|| ClientError::Url(base.to_owned()))?;
    let stream = TcpStream::connect(authority)
        .await
        .map_err(|e| ClientError::Connect {
            url: base.to_owned(),
            err: e.to_string(),
        })?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|e| ClientError::Http(e.to_string()))?;
    tokio::spawn(conn);
    let body = serde_json::to_vec(req).map_err(|e| ClientError::Http(e.to_string()))?;
    let request = Request::post(path)
        .header(header::HOST, authority)
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(body)))
        .map_err(|e| ClientError::Http(e.to_string()))?;
    let resp = sender
        .send_request(request)
        .await
        .map_err(|e| ClientError::Http(e.to_string()))?;
    let status = resp.status();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .map_err(|e| ClientError::Http(e.to_string()))?
        .to_bytes();
    if !status.is_success() {
        return Err(match serde_json::from_slice::<ErrorBody>(&bytes) {
            Ok(body) => ClientError::Api { status, body },
            Err(e) => ClientError::Decode {
                status,
                err: e.to_string(),
            },
        });
    }
    serde_json::from_slice(&bytes).map_err(|e| ClientError::Decode {
        status,
        err: e.to_string(),
    })
}
