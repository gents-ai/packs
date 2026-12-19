//! Where recordings and screenshots go: `$XDG_VIDEOS_DIR/gents/` and
//! `$XDG_PICTURES_DIR/gents/` (from the environment or `user-dirs.dirs`),
//! else `~/Videos/gents/` and `~/Pictures/gents/`; files are
//! `gents-YYYYmmdd-HHMMSS-<target>.<ext>`, created `0600` (a new directory
//! `0700`).

use std::fs::{DirBuilder, File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// Sub-directory of the videos directory.
pub const SUBDIR: &str = "gents";

/// Reads `XDG_VIDEOS_DIR` from a `user-dirs.dirs` text (`$HOME` expanded;
/// only absolute results count).
pub fn parse_user_dirs(text: &str, home: &Path) -> Option<PathBuf> {
    parse_user_dir(UserDir::Videos, text, home)
}

/// An XDG user directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserDir {
    /// `XDG_VIDEOS_DIR`, default `~/Videos` (recordings).
    Videos,
    /// `XDG_PICTURES_DIR`, default `~/Pictures` (screenshots).
    Pictures,
}

impl UserDir {
    /// The variable name, e.g. `XDG_VIDEOS_DIR`.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Videos => "XDG_VIDEOS_DIR",
            Self::Pictures => "XDG_PICTURES_DIR",
        }
    }

    /// The fallback below `$HOME`.
    pub const fn fallback(self) -> &'static str {
        match self {
            Self::Videos => "Videos",
            Self::Pictures => "Pictures",
        }
    }
}

/// Reads `dir`'s variable from a `user-dirs.dirs` text (`$HOME` expanded;
/// only absolute results count).
pub fn parse_user_dir(dir: UserDir, text: &str, home: &Path) -> Option<PathBuf> {
    let prefix = format!("{}=", dir.key());
    for line in text.lines() {
        let line = line.trim();
        let Some(v) = line.strip_prefix(prefix.as_str()) else {
            continue;
        };
        let v = v.trim().trim_matches('"');
        let p = match v.strip_prefix("$HOME") {
            Some(rest) => home.join(rest.trim_start_matches('/')),
            None => PathBuf::from(v),
        };
        return p.is_absolute().then_some(p);
    }
    None
}

/// The videos directory: `$XDG_VIDEOS_DIR`, else `XDG_VIDEOS_DIR` in
/// `$XDG_CONFIG_HOME/user-dirs.dirs` (default `~/.config`), else `~/Videos`.
/// `get` reads environment variables; `read` reads a file.
pub fn videos_dir(
    get: impl Fn(&str) -> Option<String>,
    read: impl Fn(&Path) -> Option<String>,
) -> Option<PathBuf> {
    user_dir(UserDir::Videos, get, read)
}

/// [`videos_dir`] for any [`UserDir`].
pub fn user_dir(
    dir: UserDir,
    get: impl Fn(&str) -> Option<String>,
    read: impl Fn(&Path) -> Option<String>,
) -> Option<PathBuf> {
    let home = PathBuf::from(get("HOME").filter(|h| h.starts_with('/'))?);
    if let Some(v) = get(dir.key())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        return Some(v);
    }
    let config = get("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    if let Some(v) =
        read(&config.join("user-dirs.dirs")).and_then(|t| parse_user_dir(dir, &t, &home))
    {
        return Some(v);
    }
    Some(home.join(dir.fallback()))
}

/// The recordings directory: `override_dir` as given, else
/// [`videos_dir`]`/gents`.
pub fn recordings_dir(override_dir: Option<&Path>) -> Option<PathBuf> {
    gents_dir(UserDir::Videos, override_dir)
}

/// The screenshots directory: `override_dir` as given, else
/// `$XDG_PICTURES_DIR/gents` (default `~/Pictures/gents`).
pub fn screenshots_dir(override_dir: Option<&Path>) -> Option<PathBuf> {
    gents_dir(UserDir::Pictures, override_dir)
}

fn gents_dir(dir: UserDir, override_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(d) = override_dir {
        return Some(d.to_path_buf());
    }
    user_dir(
        dir,
        |k| std::env::var(k).ok(),
        |p| std::fs::read_to_string(p).ok(),
    )
    .map(|v| v.join(SUBDIR))
}

/// Keeps `[A-Za-z0-9._-]`, maps everything else to `_`, at most 48 chars.
pub fn sanitize(label: &str) -> String {
    let s: String = label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .take(48)
        .collect();
    let s = s.trim_matches('.').to_owned();
    if s.is_empty() { "screen".into() } else { s }
}

/// `gents-YYYYmmdd-HHMMSS-<target>.<ext>` for local time `stamp`
/// (`YYYYmmdd-HHMMSS`).
pub fn file_name(stamp: &str, target: &str, ext: &str) -> String {
    format!("gents-{stamp}-{}.{ext}", sanitize(target))
}

/// The local time as `YYYYmmdd-HHMMSS`.
pub fn local_stamp() -> String {
    chrono::Local::now().format("%Y%m%d-%H%M%S").to_string()
}

/// Creates `dir` (and missing parents) with mode 0700.
pub fn ensure_dir(dir: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)
}

