//! Typed replies of the Hyprland `j/` JSON queries.
//!
//! Only the fields the daemon uses are modelled; unknown fields are ignored
//! and most fields default, so newer Hyprland releases keep parsing.

use serde::Deserialize;
use serde::de::{DeserializeOwned, Deserializer};

/// A `{ "id", "name" }` workspace reference.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct WorkspaceRef {
    /// Workspace id (negative for special workspaces).
    #[serde(default)]
    pub id: i64,
    /// Workspace name, e.g. `4`, `gents` or `special:scratch`.
    #[serde(default)]
    pub name: String,
}

/// One entry of `j/clients` (also `j/activewindow`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Client {
    /// Window address, `0x…`.
    pub address: String,
    /// Whether the window is mapped.
    pub mapped: bool,
    /// Hidden (e.g. an inactive group member).
    pub hidden: bool,
    /// Top-left corner in layout coordinates.
    pub at: [i32; 2],
    /// Size in layout pixels.
    pub size: [i32; 2],
    /// Workspace.
    pub workspace: WorkspaceRef,
    /// Floating.
    pub floating: bool,
    /// Monitor id (`-1` when none).
    pub monitor: i64,
    /// Class / app id.
    pub class: String,
    /// Title (may contain control characters).
    pub title: String,
    /// Class at map time.
    pub initial_class: String,
    /// Owning pid (`-1` when unknown).
    pub pid: i64,
    /// XWayland client.
    pub xwayland: bool,
    /// Focus history position (0 = last focused).
    #[serde(rename = "focusHistoryID")]
    pub focus_history_id: i64,
    /// Stable id; equals the ext-foreign-toplevel identifier.
    #[serde(deserialize_with = "string_or_number")]
    pub stable_id: Option<String>,
}

/// One entry of `j/workspaces` (also `j/activeworkspace`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Workspace {
    /// Id.
    pub id: i64,
    /// Name.
    pub name: String,
    /// Monitor name.
    pub monitor: String,
    /// Monitor id.
    #[serde(rename = "monitorID")]
    pub monitor_id: i64,
    /// Number of windows.
    pub windows: u32,
    /// Last focused window address.
    pub lastwindow: String,
}

/// One entry of `j/monitors`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Monitor {
    /// Id.
    pub id: i64,
    /// Connector name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Mode width in physical pixels.
    pub width: u32,
    /// Mode height in physical pixels.
    pub height: u32,
    /// Layout x.
    pub x: i32,
    /// Layout y.
    pub y: i32,
    /// Scale.
    pub scale: f64,
    /// wl_output transform (odd values rotate by 90°/270°).
    pub transform: u32,
    /// Focused.
    pub focused: bool,
    /// Disabled.
    pub disabled: bool,
    /// Visible regular workspace.
    pub active_workspace: WorkspaceRef,
    /// Visible special workspace (`id` 0 and empty name when none).
    pub special_workspace: WorkspaceRef,
}

/// One entry of `j/binds`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Bind {
    /// Works while the session is locked (a bind flag, not the lock state).
    pub locked: bool,
    /// Mouse bind.
    pub mouse: bool,
    /// Fires on release.
    pub release: bool,
    /// Modifier mask (xkb: SHIFT=1, CTRL=4, ALT=8, SUPER=64).
    pub modmask: u32,
    /// Submap (empty for the global map).
    pub submap: String,
    /// Key name (keysym, `mouse:272`, `switch:…`, or empty with `keycode`).
    pub key: String,
    /// Keycode for `code:` binds.
    pub keycode: u32,
    /// Catch-all bind.
    pub catch_all: bool,
    /// Description.
    pub description: String,
    /// Dispatcher (`__lua` for Lua binds).
    pub dispatcher: String,
}

/// `j/version`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Version {
    /// Release, e.g. `0.56.2`.
    pub version: String,
    /// Git tag.
    pub tag: String,
    /// Git commit.
    pub commit: String,
    /// Git branch.
    pub branch: String,
}

impl Version {
    /// Best human-readable version (`version`, else `tag`, else commit).
    pub fn display(&self) -> &str {
        [&self.version, &self.tag, &self.commit]
            .into_iter()
            .find(|s| !s.is_empty())
            .map_or("unknown", |s| s.trim_start_matches('v'))
    }
}

/// `j/cursorpos`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct CursorPos {
    /// Layout x.
    pub x: f64,
    /// Layout y.
    pub y: f64,
}

/// `j/status` (0.56+): config provider and backend.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Status {
    /// `lua` for a Lua config.
    pub config_provider: Option<String>,
    /// Render backend, e.g. `drm`.
    pub backend: Option<String>,
}

