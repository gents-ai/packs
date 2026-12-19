//! Wayland session discovery that does not depend on `WAYLAND_DISPLAY`.
//!
//! The gents runtime starts plugins without the graphical-session environment
//! (design §0.6), so the daemon must find the compositor socket itself:
//!
//! 1. `$WAYLAND_DISPLAY` when set: an absolute path, or a name relative to the
//!    runtime directory (same rule as libwayland);
//! 2. otherwise the `wayland-N` sockets in `$XDG_RUNTIME_DIR`, falling back to
//!    `/run/user/<uid>`; candidates are tried lowest `N` first and the first one
//!    that accepts a connection wins;
//! 3. otherwise [`DiscoveryError::NoSocket`].

use std::ffi::OsStr;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use thiserror::Error;
use wayland_client::Connection;

/// Session discovery failure.
#[derive(Debug, Error)]
pub enum DiscoveryError {
    /// No candidate socket accepted a connection.
    #[error(
        "no Wayland socket found (searched: {searched:?}); is a Wayland session running for this user?"
    )]
    NoSocket {
        /// Paths or directories that were tried.
        searched: Vec<PathBuf>,
    },
    /// The socket accepted the connection but the Wayland handshake failed.
    #[error("connecting to {path}: {source}")]
    Connect {
        /// Socket path.
        path: PathBuf,
        /// Underlying error.
        source: std::io::Error,
    },
}

/// Inputs of the discovery, split out so the rules are unit-testable.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscoveryEnv {
    /// `$WAYLAND_DISPLAY`.
    pub wayland_display: Option<String>,
    /// `$XDG_RUNTIME_DIR`.
    pub xdg_runtime_dir: Option<PathBuf>,
    /// The current uid (for the `/run/user/<uid>` fallback).
    pub uid: u32,
}

impl DiscoveryEnv {
    /// Reads the real environment.
    pub fn from_process() -> Self {
        let non_empty = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty());
        Self {
            wayland_display: non_empty("WAYLAND_DISPLAY").map(|v| v.to_string_lossy().into_owned()),
            xdg_runtime_dir: non_empty("XDG_RUNTIME_DIR").map(PathBuf::from),
            uid: rustix::process::getuid().as_raw(),
        }
    }

    /// Runtime directories to search, in order (deduplicated).
    pub fn runtime_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        if let Some(d) = &self.xdg_runtime_dir {
            dirs.push(d.clone());
        }
        let fallback = PathBuf::from(format!("/run/user/{}", self.uid));
        if !dirs.contains(&fallback) {
            dirs.push(fallback);
        }
        dirs
    }
}

