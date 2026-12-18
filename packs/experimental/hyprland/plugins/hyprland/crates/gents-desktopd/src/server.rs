//! The loopback HTTP API (design §7). Every endpoint is `POST`, takes and
//! returns `desktop-core` protocol types, and requires the Bearer token.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use desktop_backend::{
    Accessibility, BackendError, Compositor, ConfirmPrompt, PilotInput, SessionProbe, WindowCapture,
};
use desktop_core::protocol::{
    ActRequest, ActResponse, DaemonState, DoctorRequest, DoctorResponse, ErrorBody, ErrorCode,
    HelloRequest, HelloResponse, ObserveRequest, ObserveResponse, PROTOCOL_VERSION, RecordAction,
    RecordRequest, RecordResponse, ScreenshotRequest, ScreenshotResponse, StatusRequest,
    StatusResponse, StopRequest, StopResponse, WindowsRequest, WindowsResponse, check_protocol,
    paths,
};
use desktop_core::snapshot::StopLatch;
use serde::Serialize;
use serde::de::DeserializeOwned;
use subtle::ConstantTimeEq;

/// The daemon package version.
pub const DAEMON_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Shared server state.
pub struct AppState {
    /// Window-management backend.
    pub compositor: Arc<dyn Compositor>,
    /// Session probe (D-Bus, a11y, logind).
    pub session: Arc<dyn SessionProbe>,
    /// Stop generation shared with in-flight work and recordings.
    pub latch: Arc<StopLatch>,
    /// Window capture (`None` without a Wayland session).
    pub capture: Option<Arc<dyn WindowCapture>>,
    /// Accessibility (`None` without a session bus).
    pub a11y: Option<Arc<dyn Accessibility>>,
    /// Snapshots taken by `observe`.
    pub snapshots: crate::observe::Snapshots,
    /// Confirmation prompt (`None`: confirmations answer `needs_confirmation`).
    pub prompt: Option<Arc<dyn ConfirmPrompt>>,
    /// Virtual input for pilot mode (`None`: pilot input lines fail `input_unavailable`).
    pub input: Option<Arc<dyn PilotInput>>,
    /// In-flight `act` calls and the prompt slot.
    pub activity: crate::act::Activity,
    /// Installed applications for `launch`.
    pub apps: crate::apps::Apps,
    /// File managers and `browse` folders.
    pub files: crate::files::Files,
    /// `act` timing.
    pub act_config: crate::act::ActConfig,
    /// The agent workspace and follow view.
    pub view: crate::view::View,
    /// Screen recordings.
    pub recordings: crate::record::Recordings,
    /// Saved screenshots.
    pub screenshots: crate::screenshot::Screenshots,
    token: String,
    started_ms: u64,
}

impl AppState {
    /// New state accepting `token`.
    pub fn new(
        compositor: Arc<dyn Compositor>,
        session: Arc<dyn SessionProbe>,
        token: String,
    ) -> Self {
        Self {
            compositor,
            session,
            latch: Arc::new(StopLatch::new()),
            capture: None,
            a11y: None,
            snapshots: crate::observe::Snapshots::default(),
            prompt: None,
            input: None,
            activity: crate::act::Activity::default(),
            apps: crate::apps::Apps::from_env(),
            files: crate::files::Files::from_env(|k| std::env::var(k).ok()),
            act_config: crate::act::ActConfig::default(),
            view: crate::view::View::default(),
            recordings: crate::record::Recordings::default(),
            screenshots: crate::screenshot::Screenshots::default(),
            token,
            started_ms: now_ms(),
        }
    }

    /// Adds the observe backends.
    pub fn with_observe(
        mut self,
        capture: Option<Arc<dyn WindowCapture>>,
        a11y: Option<Arc<dyn Accessibility>>,
    ) -> Self {
        self.capture = capture;
        self.a11y = a11y;
        self
    }

    /// Adds the confirmation prompt.
    pub fn with_prompt(mut self, prompt: Option<Arc<dyn ConfirmPrompt>>) -> Self {
        self.prompt = prompt;
        self
    }