fn string_or_number<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::String(s) if !s.is_empty() => Some(s),
        serde_json::Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

/// Escapes raw control characters inside JSON strings so `serde_json` accepts
/// replies that embed them unescaped (window titles are arbitrary bytes).
/// Valid JSON is returned unchanged.
pub fn sanitize_json(raw: &str) -> std::borrow::Cow<'_, str> {
    let mut out: Option<String> = None;
    let (mut in_str, mut esc) = (false, false);
    for (i, c) in raw.char_indices() {
        let mut replace = false;
        if in_str {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            } else {
                replace = c.is_ascii_control();
            }
        } else if c == '"' {
            in_str = true;
        }
        if replace {
            let o = out.get_or_insert_with(|| raw[..i].to_owned());
            o.push_str(&format!("\\u{:04x}", c as u32));
        } else if let Some(o) = out.as_mut() {
            o.push(c);
        }
    }
    out.map_or(std::borrow::Cow::Borrowed(raw), std::borrow::Cow::Owned)
}

/// Parses a JSON reply, tolerating raw control characters in strings.
pub fn parse<T: DeserializeOwned>(raw: &str) -> Result<T, serde_json::Error> {
    serde_json::from_str(&sanitize_json(raw))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIENTS: &str = include_str!("../tests/fixtures/clients.json");
    const MONITORS: &str = include_str!("../tests/fixtures/monitors.json");
    const WORKSPACES: &str = include_str!("../tests/fixtures/workspaces.json");
    const BINDS: &str = include_str!("../tests/fixtures/binds.json");

    #[test]
    fn fixtures_parse() {
        let clients: Vec<Client> = parse(CLIENTS).unwrap();
        assert!(clients.len() >= 2);
        assert!(
            clients
                .iter()
                .all(|c| c.address.starts_with("0x") && c.stable_id.is_some())
        );
        let mons: Vec<Monitor> = parse(MONITORS).unwrap();
        assert_eq!(mons[0].name, "eDP-1");
        assert!((mons[0].scale - 1.6).abs() < 1e-9);
        let ws: Vec<Workspace> = parse(WORKSPACES).unwrap();
        assert!(ws.iter().any(|w| w.name == "special:gents"));
        let binds: Vec<Bind> = parse(BINDS).unwrap();
        assert!(binds.len() > 100);
        let v: Version = parse(include_str!("../tests/fixtures/version.json")).unwrap();
        assert_eq!(v.display(), "0.56.2");
        let s: Status = parse(include_str!("../tests/fixtures/status.json")).unwrap();
        assert_eq!(s.config_provider.as_deref(), Some("lua"));
        let c: CursorPos = parse(include_str!("../tests/fixtures/cursorpos.json")).unwrap();
        assert!(c.x >= 0.0);
        let a: Client = parse(include_str!("../tests/fixtures/activewindow.json")).unwrap();
        assert!(a.address.starts_with("0x"));
        let aw: Workspace = parse(include_str!("../tests/fixtures/activeworkspace.json")).unwrap();
        assert!(!aw.name.is_empty());
    }

    #[test]
    fn tolerant_of_unknown_and_missing_fields() {
        let c: Client = parse(r#"{"address":"0x1","stableId":42,"future":{"x":1}}"#).unwrap();
        assert_eq!(c.stable_id.as_deref(), Some("42"));
        assert_eq!(c.pid, 0);
        let empty: Client = parse("{}").unwrap();
        assert!(empty.address.is_empty());
    }

    #[test]
    fn control_characters_in_titles() {
        // Escaped (valid JSON) and raw (as some builds emit) both parse.
        let escaped = r#"{"address":"0x1","title":"bell\u0007 tab\t \"q\" \\"}"#;
        let raw = "{\"address\":\"0x1\",\"title\":\"bell\u{7} tab\t nl\n \\\"q\\\" \\\\\"}";
        assert_eq!(sanitize_json(escaped), escaped, "valid JSON is unchanged");
        assert_eq!(
            parse::<Client>(escaped).unwrap().title,
            "bell\u{7} tab\t \"q\" \\"
        );
        assert_eq!(
            parse::<Client>(raw).unwrap().title,
            "bell\u{7} tab\t nl\n \"q\" \\"
        );
        let fixture = include_str!("../tests/fixtures/clients_control_chars.json");
        let clients: Vec<Client> = parse(fixture).unwrap();
        assert!(clients.iter().any(|c| c.title.contains('\u{1b}')));
        // Whitespace between tokens is not touched.
        assert_eq!(sanitize_json("[\n\t{}\n]"), "[\n\t{}\n]");
    }
}
