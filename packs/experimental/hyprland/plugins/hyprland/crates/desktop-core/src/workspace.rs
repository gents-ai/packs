//! The agent workspace (design §3, "Changes from §0"): where `launch` opens
//! apps and what `agent` means in `observe` and `act`.
//!
//! By default it is the normal, visible named workspace `gents` (the bar shows
//! it). The daemon reads `GENTS_DESKTOP_AGENT_WORKSPACE`:
//!
//! | Value | Kind | Dispatch form | Name in `j/clients` / `j/workspaces` |
//! |---|---|---|---|
//! | `gents` (or `name:gents`) | named | `name:gents` | `gents` |
//! | `9` | numbered | `9` | `9` |
//! | `special:gents` | hidden special (the old behaviour) | `special:gents` | `special:gents` |

use std::fmt;
use std::str::FromStr;

/// Default agent workspace name.
pub const DEFAULT_AGENT_WORKSPACE: &str = "gents";

/// Longest accepted workspace name.
const MAX_NAME: usize = 64;

/// Why a configured agent workspace is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentWorkspaceError(String);

impl fmt::Display for AgentWorkspaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "invalid agent workspace {:?}: use a name (gents), a positive number (9) or special:<name>",
            self.0
        )
    }
}

impl std::error::Error for AgentWorkspaceError {}

/// The agent workspace.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AgentWorkspace {
    /// A named workspace (`name:<name>` in dispatch, `<name>` in JSON).
    Named(String),
    /// A numbered workspace.
    Numbered(u32),
    /// A hidden special workspace (`special:<name>`).
    Special(String),
}

impl Default for AgentWorkspace {
    fn default() -> Self {
        Self::Named(DEFAULT_AGENT_WORKSPACE.to_owned())
    }
}

/// A name is safe when it has no whitespace (the `exec_cmd` workspace rule
/// is `<workspace> silent`), no control characters, no commas (socket2 events
/// are comma separated) and is not too long.
fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars().count() <= MAX_NAME
        && !s
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == ',')
}

impl FromStr for AgentWorkspace {
    type Err = AgentWorkspaceError;

    /// Parses the configured value; an empty value is the default.
    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let s = raw.trim();
        let err = || AgentWorkspaceError(raw.to_owned());
        if s.is_empty() {
            return Ok(Self::default());
        }
        if let Some(name) = s.strip_prefix("special:") {
            return valid_name(name)
                .then(|| Self::Special(name.to_owned()))
                .ok_or_else(err);
        }
        if s == "special" {
            return Err(err());
        }
        if s.bytes().all(|b| b.is_ascii_digit()) {
            return s
                .parse::<u32>()
                .ok()
                .filter(|n| *n > 0)
                .map(Self::Numbered)
                .ok_or_else(err);
        }
        let name = s.strip_prefix("name:").unwrap_or(s);
        // A name made of digits would be read back as that numbered workspace.
        if !valid_name(name) || name.bytes().all(|b| b.is_ascii_digit()) {
            return Err(err());
        }
        Ok(Self::Named(name.to_owned()))
    }
}

impl AgentWorkspace {
    /// The workspace selector for Hyprland dispatch: `name:gents`, `9` or
    /// `special:gents`.
    pub fn dispatch(&self) -> String {
        match self {
            Self::Named(n) => format!("name:{n}"),
            Self::Numbered(n) => n.to_string(),
            Self::Special(n) => format!("special:{n}"),
        }
    }

    /// The workspace name as `j/clients` and `j/workspaces` report it:
    /// `gents`, `9` or `special:gents`.
    pub fn json_name(&self) -> String {
        match self {
            Self::Named(n) => n.clone(),
            Self::Numbered(n) => n.to_string(),
            Self::Special(n) => format!("special:{n}"),
        }
    }

    /// Whether this is a hidden special workspace.
    pub fn is_special(&self) -> bool {
        matches!(self, Self::Special(_))
    }

