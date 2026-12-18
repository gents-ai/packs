//! End-to-end tests of the HTTP API and the `attach` shim against a fake
//! compositor (no Hyprland, no D-Bus needed).

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::http::StatusCode;
use desktop_backend::{BackendError, Compositor, Desktop, SessionProbe, check};
use desktop_core::grammar::Chord;
use desktop_core::protocol::{
    CheckStatus, DaemonState, DoctorCheck, DoctorRequest, DoctorResponse, ErrorCode, HelloRequest,
    HelloResponse, ObserveRequest, PROTOCOL_VERSION, StatusRequest, StatusResponse, StopRequest,
    StopResponse, WindowInfo, WindowsRequest, WindowsResponse, paths,
};
use desktop_core::{Rect, WindowRef};
use gents_desktopd::cli::AttachLine;
use gents_desktopd::client::{ClientError, post};
use gents_desktopd::runtime::{Endpoint, RuntimeDir};
use gents_desktopd::server::{AppState, router};

const T: Duration = Duration::from_secs(5);

struct FakeCompositor;

#[async_trait]
impl Compositor for FakeCompositor {
    fn name(&self) -> &'static str {
        "fake"
    }
    async fn version(&self) -> Result<String, BackendError> {
        Ok("9.9.9".into())
    }
    async fn desktop(&self) -> Result<Desktop, BackendError> {
        let win = |n: u32, ws: &str| WindowInfo {
            id: WindowRef::new(n).unwrap(),
            address: format!("0x{n:x}"),
            pid: 100 + n,
            class: "foot".into(),
            title: format!("win {n}"),
            workspace: ws.into(),
            monitor: "eDP-1".into(),
            geometry: Rect::new(0, 0, 100, 100),
            focused: n == 1,
            a11y: false,
            toplevel_id: None,
            focus_rank: None,
        };
        Ok(Desktop {
            monitors: vec![],
            workspaces: vec![],
            windows: vec![win(1, "1"), win(2, "gents")],
        })
    }
    async fn binds(&self) -> Result<Vec<Chord>, BackendError> {
        Ok(vec!["super+q".parse().unwrap()])
    }
    async fn doctor(&self) -> Vec<DoctorCheck> {
        vec![check("fake", CheckStatus::Ok, "fine")]
    }
}

struct FakeSession;

#[async_trait]
impl SessionProbe for FakeSession {
    async fn locked(&self) -> Option<bool> {
        Some(true)
    }
    async fn doctor(&self) -> Vec<DoctorCheck> {
        vec![check("a11y", CheckStatus::Warn, "disabled")]
    }
}

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

