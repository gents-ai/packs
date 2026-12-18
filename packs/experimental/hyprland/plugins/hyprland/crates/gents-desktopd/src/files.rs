//! File managers on this desktop: the default one (for `browse`), the
//! profile of a window (for the delete-key policy), and `browse` folder
//! validation.
//!
//! - **Default file manager:** the `inode/directory` associations of the XDG
//!   MIME applications lists, read in spec order (`$XDG_CONFIG_HOME`,
//!   `$XDG_CONFIG_DIRS`, `$XDG_DATA_HOME/applications`,
//!   `$XDG_DATA_DIRS/applications`; each `$desktop-mimeapps.list` before
//!   `mimeapps.list`), then `mimeinfo.cache` as the fallback. The first
//!   listed entry that is installed and resolves to a known profile, or to
//!   the generic one (`Categories=…FileManager…`), wins; anything else
//!   (e.g. `disktree.desktop`, a disk-usage viewer registered for folders)
//!   is skipped. A small own parser; no new dependencies.
//! - **Window profile:** a known window class, else the window's `.desktop`
//!   entry (by `StartupWMClass`, id or program) mapped the same way.
//! - **Folders:** `~` expanded, absolute, existing, a directory,
//!   canonicalised (symlinks resolved); classified against `$HOME` and the
//!   sensitive folders for the policy.

use std::path::{Path, PathBuf};

use desktop_backend::check;
use desktop_core::apps::file_manager::{
    self, FileManagerProfile, FolderClass, FolderError, GENERIC, classify_folder,
    profile_for_class, profile_for_desktop_id,
};
use desktop_core::policy::is_terminal_class;
use desktop_core::protocol::{CheckStatus, DoctorCheck};
use thiserror::Error;

use crate::apps::{Apps, DesktopEntry};

/// The MIME type of folders.
pub const DIRECTORY_MIME: &str = "inode/directory";

/// One MIME type's associations in a `mimeapps.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MimeAssociations {
    /// `[Default Applications]`.
    pub default: Vec<String>,
    /// `[Added Associations]`.
    pub added: Vec<String>,
    /// `[Removed Associations]`.
    pub removed: Vec<String>,
}

fn split_ids(v: &str) -> Vec<String> {
    v.split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `mime`'s ids in each group of a `mimeapps.list` (later duplicate keys in
/// a group are ignored, like the first-wins rule of desktop entries).
pub fn parse_mimeapps(text: &str, mime: &str) -> MimeAssociations {
    let mut out = MimeAssociations::default();
    let mut group = "";
    let mut seen = [false; 3];
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(g) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            group = match g {
                "Default Applications" => "default",
                "Added Associations" => "added",
                "Removed Associations" => "removed",
                _ => "",
            };
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        if k.trim() != mime {
            continue;
        }
        let (slot, i) = match group {
            "default" => (&mut out.default, 0),
            "added" => (&mut out.added, 1),
            "removed" => (&mut out.removed, 2),
            _ => continue,
        };
        if !seen[i] {
            seen[i] = true;
            *slot = split_ids(v);
        }
    }
    out
}

/// `mime`'s ids in a `mimeinfo.cache` (`[MIME Cache]`).
pub fn parse_mime_cache(text: &str, mime: &str) -> Vec<String> {
    let mut in_group = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_group = line == "[MIME Cache]";
            continue;
        }
        if in_group
            && let Some((k, v)) = line.split_once('=')
            && k.trim() == mime
        {
            return split_ids(v);
        }
    }
    Vec::new()
}

