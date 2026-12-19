//! File-manager profiles and the folder rules of `browse`.
//!
//! A [`FileManagerProfile`] is data, not a code path: the window classes and
//! `.desktop` ids that identify the app, the argv that opens a folder (the
//! path is always **one** argv element, never spliced into a string), the key
//! chords that move the selection to the trash or delete it permanently, and
//! the sidebar places that only *navigate* to the trash. The daemon matches a
//! window to a profile by class ([`profile_for_class`]), else through its
//! `.desktop` entry: a known id ([`profile_for_desktop_id`]), else any entry
//! whose `Categories` contain `FileManager` gets [`GENERIC`] (the standard
//! chords). Only [`FOLIO`] (Omarchy's Files) has been checked on a live
//! desktop; the others follow the apps' documented defaults.
//!
//! `browse "<folder>"` rules ([`expand_home`], [`classify_folder`]): a
//! leading `~` is expanded, the result must be absolute; the daemon then
//! canonicalises it (symlinks resolved) and the policy asks before opening a
//! folder outside `$HOME` and refuses the [`SENSITIVE_HOME_DIRS`] (plus the
//! runtime dirs the daemon adds).

use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::grammar::Chord;

/// The argv placeholder replaced by the folder path (whole elements only).
pub const PATH_PLACEHOLDER: &str = "{path}";

/// One file manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileManagerProfile {
    /// Stable id, e.g. `folio`.
    pub id: &'static str,
    /// Display name.
    pub name: &'static str,
    /// Window classes (lowercase), matched against the whole class or its
    /// last `.`-segment, like the terminal classes.
    pub classes: &'static [&'static str],
    /// `.desktop` file ids (without `.desktop`; compared case-insensitively).
    pub desktop_ids: &'static [&'static str],
    /// argv that opens a folder; [`PATH_PLACEHOLDER`] elements become the
    /// path. Empty for [`GENERIC`]: the daemon uses the entry's `Exec`.
    pub open_folder: &'static [&'static str],
    /// Chords that move the selection to the trash (canonical spelling).
    pub delete_chords: &'static [&'static str],
    /// Chords that delete the selection permanently (canonical spelling).
    pub permanent_delete_chords: &'static [&'static str],
    /// Sidebar places (exact names) that only navigate to the trash and
    /// never need confirmation.
    pub trash_place_names: &'static [&'static str],
    /// Whether the file entries of the view are in the accessibility tree
    /// (`false`: select files with observe images and pilot).
    pub files_exposed_to_a11y: bool,
    /// Checked on a live desktop.
    pub verified: bool,
    /// One-line note for doctor and the docs.
    pub notes: &'static str,
}

const STD_DELETE: &[&str] = &["Delete", "KP_Delete"];
const STD_PERMANENT_DELETE: &[&str] = &["shift+Delete", "shift+KP_Delete"];
const STD_TRASH: &[&str] = &["Trash"];

/// Omarchy's Files (`folio`, Qt6/QML). **Verified** (folio 0.8.7): class
/// `folio`, `folio.desktop` (`Exec=folio %U`, `Categories=…;FileManager;`),
/// the sidebar place `Trash` and the button `Empty Trash` are accessible, the
/// file entries of the view are not; Delete moves to the trash (folio's
/// README); `folio <path>` opens a new window in its own process. The
/// permanent-delete key (folio has "Delete permanently (asks first)") is
/// assumed to be the standard `shift+Delete`, not seen live. Launched by
/// Omarchy's `omarchy-launch-files`.
pub const FOLIO: FileManagerProfile = FileManagerProfile {
    id: "folio",
    name: "Files (folio)",
    classes: &["folio"],
    desktop_ids: &["folio"],
    open_folder: &["folio", PATH_PLACEHOLDER],
    delete_chords: STD_DELETE,
    permanent_delete_chords: STD_PERMANENT_DELETE,
    trash_place_names: STD_TRASH,
    files_exposed_to_a11y: false,
    verified: true,
    notes: "the file list is not exposed to accessibility: pick files with observe images and pilot (click, or the keyboard: folio is keyboard-first)",
};