    /// The special workspace name without `special:` (for `toggle_special`).
    pub fn special_name(&self) -> Option<&str> {
        match self {
            Self::Special(n) => Some(n),
            _ => None,
        }
    }

    /// Whether a workspace name from `j/clients` / `j/workspaces` is this one.
    pub fn is(&self, json_name: &str) -> bool {
        json_name == self.json_name()
    }

    /// Whether a workspace given in a command (`gents`, `name:gents`, `9`,
    /// `special:gents`) refers to this one.
    pub fn named_by(&self, selector: &str) -> bool {
        self.is(selector) || selector == self.dispatch()
    }
}

impl fmt::Display for AgentWorkspace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.json_name())
    }
}

/// The dispatch selector for a workspace name as `j/` replies report it:
/// numbers and `special:…` stay, any other name becomes `name:<name>`.
pub fn selector_for(json_name: &str) -> String {
    if json_name.starts_with("special:")
        || json_name.starts_with("name:")
        || (!json_name.is_empty() && json_name.bytes().all(|b| b.is_ascii_digit()))
    {
        json_name.to_owned()
    } else {
        format!("name:{json_name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Result<AgentWorkspace, AgentWorkspaceError> {
        s.parse()
    }

    #[test]
    fn default_is_the_visible_named_workspace_gents() {
        let a = AgentWorkspace::default();
        assert_eq!(a, AgentWorkspace::Named("gents".into()));
        assert_eq!(p("").unwrap(), a);
        assert_eq!(p("  ").unwrap(), a);
        assert_eq!(a.dispatch(), "name:gents");
        assert_eq!(a.json_name(), "gents");
        assert_eq!(a.to_string(), "gents");
        assert!(!a.is_special());
        assert_eq!(a.special_name(), None);
    }

    #[test]
    fn parses_named_numbered_and_special() {
        let cases = [
            ("gents", "name:gents", "gents", false),
            ("name:gents", "name:gents", "gents", false),
            (" agent-work ", "name:agent-work", "agent-work", false),
            ("9", "9", "9", false),
            ("12", "12", "12", false),
            ("special:gents", "special:gents", "special:gents", true),
            ("special:x_y", "special:x_y", "special:x_y", true),
        ];
        for (raw, dispatch, json, special) in cases {
            let a = p(raw).unwrap();
            assert_eq!(
                (
                    a.dispatch().as_str(),
                    a.json_name().as_str(),
                    a.is_special()
                ),
                (dispatch, json, special),
                "{raw}"
            );
        }
        assert_eq!(p("special:gents").unwrap().special_name(), Some("gents"));
        assert_eq!(p("9").unwrap(), AgentWorkspace::Numbered(9));
    }

    #[test]
    fn refuses_bad_values() {
        for bad in [
            "0",
            "4294967296",
            "special:",
            "special",
            "name:",
            "name:12",
            "a,b",
            "special:a,b",
            "two words",
            "special:x y",
            "tab\there",
            "nul\0",
            &"x".repeat(65),
        ] {
            let e = p(bad).unwrap_err();
            assert!(e.to_string().contains("special:<name>"), "{bad}: {e}");
        }
    }

    #[test]
    fn matches_json_names_and_selectors() {
        let named = AgentWorkspace::default();
        assert!(named.is("gents"));
        assert!(!named.is("name:gents"));
        assert!(!named.is("special:gents"));
        assert!(named.named_by("gents") && named.named_by("name:gents"));
        assert!(!named.named_by("special:gents"));
        let special = p("special:gents").unwrap();
        assert!(special.is("special:gents") && !special.is("gents"));
        let num = p("9").unwrap();
        assert!(num.is("9") && num.named_by("9") && !num.is("name:9"));
    }

    #[test]
    fn selectors_for_json_names() {
        assert_eq!(selector_for("4"), "4");
        assert_eq!(selector_for("gents"), "name:gents");
        assert_eq!(selector_for("name:mail"), "name:mail");
        assert_eq!(selector_for("special:gents"), "special:gents");
    }
}
