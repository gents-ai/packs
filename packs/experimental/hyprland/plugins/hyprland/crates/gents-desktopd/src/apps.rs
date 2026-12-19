//! `.desktop` entries for `launch "x"` (design §0.4, §0.8, §5).
//!
//! A small reader of the [Desktop Entry spec] over the XDG data dirs: no
//! shell is ever involved. `Exec` is split into an argv with the spec's
//! quoting rules and field codes (`%f`, `%U`, …) are dropped, since the agent
//! never passes files or URLs. The compositor backend then quotes every
//! argument so its `sh -c` sees exactly this argv.
//!
//! [Desktop Entry spec]: https://specifications.freedesktop.org/desktop-entry-spec/latest/

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use thiserror::Error;

/// One installed application entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopEntry {
    /// Desktop file id without `.desktop`, e.g. `com.github.PintaProject.Pinta`.
    pub id: String,
    /// File it was read from.
    pub path: PathBuf,
    /// `Name` (unlocalized).
    pub name: String,
    /// `Exec`, unescaped from the general string escapes.
    pub exec: String,
    /// `StartupWMClass`.
    pub startup_wm_class: Option<String>,
    /// `Terminal=true`.
    pub terminal: bool,
    /// `Categories` (e.g. `System`, `FileManager`).
    pub categories: Vec<String>,
}

impl DesktopEntry {
    /// The argv to run (field codes dropped).
    pub fn argv(&self) -> Result<Vec<String>, ExecError> {
        exec_argv(&self.exec)
    }

    /// Lowercase window classes the app's windows are expected to have:
    /// `StartupWMClass`, the id, the id's last dotted segment and the
    /// program name from `Exec`.
    pub fn window_classes(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut add = |s: &str| {
            let s = s.trim().to_lowercase();
            if !s.is_empty() && !out.contains(&s) {
                out.push(s);
            }
        };
        if let Some(c) = &self.startup_wm_class {
            add(c);
        }
        add(&self.id);
        if let Some(last) = self.id.rsplit('.').next() {
            add(last);
        }
        if let Some(p) = self.argv().ok().as_ref().and_then(|a| program_name(a)) {
            add(&p);
        }
        out
    }

    /// `Categories` contains `FileManager`.
    pub fn is_file_manager(&self) -> bool {
        desktop_core::apps::file_manager::is_file_manager_category(&self.categories)
    }
}

/// Basename of the program an argv runs, skipping an `env [VAR=x…]` wrapper.
pub fn program_name(argv: &[String]) -> Option<String> {
    let mut it = argv.iter().map(String::as_str);
    let mut prog = it.next()?;
    if base(prog) == "env" {
        prog = it.find(|a| !a.contains('=') && !a.starts_with('-'))?;
    }
    Some(base(prog).to_owned())
}

fn base(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

/// Why an `Exec` value cannot be turned into an argv.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ExecError {
    /// A quoted argument is not closed.
    #[error("unterminated quote in Exec")]
    UnterminatedQuote,
    /// Nothing to run.
    #[error("empty Exec")]
    Empty,
}

/// Applies the general string escapes (`\s`, `\n`, `\t`, `\r`, `\\`);
/// unknown escapes are kept verbatim.
pub fn unescape_value(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(o) => {
                out.push('\\');
                out.push(o);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// Splits an (already unescaped) `Exec` value into an argv.
///
/// Whitespace separates arguments; `"…"` quotes, inside which `\"`, `` \` ``,
/// `\$` and `\\` are escapes. Field codes are removed: an argument that is
/// only a field code disappears, one inside an argument is cut out, `%%`
/// becomes `%`. Nothing is expanded or interpreted otherwise.
pub fn exec_argv(exec: &str) -> Result<Vec<String>, ExecError> {
    // (text, whether any part was quoted)
    let mut words: Vec<(String, bool)> = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut in_word = false;
    let mut chars = exec.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                in_word = true;
                quoted = true;
                loop {
                    match chars.next() {
                        None => return Err(ExecError::UnterminatedQuote),
                        Some('"') => break,
                        Some('\\') => match chars.peek() {
                            Some('"' | '`' | '$' | '\\') => cur.push(chars.next().unwrap_or('\\')),
                            _ => cur.push('\\'),
                        },
                        Some(o) => cur.push(o),
                    }
                }
            }
            c if c.is_whitespace() => {
                if in_word {
                    words.push((std::mem::take(&mut cur), quoted));
                    quoted = false;
                    in_word = false;
                }
            }
            c => {
                in_word = true;
                cur.push(c);
            }
        }
    }
    if in_word {
        words.push((cur, quoted));
    }
    let argv: Vec<String> = words
        .into_iter()
        .filter_map(|(w, quoted)| {
            let (text, had_code) = strip_field_codes(&w);
            (!(text.is_empty() && had_code && !quoted)).then_some(text)
        })
        .collect();
    if argv.first().is_none_or(String::is_empty) {
        return Err(ExecError::Empty);
    }
    Ok(argv)
}

