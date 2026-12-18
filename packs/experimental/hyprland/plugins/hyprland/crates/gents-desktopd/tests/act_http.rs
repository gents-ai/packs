//! `/v1/act` through the router: fake compositor, fake accessibility with a
//! stored snapshot, scripted prompt. Covers request validation, dry run,
//! assist execution, status while prompting, and stop cancelling an act.

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use axum::http::StatusCode;
use desktop_backend::{
    Accessibility, BackendError, Compositor, ConfirmPrompt, Desktop, ElementAction, ElementTree,
    PromptOutcome, PromptRequest, SessionProbe,
};
use desktop_core::grammar::Chord;
use desktop_core::protocol::WorkspaceInfo;
use desktop_core::protocol::{
    ActRequest, ActResponse, ActStatus, DaemonState, DoctorCheck, Element, ElementRef, ErrorCode,
    LineStatus, Mode, Snapshot, StatusRequest, StatusResponse, StopRequest, StopResponse,
    WindowInfo, codes, paths,
};
use desktop_core::snapshot::{ElementIdentity, StoredSnapshot};
use desktop_core::{Rect, WindowRef};
use gents_desktopd::act::ActConfig;
use gents_desktopd::apps::Apps;
use gents_desktopd::client::{ClientError, post};
use gents_desktopd::server::{AppState, router};

const T: Duration = Duration::from_secs(10);
const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn window() -> WindowInfo {
    WindowInfo {
        id: WindowRef::new(2).unwrap(),
        address: "0x2".into(),
        pid: 102,
        class: "org.gnome.Papers".into(),
        title: "Document Viewer".into(),
        // The default agent workspace (named, visible: the operator watches).
        workspace: "gents".into(),
        monitor: "eDP-1".into(),
        geometry: Rect::new(0, 0, 875, 600),
        focused: false,
        a11y: true,
        toplevel_id: None,
        focus_rank: None,
    }
}

fn elements() -> Vec<Element> {
    let e = |n: u32, name: &str| Element {
        id: ElementRef::new(n).unwrap(),
        role: "push button".into(),
        name: name.into(),
        value: None,
        states: vec![],
        bounds: Rect::new(10, 10 * n as i32, 40, 20),
        actions: vec!["press".into()],
    };
    vec![e(1, "Main Menu"), e(2, "Delete")]
}

struct Comp {
    log: Mutex<Vec<String>>,
}

#[async_trait]
impl Compositor for Comp {
    fn name(&self) -> &'static str {
        "fake"
    }
    async fn version(&self) -> Result<String, BackendError> {
        Ok("0".into())
    }
    async fn desktop(&self) -> Result<Desktop, BackendError> {
        Ok(Desktop {
            workspaces: vec![WorkspaceInfo {
                name: "gents".into(),
                monitor: "eDP-1".into(),
                windows: 1,
                visible: true,
            }],
            windows: vec![window()],
            ..Desktop::default()
        })
    }
    async fn binds(&self) -> Result<Vec<Chord>, BackendError> {
        Ok(vec![])
    }
    async fn doctor(&self) -> Vec<DoctorCheck> {
        vec![]
    }
    async fn close_window(&self, address: &str) -> Result<(), BackendError> {
        self.log.lock().unwrap().push(format!("close {address}"));
        Ok(())
    }
}

struct Unlocked;

#[async_trait]
impl SessionProbe for Unlocked {
    async fn locked(&self) -> Option<bool> {
        Some(false)
    }
    async fn doctor(&self) -> Vec<DoctorCheck> {
        vec![]
    }
}

struct A11y {
    performed: Mutex<Vec<String>>,
}

#[async_trait]
impl Accessibility for A11y {
    async fn enabled(&self) -> Option<bool> {
        Some(true)
    }
    async fn walk(
        &self,
        _: &str,
        _: &WindowInfo,
        _: usize,
    ) -> Result<Option<ElementTree>, BackendError> {
        Ok(None)
    }
    fn retain(&self, _: &(dyn Fn(&str) -> bool + Sync)) {}
    async fn identity(
        &self,
        _: &str,
        element: ElementRef,
        window: &WindowInfo,
    ) -> Result<ElementIdentity, BackendError> {
        let e = elements()
            .into_iter()
            .find(|e| e.id == element)
            .ok_or_else(|| BackendError::NotFound("gone".into()))?;
        Ok(ElementIdentity::new(window, &e))
    }
    async fn perform(
        &self,
        _: &str,
        element: ElementRef,
        action: &ElementAction,
    ) -> Result<String, BackendError> {
        self.performed
            .lock()
            .unwrap()
            .push(format!("{} {element}", action.name()));
        Ok("action \"click\"".into())
    }
}

