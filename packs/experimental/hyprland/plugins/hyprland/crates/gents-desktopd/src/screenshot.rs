//! `/v1/screenshot`: one saved, full-resolution PNG of a window or output.
//!
//! It reuses the recording code: the same target resolution, policy
//! ([`desktop_core::policy::capture_verdict`] with
//! `screenshot_outside_agent_workspace`), desktop prompt and file naming.
//! A window on the agent workspace is saved without asking; any other window
//! and every output ask the operator first; deny-listed windows (and outputs
//! showing one) are never captured; nothing is captured while locked. The
//! capture is the per-window toplevel capture (hidden workspaces included),
//! so the operator's view never switches.
//!
//! Files: `$XDG_PICTURES_DIR/gents/gents-YYYYmmdd-HHMMSS-<target>.png`
//! (`~/Pictures/gents/` by default; `--pictures-dir` /
//! `GENTS_DESKTOP_PICTURES_DIR` override), mode 0600, directory 0700. The
//! reply carries a downscaled JPEG preview (at most 1280 px) so the agent sees
//! what it saved. Logs carry the target, the path and the size only.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

use axum::http::StatusCode;
use backend_wayland::encode::{self, CaptureOpts};
use backend_wayland::{CaptureTarget, RawImage};
use desktop_backend::BackendError;
use desktop_core::AgentWorkspace;
use desktop_core::policy::CaptureKind;
use desktop_core::protocol::{
    CheckStatus, DoctorCheck, ErrorCode, ImagePayload, RecordTarget, ScreenshotResponse,
};

use crate::record::{CaptureSubject, PromptCtx, Watch, authorize, err, resolve};
use crate::server::ApiError;

/// Where screenshots go instead of `$XDG_PICTURES_DIR/gents/`.
pub const ENV_PICTURES_DIR: &str = "GENTS_DESKTOP_PICTURES_DIR";
/// Width of the preview returned to the agent.
pub const PREVIEW_MAX_WIDTH: u32 = 1280;

/// Captures one full-resolution frame (blocking; called from `spawn_blocking`).
pub trait StillCapture: Send + Sync + 'static {
    /// The pixels of `subject` at native resolution.
    fn capture_raw(&self, subject: &CaptureSubject) -> Result<RawImage, BackendError>;
}

impl StillCapture for crate::observe::WaylandCapture {
    fn capture_raw(&self, subject: &CaptureSubject) -> Result<RawImage, BackendError> {
        let c = self.capturer().map_err(crate::observe::capture_error)?;
        let target = match subject {
            CaptureSubject::Toplevel(id) => CaptureTarget::Toplevel(id.clone()),
            CaptureSubject::Output(name) => CaptureTarget::Output(name.clone()),
        };
        c.capture_raw(target).map_err(crate::observe::capture_error)
    }
}

/// The PNG and the preview of one capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Encoded {
    /// PNG bytes (native resolution, upright).
    pub png: Vec<u8>,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
    /// JPEG preview, at most [`PREVIEW_MAX_WIDTH`] wide.
    pub preview: ImagePayload,
}

/// Encodes `raw` as the saved PNG plus the agent's preview.
pub fn encode_shot(raw: &RawImage) -> Result<Encoded, String> {
    let png = encode::encode_png(raw).map_err(|e| e.to_string())?;
    let jpeg = encode::encode(
        raw,
        &CaptureOpts {
            max_width: PREVIEW_MAX_WIDTH,
            ..CaptureOpts::default()
        },
    )
    .map_err(|e| e.to_string())?;
    Ok(Encoded {
        png: png.png,
        width: png.width,
        height: png.height,
        preview: ImagePayload {
            mime: "image/jpeg".into(),
            width: jpeg.width,
            height: jpeg.height,
            data_base64: base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                &jpeg.jpeg,
            ),
        },
    })
}

/// Writes `png` as a new 0600 file named for `file_label` in `dir` (0700
/// when created); returns the path and the size.
pub fn save(dir: &std::path::Path, file_label: &str, png: &[u8]) -> Result<(PathBuf, u64), String> {
    recorder::paths::ensure_dir(dir)
        .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let name = recorder::paths::file_name(&recorder::paths::local_stamp(), file_label, "png");
    let (path, mut file) = recorder::paths::create_file(dir, &name)
        .map_err(|e| format!("cannot create a file in {}: {e}", dir.display()))?;
    if let Err(e) = file.write_all(png).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err(format!("cannot write {}: {e}", path.display()));
    }
    Ok((path, png.len() as u64))
}

