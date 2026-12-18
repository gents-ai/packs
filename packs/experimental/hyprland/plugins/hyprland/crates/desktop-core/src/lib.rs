//! Pure core of `gents-desktop`, shared by the `gents-desktopd` daemon and the
//! `gents/hyprland` WASM plugin so the two sides cannot drift.
//!
//! The crate has no OS dependencies and builds for native targets and
//! `wasm32-wasip1`. Clocks, sockets and randomness are always passed in.
//!
//! - [`protocol`]: versioned request/response types for the loopback HTTP API.
//! - [`grammar`]: the `act.lines` command language and the per-mode allow table.
//! - [`policy`]: deterministic hard-deny / confirm / allow rules.
//! - [`snapshot`]: per-call snapshots, TTL, the stop latch and target re-verification.
//! - [`coords`]: snapshot-image pixel to desktop coordinate mapping.
//! - [`workspace`]: the configurable agent workspace (named `gents` by default).
//! - [`apps`]: file-manager profiles and the folder rules of `browse`.

pub mod apps;
pub mod coords;
pub mod grammar;
pub mod policy;
pub mod protocol;
pub mod snapshot;
pub mod workspace;

pub use coords::{DesktopPoint, ImageMap, ImagePoint, Rect};
pub use grammar::{Chord, Command, ParseError, ScriptError, mode_allows, parse_line, parse_script};
pub use policy::{Reason, Verdict};
pub use protocol::{ElementRef, Mode, PROTOCOL_VERSION, WindowRef};
pub use workspace::{AgentWorkspace, AgentWorkspaceError, DEFAULT_AGENT_WORKSPACE};