/// GNOME Files. `verified: false` (documented defaults only).
pub const NAUTILUS: FileManagerProfile = FileManagerProfile {
    id: "nautilus",
    name: "GNOME Files (nautilus)",
    classes: &["org.gnome.nautilus", "nautilus"],
    desktop_ids: &["org.gnome.Nautilus", "nautilus"],
    open_folder: &["nautilus", "--new-window", PATH_PLACEHOLDER],
    delete_chords: STD_DELETE,
    permanent_delete_chords: STD_PERMANENT_DELETE,
    trash_place_names: STD_TRASH,
    files_exposed_to_a11y: true,
    verified: false,
    notes: "not verified on this desktop",
};

/// Xfce Thunar. `verified: false` (documented defaults only).
pub const THUNAR: FileManagerProfile = FileManagerProfile {
    id: "thunar",
    name: "Thunar",
    classes: &["thunar"],
    desktop_ids: &["thunar", "Thunar"],
    open_folder: &["thunar", PATH_PLACEHOLDER],
    delete_chords: STD_DELETE,
    permanent_delete_chords: STD_PERMANENT_DELETE,
    trash_place_names: STD_TRASH,
    files_exposed_to_a11y: true,
    verified: false,
    notes: "not verified on this desktop",
};

/// KDE Dolphin. `verified: false` (documented defaults only).
pub const DOLPHIN: FileManagerProfile = FileManagerProfile {
    id: "dolphin",
    name: "Dolphin",
    classes: &["org.kde.dolphin", "dolphin"],
    desktop_ids: &["org.kde.dolphin"],
    open_folder: &["dolphin", "--new-window", PATH_PLACEHOLDER],
    delete_chords: STD_DELETE,
    permanent_delete_chords: STD_PERMANENT_DELETE,
    trash_place_names: STD_TRASH,
    files_exposed_to_a11y: true,
    verified: false,
    notes: "not verified on this desktop",
};

/// Cinnamon Nemo. `verified: false` (documented defaults only).
pub const NEMO: FileManagerProfile = FileManagerProfile {
    id: "nemo",
    name: "Nemo",
    classes: &["nemo"],
    desktop_ids: &["nemo"],
    open_folder: &["nemo", PATH_PLACEHOLDER],
    delete_chords: STD_DELETE,
    permanent_delete_chords: STD_PERMANENT_DELETE,
    trash_place_names: STD_TRASH,
    files_exposed_to_a11y: true,
    verified: false,
    notes: "not verified on this desktop",
};

/// PCManFM (GTK). `verified: false` (documented defaults only).
pub const PCMANFM: FileManagerProfile = FileManagerProfile {
    id: "pcmanfm",
    name: "PCManFM",
    classes: &["pcmanfm"],
    desktop_ids: &["pcmanfm"],
    open_folder: &["pcmanfm", PATH_PLACEHOLDER],
    delete_chords: STD_DELETE,
    permanent_delete_chords: STD_PERMANENT_DELETE,
    trash_place_names: &["Trash", "Trash Can"],
    files_exposed_to_a11y: true,
    verified: false,
    notes: "not verified on this desktop",
};

/// PCManFM-Qt. `verified: false` (documented defaults only).
pub const PCMANFM_QT: FileManagerProfile = FileManagerProfile {
    id: "pcmanfm-qt",
    name: "PCManFM-Qt",
    classes: &["pcmanfm-qt"],
    desktop_ids: &["pcmanfm-qt"],
    open_folder: &["pcmanfm-qt", PATH_PLACEHOLDER],
    delete_chords: STD_DELETE,
    permanent_delete_chords: STD_PERMANENT_DELETE,
    trash_place_names: &["Trash", "Trash Can"],
    files_exposed_to_a11y: true,
    verified: false,
    notes: "not verified on this desktop",
};

/// Any other app whose `.desktop` entry has `Categories=…FileManager…`:
/// the standard chords, opened with the entry's own `Exec` plus the path.
/// `verified: false`.
pub const GENERIC: FileManagerProfile = FileManagerProfile {
    id: "generic",
    name: "file manager (generic profile)",
    classes: &[],
    desktop_ids: &[],
    open_folder: &[],
    delete_chords: STD_DELETE,
    permanent_delete_chords: STD_PERMANENT_DELETE,
    trash_place_names: STD_TRASH,
    files_exposed_to_a11y: true,
    verified: false,
    notes: "generic profile from Categories=FileManager: standard Delete / shift+Delete keys; not verified",
};

/// The built-in profiles, in lookup order.
pub const BUILTIN: &[FileManagerProfile] =
    &[FOLIO, NAUTILUS, THUNAR, DOLPHIN, NEMO, PCMANFM, PCMANFM_QT];