/// Candidate `.desktop` ids for `mime`, best first: every list's defaults
/// in precedence order, then the added associations, then the caches;
/// removed associations (from that list or a higher one) are dropped from
/// the added and cached ones, and duplicates keep their first place.
pub fn candidates(lists: &[String], caches: &[String], mime: &str) -> Vec<String> {
    let parsed: Vec<MimeAssociations> = lists.iter().map(|t| parse_mimeapps(t, mime)).collect();
    let mut out: Vec<String> = Vec::new();
    let push = |id: &str, out: &mut Vec<String>| {
        if !out.iter().any(|o| o == id) {
            out.push(id.to_owned());
        }
    };
    for p in &parsed {
        for id in &p.default {
            push(id, &mut out);
        }
    }
    let mut removed: Vec<&str> = Vec::new();
    for p in &parsed {
        removed.extend(p.removed.iter().map(String::as_str));
        for id in p.added.iter().filter(|id| !removed.contains(&id.as_str())) {
            push(id, &mut out);
        }
    }
    for c in caches {
        for id in parse_mime_cache(c, mime) {
            if !removed.contains(&id.as_str()) {
                push(&id, &mut out);
            }
        }
    }
    out
}

/// The profile of an installed entry: a known desktop id, a known
/// `StartupWMClass`, else [`GENERIC`] when `Categories` has `FileManager`.
pub fn profile_for_entry(e: &DesktopEntry) -> Option<&'static FileManagerProfile> {
    profile_for_desktop_id(&e.id)
        .or_else(|| e.startup_wm_class.as_deref().and_then(profile_for_class))
        .or_else(|| e.is_file_manager().then_some(&GENERIC))
}

/// A usable file manager: its profile and `.desktop` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileManager {
    /// Profile (built-in or [`GENERIC`]).
    pub profile: &'static FileManagerProfile,
    /// The installed entry.
    pub entry: DesktopEntry,
}

impl FileManager {
    /// The argv that opens `path` (one element): the profile's template,
    /// else the entry's `Exec` (field codes dropped) plus the path.
    pub fn argv(&self, path: &str) -> Result<Vec<String>, crate::apps::ExecError> {
        match self.profile.open_argv(path) {
            Some(a) => Ok(a),
            None => Ok(file_manager::fill_template(&self.entry.argv()?, path)),
        }
    }

    /// Lowercase window classes of its windows (profile and entry).
    pub fn window_classes(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .profile
            .classes
            .iter()
            .map(|c| (*c).to_owned())
            .collect();
        for c in self.entry.window_classes() {
            if !out.contains(&c) {
                out.push(c);
            }
        }
        out
    }

    /// `profile folio (folio.desktop)`.
    pub fn describe(&self) -> String {
        format!("{} ({}.desktop)", self.profile.id, self.entry.id)
    }
}

/// Why a `browse` folder is refused before the policy.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BrowseError {
    /// Not usable as written (relative, `~user`, no `$HOME`).
    #[error("{0}")]
    Invalid(#[from] FolderError),
    /// Does not exist.
    #[error("{0} does not exist")]
    Missing(String),
    /// Exists but is not a folder.
    #[error("{0} is not a folder")]
    NotADirectory(String),
    /// Unreadable or not UTF-8.
    #[error("cannot use {path}: {why}")]
    Unusable {
        /// The path.
        path: String,
        /// Why.
        why: String,
    },
}

/// A validated `browse` folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    /// Canonical absolute path (symlinks resolved).
    pub path: String,
    /// Where it lies, for the policy.
    pub class: FolderClass,
}

/// File-manager knowledge of this session.
#[derive(Debug, Clone, Default)]
pub struct Files {
    home: Option<PathBuf>,
    mimeapps: Vec<PathBuf>,
    caches: Vec<PathBuf>,
    sensitive: Vec<PathBuf>,
}

fn abs(v: Option<String>) -> Option<PathBuf> {
    v.filter(|s| s.starts_with('/')).map(PathBuf::from)
}

fn abs_list(v: Option<String>, default: &[&str]) -> Vec<PathBuf> {
    match v.filter(|s| !s.is_empty()) {
        Some(s) => s
            .split(':')
            .filter(|p| p.starts_with('/'))
            .map(PathBuf::from)
            .collect(),
        None => default.iter().map(PathBuf::from).collect(),
    }
}

