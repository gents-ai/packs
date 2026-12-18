//! The runtime directory `$XDG_RUNTIME_DIR/gents-desktop/` (design §2):
//! `token` (0600, created once per login and kept across daemon restarts)
//! and `endpoint.json` (0600, rewritten by every `run`).

use std::fs::{self, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Default daemon port (`GENTS_DESKTOP_PORT` overrides it).
pub const DEFAULT_PORT: u16 = 18776;
/// Directory name below the runtime dir.
pub const DIR_NAME: &str = "gents-desktop";
/// Token length in bytes (hex-encoded on disk).
pub const TOKEN_BYTES: usize = 32;

/// Contents of `endpoint.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Endpoint {
    /// Base URL, `http://127.0.0.1:<port>`.
    pub url: String,
    /// Listening port.
    pub port: u16,
    /// Daemon pid.
    pub pid: u32,
    /// Protocol version spoken.
    pub protocol: u32,
    /// Daemon package version.
    pub version: String,
}

/// The daemon's runtime directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeDir {
    dir: PathBuf,
}

impl RuntimeDir {
    /// `<base>/gents-desktop`, where `base` defaults to `$XDG_RUNTIME_DIR`
    /// (or `/run/user/<uid>`). `--runtime-dir` overrides `base` for testing.
    pub fn resolve(base: Option<&Path>) -> Self {
        let base = base.map_or_else(backend_hyprland::discovery::runtime_dir, Path::to_path_buf);
        Self {
            dir: base.join(DIR_NAME),
        }
    }

    /// The directory path.
    pub fn path(&self) -> &Path {
        &self.dir
    }

    /// Path of the token file.
    pub fn token_path(&self) -> PathBuf {
        self.dir.join("token")
    }

    /// Path of `endpoint.json`.
    pub fn endpoint_path(&self) -> PathBuf {
        self.dir.join("endpoint.json")
    }

    /// Creates the directory with mode 0700 (and tightens an existing one).
    pub fn create(&self) -> io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        fs::set_permissions(&self.dir, Permissions::from_mode(0o700))
    }

    /// Returns the existing token, or creates a new random one (0600).
    /// An unreadable or malformed token file is replaced.
    pub fn load_or_create_token(&self) -> io::Result<String> {
        let path = self.token_path();
        if let Ok(t) = self.read_token() {
            fs::set_permissions(&path, Permissions::from_mode(0o600))?;
            return Ok(t);
        }
        let token = new_token()?;
        write_private(&path, token.as_bytes())?;
        Ok(token)
    }

    /// Reads and validates the token: exactly 64 lowercase hex characters
    /// (the format the `gents/hyprland` plugin expects from `attach`).
    pub fn read_token(&self) -> io::Result<String> {
        let t = fs::read_to_string(self.token_path())?;
        let t = t.trim();
        if t.len() == TOKEN_BYTES * 2 && t.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            Ok(t.to_owned())
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "malformed token file",
            ))
        }
    }

    /// Atomically writes `endpoint.json` (0600).
    pub fn write_endpoint(&self, ep: &Endpoint) -> io::Result<()> {
        let tmp = self.dir.join(".endpoint.json.tmp");
        let _ = fs::remove_file(&tmp);
        write_private(&tmp, &serde_json::to_vec_pretty(ep)?)?;
        fs::rename(tmp, self.endpoint_path())
    }

    /// Reads `endpoint.json`.
    pub fn read_endpoint(&self) -> io::Result<Endpoint> {
        let raw = fs::read(self.endpoint_path())?;
        serde_json::from_slice(&raw).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    /// Removes `endpoint.json` if it still belongs to `pid`.
    pub fn remove_endpoint_of(&self, pid: u32) {
        if self.read_endpoint().is_ok_and(|e| e.pid == pid) {
            let _ = fs::remove_file(self.endpoint_path());
        }
    }
}

/// A new random token: 32 bytes from the OS, hex-encoded.
pub fn new_token() -> io::Result<String> {
    let mut bytes = [0u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .or_else(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                fs::remove_file(path)?;
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(path)
            } else {
                Err(e)
            }
        })?;
    f.write_all(data)?;
    f.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(p: &Path) -> u32 {
        fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn token_is_private_and_stable() {
        let base = tempfile::tempdir().unwrap();
        let rt = RuntimeDir::resolve(Some(base.path()));
        assert_eq!(rt.path(), base.path().join("gents-desktop"));
        rt.create().unwrap();
        assert_eq!(mode(rt.path()), 0o700);
        let t1 = rt.load_or_create_token().unwrap();
        assert_eq!(t1.len(), 64);
        assert_eq!(mode(&rt.token_path()), 0o600);
        // A restart keeps the token, and tightens loose permissions.
        fs::set_permissions(rt.token_path(), Permissions::from_mode(0o644)).unwrap();
        assert_eq!(rt.load_or_create_token().unwrap(), t1);
        assert_eq!(mode(&rt.token_path()), 0o600);
        assert!(t1.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        // An uppercase token breaks the plugin contract and is replaced.
        fs::write(rt.token_path(), t1.to_uppercase()).unwrap();
        assert!(rt.read_token().is_err());
        // A corrupt token is replaced.
        fs::write(rt.token_path(), "nope").unwrap();
        let t2 = rt.load_or_create_token().unwrap();
        assert_ne!(t2, t1);
        assert_eq!(rt.read_token().unwrap(), t2);
    }

    #[test]
    fn endpoint_round_trip_and_owned_removal() {
        let base = tempfile::tempdir().unwrap();
        let rt = RuntimeDir::resolve(Some(base.path()));
        rt.create().unwrap();
        let ep = Endpoint {
            url: "http://127.0.0.1:1".into(),
            port: 1,
            pid: 42,
            protocol: 1,
            version: "0.1.0".into(),
        };
        rt.write_endpoint(&ep).unwrap();
        assert_eq!(mode(&rt.endpoint_path()), 0o600);
        assert_eq!(rt.read_endpoint().unwrap(), ep);
        rt.remove_endpoint_of(7);
        assert!(rt.endpoint_path().exists(), "another daemon's file is kept");
        rt.remove_endpoint_of(42);
        assert!(!rt.endpoint_path().exists());
    }
}