fn chord_listed(chord: &Chord, list: &[&str]) -> bool {
    list.iter()
        .any(|s| s.parse::<Chord>().is_ok_and(|c| c == *chord))
}

/// Lowercase class and its last `.`-segment.
fn class_keys(class: &str) -> (String, String) {
    let c = class.trim().to_lowercase();
    let last = c.rsplit('.').next().unwrap_or(&c).to_owned();
    (c, last)
}

impl FileManagerProfile {
    /// Whether a window class belongs to this file manager.
    pub fn matches_class(&self, class: &str) -> bool {
        let (c, last) = class_keys(class);
        !c.is_empty()
            && self
                .classes
                .iter()
                .any(|k| *k == c || (!k.contains('.') && *k == last))
    }

    /// Whether a `.desktop` id (with or without `.desktop`) is this file manager's.
    pub fn matches_desktop_id(&self, id: &str) -> bool {
        let id = id.trim();
        let id = id.strip_suffix(".desktop").unwrap_or(id);
        self.desktop_ids.iter().any(|d| d.eq_ignore_ascii_case(id))
    }

    /// The argv that opens `path`; `None` for [`GENERIC`] (no template).
    pub fn open_argv(&self, path: &str) -> Option<Vec<String>> {
        (!self.open_folder.is_empty()).then(|| fill_template(self.open_folder, path))
    }

    /// `Delete`-style chord: moves the selection to the trash.
    pub fn is_delete_chord(&self, chord: &Chord) -> bool {
        chord_listed(chord, self.delete_chords)
    }

    /// `shift+Delete`-style chord: deletes the selection permanently.
    pub fn is_permanent_delete_chord(&self, chord: &Chord) -> bool {
        chord_listed(chord, self.permanent_delete_chords)
    }

    /// An element with exactly this name only navigates to the trash.
    pub fn is_trash_place(&self, name: &str) -> bool {
        let n = name.trim();
        self.trash_place_names
            .iter()
            .any(|p| p.eq_ignore_ascii_case(n))
    }
}

/// Fills an argv template: every element equal to [`PATH_PLACEHOLDER`]
/// becomes `path` (one element, verbatim); nothing is spliced into other
/// elements. When the template has no placeholder the path is appended.
pub fn fill_template<S: AsRef<str>>(template: &[S], path: &str) -> Vec<String> {
    let mut placed = false;
    let mut out: Vec<String> = template
        .iter()
        .map(|a| {
            if a.as_ref() == PATH_PLACEHOLDER {
                placed = true;
                path.to_owned()
            } else {
                a.as_ref().to_owned()
            }
        })
        .collect();
    if !placed {
        out.push(path.to_owned());
    }
    out
}

/// The built-in profile of a window class.
pub fn profile_for_class(class: &str) -> Option<&'static FileManagerProfile> {
    BUILTIN.iter().find(|p| p.matches_class(class))
}

/// The built-in profile of a `.desktop` id.
pub fn profile_for_desktop_id(id: &str) -> Option<&'static FileManagerProfile> {
    BUILTIN.iter().find(|p| p.matches_desktop_id(id))
}

/// Whether a `Categories` value (`;`-separated) names a file manager.
pub fn is_file_manager_category<S: AsRef<str>>(categories: &[S]) -> bool {
    categories
        .iter()
        .any(|c| c.as_ref().trim().eq_ignore_ascii_case("FileManager"))
}

// ---------------------------------------------------------------- folders

/// Folders below `$HOME` that `browse` refuses (and everything inside them).
/// The daemon adds its runtime dir and the session's secret runtime dirs.
pub const SENSITIVE_HOME_DIRS: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".password-store",
    ".local/share/keyrings",
    ".config/gents",
    ".gents",
];

/// Longest `browse` path, in characters.
pub const MAX_PATH_CHARS: usize = 1024;

/// Why a `browse` path is not usable before it touches the filesystem.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FolderError {
    /// `~` was used but `$HOME` is unknown.
    #[error("$HOME is not set, so ~ cannot be expanded")]
    NoHome,
    /// `~user` is not supported.
    #[error("only ~ and ~/… are expanded, not ~user")]
    OtherUser,
    /// Not an absolute path after expansion.
    #[error("the folder must be an absolute path or start with ~/")]
    NotAbsolute,
    /// NUL cannot be in a path.
    #[error("the folder path contains a NUL byte")]
    Nul,
}