    /// Adds pilot virtual input.
    pub fn with_input(mut self, input: Option<Arc<dyn PilotInput>>) -> Self {
        self.input = input;
        self
    }

    /// Replaces the application index used by `launch`.
    pub fn with_apps(mut self, apps: crate::apps::Apps) -> Self {
        self.apps = apps;
        self
    }

    /// Replaces the file-manager knowledge used by `browse` and the policy.
    pub fn with_files(mut self, files: crate::files::Files) -> Self {
        self.files = files;
        self
    }

    /// Replaces the `act` timing.
    pub fn with_act_config(mut self, config: crate::act::ActConfig) -> Self {
        self.act_config = config;
        self
    }

    /// Replaces the agent workspace and follow setting.
    pub fn with_view(mut self, view: crate::view::View) -> Self {
        self.view = view;
        self
    }

    /// Replaces the recorder.
    pub fn with_recordings(mut self, recordings: crate::record::Recordings) -> Self {
        self.recordings = recordings;
        self
    }

    /// Replaces the screenshot saver.
    pub fn with_screenshots(mut self, screenshots: crate::screenshot::Screenshots) -> Self {
        self.screenshots = screenshots;
        self
    }

    /// What a recording's supervisor watches.
    pub fn record_watch(&self) -> crate::record::Watch {
        crate::record::Watch {
            compositor: Arc::clone(&self.compositor),
            session: Arc::clone(&self.session),
            latch: Arc::clone(&self.latch),
        }
    }

    /// Constant-time token check.
    pub fn token_matches(&self, presented: &str) -> bool {
        // Lengths are public (fixed 64 hex chars); contents are compared in constant time.
        presented.len() == self.token.len()
            && bool::from(presented.as_bytes().ct_eq(self.token.as_bytes()))
    }

    /// Lock state: compositor first, then the session (logind); unknown is unlocked.
    pub async fn locked(&self) -> bool {
        let probe = async {
            match self.compositor.locked().await {
                Some(l) => Some(l),
                None => self.session.locked().await,
            }
        };
        tokio::time::timeout(Duration::from_secs(1), probe)
            .await
            .ok()
            .flatten()
            .unwrap_or(false)
    }
}

/// Wall clock in ms since the Unix epoch.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// An error response carrying a protocol [`ErrorBody`].
#[derive(Debug)]
pub struct ApiError(StatusCode, ErrorBody);

impl ApiError {
    /// Builds an error.
    pub fn new(status: StatusCode, code: ErrorCode, message: impl Into<String>) -> Self {
        Self(
            status,
            ErrorBody {
                code,
                message: message.into(),
            },
        )
    }
}

impl ApiError {
    /// HTTP status.
    pub fn status(&self) -> StatusCode {
        self.0
    }

    /// Error body.
    pub fn body(&self) -> &ErrorBody {
        &self.1
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(self.1)).into_response()
    }
}

impl From<BackendError> for ApiError {
    fn from(e: BackendError) -> Self {
        let (status, code) = match e {
            BackendError::Unavailable(_) => {
                (StatusCode::SERVICE_UNAVAILABLE, ErrorCode::Unavailable)
            }
            BackendError::Invalid(_) => (StatusCode::BAD_REQUEST, ErrorCode::BadRequest),
            BackendError::Unsupported(_) => {
                (StatusCode::NOT_IMPLEMENTED, ErrorCode::NotImplemented)
            }
            BackendError::Compositor(_) => (StatusCode::BAD_GATEWAY, ErrorCode::Internal),
            BackendError::NotFound(_) => (StatusCode::NOT_FOUND, ErrorCode::NotFound),
            BackendError::Unreachable(_) => (StatusCode::BAD_REQUEST, ErrorCode::BadRequest),
        };
        Self::new(status, code, e.to_string())
    }
}

type ApiResult<T> = Result<Json<T>, ApiError>;

