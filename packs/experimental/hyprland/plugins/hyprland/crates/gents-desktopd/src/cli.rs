//! Subcommand implementations: `run`, `attach` and the operator clients
//! (`status`, `stop`, `doctor`, `windows`).

use std::fmt::Write as _;
use std::io::Write as _;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail};
use backend_hyprland::{Event, EventStream, Hyprland, Locator, discovery};
use desktop_core::protocol::{
    CheckStatus, DoctorResponse, HelloRequest, HelloResponse, PROTOCOL_VERSION, StatusResponse,
    StopResponse, WindowsResponse, check_protocol,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::client;
use crate::runtime::{Endpoint, RuntimeDir};
use crate::server::{AppState, DAEMON_VERSION, router};
use crate::session::DbusSession;

/// Per-call timeout of the CLI clients (doctor talks to D-Bus and Hyprland).
pub const CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// The single stdout line `attach` prints for the gents plugin service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachLine {
    /// Daemon base URL.
    pub url: String,
    /// Bearer token.
    pub token: String,
    /// Protocol version the daemon speaks.
    pub protocol: u32,
    /// Daemon version.
    pub version: String,
}

/// Resolves on SIGTERM or SIGINT.
pub async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    match signal(SignalKind::terminate()) {
        Ok(mut term) => {
            tokio::select! {
                _ = term.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
        }
        Err(_) => {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}

/// Where `run` saves files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SaveDirs {
    /// Recordings instead of `$XDG_VIDEOS_DIR/gents/`.
    pub videos: Option<std::path::PathBuf>,
    /// Screenshots instead of `$XDG_PICTURES_DIR/gents/`.
    pub pictures: Option<std::path::PathBuf>,
}

/// `gents-desktopd run`: serve the API until SIGTERM/SIGINT; a running
/// recording is finalised before it exits. `dirs` overrides where recordings
/// and screenshots go.
pub async fn run(rt: &RuntimeDir, port: u16, dirs: SaveDirs) -> anyhow::Result<()> {
    rt.create()
        .with_context(|| format!("cannot create runtime dir {}", rt.path().display()))?;
    let token = rt
        .load_or_create_token()
        .with_context(|| format!("cannot write {}", rt.token_path().display()))?;
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .await
        .with_context(|| {
            format!("cannot listen on 127.0.0.1:{port} (another gents-desktopd running?)")
        })?;
    let port = listener.local_addr()?.port();
    let url = format!("http://127.0.0.1:{port}");

    let view =
        crate::view::View::from_env(|k| std::env::var(k).ok()).map_err(|e| anyhow::anyhow!(e))?;
    let locator = Arc::new(Locator::from_env());
    let hypr = Arc::new(
        Hyprland::new(backend_hyprland::HyprClient::new(locator.clone()))
            .with_agent_workspace(view.agent().clone()),
    );
    let session = Arc::new(DbusSession::new(discovery::runtime_dir()));
    // Capture and a11y connect lazily on first use, so the daemon starts (and
    // doctor works) even before the Wayland session or a11y bus is up.
    let wayland = Arc::new(crate::observe::WaylandCapture::default());
    let capture: Arc<dyn desktop_backend::WindowCapture> = wayland.clone();
    // Recordings share the capture connection; ffmpeg is probed on first use.
    let record_settings =
        crate::record::RecordSettings::from_env(|k| std::env::var(k).ok(), dirs.videos)
            .map_err(|e| anyhow::anyhow!(e))?;
    let recordings = crate::record::Recordings::new(
        record_settings,
        Some(crate::record::RecordBackends {
            opener: wayland.clone(),
            encoder: Arc::new(crate::record::Ffmpeg::default()),
        }),
    );
    let screenshots = crate::screenshot::Screenshots::new(dirs.pictures, Some(wayland));
    let a11y: Arc<dyn desktop_backend::Accessibility> =
        Arc::new(crate::observe::AtspiAccessibility::default());
    let prompt: Arc<dyn desktop_backend::ConfirmPrompt> =
        Arc::new(prompt_notify::NotifyPrompt::session());
    // Pilot input connects per lease (no Wayland connection until then).
    let input: Arc<dyn desktop_backend::PilotInput> =
        Arc::new(crate::pilot_input::WaylandPilotInput::new(
            crate::pilot_input::options_from_env(|k| std::env::var(k).ok()),
        ));
    let state = Arc::new(
        AppState::new(hypr.clone(), session, token)
            .with_observe(Some(capture), Some(a11y))
            .with_prompt(Some(prompt))
            .with_input(Some(input))
            .with_view(view)
            .with_files(
                crate::files::Files::from_env(|k| std::env::var(k).ok()).with_sensitive(rt.path()),
            )
            .with_recordings(recordings)
            .with_screenshots(screenshots),
    );
    tokio::spawn(follow_events(locator, hypr));

    let pid = std::process::id();
    rt.write_endpoint(&Endpoint {
        url: url.clone(),
        port,
        pid,
        protocol: PROTOCOL_VERSION,
        version: DAEMON_VERSION.to_owned(),
    })
    .with_context(|| format!("cannot write {}", rt.endpoint_path().display()))?;
    tracing::info!(%url, runtime_dir = %rt.path().display(), agent_workspace = %state.view.agent().dispatch(), follow = state.view.follow(), "gents-desktopd {DAEMON_VERSION} listening");

    let served = axum::serve(listener, router(state.clone()))
        .with_graceful_shutdown(shutdown_signal())
        .await;
    // ffmpeg gets EOF and writes the trailer before the daemon exits.
    state.recordings.shutdown().await;
    rt.remove_endpoint_of(pid);
    tracing::info!("gents-desktopd stopped");
    Ok(served?)
}

/// Follows the Hyprland event stream and feeds window events to the
/// backend's subscribers (`launch` tracking).
async fn follow_events(locator: Arc<Locator>, hypr: Arc<Hyprland>) {
    let mut events = EventStream::new(locator);
    loop {
        let event = events.next().await;
        hypr.publish(&event);
        match event {
            Event::Connected { signature } => {
                tracing::info!(%signature, "following Hyprland events")
            }
            Event::Other { .. } => {}
            e => tracing::debug!(event = ?e, "hyprland event"),
        }
    }
}

fn endpoint_and_token(rt: &RuntimeDir) -> anyhow::Result<(Endpoint, String)> {
    let ep = rt.read_endpoint().with_context(|| {
        format!(
            "gents-desktopd is not running (no {}); start it with `systemctl --user start gents-desktopd`",
            rt.endpoint_path().display()
        )
    })?;
    let token = rt
        .read_token()
        .with_context(|| format!("cannot read {}", rt.token_path().display()))?;
    Ok((ep, token))
}

/// Calls one endpoint of the running daemon.
pub async fn call<Req: Serialize, Resp: DeserializeOwned>(
    rt: &RuntimeDir,
    path: &str,
    req: &Req,
) -> anyhow::Result<Resp> {
    let (ep, token) = endpoint_and_token(rt)?;
    Ok(client::post(&ep.url, path, &token, req, CALL_TIMEOUT).await?)
}

/// `gents-desktopd attach --port P`: verify the daemon, print one
/// [`AttachLine`], then wait for SIGTERM/SIGINT without ever exiting on its own.
pub async fn attach(rt: &RuntimeDir, port: u16) -> anyhow::Result<()> {
    let (ep, token) = endpoint_and_token(rt)?;
    if ep.port != port {
        bail!(
            "gents-desktopd listens on port {} but attach was asked for port {port}; set GENTS_DESKTOP_PORT to the same value for the daemon and the pack",
            ep.port
        );
    }
    let hello: HelloResponse = client::post(
        &ep.url,
        desktop_core::protocol::paths::HELLO,
        &token,
        &HelloRequest {
            protocol: PROTOCOL_VERSION,
            client: "gents-desktopd attach".into(),
            client_version: DAEMON_VERSION.into(),
        },
        CALL_TIMEOUT,
    )
    .await
    .context("gents-desktopd is not answering")?;
    check_protocol(hello.protocol)?;
    let line = AttachLine {
        url: ep.url,
        token,
        protocol: hello.protocol,
        version: hello.daemon_version,
    };
    let mut out = std::io::stdout().lock();
    writeln!(out, "{}", serde_json::to_string(&line)?)?;
    out.flush()?;
    drop(out);
    shutdown_signal().await;
    Ok(())
}

fn status_word(s: CheckStatus) -> &'static str {
    match s {
        CheckStatus::Ok => "ok",
        CheckStatus::Warn => "warn",
        CheckStatus::Fail => "FAIL",
        CheckStatus::Skipped => "skip",
    }
}