async fn start() -> (String, Arc<AppState>) {
    let state = Arc::new(AppState::new(
        Arc::new(FakeCompositor),
        Arc::new(FakeSession),
        TOKEN.into(),
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = router(state.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, state)
}

fn hello_req(protocol: u32) -> HelloRequest {
    HelloRequest {
        protocol,
        client: "test".into(),
        client_version: "0".into(),
    }
}

fn api_err(e: ClientError) -> (StatusCode, ErrorCode) {
    match e {
        ClientError::Api { status, body } => (status, body.code),
        other => panic!("expected an API error, got {other}"),
    }
}

#[tokio::test]
async fn auth_is_required_everywhere() {
    let (url, _) = start().await;
    for (path, token) in [
        (paths::HELLO, ""),
        (paths::STATUS, "wrong"),
        (paths::STOP, &TOKEN[..63]),
        (paths::WINDOWS, &format!("{TOKEN}0")),
        ("/v1/nonexistent", "nope"),
    ] {
        let e = post::<_, serde_json::Value>(&url, path, token, &hello_req(1), T)
            .await
            .unwrap_err();
        assert_eq!(
            api_err(e),
            (StatusCode::UNAUTHORIZED, ErrorCode::Unauthorized),
            "{path}"
        );
    }
    // Wrong scheme with the right token is still refused.
    let stream = tokio::net::TcpStream::connect(url.trim_start_matches("http://"))
        .await
        .unwrap();
    let (mut tx, conn) =
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream))
            .await
            .unwrap();
    tokio::spawn(conn);
    let req = axum::http::Request::post(paths::STATUS)
        .header("host", "x")
        .header("authorization", format!("Basic {TOKEN}"))
        .body(http_body_util::Full::new(hyper::body::Bytes::from_static(
            b"{}",
        )))
        .unwrap();
    assert_eq!(
        tx.send_request(req).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn hello_doctor_and_windows() {
    let (url, _) = start().await;
    let h: HelloResponse = post(&url, paths::HELLO, TOKEN, &hello_req(PROTOCOL_VERSION), T)
        .await
        .unwrap();
    assert_eq!(h.protocol, PROTOCOL_VERSION);
    assert_eq!(h.backend, "fake");
    assert_eq!(h.compositor_version.as_deref(), Some("9.9.9"));
    let e = post::<_, HelloResponse>(&url, paths::HELLO, TOKEN, &hello_req(99), T)
        .await
        .unwrap_err();
    assert_eq!(
        api_err(e),
        (StatusCode::BAD_REQUEST, ErrorCode::UnsupportedProtocol)
    );

    let d: DoctorResponse = post(&url, paths::DOCTOR, TOKEN, &DoctorRequest {}, T)
        .await
        .unwrap();
    let names: Vec<_> = d.checks.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "fake",
            "agent_view",
            "a11y",
            "recording",
            "screenshots",
            "file_manager"
        ]
    );
    assert_eq!(d.checks[4].status, CheckStatus::Skipped);
    assert_eq!(
        d.checks[3].status,
        CheckStatus::Skipped,
        "no capture backend"
    );
    let view = &d.checks[1].detail;
    assert!(
        view.contains("agent workspace gents is a normal workspace in the bar")
            && view.contains("GENTS_DESKTOP_FOLLOW=0"),
        "{view}"
    );

    let w: WindowsResponse = post(&url, paths::WINDOWS, TOKEN, &WindowsRequest::default(), T)
        .await
        .unwrap();
    assert_eq!(w.windows.len(), 2);
    let w: WindowsResponse = post(
        &url,
        paths::WINDOWS,
        TOKEN,
        &WindowsRequest {
            workspace: Some("gents".into()),
        },
        T,
    )
    .await
    .unwrap();
    assert_eq!(
        w.windows
            .iter()
            .map(|w| w.id.to_string())
            .collect::<Vec<_>>(),
        ["w2"]
    );

    // Requests reject unknown fields; empty bodies count as `{}`.
    let e = post::<_, WindowsResponse>(
        &url,
        paths::WINDOWS,
        TOKEN,
        &serde_json::json!({"bogus": 1}),
        T,
    )
    .await
    .unwrap_err();
    assert_eq!(api_err(e), (StatusCode::BAD_REQUEST, ErrorCode::BadRequest));
}

#[tokio::test]
async fn status_and_stop_bump_the_latch() {
    let (url, state) = start().await;
    let s: StatusResponse = post(&url, paths::STATUS, TOKEN, &StatusRequest {}, T)
        .await
        .unwrap();
    assert_eq!(
        (s.state, s.generation, s.locked),
        (DaemonState::Idle, 0, true)
    );
    let started = state.latch.begin();

    let stop: StopResponse = post(
        &url,
        paths::STOP,
        TOKEN,
        &StopRequest {
            reason: Some("test".into()),
        },
        T,
    )
    .await
    .unwrap();
    assert_eq!(stop.generation, 1);
    assert!(
        state.latch.still_current(started).is_err(),
        "work begun before stop is cancelled"
    );
    let s: StatusResponse = post(&url, paths::STATUS, TOKEN, &StatusRequest {}, T)
        .await
        .unwrap();
    assert_eq!(s.generation, 1);
    let w: WindowsResponse = post(&url, paths::WINDOWS, TOKEN, &WindowsRequest::default(), T)
        .await
        .unwrap();
    assert_eq!(w.generation, 1);
}