/// Parses a request body; an empty body counts as `{}`.
fn body<T: DeserializeOwned>(bytes: &Bytes) -> Result<T, ApiError> {
    let raw: &[u8] = if bytes.iter().all(u8::is_ascii_whitespace) {
        b"{}"
    } else {
        bytes
    };
    serde_json::from_slice(raw).map_err(|e| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::BadRequest,
            format!("invalid request body: {e}"),
        )
    })
}

/// Builds the router with Bearer auth on every route (including unknown paths).
pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route(paths::HELLO, post(hello))
        .route(paths::DOCTOR, post(doctor))
        .route(paths::WINDOWS, post(windows))
        .route(paths::STATUS, post(status))
        .route(paths::STOP, post(stop))
        .route(paths::OBSERVE, post(observe))
        .route(paths::ACT, post(act))
        .route(paths::RECORD, post(record))
        .route(paths::SCREENSHOT, post(screenshot))
        .fallback(|| async {
            ApiError::new(
                StatusCode::NOT_FOUND,
                ErrorCode::NotFound,
                "unknown endpoint",
            )
        })
        .layer(middleware::from_fn_with_state(state.clone(), auth))
        .with_state(state)
}

async fn auth(State(st): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    let ok = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|t| st.token_matches(t.trim()));
    if ok {
        next.run(req).await
    } else {
        let mut resp = ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthorized,
            "missing or invalid bearer token (see $XDG_RUNTIME_DIR/gents-desktop/token)",
        )
        .into_response();
        resp.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            header::HeaderValue::from_static("Bearer"),
        );
        resp
    }
}

async fn hello(State(st): State<Arc<AppState>>, bytes: Bytes) -> ApiResult<HelloResponse> {
    let req: HelloRequest = body(&bytes)?;
    check_protocol(req.protocol).map_err(|e| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::UnsupportedProtocol,
            e.to_string(),
        )
    })?;
    tracing::debug!(client = %req.client, version = %req.client_version, "hello");
    Ok(Json(HelloResponse {
        protocol: PROTOCOL_VERSION,
        daemon_version: DAEMON_VERSION.to_owned(),
        backend: st.compositor.name().to_owned(),
        compositor_version: st.compositor.version().await.ok(),
    }))
}

async fn doctor(State(st): State<Arc<AppState>>, bytes: Bytes) -> ApiResult<DoctorResponse> {
    let DoctorRequest {} = body(&bytes)?;
    let (mut checks, session, recording) = tokio::join!(
        st.compositor.doctor(),
        st.session.doctor(),
        st.recordings.doctor()
    );
    checks.push(view_check(&st.view));
    checks.extend(session);
    checks.push(recording);
    checks.push(st.screenshots.doctor());
    checks.push(st.files.doctor(&st.apps));
    Ok(Json(DoctorResponse {
        daemon_version: DAEMON_VERSION.to_owned(),
        backend: st.compositor.name().to_owned(),
        checks,
    }))
}

/// Doctor line for the agent workspace and follow setting.
fn view_check(v: &crate::view::View) -> desktop_core::protocol::DoctorCheck {
    let agent = v.agent();
    let detail = match (agent.is_special(), v.follow()) {
        (false, true) => format!(
            "agent workspace {agent} is a normal workspace in the bar; act switches the operator's view to it and leaves it there ({} to change, {}=0 to stay silent)",
            crate::view::ENV_AGENT_WORKSPACE,
            crate::view::ENV_FOLLOW
        ),
        (false, false) => format!(
            "agent workspace {agent} is a normal workspace in the bar; follow is off ({}=0), so the agent works there without switching the operator's view",
            crate::view::ENV_FOLLOW
        ),
        (true, true) => format!(
            "agent workspace {agent} is hidden; act shows it and leaves it shown ({}=0 to keep it hidden)",
            crate::view::ENV_FOLLOW
        ),
        (true, false) => format!(
            "agent workspace {agent} is hidden and follow is off: the agent works silently (SUPER+CTRL+ALT+G shows it with the snippet)"
        ),
    };
    desktop_backend::check(
        "agent_view",
        desktop_core::protocol::CheckStatus::Ok,
        detail,
    )
}

