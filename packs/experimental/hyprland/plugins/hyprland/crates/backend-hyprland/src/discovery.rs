//! Finding the live Hyprland instance without session environment variables
//! (design §0.6): the gents runtime has neither `WAYLAND_DISPLAY` nor
//! `HYPRLAND_INSTANCE_SIGNATURE`, so instances are found under
//! `$XDG_RUNTIME_DIR/hypr/<signature>/` and the live one is picked by
//! connecting to its request socket.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use tokio::net::UnixStream;
use tokio::time::timeout;

/// Request socket file name.
pub const REQUEST_SOCKET: &str = ".socket.sock";
/// Event socket file name.
pub const EVENT_SOCKET: &str = ".socket2.sock";

/// The current user's runtime directory: `$XDG_RUNTIME_DIR`, else
/// `/run/user/<uid>` with the uid read from `/proc/self` (no libc needed).
pub fn runtime_dir() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(d) if !d.is_empty() => PathBuf::from(d),
        _ => PathBuf::from(format!("/run/user/{}", current_uid())),
    }
}

/// The real uid of this process (owner of `/proc/self`).
pub fn current_uid() -> u32 {
    std::fs::metadata("/proc/self").map_or(0, |m| m.uid())
}

/// A Hyprland instance directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instance {
    /// The instance signature (directory name).
    pub signature: String,
    /// `$XDG_RUNTIME_DIR/hypr/<signature>`.
    pub dir: PathBuf,
}

impl Instance {
    /// Path of the request socket.
    pub fn request_socket(&self) -> PathBuf {
        self.dir.join(REQUEST_SOCKET)
    }

    /// Path of the event socket.
    pub fn event_socket(&self) -> PathBuf {
        self.dir.join(EVENT_SOCKET)
    }
}

/// Why no instance was found.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DiscoveryError {
    /// `hypr/` is missing or has no instance with a request socket.
    #[error("no Hyprland instance under {0}")]
    NoInstance(PathBuf),
    /// Instances exist but none accepts connections.
    #[error("no live Hyprland instance under {dir} ({tried} stale)")]
    NoneLive {
        /// The `hypr/` directory searched.
        dir: PathBuf,
        /// Number of stale candidates.
        tried: usize,
    },
}

/// Candidate instances, best first: the `HYPRLAND_INSTANCE_SIGNATURE` one if
/// set, then by most recently modified directory.
pub fn candidates(runtime_dir: &Path) -> Vec<Instance> {
    let hypr = runtime_dir.join("hypr");
    let Ok(entries) = std::fs::read_dir(&hypr) else {
        return Vec::new();
    };
    let preferred = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok();
    let mut found: Vec<(bool, SystemTime, Instance)> = entries
        .flatten()
        .filter(|e| e.path().join(REQUEST_SOCKET).exists())
        .map(|e| {
            let signature = e.file_name().to_string_lossy().into_owned();
            let mtime = e
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            let pref = preferred.as_deref() == Some(signature.as_str());
            (
                pref,
                mtime,
                Instance {
                    signature,
                    dir: e.path(),
                },
            )
        })
        .collect();
    found.sort_by_key(|f| std::cmp::Reverse((f.0, f.1)));
    found.into_iter().map(|(_, _, i)| i).collect()
}

/// Returns the first candidate whose request socket accepts a connection.
pub async fn discover(
    runtime_dir: &Path,
    connect_timeout: Duration,
) -> Result<Instance, DiscoveryError> {
    let cands = candidates(runtime_dir);
    if cands.is_empty() {
        return Err(DiscoveryError::NoInstance(runtime_dir.join("hypr")));
    }
    for inst in &cands {
        if let Ok(Ok(_)) =
            timeout(connect_timeout, UnixStream::connect(inst.request_socket())).await
        {
            return Ok(inst.clone());
        }
    }
    Err(DiscoveryError::NoneLive {
        dir: runtime_dir.join("hypr"),
        tried: cands.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixListener;

    #[tokio::test]
    async fn picks_the_live_instance() {
        let rt = tempfile::tempdir().unwrap();
        let ms = Duration::from_millis(200);
        assert!(matches!(
            discover(rt.path(), ms).await,
            Err(DiscoveryError::NoInstance(_))
        ));

        // A stale instance: socket file without a listener.
        let stale = rt.path().join("hypr/stale_1");
        std::fs::create_dir_all(&stale).unwrap();
        drop(UnixListener::bind(stale.join(REQUEST_SOCKET)).unwrap());
        assert!(matches!(
            discover(rt.path(), ms).await,
            Err(DiscoveryError::NoneLive { tried: 1, .. })
        ));

        let live = rt.path().join("hypr/live_2");
        std::fs::create_dir_all(&live).unwrap();
        let _l = UnixListener::bind(live.join(REQUEST_SOCKET)).unwrap();
        // A directory without a socket is not a candidate.
        std::fs::create_dir_all(rt.path().join("hypr/empty")).unwrap();
        assert_eq!(candidates(rt.path()).len(), 2);
        let inst = discover(rt.path(), ms).await.unwrap();
        assert_eq!(inst.signature, "live_2");
        assert_eq!(inst.event_socket(), live.join(EVENT_SOCKET));
    }

    #[test]
    fn runtime_dir_and_uid() {
        assert!(runtime_dir().is_absolute());
        // The test process owns /proc/self.
        let _ = current_uid();
    }
}