/// Expands a leading `~` (alone or `~/…`) with `home` and requires an
/// absolute path. Nothing else is interpreted (`$HOME`, `..` stay literal;
/// the daemon canonicalises afterwards).
pub fn expand_home(raw: &str, home: Option<&str>) -> Result<String, FolderError> {
    if raw.contains('\0') {
        return Err(FolderError::Nul);
    }
    let expanded = if raw == "~" || raw.starts_with("~/") {
        let home = home
            .filter(|h| h.starts_with('/'))
            .ok_or(FolderError::NoHome)?;
        format!("{}{}", home.trim_end_matches('/'), &raw[1..])
    } else if raw.starts_with('~') {
        return Err(FolderError::OtherUser);
    } else {
        raw.to_owned()
    };
    if expanded.starts_with('/') {
        Ok(expanded)
    } else {
        Err(FolderError::NotAbsolute)
    }
}

/// Where a canonical folder lies, for the policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FolderClass {
    /// `$HOME` or below it.
    pub inside_home: bool,
    /// A sensitive folder or below one.
    pub sensitive: bool,
}

/// Classifies a canonical path (component-wise prefix match): inside one of
/// `homes` (the literal and canonical `$HOME`), inside one of `sensitive`.
pub fn classify_folder(path: &Path, homes: &[PathBuf], sensitive: &[PathBuf]) -> FolderClass {
    FolderClass {
        inside_home: homes.iter().any(|h| path.starts_with(h)),
        sensitive: sensitive.iter().any(|s| path.starts_with(s)),
    }
}