/// Creates a new, empty 0600 file for `name` in `dir`; adds `-2`, `-3`, …
/// before the extension when the name is taken (never overwrites, never
/// follows a planted symlink).
pub fn create_file(dir: &Path, name: &str) -> io::Result<(PathBuf, File)> {
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    for n in 1..100 {
        let candidate = if n == 1 {
            name.to_owned()
        } else if ext.is_empty() {
            format!("{stem}-{n}")
        } else {
            format!("{stem}-{n}.{ext}")
        };
        let path = dir.join(candidate);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(f) => return Ok((path, f)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "too many recordings with the same name",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn user_dirs_are_parsed_with_home_expanded() {
        let home = Path::new("/home/op");
        let text = "# comment\nXDG_DOWNLOAD_DIR=\"$HOME/Downloads\"\nXDG_VIDEOS_DIR=\"$HOME/Media/Vids\"\n";
        assert_eq!(
            parse_user_dirs(text, home),
            Some(PathBuf::from("/home/op/Media/Vids"))
        );
        assert_eq!(
            parse_user_dirs("XDG_VIDEOS_DIR=\"/data/v\"", home),
            Some(PathBuf::from("/data/v"))
        );
        assert_eq!(
            parse_user_dirs("XDG_VIDEOS_DIR=\"$HOME/\"", home),
            Some(PathBuf::from("/home/op/"))
        );
        assert_eq!(parse_user_dirs("XDG_VIDEOS_DIR=\"rel\"", home), None);
        assert_eq!(parse_user_dirs("", home), None);
    }

    #[test]
    fn videos_dir_prefers_env_then_file_then_default() {
        let env = |pairs: &[(&str, &str)]| {
            let m: HashMap<String, String> = pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            move |k: &str| m.get(k).cloned()
        };
        let file = |p: &Path| {
            (p == Path::new("/home/op/.config/user-dirs.dirs"))
                .then(|| "XDG_VIDEOS_DIR=\"$HOME/Vids\"".to_owned())
        };
        let none = |_: &Path| None;
        assert_eq!(
            videos_dir(env(&[("HOME", "/home/op"), ("XDG_VIDEOS_DIR", "/v")]), file),
            Some(PathBuf::from("/v"))
        );
        assert_eq!(
            videos_dir(env(&[("HOME", "/home/op")]), file),
            Some(PathBuf::from("/home/op/Vids"))
        );
        assert_eq!(
            videos_dir(env(&[("HOME", "/home/op")]), none),
            Some(PathBuf::from("/home/op/Videos"))
        );
        assert_eq!(videos_dir(env(&[]), none), None);
        assert_eq!(
            recordings_dir(Some(Path::new("/tmp/rec"))),
            Some(PathBuf::from("/tmp/rec"))
        );
        assert_eq!(
            screenshots_dir(Some(Path::new("/tmp/shots"))),
            Some(PathBuf::from("/tmp/shots"))
        );
        // Pictures: same lookup, its own key and fallback.
        let both = |p: &Path| {
            (p == Path::new("/home/op/.config/user-dirs.dirs")).then(|| {
                "XDG_VIDEOS_DIR=\"$HOME/Vids\"\nXDG_PICTURES_DIR=\"$HOME/Pics\"".to_owned()
            })
        };
        assert_eq!(
            user_dir(UserDir::Pictures, env(&[("HOME", "/home/op")]), both),
            Some(PathBuf::from("/home/op/Pics"))
        );
        assert_eq!(
            user_dir(UserDir::Videos, env(&[("HOME", "/home/op")]), both),
            Some(PathBuf::from("/home/op/Vids"))
        );
        assert_eq!(
            user_dir(UserDir::Pictures, env(&[("HOME", "/home/op")]), none),
            Some(PathBuf::from("/home/op/Pictures"))
        );
        assert_eq!(
            user_dir(
                UserDir::Pictures,
                env(&[("HOME", "/home/op"), ("XDG_PICTURES_DIR", "/p")]),
                both
            ),
            Some(PathBuf::from("/p"))
        );
        assert_eq!(
            file_name("20261218-031500", "w5-chromium", "png"),
            "gents-20261218-031500-w5-chromium.png"
        );
    }

    #[test]
    fn file_names_are_safe_and_never_clobber() {
        assert_eq!(
            file_name("20261218-031500", "w3", "mp4"),
            "gents-20261218-031500-w3.mp4"
        );
        assert_eq!(sanitize("../eDP-1 x/y"), "_eDP-1_x_y");
        assert_eq!(sanitize(""), "screen");
        assert_eq!(sanitize(&"x".repeat(80)).len(), 48);
        let stamp = local_stamp();
        assert_eq!(stamp.len(), 15);
        assert_eq!(&stamp[8..9], "-");

        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("a/gents");
        ensure_dir(&dir).unwrap();
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let (p1, _) = create_file(&dir, "gents-x-w3.mp4").unwrap();
        let (p2, _) = create_file(&dir, "gents-x-w3.mp4").unwrap();
        assert_eq!(p1.file_name().unwrap(), "gents-x-w3.mp4");
        assert_eq!(p2.file_name().unwrap(), "gents-x-w3-2.mp4");
        assert_eq!(
            std::fs::metadata(&p1).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // A planted symlink is not followed.
        std::os::unix::fs::symlink("/etc/passwd", dir.join("gents-y.mp4")).unwrap();
        let (p3, _) = create_file(&dir, "gents-y.mp4").unwrap();
        assert_eq!(p3.file_name().unwrap(), "gents-y-2.mp4");
    }
}