/// Human-readable `doctor` output.
pub fn format_doctor(d: &DoctorResponse) -> String {
    let width = d.checks.iter().map(|c| c.name.len()).max().unwrap_or(0);
    let mut out = format!(
        "gents-desktopd {} · backend {}\n",
        d.daemon_version, d.backend
    );
    for c in &d.checks {
        let _ = writeln!(
            out,
            "[{:>4}] {:width$}  {}",
            status_word(c.status),
            c.name,
            c.detail
        );
    }
    out
}

/// Human-readable `status` output.
pub fn format_status(s: &StatusResponse) -> String {
    format!(
        "{} · generation {} · {} · gents-desktopd {}\n",
        serde_json::to_value(s.state)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default(),
        s.generation,
        if s.locked { "locked" } else { "unlocked" },
        s.daemon_version
    )
}

/// Human-readable `stop` output.
pub fn format_stop(s: &StopResponse) -> String {
    format!(
        "stopped: generation is now {}{}\n",
        s.generation,
        if s.cancelled {
            " (cancelled in-flight work)"
        } else {
            ""
        }
    )
}

/// Human-readable `windows` output.
pub fn format_windows(w: &WindowsResponse) -> String {
    let mut out = String::new();
    for m in &w.monitors {
        let g = m.geometry;
        let _ = writeln!(
            out,
            "monitor {} {}x{}+{}+{} scale {} · workspace {}{}",
            m.name,
            g.w,
            g.h,
            g.x,
            g.y,
            m.scale,
            m.active_workspace,
            if m.focused { " · focused" } else { "" }
        );
    }
    let ws: Vec<String> = w
        .workspaces
        .iter()
        .map(|s| {
            format!(
                "{}({}{})",
                s.name,
                s.windows,
                if s.visible { ",visible" } else { "" }
            )
        })
        .collect();
    let _ = writeln!(out, "workspaces {}", ws.join(" "));
    for win in &w.windows {
        let g = win.geometry;
        let _ = writeln!(
            out,
            "{:<5} {:<16} {:<20} {}x{}+{}+{}{}  {}",
            win.id.to_string(),
            win.workspace,
            win.class,
            g.w,
            g.h,
            g.x,
            g.y,
            if win.focused { " *" } else { "" },
            desktop_core::grammar::quote(&win.title)
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use desktop_core::protocol::{DaemonState, DoctorCheck, WindowInfo};
    use desktop_core::{Rect, WindowRef};

    #[test]
    fn human_output() {
        let d = DoctorResponse {
            daemon_version: "0.1.0".into(),
            backend: "hyprland".into(),
            checks: vec![DoctorCheck {
                name: "a11y".into(),
                status: CheckStatus::Fail,
                detail: "off".into(),
            }],
        };
        assert!(format_doctor(&d).contains("[FAIL] a11y  off"));
        let s = StatusResponse {
            state: DaemonState::PromptPending,
            generation: 2,
            mode: None,
            since_ms: None,
            locked: true,
            daemon_version: "0.1.0".into(),
            recording: None,
        };
        assert_eq!(
            format_status(&s),
            "prompt_pending · generation 2 · locked · gents-desktopd 0.1.0\n"
        );
        let w = WindowsResponse {
            generation: 0,
            monitors: vec![],
            workspaces: vec![],
            windows: vec![WindowInfo {
                id: WindowRef::new(3).unwrap(),
                address: "0x1".into(),
                pid: 1,
                class: "foot".into(),
                title: "a \"b\"\n".into(),
                workspace: "4".into(),
                monitor: "eDP-1".into(),
                geometry: Rect::new(1, 2, 3, 4),
                focused: true,
                a11y: false,
                toplevel_id: None,
                focus_rank: None,
            }],
        };
        let out = format_windows(&w);
        assert!(out.contains("w3 ") && out.contains("3x4+1+2 *"), "{out}");
        assert_eq!(out.lines().count(), 2, "titles cannot break lines: {out}");
    }
}