/// The sensitive folders below `home` ([`SENSITIVE_HOME_DIRS`]).
pub fn sensitive_below(home: &Path) -> Vec<PathBuf> {
    SENSITIVE_HOME_DIRS.iter().map(|d| home.join(d)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chord(s: &str) -> Chord {
        s.parse().unwrap()
    }

    #[test]
    fn profiles_are_well_formed() {
        for p in BUILTIN.iter().chain([&GENERIC]) {
            for c in p
                .delete_chords
                .iter()
                .chain(p.permanent_delete_chords.iter())
            {
                let parsed: Chord = c.parse().unwrap_or_else(|e| panic!("{}: {c}: {e}", p.id));
                assert_eq!(parsed.to_string(), *c, "canonical chord spelling");
            }
            assert!(p.classes.iter().all(|c| *c == c.to_lowercase()), "{}", p.id);
            if p.id != GENERIC.id {
                assert_eq!(
                    p.open_folder
                        .iter()
                        .filter(|a| **a == PATH_PLACEHOLDER)
                        .count(),
                    1,
                    "{}",
                    p.id
                );
                assert!(!p.classes.is_empty() && !p.desktop_ids.is_empty());
            }
        }
        // Only folio is verified so far.
        let verified: Vec<&str> = BUILTIN
            .iter()
            .filter(|p| p.verified)
            .map(|p| p.id)
            .collect();
        assert_eq!(verified, ["folio"]);
        let hidden: Vec<&str> = BUILTIN
            .iter()
            .filter(|p| !p.files_exposed_to_a11y)
            .map(|p| p.id)
            .collect();
        assert_eq!(hidden, ["folio"]);
    }

    #[test]
    fn class_matching() {
        for (class, id) in [
            ("folio", "folio"),
            ("Folio", "folio"),
            ("org.gnome.Nautilus", "nautilus"),
            ("thunar", "thunar"),
            ("Thunar", "thunar"),
            ("org.kde.dolphin", "dolphin"),
            ("dolphin", "dolphin"),
            ("nemo", "nemo"),
            ("Nemo", "nemo"),
            ("pcmanfm", "pcmanfm"),
            ("pcmanfm-qt", "pcmanfm-qt"),
        ] {
            assert_eq!(profile_for_class(class).map(|p| p.id), Some(id), "{class}");
        }
        for class in [
            "folio-chooser",
            "disktree",
            "Alacritty",
            "",
            "org.example.folios",
        ] {
            assert_eq!(profile_for_class(class), None, "{class}");
        }
        assert_eq!(
            profile_for_desktop_id("folio.desktop").map(|p| p.id),
            Some("folio")
        );
        assert_eq!(
            profile_for_desktop_id("org.gnome.Nautilus").map(|p| p.id),
            Some("nautilus")
        );
        assert_eq!(
            profile_for_desktop_id("Thunar.desktop").map(|p| p.id),
            Some("thunar")
        );
        assert_eq!(profile_for_desktop_id("disktree.desktop"), None);
        assert!(is_file_manager_category(&[
            "System",
            "FileTools",
            "FileManager"
        ]));
        assert!(!is_file_manager_category(&["System", "Filesystem"]));
    }

    #[test]
    fn chords_and_places() {
        assert!(FOLIO.is_delete_chord(&chord("Delete")));
        assert!(FOLIO.is_delete_chord(&chord("kp_delete")));
        assert!(!FOLIO.is_delete_chord(&chord("shift+Delete")));
        assert!(FOLIO.is_permanent_delete_chord(&chord("shift+del")));
        assert!(FOLIO.is_permanent_delete_chord(&chord("shift+KP_Delete")));
        assert!(!FOLIO.is_permanent_delete_chord(&chord("ctrl+Delete")));
        assert!(GENERIC.is_delete_chord(&chord("Delete")));
        assert!(FOLIO.is_trash_place("Trash") && FOLIO.is_trash_place(" trash "));
        assert!(!FOLIO.is_trash_place("Empty Trash") && !FOLIO.is_trash_place("Open Trash"));
    }

    #[test]
    fn templates_put_the_path_in_one_element() {
        let nasty = "/home/u/a \"b\" $(rm -rf ~)\n`id`; c";
        assert_eq!(FOLIO.open_argv(nasty).unwrap(), ["folio", nasty]);
        assert_eq!(
            NAUTILUS.open_argv("/x").unwrap(),
            ["nautilus", "--new-window", "/x"]
        );
        assert_eq!(GENERIC.open_argv("/x"), None);
        assert_eq!(fill_template(&["app", "--x"], "/p"), ["app", "--x", "/p"]);
        // Only whole elements are replaced.
        assert_eq!(
            fill_template(&["app", "--dir={path}", "{path}"], "/p"),
            ["app", "--dir={path}", "/p"]
        );
    }

    #[test]
    fn home_expansion() {
        let h = Some("/home/u");
        assert_eq!(expand_home("~", h).unwrap(), "/home/u");
        assert_eq!(
            expand_home("~/Videos/gents", h).unwrap(),
            "/home/u/Videos/gents"
        );
        assert_eq!(expand_home("~/", Some("/home/u/")).unwrap(), "/home/u/");
        assert_eq!(expand_home("/tmp", None).unwrap(), "/tmp");
        assert_eq!(expand_home("~", None), Err(FolderError::NoHome));
        assert_eq!(expand_home("~", Some("relative")), Err(FolderError::NoHome));
        assert_eq!(expand_home("~root/x", h), Err(FolderError::OtherUser));
        assert_eq!(expand_home("Videos", h), Err(FolderError::NotAbsolute));
        assert_eq!(expand_home("$HOME/x", h), Err(FolderError::NotAbsolute));
        assert_eq!(expand_home("/a\0b", h), Err(FolderError::Nul));
    }

    #[test]
    fn folder_classes() {
        let home = PathBuf::from("/home/u");
        let homes = [home.clone()];
        let mut sens = sensitive_below(&home);
        sens.push("/run/user/1000/gents-desktop".into());
        let c = |p: &str| classify_folder(Path::new(p), &homes, &sens);
        assert_eq!(
            c("/home/u/Videos/gents"),
            FolderClass {
                inside_home: true,
                sensitive: false
            }
        );
        assert_eq!(
            c("/home/u"),
            FolderClass {
                inside_home: true,
                sensitive: false
            }
        );
        assert!(!c("/tmp").inside_home && !c("/tmp").sensitive);
        assert!(!c("/home/user2").inside_home, "component-wise prefix");
        for p in [
            "/home/u/.ssh",
            "/home/u/.ssh/keys",
            "/home/u/.gnupg",
            "/home/u/.password-store/x",
            "/home/u/.local/share/keyrings",
            "/home/u/.config/gents",
            "/home/u/.gents/db",
            "/run/user/1000/gents-desktop",
        ] {
            assert!(c(p).sensitive, "{p}");
        }
        assert!(!c("/home/u/.sshx").sensitive);
        assert!(!c("/home/u/.local/share").sensitive, "parents stay allowed");
    }
}