impl Files {
    /// From explicit paths: `home`, the `mimeapps.list` files and
    /// `mimeinfo.cache` files in precedence order, and sensitive folders on
    /// top of `~/.ssh` & co. below `home`.
    pub fn new(
        home: Option<PathBuf>,
        mimeapps: Vec<PathBuf>,
        caches: Vec<PathBuf>,
        sensitive: Vec<PathBuf>,
    ) -> Self {
        let mut all: Vec<PathBuf> = home
            .as_deref()
            .map(file_manager::sensitive_below)
            .unwrap_or_default();
        all.extend(sensitive);
        Self {
            home,
            mimeapps,
            caches,
            sensitive: all,
        }
    }

    /// From the XDG environment (spec defaults when unset).
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Self {
        let home = abs(get("HOME"));
        let under_home = |rel: &str| home.as_ref().map(|h| h.join(rel));
        let config_home = abs(get("XDG_CONFIG_HOME")).or_else(|| under_home(".config"));
        let data_home = abs(get("XDG_DATA_HOME")).or_else(|| under_home(".local/share"));
        let config_dirs = abs_list(get("XDG_CONFIG_DIRS"), &["/etc/xdg"]);
        let data_dirs = abs_list(get("XDG_DATA_DIRS"), &["/usr/local/share", "/usr/share"]);
        let desktops: Vec<String> = get("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .split(':')
            .map(|d| d.trim().to_lowercase())
            .filter(|d| !d.is_empty())
            .collect();
        let apps_dirs: Vec<PathBuf> = data_home
            .iter()
            .chain(&data_dirs)
            .map(|d| d.join("applications"))
            .collect();
        let mut mimeapps = Vec::new();
        for dir in config_home.iter().chain(&config_dirs).chain(&apps_dirs) {
            for d in &desktops {
                mimeapps.push(dir.join(format!("{d}-mimeapps.list")));
            }
            mimeapps.push(dir.join("mimeapps.list"));
        }
        let caches = apps_dirs.iter().map(|d| d.join("mimeinfo.cache")).collect();
        let mut sensitive: Vec<PathBuf> = Vec::new();
        sensitive.extend(config_home.map(|c| c.join("gents")));
        sensitive.extend(data_home.map(|d| d.join("keyrings")));
        sensitive.extend(abs(get("GNUPGHOME")));
        sensitive.extend(abs(get("PASSWORD_STORE_DIR")));
        if let Some(rt) = abs(get("XDG_RUNTIME_DIR")) {
            for d in ["gents", "gents-desktop", "keyring", "gnupg"] {
                sensitive.push(rt.join(d));
            }
        }
        Self::new(home, mimeapps, caches, sensitive)
    }

    /// Adds a sensitive folder (the daemon's runtime dir, with its token).
    #[must_use]
    pub fn with_sensitive(mut self, p: &Path) -> Self {
        self.sensitive.push(p.to_owned());
        self
    }

    fn read_all(paths: &[PathBuf]) -> Vec<String> {
        paths
            .iter()
            .filter_map(|p| std::fs::read_to_string(p).ok())
            .collect()
    }

    /// The default file manager: the first `inode/directory` candidate that
    /// is installed and has a profile.
    pub fn default_manager(&self, apps: &Apps) -> Option<FileManager> {
        let ids = candidates(
            &Self::read_all(&self.mimeapps),
            &Self::read_all(&self.caches),
            DIRECTORY_MIME,
        );
        if ids.is_empty() {
            return None;
        }
        let entries = apps.entries();
        ids.iter().find_map(|id| {
            let id = id.strip_suffix(".desktop").unwrap_or(id);
            let entry = entries.iter().find(|e| e.id == id)?;
            Some(FileManager {
                profile: profile_for_entry(entry)?,
                entry: entry.clone(),
            })
        })
    }

    /// The file-manager profile of a window class: built-in by class, else
    /// through the window's `.desktop` entry. Terminals never are one.
    pub fn window_profile(&self, class: &str, apps: &Apps) -> Option<&'static FileManagerProfile> {
        if class.trim().is_empty() || is_terminal_class(class) {
            return None;
        }
        profile_for_class(class).or_else(|| {
            apps.for_window_class(class)
                .as_ref()
                .and_then(profile_for_entry)
        })
    }