struct SlowAllow(Duration);

#[async_trait]
impl ConfirmPrompt for SlowAllow {
    async fn confirm(
        &self,
        _: &PromptRequest,
        _: Duration,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> PromptOutcome {
        let end = tokio::time::Instant::now() + self.0;
        while tokio::time::Instant::now() < end {
            if cancelled() {
                return PromptOutcome::Cancelled;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        PromptOutcome::Allow
    }
}

struct Server {
    url: String,
    state: Arc<AppState>,
    comp: Arc<Comp>,
    a11y: Arc<A11y>,
    snapshot: String,
}

async fn start(prompt_delay: Duration) -> Server {
    let comp = Arc::new(Comp {
        log: Mutex::new(vec![]),
    });
    let a11y = Arc::new(A11y {
        performed: Mutex::new(vec![]),
    });
    let state = AppState::new(comp.clone(), Arc::new(Unlocked), TOKEN.into())
        .with_observe(None, Some(a11y.clone()))
        .with_prompt(Some(Arc::new(SlowAllow(prompt_delay))))
        .with_apps(Apps::new(vec![], None))
        .with_act_config(ActConfig {
            poll: Duration::from_millis(10),
            ..ActConfig::default()
        });
    let snapshot = state.snapshots.next_id();
    let w = window();
    state.snapshots.insert(
        StoredSnapshot {
            snapshot: Snapshot {
                id: snapshot.clone(),
                window: w.id,
                generation: 0,
                created_ms: now(),
                ttl_ms: 300_000,
                image_map: None,
            },
            window: w,
            elements: elements(),
        },
        now(),
        0,
    );
    let state = Arc::new(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = router(state.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Server {
        url,
        state,
        comp,
        a11y,
        snapshot,
    }
}

fn act_req(lines: &[&str], mode: Mode, snapshot: Option<&str>) -> ActRequest {
    ActRequest {
        lines: lines.iter().map(|s| (*s).to_owned()).collect(),
        mode,
        snapshot: snapshot.map(str::to_owned),
        view: None,
    }
}

fn api_err(e: ClientError) -> (StatusCode, ErrorCode) {
    match e {
        ClientError::Api { status, body } => (status, body.code),
        other => panic!("expected an API error, got {other}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn act_validation_dry_run_and_assist() {
    let s = start(Duration::from_millis(10)).await;
    let snap = Some(s.snapshot.as_str());

    // Bad lines, missing snapshot, unknown fields: 400.
    for body in [
        serde_json::to_value(act_req(&["press #1", "bogus"], Mode::Assist, snap)).unwrap(),
        serde_json::to_value(act_req(&["press #1"], Mode::Assist, None)).unwrap(),
        serde_json::json!({"lines": ["wait 1"], "approve": true}),
        serde_json::json!({"lines": []}),
    ] {
        let e = post::<_, ActResponse>(&s.url, paths::ACT, TOKEN, &body, T)
            .await
            .unwrap_err();
        assert_eq!(
            api_err(e),
            (StatusCode::BAD_REQUEST, ErrorCode::BadRequest),
            "{body}"
        );
    }
    // Unknown snapshot: 409 stale_snapshot.
    let e = post::<_, ActResponse>(
        &s.url,
        paths::ACT,
        TOKEN,
        &act_req(&["press #1"], Mode::Assist, Some("s_00")),
        T,
    )
    .await
    .unwrap_err();
    assert_eq!(api_err(e), (StatusCode::CONFLICT, ErrorCode::StaleSnapshot));

    // Dry run: a plan, no side effects.
    let r: ActResponse = post(
        &s.url,
        paths::ACT,
        TOKEN,
        &act_req(&["press #1", "press #2", "close w2"], Mode::DryRun, snap),
        T,
    )
    .await
    .unwrap();
    assert_eq!(r.status, ActStatus::DryRun);
    let codes: Vec<_> = r.results.iter().map(|l| l.code.as_deref()).collect();
    assert_eq!(
        codes,
        [
            Some(codes::DRY_RUN),
            Some(codes::WOULD_CONFIRM),
            Some(codes::WOULD_CONFIRM)
        ]
    );
    assert!(s.a11y.performed.lock().unwrap().is_empty());

    // Assist: runs.
    let r: ActResponse = post(
        &s.url,
        paths::ACT,
        TOKEN,
        &act_req(&["press #1", "wait 10"], Mode::Assist, snap),
        T,
    )
    .await
    .unwrap();
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert_eq!(*s.a11y.performed.lock().unwrap(), ["press #1"]);
    assert_eq!(r.snapshot.as_deref(), snap);
    // Follow view (default): the agent workspace is already in view.
    let view = r.view.as_ref().unwrap();
    assert_eq!((view.switched, view.workspace.as_str()), (false, "gents"));

    // JSON wire shape.
    let v: serde_json::Value = post(
        &s.url,
        paths::ACT,
        TOKEN,
        &serde_json::json!({"lines": ["key ctrl+a"], "snapshot": s.snapshot}),
        T,
    )
    .await
    .unwrap();
    assert_eq!(v["status"], "denied");
    assert_eq!(v["mode"], "assist");
    assert_eq!(v["results"][0]["status"], "denied");
    assert_eq!(v["results"][0]["code"], "mode_not_allowed");
    assert_eq!(v["results"][0]["command"], "key ctrl+a");
    // `key` is not allowed in assist, so the batch does not follow.
    assert!(v.get("view").is_none(), "{v}");
    // Per-call `view`: background never reports a switch; follow does.
    for (view, reported) in [("background", false), ("follow", true)] {
        let v: serde_json::Value = post(
            &s.url,
            paths::ACT,
            TOKEN,
            &serde_json::json!({"lines": ["press #1"], "snapshot": s.snapshot, "view": view}),
            T,
        )
        .await
        .unwrap();
        assert_eq!(v["status"], "done", "{v}");
        assert_eq!(v.get("view").is_some(), reported, "{view}: {v}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_shows_the_prompt_and_stop_cancels_the_act() {
    let s = start(Duration::from_secs(20)).await;
    let url = s.url.clone();
    let snap = s.snapshot.clone();
    let running = tokio::spawn(async move {
        post::<_, ActResponse>(
            &url,
            paths::ACT,
            TOKEN,
            &act_req(&["close w2", "press #1"], Mode::Assist, Some(&snap)),
            T,
        )
        .await
        .unwrap()
    });
    let mut seen = None;
    for _ in 0..100 {
        let st: StatusResponse = post(&s.url, paths::STATUS, TOKEN, &StatusRequest {}, T)
            .await
            .unwrap();
        if st.state == DaemonState::PromptPending {
            seen = Some(st);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let st = seen.expect("status never showed prompt_pending");
    assert_eq!(st.mode, Some(Mode::Assist));

    let stop: StopResponse = post(&s.url, paths::STOP, TOKEN, &StopRequest::default(), T)
        .await
        .unwrap();
    assert!(stop.cancelled);
    let r = running.await.unwrap();
    assert_eq!(
        r.results
            .iter()
            .map(|l| (l.status, l.code.as_deref()))
            .collect::<Vec<_>>(),
        [
            (LineStatus::Skipped, Some(codes::STOPPED)),
            (LineStatus::Skipped, Some(codes::STOPPED)),
        ]
    );
    assert!(s.comp.log.lock().unwrap().is_empty());
    let st: StatusResponse = post(&s.url, paths::STATUS, TOKEN, &StatusRequest {}, T)
        .await
        .unwrap();
    assert_eq!((st.state, st.mode), (DaemonState::Idle, None));
    // Nothing in flight now.
    let stop: StopResponse = post(&s.url, paths::STOP, TOKEN, &StopRequest::default(), T)
        .await
        .unwrap();
    assert!(!stop.cancelled);
    assert!(!s.state.activity.in_flight());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acting_state_while_a_batch_runs() {
    let s = start(Duration::from_millis(10)).await;
    let url = s.url.clone();
    let running = tokio::spawn(async move {
        post::<_, ActResponse>(
            &url,
            paths::ACT,
            TOKEN,
            &act_req(&["wait 400"], Mode::Assist, None),
            T,
        )
        .await
        .unwrap()
    });
    tokio::time::sleep(Duration::from_millis(150)).await;
    let st: StatusResponse = post(&s.url, paths::STATUS, TOKEN, &StatusRequest {}, T)
        .await
        .unwrap();
    assert_eq!(
        (st.state, st.mode),
        (DaemonState::Acting, Some(Mode::Assist))
    );
    assert_eq!(running.await.unwrap().status, ActStatus::Done);
    // After Allow the close ran.
    let r: ActResponse = post(
        &s.url,
        paths::ACT,
        TOKEN,
        &act_req(&["close w2"], Mode::Assist, None),
        T,
    )
    .await
    .unwrap();
    assert_eq!(r.status, ActStatus::Done);
    assert_eq!(*s.comp.log.lock().unwrap(), ["close 0x2"]);
}

/// `browse` through the router: the dry run names the canonical folder and
/// the profile picked from the MIME cache (folio over disktree), refuses a
/// sensitive folder, asks for one outside `$HOME`; doctor reports it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn browse_dry_run_and_doctor_over_http() {
    use desktop_core::protocol::{CheckStatus, DoctorRequest, DoctorResponse};
    use gents_desktopd::files::Files;

    let t = tempfile::tempdir().unwrap();
    let apps_dir = t.path().join("applications");
    std::fs::create_dir_all(&apps_dir).unwrap();
    std::fs::write(
        apps_dir.join("folio.desktop"),
        "[Desktop Entry]\nType=Application\nName=Files\nExec=folio %U\nCategories=System;FileTools;FileManager;\nStartupWMClass=folio\n",
    )
    .unwrap();
    std::fs::write(
        apps_dir.join("disktree.desktop"),
        "[Desktop Entry]\nType=Application\nName=disktree\nExec=disktree %f\nCategories=System;Filesystem;\n",
    )
    .unwrap();
    std::fs::write(
        apps_dir.join("mimeinfo.cache"),
        "[MIME Cache]\ninode/directory=disktree.desktop;folio.desktop;\n",
    )
    .unwrap();
    let home = t.path().join("home");
    for d in ["Videos/gents", ".ssh"] {
        std::fs::create_dir_all(home.join(d)).unwrap();
    }
    let comp = Arc::new(Comp {
        log: Mutex::new(vec![]),
    });
    let state = Arc::new(
        AppState::new(comp.clone(), Arc::new(Unlocked), TOKEN.into())
            .with_apps(Apps::new(vec![apps_dir.clone()], None))
            .with_files(Files::new(
                Some(home.clone()),
                vec![],
                vec![apps_dir.join("mimeinfo.cache")],
                vec![],
            )),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = router(state);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let r: ActResponse = post(
        &url,
        paths::ACT,
        TOKEN,
        &act_req(
            &[
                "browse \"~/Videos/gents\"",
                "browse \"~/.ssh\"",
                "browse \"/\"",
            ],
            Mode::DryRun,
            None,
        ),
        T,
    )
    .await
    .unwrap();
    let gents = std::fs::canonicalize(home.join("Videos/gents")).unwrap();
    let gents = gents.to_str().unwrap();
    let got: Vec<_> = r
        .results
        .iter()
        .map(|l| (l.status, l.code.as_deref()))
        .collect();
    assert_eq!(
        got,
        [
            (LineStatus::Skipped, Some(codes::DRY_RUN)),
            (LineStatus::Denied, Some("sensitive_folder")),
            (LineStatus::Skipped, Some(codes::WOULD_CONFIRM)),
        ],
        "{r:?}"
    );
    assert!(
        r.results[0].detail.starts_with(&format!(
            "would browse {gents} with folio (folio.desktop) into "
        )),
        "{}",
        r.results[0].detail
    );
    assert!(r.results[2].detail.contains("browse_outside_home"));
    assert!(comp.log.lock().unwrap().is_empty());

    let d: DoctorResponse = post(&url, paths::DOCTOR, TOKEN, &DoctorRequest {}, T)
        .await
        .unwrap();
    let fm = d.checks.iter().find(|c| c.name == "file_manager").unwrap();
    assert_eq!(fm.status, CheckStatus::Ok);
    assert!(
        fm.detail.contains("folio.desktop, profile folio, verified"),
        "{}",
        fm.detail
    );
}
