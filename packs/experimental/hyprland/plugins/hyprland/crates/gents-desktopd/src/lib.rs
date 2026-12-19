//! `gents-desktopd`: the native daemon behind the `gents/hyprland` pack
//! (design §2, §7). It serves a loopback HTTP API with Bearer auth over a
//! [`desktop_backend::Compositor`] (Hyprland in v1), and its CLI doubles as
//! the gents `attach` shim and the operator's client.
//!
//! - [`runtime`]: `$XDG_RUNTIME_DIR/gents-desktop/` (`token`, `endpoint.json`).
//! - [`server`]: the axum router, auth and handlers.
//! - [`session`]: read-only session checks (Wayland, D-Bus, a11y, logind lock).
//! - [`observe`]: `/v1/observe`, snapshots, and the Wayland/AT-SPI adapters.
//! - [`act`]: `/v1/act` (assist, dry run and pilot), policy, re-verification,
//!   prompts, the pilot lease with borrow focus and takeover detection.
//! - [`pilot_input`]: the Wayland virtual pointer/keyboard adapter for pilot.
//! - [`record`]: `/v1/record`, screen recordings of a window or output
//!   (capture stream → ffmpeg), the recording policy and pilot audit recordings.
//! - [`screenshot`]: `/v1/screenshot`, saved full-resolution PNGs (same
//!   targets, policy and prompt as recordings).
//! - [`apps`]: `.desktop` entries for `launch`.
//! - [`files`]: the default file manager (XDG mimeapps), window profiles and
//!   `browse` folder validation.
//! - [`view`]: the agent workspace and follow view.
//! - [`client`]: HTTP client used by the CLI and `attach`.
//! - [`cli`]: subcommand implementations.

pub mod act;
pub mod apps;
pub mod cli;
pub mod client;
pub mod files;
pub mod observe;
pub mod pilot_input;
pub mod record;
pub mod runtime;
pub mod screenshot;
pub mod server;
pub mod session;
pub mod view;