/// Parses `wayland-N` (not `wayland-N.lock`) and returns `N`.
pub fn socket_index(file_name: &OsStr) -> Option<u32> {
    let s = file_name.to_str()?;
    let digits = s.strip_prefix("wayland-")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Candidate socket paths in try order, given directory listings.
///
/// `list_dir` returns the file names of a directory (empty when unreadable).
pub fn candidates(
    env: &DiscoveryEnv,
    list_dir: impl Fn(&Path) -> Vec<std::ffi::OsString>,
) -> Vec<PathBuf> {
    let dirs = env.runtime_dirs();
    if let Some(display) = &env.wayland_display {
        let p = Path::new(display);
        if p.is_absolute() {
            return vec![p.to_path_buf()];
        }
        return dirs.iter().map(|d| d.join(p)).collect();
    }
    let mut out = Vec::new();
    for dir in &dirs {
        let mut found: Vec<(u32, PathBuf)> = list_dir(dir)
            .into_iter()
            .filter_map(|name| socket_index(&name).map(|n| (n, dir.join(&name))))
            .collect();
        found.sort();
        out.extend(found.into_iter().map(|(_, p)| p));
    }
    out
}

fn list_dir(dir: &Path) -> Vec<std::ffi::OsString> {
    std::fs::read_dir(dir)
        .map(|rd| rd.filter_map(|e| e.ok().map(|e| e.file_name())).collect())
        .unwrap_or_default()
}

/// Finds the live compositor socket for this user (see the module docs).
pub fn find_socket() -> Result<PathBuf, DiscoveryError> {
    find_socket_in(&DiscoveryEnv::from_process())
}

/// [`find_socket`] with an explicit environment.
pub fn find_socket_in(env: &DiscoveryEnv) -> Result<PathBuf, DiscoveryError> {
    let cands = candidates(env, list_dir);
    for c in &cands {
        if UnixStream::connect(c).is_ok() {
            return Ok(c.clone());
        }
    }
    Err(DiscoveryError::NoSocket {
        searched: if cands.is_empty() {
            env.runtime_dirs()
        } else {
            cands
        },
    })
}

/// Connects to an explicit socket path.
pub fn connect_path(path: &Path) -> Result<Connection, DiscoveryError> {
    let err = |source| DiscoveryError::Connect {
        path: path.to_path_buf(),
        source,
    };
    let stream = UnixStream::connect(path).map_err(err)?;
    Connection::from_socket(stream).map_err(|e| err(std::io::Error::other(e.to_string())))
}

/// Discovers the socket and connects; returns the connection and the path used.
pub fn connect() -> Result<(Connection, PathBuf), DiscoveryError> {
    let path = find_socket()?;
    Ok((connect_path(&path)?, path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn env(display: Option<&str>, xdg: Option<&str>) -> DiscoveryEnv {
        DiscoveryEnv {
            wayland_display: display.map(str::to_owned),
            xdg_runtime_dir: xdg.map(PathBuf::from),
            uid: 1000,
        }
    }

    #[test]
    fn socket_names() {
        assert_eq!(socket_index(OsStr::new("wayland-1")), Some(1));
        assert_eq!(socket_index(OsStr::new("wayland-12")), Some(12));
        assert_eq!(socket_index(OsStr::new("wayland-1.lock")), None);
        assert_eq!(socket_index(OsStr::new("wayland-")), None);
        assert_eq!(socket_index(OsStr::new("hypr")), None);
    }

    #[test]
    fn env_var_wins() {
        let none = |_: &Path| -> Vec<OsString> { panic!("must not list") };
        assert_eq!(
            candidates(&env(Some("/tmp/w"), None), none),
            vec![PathBuf::from("/tmp/w")]
        );
        assert_eq!(
            candidates(&env(Some("wayland-0"), Some("/x")), none),
            vec![
                PathBuf::from("/x/wayland-0"),
                PathBuf::from("/run/user/1000/wayland-0")
            ]
        );
    }

    #[test]
    fn scans_runtime_dirs_in_order() {
        let ls = |d: &Path| -> Vec<OsString> {
            match d.to_str().unwrap() {
                "/x" => vec![
                    "wayland-2".into(),
                    "wayland-2.lock".into(),
                    "wayland-10".into(),
                    "bus".into(),
                ],
                "/run/user/1000" => vec!["wayland-1".into()],
                _ => vec![],
            }
        };
        assert_eq!(
            candidates(&env(None, Some("/x")), ls),
            vec![
                PathBuf::from("/x/wayland-2"),
                PathBuf::from("/x/wayland-10"),
                PathBuf::from("/run/user/1000/wayland-1")
            ]
        );
        // Without XDG_RUNTIME_DIR only the uid fallback is searched.
        assert_eq!(
            candidates(&env(None, None), ls),
            vec![PathBuf::from("/run/user/1000/wayland-1")]
        );
    }

    #[test]
    fn missing_everything_fails() {
        let e = DiscoveryEnv {
            wayland_display: None,
            xdg_runtime_dir: Some(PathBuf::from("/nonexistent-gents-test")),
            uid: 4_000_000,
        };
        assert!(matches!(
            find_socket_in(&e),
            Err(DiscoveryError::NoSocket { .. })
        ));
    }
}