/// Saved screenshots.
#[derive(Default)]
pub struct Screenshots {
    dir_override: Option<PathBuf>,
    capture: Option<Arc<dyn StillCapture>>,
}

impl Screenshots {
    /// Screenshots over `capture` (`None`: unavailable), saved in
    /// `dir_override` or `$XDG_PICTURES_DIR/gents/`.
    pub fn new(dir_override: Option<PathBuf>, capture: Option<Arc<dyn StillCapture>>) -> Self {
        Self {
            dir_override: dir_override
                .map(|d| std::path::absolute(&d).unwrap_or(d))
                .filter(|d| !d.as_os_str().is_empty()),
            capture,
        }
    }

    /// Where screenshots go.
    pub fn dir(&self) -> Option<PathBuf> {
        recorder::paths::screenshots_dir(self.dir_override.as_deref())
    }

    /// Doctor line: where files go.
    pub fn doctor(&self) -> DoctorCheck {
        let dir = self
            .dir()
            .map_or_else(|| "(no home directory)".into(), |d| d.display().to_string());
        match self.capture {
            Some(_) => desktop_backend::check(
                "screenshots",
                CheckStatus::Ok,
                format!(
                    "op=screenshot saves full-resolution PNGs to {dir} (the agent gets a preview)"
                ),
            ),
            None => desktop_backend::check(
                "screenshots",
                CheckStatus::Skipped,
                "no capture backend in this daemon",
            ),
        }
    }

    /// Takes and saves one screenshot (see the module docs).
    pub async fn take(
        &self,
        watch: &Watch,
        prompt: Option<&PromptCtx<'_>>,
        agent: &AgentWorkspace,
        target: RecordTarget,
    ) -> Result<ScreenshotResponse, ApiError> {
        let capture = self.capture.clone().ok_or_else(|| {
            err(
                StatusCode::SERVICE_UNAVAILABLE,
                ErrorCode::Unavailable,
                "screenshots are not available in this daemon (no capture backend)",
            )
        })?;
        let generation = watch.latch.current();
        let stopped = || watch.latch.current() != generation;
        let desktop = watch.compositor.desktop().await?;
        let r = resolve(&desktop, &target, agent, CaptureKind::Screenshot)?;
        let what = r.prompt(format!("save a screenshot of {}", r.label));
        authorize(
            CaptureKind::Screenshot,
            r.verdict,
            watch.locked().await,
            prompt,
            &what,
            &stopped,
        )
        .await?;
        if stopped() {
            return Err(err(
                StatusCode::CONFLICT,
                ErrorCode::Denied,
                "stopped: stop was called before the screenshot was taken",
            ));
        }
        if watch.locked().await {
            return Err(err(
                StatusCode::CONFLICT,
                ErrorCode::Locked,
                "the session is locked; nothing is captured while it is",
            ));
        }
        let internal = |m: String| err(StatusCode::INTERNAL_SERVER_ERROR, ErrorCode::Internal, m);
        let dir = self
            .dir()
            .ok_or_else(|| internal("no pictures directory (HOME is not set)".into()))?;
        let (subject, file_label) = (r.subject.clone(), r.file_label.clone());
        let (path, bytes, enc) = tokio::task::spawn_blocking(move || {
            let raw = capture.capture_raw(&subject).map_err(|e| {
                err(
                    StatusCode::BAD_GATEWAY,
                    ErrorCode::Unavailable,
                    format!("cannot capture: {e}"),
                )
            })?;
            let enc = encode_shot(&raw).map_err(internal)?;
            let (path, bytes) = save(&dir, &file_label, &enc.png).map_err(internal)?;
            Ok::<_, ApiError>((path, bytes, enc))
        })
        .await
        .map_err(|e| internal(e.to_string()))??;
        tracing::info!(
            target = %r.label,
            path = %path.display(),
            width = enc.width,
            height = enc.height,
            bytes,
            "screenshot saved"
        );
        Ok(ScreenshotResponse {
            path: path.display().to_string(),
            width: enc.width,
            height: enc.height,
            bytes,
            target: r.label,
            preview: Some(enc.preview),
        })
    }
}

#[cfg(test)]
mod tests;