/// Removes field codes; returns the text and whether a code was removed.
fn strip_field_codes(w: &str) -> (String, bool) {
    let mut out = String::with_capacity(w.len());
    let mut had = false;
    let mut chars = w.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('%') => out.push('%'),
            // %f %F %u %U %i %c %k and the deprecated %d %D %n %N %v %m, plus
            // anything unknown: dropped.
            Some(_) | None => had = true,
        }
    }
    (out, had)
}

/// The `[Desktop Entry]` group of a file, as raw (unlocalized) key values.
pub fn parse_group(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut in_group = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_group = line == "[Desktop Entry]";
            continue;
        }
        if !in_group {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let k = k.trim();
            // Localized keys (`Name[de]`) are ignored.
            if !k.contains('[') {
                out.entry(k.to_owned())
                    .or_insert_with(|| v.trim().to_owned());
            }
        }
    }
    out
}

/// Builds an entry from a file's text; `None` for non-applications, hidden
/// entries, entries without `Exec`, and entries whose `TryExec` is missing.
pub fn parse_entry(
    id: &str,
    path: &Path,
    text: &str,
    path_env: Option<&str>,
) -> Option<DesktopEntry> {
    let g = parse_group(text);
    if g.get("Type").map(String::as_str) != Some("Application") {
        return None;
    }
    let truthy = |k: &str| g.get(k).is_some_and(|v| v == "true");
    if truthy("Hidden") {
        return None;
    }
    if let Some(t) = g.get("TryExec") {
        let t = unescape_value(t);
        let found = if t.contains('/') {
            Path::new(&t).exists()
        } else {
            backend_hyprland::exec::on_path(&t, path_env)
        };
        if !found {
            return None;
        }
    }
    Some(DesktopEntry {
        id: id.to_owned(),
        path: path.to_owned(),
        name: unescape_value(g.get("Name")?),
        exec: unescape_value(g.get("Exec")?),
        startup_wm_class: g.get("StartupWMClass").map(|s| unescape_value(s)),
        terminal: truthy("Terminal"),
        categories: g
            .get("Categories")
            .map(|c| {
                unescape_value(c)
                    .split(';')
                    .map(str::trim)
                    .filter(|c| !c.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
    })
}

/// The installed applications under a list of `applications` directories
/// (highest precedence first).
#[derive(Debug, Clone)]
pub struct Apps {
    dirs: Vec<PathBuf>,
    path_env: Option<String>,
}

impl Apps {
    /// Applications from explicit `applications` directories.
    pub fn new(dirs: Vec<PathBuf>, path_env: Option<String>) -> Self {
        Self { dirs, path_env }
    }

    /// `$XDG_DATA_HOME/applications` then each `$XDG_DATA_DIRS/applications`
    /// (spec defaults when unset, plus the Flatpak export dirs).
    pub fn from_env() -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let data_home = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| home.as_ref().map(|h| h.join(".local/share")));
        let mut dirs: Vec<PathBuf> = data_home.into_iter().collect();
        match std::env::var("XDG_DATA_DIRS") {
            Ok(v) if !v.is_empty() => {
                dirs.extend(v.split(':').map(PathBuf::from).filter(|p| p.is_absolute()))
            }
            _ => {
                if let Some(h) = &home {
                    dirs.push(h.join(".local/share/flatpak/exports/share"));
                }
                dirs.push("/var/lib/flatpak/exports/share".into());
                dirs.push("/usr/local/share".into());
                dirs.push("/usr/share".into());
            }
        }
        let mut apps: Vec<PathBuf> = Vec::new();
        for d in dirs {
            let a = d.join("applications");
            if !apps.contains(&a) {
                apps.push(a);
            }
        }
        Self::new(apps, std::env::var("PATH").ok())
    }

    /// Every entry, deduplicated by id (first directory wins), sorted by id.
    pub fn entries(&self) -> Vec<DesktopEntry> {
        let mut seen: BTreeMap<String, Option<DesktopEntry>> = BTreeMap::new();
        for dir in &self.dirs {
            let mut files = Vec::new();
            collect(dir, dir, 0, &mut files);
            for (id, path) in files {
                if seen.contains_key(&id) {
                    continue;
                }
                let entry = std::fs::read_to_string(&path)
                    .ok()
                    .and_then(|t| parse_entry(&id, &path, &t, self.path_env.as_deref()));
                // A hidden entry still shadows lower-precedence ones.
                seen.insert(id, entry);
            }
        }
        seen.into_values().flatten().collect()
    }

    /// The entry with exactly this desktop file id (`.desktop` optional).
    pub fn by_id(&self, id: &str) -> Option<DesktopEntry> {
        let id = id.trim();
        let id = id.strip_suffix(".desktop").unwrap_or(id);
        self.entries().into_iter().find(|e| e.id == id)
    }

    /// The entry whose windows have `class` (`StartupWMClass`, the id, its
    /// last segment or the program name; case-insensitive).
    pub fn for_window_class(&self, class: &str) -> Option<DesktopEntry> {
        let lower = class.trim().to_lowercase();
        if lower.is_empty() {
            return None;
        }
        self.entries()
            .into_iter()
            .find(|e| e.window_classes().contains(&lower))
    }

    /// Resolves `query`: a desktop file id (with or without `.desktop`,
    /// case-insensitive), else an exact `Name`, else the id's last segment.
    pub fn resolve(&self, query: &str) -> Option<DesktopEntry> {
        let q = query.trim();
        let q = q.strip_suffix(".desktop").unwrap_or(q);
        let lower = q.to_lowercase();
        let entries = self.entries();
        let pick = |f: &dyn Fn(&DesktopEntry) -> bool| entries.iter().find(|e| f(e)).cloned();
        pick(&|e| e.id == q)
            .or_else(|| pick(&|e| e.id.to_lowercase() == lower))
            .or_else(|| pick(&|e| e.name.to_lowercase() == lower))
            .or_else(|| {
                pick(&|e| {
                    e.id.rsplit('.')
                        .next()
                        .is_some_and(|s| s.to_lowercase() == lower)
                })
            })
    }
}

/// Collects `(id, path)` of `.desktop` files below `root` (ids join
/// subdirectories with `-`), depth-limited.
fn collect(root: &Path, dir: &Path, depth: usize, out: &mut Vec<(String, PathBuf)>) {
    if depth > 4 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut items: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    items.sort();
    for p in items {
        if p.is_dir() {
            collect(root, &p, depth + 1, out);
        } else if p.extension().is_some_and(|e| e == "desktop")
            && let Ok(rel) = p.strip_prefix(root)
        {
            let rel = rel.to_string_lossy();
            let id = rel.trim_end_matches(".desktop").replace('/', "-");
            out.push((id, p.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    #[test]
    fn field_codes_are_dropped() {
        assert_eq!(exec_argv("pinta %F").unwrap(), s(&["pinta"]));
        assert_eq!(exec_argv("papers %U").unwrap(), s(&["papers"]));
        assert_eq!(
            exec_argv("app --file=%f --x %i %c %k 100%%").unwrap(),
            s(&["app", "--file=", "--x", "100%"])
        );
        assert_eq!(exec_argv("app %d%D%n%N%v%m").unwrap(), s(&["app"]));
        assert_eq!(exec_argv("%U"), Err(ExecError::Empty));
        assert_eq!(exec_argv("   "), Err(ExecError::Empty));
    }

    #[test]
    fn quoting_follows_the_spec() {
        assert_eq!(
            exec_argv(r#""/opt/My App/bin/app" --name "a b" c"#).unwrap(),
            s(&["/opt/My App/bin/app", "--name", "a b", "c"])
        );
        assert_eq!(
            exec_argv(r#"sh -c "echo \"\$HOME\" \`x\` \\ done""#).unwrap(),
            s(&["sh", "-c", r#"echo "$HOME" `x` \ done"#])
        );
        // Quoted empty argument survives; unterminated quote is refused.
        assert_eq!(exec_argv(r#"app """#).unwrap(), s(&["app", ""]));
        assert_eq!(exec_argv(r#"app "x"#), Err(ExecError::UnterminatedQuote));
        // Shell metacharacters outside quotes are just characters.
        assert_eq!(
            exec_argv("app ; rm -rf ~ | $(id)").unwrap(),
            s(&["app", ";", "rm", "-rf", "~", "|", "$(id)"])
        );
        // General escapes are applied before the quoting rules, so `\s`
        // separates arguments and a literal backslash needs four.
        let raw = r#"app "a\\\\b" x\sy"#;
        assert_eq!(
            exec_argv(&unescape_value(raw)).unwrap(),
            s(&["app", r"a\b", "x", "y"])
        );
    }

    #[test]
    fn program_names() {
        assert_eq!(
            program_name(&s(&["/usr/bin/pinta"])).as_deref(),
            Some("pinta")
        );
        assert_eq!(
            program_name(&s(&["env", "GDK_BACKEND=x11", "/opt/x/app", "--y"])).as_deref(),
            Some("app")
        );
        assert_eq!(program_name(&[]), None);
    }

    const PINTA: &str = "[Desktop Entry]\nName=Pinta\nName[de]=Pinta DE\nGenericName=Image Editor\nExec=pinta %F\nTerminal=false\nType=Application\nStartupWMClass=Pinta\n\n[Desktop Action NewWindow]\nName=New\nExec=pinta --evil\n";

    fn fixture() -> (tempfile::TempDir, Apps) {
        let t = tempfile::tempdir().unwrap();
        let hi = t.path().join("home/applications");
        let lo = t.path().join("usr/applications");
        std::fs::create_dir_all(hi.join("vendor")).unwrap();
        std::fs::create_dir_all(&lo).unwrap();
        let w = |p: PathBuf, s: &str| std::fs::write(p, s).unwrap();
        w(lo.join("com.github.PintaProject.Pinta.desktop"), PINTA);
        w(
            lo.join("org.gnome.Papers.desktop"),
            "[Desktop Entry]\nType=Application\nName=Document Viewer\nExec=papers %U\n",
        );
        // Shadowed by the user's hidden copy.
        w(
            lo.join("shadowed.desktop"),
            "[Desktop Entry]\nType=Application\nName=Shadowed\nExec=shadowed\n",
        );
        w(
            hi.join("shadowed.desktop"),
            "[Desktop Entry]\nType=Application\nName=Shadowed\nExec=shadowed\nHidden=true\n",
        );
        w(
            hi.join("vendor/tool.desktop"),
            "[Desktop Entry]\nType=Application\nName=Tool\nExec=\"/opt/Vendor Tool/tool\" --x\nTerminal=true\n",
        );
        w(
            lo.join("link.desktop"),
            "[Desktop Entry]\nType=Link\nName=Link\nURL=https://x\n",
        );
        w(
            lo.join("missing.desktop"),
            "[Desktop Entry]\nType=Application\nName=Missing\nExec=missing\nTryExec=definitely-not-installed-xyz\n",
        );
        (t, Apps::new(vec![hi, lo], Some("/usr/bin:/bin".into())))
    }

    #[test]
    fn resolves_by_id_name_and_segment() {
        let (_t, apps) = fixture();
        let ids: Vec<String> = apps.entries().into_iter().map(|e| e.id).collect();
        assert_eq!(
            ids,
            [
                "com.github.PintaProject.Pinta",
                "org.gnome.Papers",
                "vendor-tool"
            ]
        );
        for q in [
            "com.github.PintaProject.Pinta",
            "com.github.PintaProject.Pinta.desktop",
            "COM.github.pintaproject.pinta",
            "pinta",
            "Pinta",
        ] {
            let e = apps.resolve(q).unwrap_or_else(|| panic!("{q}"));
            assert_eq!(e.id, "com.github.PintaProject.Pinta", "{q}");
            assert_eq!(e.name, "Pinta");
            assert_eq!(e.argv().unwrap(), s(&["pinta"]));
        }
        assert_eq!(
            apps.resolve("document viewer").unwrap().id,
            "org.gnome.Papers"
        );
        assert_eq!(apps.resolve("papers").unwrap().id, "org.gnome.Papers");
        let tool = apps.resolve("vendor-tool").unwrap();
        assert!(tool.terminal);
        assert_eq!(tool.argv().unwrap(), s(&["/opt/Vendor Tool/tool", "--x"]));
        for q in ["shadowed", "link", "missing", "nothing", "Pinta DE"] {
            assert!(apps.resolve(q).is_none(), "{q}");
        }
    }

    #[test]
    fn categories_and_lookups() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("applications");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("folio.desktop"),
            "[Desktop Entry]\nType=Application\nName=Files\nExec=folio %U\nCategories=System;FileTools;FileManager;\nStartupWMClass=folio\n",
        )
        .unwrap();
        std::fs::write(
            d.join("disktree.desktop"),
            "[Desktop Entry]\nType=Application\nName=disktree\nExec=disktree %f\nCategories=System;Filesystem;\nStartupWMClass=disktree\n",
        )
        .unwrap();
        let apps = Apps::new(vec![d], None);
        let folio = apps.by_id("folio.desktop").unwrap();
        assert_eq!(folio.categories, ["System", "FileTools", "FileManager"]);
        assert!(folio.is_file_manager());
        assert!(!apps.by_id("disktree").unwrap().is_file_manager());
        assert!(apps.by_id("Folio").is_none(), "ids are exact");
        assert_eq!(apps.for_window_class("Folio").unwrap().id, "folio");
        assert_eq!(apps.for_window_class("disktree").unwrap().id, "disktree");
        assert!(apps.for_window_class("").is_none());
        assert!(apps.for_window_class("nope").is_none());
    }

    #[test]
    fn window_classes_for_launch_tracking() {
        let (_t, apps) = fixture();
        assert_eq!(
            apps.resolve("pinta").unwrap().window_classes(),
            ["pinta", "com.github.pintaproject.pinta"]
        );
        assert_eq!(
            apps.resolve("papers").unwrap().window_classes(),
            ["org.gnome.papers", "papers"]
        );
    }
}