async fn windows(State(st): State<Arc<AppState>>, bytes: Bytes) -> ApiResult<WindowsResponse> {
    let req: WindowsRequest = body(&bytes)?;
    let mut d = st.compositor.desktop().await?;
    if let Some(ws) = &req.workspace {
        d.filter_workspace(ws);
    }
    Ok(Json(WindowsResponse {
        generation: st.latch.current(),
        monitors: d.monitors,
        workspaces: d.workspaces,
        windows: d.windows,
    }))
}

async fn observe(State(st): State<Arc<AppState>>, bytes: Bytes) -> ApiResult<ObserveResponse> {
    let req: ObserveRequest = body(&bytes)?;
    req.validate()
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::BadRequest, e))?;
    if st.locked().await {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Locked,
            "the session is locked; nothing is observed while it is",
        ));
    }
    let generation = st.latch.current();
    let desktop = st.compositor.desktop().await?;
    let window = crate::observe::pick_window(&desktop.windows, req.window, st.view.agent())?;
    crate::observe::check_observable(&window)?;
    let scale = desktop
        .monitors
        .iter()
        .find(|m| m.name == window.monitor)
        .map_or(1.0, |m| m.scale);
    let deps = crate::observe::ObserveDeps {
        capture: st.capture.as_deref(),
        a11y: st.a11y.as_deref(),
        snapshots: &st.snapshots,
    };
    let resp = crate::observe::observe(deps, &req, window, scale, generation, now_ms()).await?;
    tracing::info!(
        window = %resp.window.id,
        snapshot = %resp.snapshot.id,
        elements = resp.elements.len(),
        image = resp.image.is_some(),
        "observe"
    );
    Ok(Json(resp))
}

async fn act(State(st): State<Arc<AppState>>, bytes: Bytes) -> ApiResult<ActResponse> {
    let req: ActRequest = body(&bytes)?;
    if st.locked().await {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Locked,
            "the session is locked; nothing runs while it is",
        ));
    }
    // Run the batch in its own task: a client that disconnects must not
    // cancel it half-way, because the pilot restore guard runs at its end.
    let task = tokio::spawn(async move {
        let deps = crate::act::ActDeps {
            compositor: st.compositor.as_ref(),
            a11y: st.a11y.as_deref(),
            prompt: st.prompt.as_deref(),
            input: st.input.as_deref(),
            session: Some(st.session.as_ref()),
            snapshots: &st.snapshots,
            latch: &st.latch,
            activity: &st.activity,
            apps: &st.apps,
            files: &st.files,
            view: &st.view,
            config: st.act_config,
            now_ms,
            recorder: st
                .recordings
                .pilot_enabled()
                .then(|| crate::act::PilotRecorder {
                    recordings: &st.recordings,
                    watch: st.record_watch(),
                }),
        };
        crate::act::act(&deps, &req).await
    });
    let resp = task.await.map_err(|e| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            format!("act failed: {e}"),
        )
    })??;
    tracing::info!(mode = %resp.mode, status = ?resp.status, lines = resp.results.len(), "act");
    Ok(Json(resp))
}

async fn status(State(st): State<Arc<AppState>>, bytes: Bytes) -> ApiResult<StatusResponse> {
    let StatusRequest {} = body(&bytes)?;
    let (state, mode, since_ms) = match st.activity.status() {
        Some((state, mode, since)) => (state, Some(mode), Some(since)),
        None => (DaemonState::Idle, None, Some(st.started_ms)),
    };
    Ok(Json(StatusResponse {
        state,
        generation: st.latch.current(),
        mode,
        since_ms,
        locked: st.locked().await,
        daemon_version: DAEMON_VERSION.to_owned(),
        recording: st.recordings.status(),
    }))
}