#[tokio::test]
async fn record_validates_and_is_refused_while_locked() {
    use desktop_core::protocol::{RecordRequest, RecordResponse};
    let (url, _) = start().await;
    let r: RecordResponse = post(&url, paths::RECORD, TOKEN, &RecordRequest::default(), T)
        .await
        .unwrap();
    assert_eq!(r, RecordResponse::default(), "status: nothing recorded");
    let s: StatusResponse = post(&url, paths::STATUS, TOKEN, &StatusRequest {}, T)
        .await
        .unwrap();
    assert_eq!(s.recording, None);
    for bad in [
        serde_json::json!({"action": "start", "fps": 31}),
        serde_json::json!({"action": "stop", "target": {"window": "agent"}}),
        serde_json::json!({"action": "start", "target": {"screen": "x"}}),
    ] {
        let e = post::<_, RecordResponse>(&url, paths::RECORD, TOKEN, &bad, T)
            .await
            .unwrap_err();
        assert_eq!(
            api_err(e),
            (StatusCode::BAD_REQUEST, ErrorCode::BadRequest),
            "{bad}"
        );
    }
    // FakeSession reports a locked session.
    let start = serde_json::json!({"action": "start", "target": {"window": "w2"}});
    let e = post::<_, RecordResponse>(&url, paths::RECORD, TOKEN, &start, T)
        .await
        .unwrap_err();
    assert_eq!(api_err(e), (StatusCode::CONFLICT, ErrorCode::Locked));
    let e = post::<_, serde_json::Value>(&url, paths::SCREENSHOT, TOKEN, &serde_json::json!({}), T)
        .await
        .unwrap_err();
    assert_eq!(
        api_err(e),
        (StatusCode::CONFLICT, ErrorCode::Locked),
        "screenshot"
    );
    let e = post::<_, serde_json::Value>(
        &url,
        paths::SCREENSHOT,
        TOKEN,
        &serde_json::json!({"target": {"window": "w2"}, "fps": 1}),
        T,
    )
    .await
    .unwrap_err();
    assert_eq!(api_err(e), (StatusCode::BAD_REQUEST, ErrorCode::BadRequest));
    let stop = serde_json::json!({"action": "stop"});
    let e = post::<_, RecordResponse>(&url, paths::RECORD, TOKEN, &stop, T)
        .await
        .unwrap_err();
    assert_eq!(api_err(e), (StatusCode::NOT_FOUND, ErrorCode::NotFound));
}

#[tokio::test]
async fn observe_and_act_refused_while_locked() {
    let (url, _) = start().await;
    // FakeSession reports a locked session: nothing is observed or done.
    let e =
        post::<_, serde_json::Value>(&url, paths::OBSERVE, TOKEN, &ObserveRequest::default(), T)
            .await
            .unwrap_err();
    assert_eq!(api_err(e), (StatusCode::CONFLICT, ErrorCode::Locked));
    let act = serde_json::json!({"lines": ["wait 1"], "mode": "dry_run"});
    let e = post::<_, serde_json::Value>(&url, paths::ACT, TOKEN, &act, T)
        .await
        .unwrap_err();
    assert_eq!(api_err(e), (StatusCode::CONFLICT, ErrorCode::Locked));
}

fn attach_cmd(rt_base: &std::path::Path, port: u16) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_gents-desktopd"));
    c.args([
        "--runtime-dir",
        rt_base.to_str().unwrap(),
        "attach",
        "--port",
        &port.to_string(),
    ])
    .env_remove("GENTS_DESKTOP_PORT")
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    c
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attach_prints_one_line_and_waits() {
    let base = tempfile::tempdir().unwrap();
    let rt = RuntimeDir::resolve(Some(base.path()));

    // Not running: no endpoint.json.
    let out = attach_cmd(base.path(), 1).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("not running"));

    let (url, _) = start().await;
    let port: u16 = url.rsplit(':').next().unwrap().parse().unwrap();
    rt.create().unwrap();
    std::fs::write(rt.token_path(), TOKEN).unwrap();
    rt.write_endpoint(&Endpoint {
        url: url.clone(),
        port,
        pid: 1,
        protocol: PROTOCOL_VERSION,
        version: "test".into(),
    })
    .unwrap();

    // Port mismatch fails clearly.
    let out = attach_cmd(base.path(), port.wrapping_add(1))
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("attach was asked for port"));

    let mut child = attach_cmd(base.path(), port).spawn().unwrap();
    let stdout = child.stdout.take().unwrap();
    let line = tokio::task::spawn_blocking(move || {
        let mut line = String::new();
        BufReader::new(stdout).read_line(&mut line).unwrap();
        line
    })
    .await
    .unwrap();
    let parsed: AttachLine = serde_json::from_str(&line).unwrap();
    assert_eq!(parsed.url, url);
    assert_eq!(parsed.token, TOKEN);
    assert_eq!(parsed.protocol, PROTOCOL_VERSION);
    // It keeps running on its own…
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        child.try_wait().unwrap().is_none(),
        "attach must not exit on its own"
    );
    // …and exits cleanly on SIGTERM.
    Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    let status = tokio::task::spawn_blocking(move || child.wait().unwrap())
        .await
        .unwrap();
    assert!(status.success(), "{status:?}");
}