    fn with_canonical(paths: &[PathBuf]) -> Vec<PathBuf> {
        let mut out = paths.to_vec();
        for p in paths {
            if let Ok(c) = std::fs::canonicalize(p)
                && !out.contains(&c)
            {
                out.push(c);
            }
        }
        out
    }

    /// Validates and canonicalises a `browse` folder.
    pub fn prepare_browse(&self, raw: &str) -> Result<Folder, BrowseError> {
        let home = self.home.as_ref().and_then(|h| h.to_str());
        let expanded = file_manager::expand_home(raw, home)?;
        let canon = std::fs::canonicalize(&expanded).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => BrowseError::Missing(expanded.clone()),
            _ => BrowseError::Unusable {
                path: expanded.clone(),
                why: e.to_string(),
            },
        })?;
        let path = canon
            .to_str()
            .ok_or_else(|| BrowseError::Unusable {
                path: canon.to_string_lossy().into_owned(),
                why: "the path is not valid UTF-8".into(),
            })?
            .to_owned();
        if !canon.is_dir() {
            return Err(BrowseError::NotADirectory(path));
        }
        let homes = Self::with_canonical(&self.home.iter().cloned().collect::<Vec<_>>());
        let sensitive = Self::with_canonical(&self.sensitive);
        Ok(Folder {
            class: classify_folder(&canon, &homes, &sensitive),
            path,
        })
    }

    /// Doctor line: the default file manager and its profile.
    pub fn doctor(&self, apps: &Apps) -> DoctorCheck {
        match self.default_manager(apps) {
            Some(m) => {
                let p = m.profile;
                let verified = if p.verified {
                    "verified"
                } else {
                    "not verified on this desktop"
                };
                let a11y = if p.files_exposed_to_a11y {
                    format!("files are expected in the accessibility tree ({})", p.notes)
                } else {
                    p.notes.to_owned()
                };
                check(
                    "file_manager",
                    CheckStatus::Ok,
                    format!(
                        "browse opens folders with {} ({}.desktop, profile {}, {verified}); Delete asks first (file_delete), shift+Delete too (permanent_delete); {a11y}",
                        m.entry.name, m.entry.id, p.id
                    ),
                )
            }
            None => check(
                "file_manager",
                CheckStatus::Warn,
                "no file manager is registered for inode/directory (mimeapps.list, mimeinfo.cache), so browse fails with no_file_manager; install one (e.g. folio, nautilus, thunar) or set it with `xdg-mime default <app>.desktop inode/directory`",
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOLIO: &str = "[Desktop Entry]\nType=Application\nName=Files\nExec=folio %U\nCategories=System;FileTools;FileManager;\nMimeType=inode/directory;\nStartupWMClass=folio\n";
    const DISKTREE: &str = "[Desktop Entry]\nType=Application\nName=disktree\nExec=disktree %f\nCategories=System;Filesystem;\nMimeType=inode/directory;\nStartupWMClass=disktree\n";
    const SPACEFM: &str = "[Desktop Entry]\nType=Application\nName=SpaceFM\nExec=spacefm --no-saved-tabs %F\nCategories=System;FileTools;FileManager;GTK;\n";
    const NAUTILUS: &str = "[Desktop Entry]\nType=Application\nName=Files\nExec=nautilus --new-window %U\nCategories=GNOME;GTK;Utility;Core;FileManager;\n";

    struct Fx {
        _t: tempfile::TempDir,
        root: PathBuf,
        apps: Apps,
    }

    impl Fx {
        fn new(entries: &[(&str, &str)]) -> Self {
            let t = tempfile::tempdir().unwrap();
            let root = t.path().to_owned();
            let a = root.join("usr/applications");
            std::fs::create_dir_all(&a).unwrap();
            for (id, text) in entries {
                std::fs::write(a.join(format!("{id}.desktop")), text).unwrap();
            }
            Self {
                apps: Apps::new(vec![a], None),
                root,
                _t: t,
            }
        }

        fn write(&self, rel: &str, text: &str) -> PathBuf {
            let p = self.root.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, text).unwrap();
            p
        }

        fn files(&self, lists: &[&str], caches: &[&str]) -> Files {
            Files::new(
                Some(self.root.join("home")),
                lists.iter().map(|l| self.root.join(l)).collect(),
                caches.iter().map(|c| self.root.join(c)).collect(),
                vec![],
            )
        }
    }

    #[test]
    fn mimeapps_groups_and_cache() {
        let text = "# c\n[Default Applications]\ninode/directory=disktree.desktop;folio.desktop;\ninode/directory=ignored.desktop\nimage/png=x.desktop\n\n[Added Associations]\ninode/directory = a.desktop ; b.desktop\n[Removed Associations]\ninode/directory=c.desktop;\n[Other]\ninode/directory=z.desktop\n";
        let m = parse_mimeapps(text, DIRECTORY_MIME);
        assert_eq!(m.default, ["disktree.desktop", "folio.desktop"]);
        assert_eq!(m.added, ["a.desktop", "b.desktop"]);
        assert_eq!(m.removed, ["c.desktop"]);
        assert_eq!(
            parse_mimeapps("", DIRECTORY_MIME),
            MimeAssociations::default()
        );
        let cache = "[MIME Cache]\napplication/json=x.desktop;\ninode/directory=disktree.desktop;folio.desktop;\n";
        assert_eq!(
            parse_mime_cache(cache, DIRECTORY_MIME),
            ["disktree.desktop", "folio.desktop"]
        );
        assert!(parse_mime_cache("[Other]\ninode/directory=x;", DIRECTORY_MIME).is_empty());
    }

    #[test]
    fn candidate_order_follows_the_spec() {
        let user = "[Added Associations]\ninode/directory=u-added.desktop;\n[Removed Associations]\ninode/directory=cached.desktop;\n".to_owned();
        let system = "[Default Applications]\ninode/directory=sys-default.desktop\n[Added Associations]\ninode/directory=sys-added.desktop;u-added.desktop\n".to_owned();
        let user_default = "[Default Applications]\ninode/directory=u-default.desktop\n".to_owned();
        let cache = "[MIME Cache]\ninode/directory=cached.desktop;other.desktop;\n".to_owned();
        assert_eq!(
            candidates(&[user_default, user, system], &[cache], DIRECTORY_MIME),
            [
                "u-default.desktop",
                "sys-default.desktop",
                "u-added.desktop",
                "sys-added.desktop",
                "other.desktop"
            ]
        );
    }

    /// This machine's shape: the cache lists disktree before folio; folio is
    /// still chosen because disktree is not a file manager.
    #[test]
    fn folio_is_chosen_over_disktree() {
        let fx = Fx::new(&[("folio", FOLIO), ("disktree", DISKTREE)]);
        fx.write(
            "usr/applications/mimeinfo.cache",
            "[MIME Cache]\ninode/directory=disktree.desktop;folio.desktop;\n",
        );
        fx.write(
            "config/mimeapps.list",
            "[Default Applications]\ninode/directory=disktree.desktop;folio.desktop;\n",
        );
        for lists in [&["config/mimeapps.list"][..], &[]] {
            let files = fx.files(lists, &["usr/applications/mimeinfo.cache"]);
            let m = files.default_manager(&fx.apps).unwrap();
            assert_eq!(m.profile.id, "folio");
            assert_eq!(m.entry.id, "folio");
            assert_eq!(m.describe(), "folio (folio.desktop)");
            assert_eq!(
                m.argv("/home/u/Videos").unwrap(),
                ["folio", "/home/u/Videos"]
            );
            assert!(m.window_classes().contains(&"folio".to_owned()));
        }
        let d = fx
            .files(&[], &["usr/applications/mimeinfo.cache"])
            .doctor(&fx.apps);
        assert_eq!(d.name, "file_manager");
        assert_eq!(d.status, CheckStatus::Ok);
        assert!(
            d.detail.contains("folio.desktop")
                && d.detail.contains("profile folio")
                && d.detail.contains("verified")
                && d.detail.contains("not exposed to accessibility"),
            "{}",
            d.detail
        );
    }

    #[test]
    fn generic_profile_and_missing_file_manager() {
        let fx = Fx::new(&[
            ("spacefm", SPACEFM),
            ("disktree", DISKTREE),
            ("org.gnome.Nautilus", NAUTILUS),
        ]);
        fx.write(
            "config/mimeapps.list",
            "[Default Applications]\ninode/directory=gone.desktop;disktree.desktop;spacefm.desktop;org.gnome.Nautilus.desktop\n",
        );
        let m = fx
            .files(&["config/mimeapps.list"], &[])
            .default_manager(&fx.apps)
            .unwrap();
        assert_eq!(m.profile.id, "generic");
        assert_eq!(
            m.argv("/tmp/a b").unwrap(),
            ["spacefm", "--no-saved-tabs", "/tmp/a b"]
        );
        // Known desktop id → its built-in profile and template.
        fx.write(
            "config/n.list",
            "[Default Applications]\ninode/directory=org.gnome.Nautilus.desktop\n",
        );
        let n = fx
            .files(&["config/n.list"], &[])
            .default_manager(&fx.apps)
            .unwrap();
        assert_eq!(n.profile.id, "nautilus");
        assert_eq!(n.argv("/x").unwrap(), ["nautilus", "--new-window", "/x"]);
        // Nothing usable.
        fx.write(
            "config/bad.list",
            "[Default Applications]\ninode/directory=disktree.desktop\n",
        );
        let none = fx.files(&["config/bad.list", "config/missing.list"], &[]);
        assert!(none.default_manager(&fx.apps).is_none());
        let d = none.doctor(&fx.apps);
        assert_eq!(d.status, CheckStatus::Warn);
        assert!(d.detail.contains("no_file_manager"), "{}", d.detail);
    }

    #[test]
    fn window_profiles_by_class_and_category() {
        let fx = Fx::new(&[
            ("spacefm", SPACEFM),
            ("disktree", DISKTREE),
            ("folio", FOLIO),
        ]);
        let files = Files::default();
        let p = |class: &str| files.window_profile(class, &fx.apps).map(|p| p.id);
        assert_eq!(p("folio"), Some("folio"));
        assert_eq!(
            p("org.gnome.Nautilus"),
            Some("nautilus"),
            "known class, not installed"
        );
        assert_eq!(p("spacefm"), Some("generic"), "Categories=FileManager");
        assert_eq!(p("disktree"), None);
        assert_eq!(p("Alacritty"), None);
        assert_eq!(p("firefox"), None);
        assert_eq!(p(""), None);
    }

    #[test]
    fn from_env_follows_xdg_order() {
        let env = |k: &str| {
            match k {
                "HOME" => Some("/home/u"),
                "XDG_CURRENT_DESKTOP" => Some("Hyprland:wlroots"),
                "XDG_CONFIG_DIRS" => Some("/etc/xdg:relative"),
                "XDG_RUNTIME_DIR" => Some("/run/user/1000"),
                _ => None,
            }
            .map(str::to_owned)
        };
        let f = Files::from_env(env).with_sensitive(Path::new("/tmp/rt"));
        let s = |p: &PathBuf| p.to_string_lossy().into_owned();
        assert_eq!(
            f.mimeapps.iter().map(s).collect::<Vec<_>>(),
            [
                "/home/u/.config/hyprland-mimeapps.list",
                "/home/u/.config/wlroots-mimeapps.list",
                "/home/u/.config/mimeapps.list",
                "/etc/xdg/hyprland-mimeapps.list",
                "/etc/xdg/wlroots-mimeapps.list",
                "/etc/xdg/mimeapps.list",
                "/home/u/.local/share/applications/hyprland-mimeapps.list",
                "/home/u/.local/share/applications/wlroots-mimeapps.list",
                "/home/u/.local/share/applications/mimeapps.list",
                "/usr/local/share/applications/hyprland-mimeapps.list",
                "/usr/local/share/applications/wlroots-mimeapps.list",
                "/usr/local/share/applications/mimeapps.list",
                "/usr/share/applications/hyprland-mimeapps.list",
                "/usr/share/applications/wlroots-mimeapps.list",
                "/usr/share/applications/mimeapps.list",
            ]
        );
        assert_eq!(
            f.caches.iter().map(s).collect::<Vec<_>>(),
            [
                "/home/u/.local/share/applications/mimeinfo.cache",
                "/usr/local/share/applications/mimeinfo.cache",
                "/usr/share/applications/mimeinfo.cache",
            ]
        );
        let sens: Vec<String> = f.sensitive.iter().map(s).collect();
        for want in [
            "/home/u/.ssh",
            "/home/u/.gnupg",
            "/home/u/.password-store",
            "/home/u/.local/share/keyrings",
            "/home/u/.config/gents",
            "/home/u/.gents",
            "/run/user/1000/gents",
            "/run/user/1000/gents-desktop",
            "/tmp/rt",
        ] {
            assert!(sens.iter().any(|x| x == want), "{want} in {sens:?}");
        }
    }

    #[test]
    fn browse_folders_are_validated_and_canonical() {
        let fx = Fx::new(&[]);
        let home = fx.root.join("home");
        let outside = fx.root.join("outside");
        for d in [
            home.join("Videos/gents"),
            home.join(".ssh/keys"),
            home.join(".config/gents"),
            outside.clone(),
            fx.root.join("rt"),
        ] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(home.join("file.txt"), "x").unwrap();
        std::os::unix::fs::symlink(&outside, home.join("escape")).unwrap();
        std::os::unix::fs::symlink(home.join(".ssh"), home.join("innocent")).unwrap();
        let files = fx.files(&[], &[]).with_sensitive(&fx.root.join("rt"));
        let ok = |raw: &str| files.prepare_browse(raw).unwrap();
        let v = ok(&format!("{}/Videos/gents/", home.display()));
        assert_eq!(v.path, home.join("Videos/gents").to_str().unwrap());
        assert!(v.class.inside_home && !v.class.sensitive);
        // `~` expands to the home folder.
        assert_eq!(ok("~/Videos/gents").path, v.path);
        assert_eq!(ok("~").path, home.to_str().unwrap());
        // `..` is resolved before classifying.
        assert_eq!(ok("~/.ssh/../Videos/gents").path, v.path);
        // A symlink out of $HOME is judged by where it points.
        let e = ok("~/escape");
        assert_eq!(e.path, outside.to_str().unwrap());
        assert!(!e.class.inside_home && !e.class.sensitive);
        // Sensitive folders, also behind a symlink.
        for raw in ["~/.ssh", "~/.ssh/keys", "~/innocent", "~/.config/gents"] {
            assert!(ok(raw).class.sensitive, "{raw}");
        }
        assert!(ok(fx.root.join("rt").to_str().unwrap()).class.sensitive);
        // Refusals.
        assert!(matches!(
            files.prepare_browse("~/nope"),
            Err(BrowseError::Missing(_))
        ));
        assert!(matches!(
            files.prepare_browse("~/file.txt"),
            Err(BrowseError::NotADirectory(_))
        ));
        assert!(matches!(
            files.prepare_browse("~root"),
            Err(BrowseError::Invalid(FolderError::OtherUser))
        ));
        assert!(matches!(
            files.prepare_browse("Videos"),
            Err(BrowseError::Invalid(FolderError::NotAbsolute))
        ));
        assert!(matches!(
            Files::default().prepare_browse("~/x"),
            Err(BrowseError::Invalid(FolderError::NoHome))
        ));
    }
}