async fn stop(State(st): State<Arc<AppState>>, bytes: Bytes) -> ApiResult<StopResponse> {
    let req: StopRequest = body(&bytes)?;
    let generation = st.latch.stop();
    // The supervisor also sees the new generation; this just ends it sooner.
    let recording = st.recordings.signal(recorder::EndReason::Stopped);
    let cancelled = st.activity.in_flight() || recording;
    tracing::info!(
        generation,
        cancelled,
        reason = req.reason.as_deref().unwrap_or("-"),
        "stop"
    );
    Ok(Json(StopResponse {
        generation,
        cancelled,
    }))
}

async fn record(State(st): State<Arc<AppState>>, bytes: Bytes) -> ApiResult<RecordResponse> {
    let req: RecordRequest = body(&bytes)?;
    req.validate()
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::BadRequest, e))?;
    match req.action {
        RecordAction::Status => Ok(Json(RecordResponse {
            recording: st.recordings.status(),
            result: st.recordings.last().map(|f| f.result.clone()),
            sheet: None,
        })),
        RecordAction::Start => {
            if st.locked().await {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    ErrorCode::Locked,
                    "the session is locked; nothing is recorded while it is",
                ));
            }
            // Own task: a client that disconnects during the prompt must not
            // leave the slot half-reserved.
            let task = tokio::spawn(async move {
                let prompt = crate::record::PromptCtx {
                    prompt: st.prompt.as_deref(),
                    activity: &st.activity,
                    timeout: st.act_config.prompt_timeout,
                    now_ms,
                };
                st.recordings
                    .start(
                        &st.record_watch(),
                        Some(&prompt),
                        st.view.agent(),
                        crate::record::StartRequest {
                            target: req.target.clone().unwrap_or_default(),
                            fps: req.fps_or_default(),
                            max_secs: req.max_secs_or_default(),
                            pilot: false,
                        },
                    )
                    .await
            });
            let (_, status) = task.await.map_err(|e| {
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    ErrorCode::Internal,
                    format!("record failed: {e}"),
                )
            })??;
            Ok(Json(RecordResponse {
                recording: Some(status),
                result: None,
                sheet: None,
            }))
        }
        RecordAction::Stop => {
            let st2 = Arc::clone(&st);
            let done = tokio::spawn(async move {
                st2.recordings
                    .stop(recorder::EndReason::StopRequested)
                    .await
            })
            .await
            .ok()
            .flatten();
            match done {
                Some(f) => Ok(Json(RecordResponse {
                    recording: st.recordings.status(),
                    result: Some(f.result.clone()),
                    sheet: f.sheet.clone(),
                })),
                None => Err(ApiError::new(
                    StatusCode::NOT_FOUND,
                    ErrorCode::NotFound,
                    "nothing is being recorded, and nothing was recorded since the daemon started",
                )),
            }
        }
    }
}

async fn screenshot(
    State(st): State<Arc<AppState>>,
    bytes: Bytes,
) -> ApiResult<ScreenshotResponse> {
    let req: ScreenshotRequest = body(&bytes)?;
    if st.locked().await {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Locked,
            "the session is locked; nothing is captured while it is",
        ));
    }
    // Own task, like record: a disconnect during the prompt cancels nothing half-way.
    let task = tokio::spawn(async move {
        let prompt = crate::record::PromptCtx {
            prompt: st.prompt.as_deref(),
            activity: &st.activity,
            timeout: st.act_config.prompt_timeout,
            now_ms,
        };
        st.screenshots
            .take(
                &st.record_watch(),
                Some(&prompt),
                st.view.agent(),
                req.target.unwrap_or_default(),
            )
            .await
    });
    let resp = task.await.map_err(|e| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            format!("screenshot failed: {e}"),
        )
    })??;
    Ok(Json(resp))
}

/// Serializes `v` as one compact JSON line (for the CLI).
pub fn json_line<T: Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_else(|e| format!("{{\"error\":{:?}}}", e.to_string()))
}
