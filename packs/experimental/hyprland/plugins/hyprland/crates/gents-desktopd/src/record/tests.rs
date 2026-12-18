//! Recording policy, lifecycle and stop paths against fakes (no Wayland,
//! no ffmpeg: a fake source and a counting sink).

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use desktop_backend::{Desktop, check};
use desktop_core::grammar::Chord;
use desktop_core::protocol::{CheckStatus, DoctorCheck, MonitorInfo, WorkspaceInfo};
use desktop_core::{Rect, WindowRef};
use recorder::testing::{CountingSink, FakeSource};

use super::*;

pub(crate) struct FakeComp {
    pub(crate) desktop: Mutex<Desktop>,
    pub(crate) locked: AtomicBool,
    pub(crate) notes: Mutex<Vec<String>>,
}

#[async_trait]
impl Compositor for FakeComp {
    fn name(&self) -> &'static str {
        "fake"
    }
    async fn version(&self) -> Result<String, BackendError> {
        Ok("0".into())
    }
    async fn desktop(&self) -> Result<Desktop, BackendError> {
        Ok(self.desktop.lock().unwrap().clone())
    }
    async fn binds(&self) -> Result<Vec<Chord>, BackendError> {
        Ok(vec![])
    }
    async fn locked(&self) -> Option<bool> {
        Some(self.locked.load(Ordering::SeqCst))
    }
    async fn doctor(&self) -> Vec<DoctorCheck> {
        vec![check("fake", CheckStatus::Ok, "")]
    }
    async fn show_recording(&self, text: &str, _: Duration) -> Result<(), BackendError> {
        self.notes.lock().unwrap().push(format!("show {text}"));
        Ok(())
    }
    async fn end_recording(&self, text: &str, ended: &str) -> Result<(), BackendError> {
        self.notes
            .lock()
            .unwrap()
            .push(format!("end {text} / {ended}"));
        Ok(())
    }
}

pub(crate) struct NoSession;
#[async_trait]
impl SessionProbe for NoSession {
    async fn locked(&self) -> Option<bool> {
        None
    }
    async fn doctor(&self) -> Vec<DoctorCheck> {
        vec![]
    }
}

pub(crate) struct FakePrompt {
    pub(crate) answer: PromptOutcome,
    pub(crate) asked: Mutex<Vec<PromptRequest>>,
}

#[async_trait]
impl ConfirmPrompt for FakePrompt {
    async fn confirm(
        &self,
        req: &PromptRequest,
        _: Duration,
        _: &(dyn Fn() -> bool + Sync),
    ) -> PromptOutcome {
        self.asked.lock().unwrap().push(req.clone());
        self.answer.clone()
    }
}

struct FakeOpener {
    close_after: Option<u64>,
    opened: Mutex<Vec<CaptureSubject>>,
}

impl StreamOpener for FakeOpener {
    fn open(&self, subject: &CaptureSubject) -> Result<Box<dyn FrameSource>, BackendError> {
        self.opened.lock().unwrap().push(subject.clone());
        Ok(Box::new(FakeSource {
            close_after: self.close_after,
            ..FakeSource::moving(64, 48)
        }))
    }
}

struct FakeEncoder(CountingSink);

impl EncoderFactory for FakeEncoder {
    fn probe(&self) -> Result<Probe, String> {
        Ok(Probe {
            path: "/fake/ffmpeg".into(),
            version: Some("n0".into()),
            codec: Some(Codec::H264),
        })
    }
    fn sink(
        &self,
        _: Codec,
        _: u32,
        _: u32,
        _: u32,
        _: &Path,
    ) -> Result<Box<dyn FrameSink>, String> {
        Ok(Box::new(self.0.clone()))
    }
}

pub(crate) fn win(n: u32, ws: &str, class: &str, focused: bool) -> WindowInfo {
    WindowInfo {
        id: WindowRef::new(n).unwrap(),
        address: format!("0x{n}"),
        pid: n,
        class: class.into(),
        title: format!("t{n}"),
        workspace: ws.into(),
        monitor: "eDP-1".into(),
        geometry: Rect::new(0, 0, 100, 100),
        focused,
        a11y: false,
        toplevel_id: Some(format!("top{n}")),
        focus_rank: Some(n),
    }
}

/// Operator on workspace 4 (foot, focused); the agent's chromium on the
/// hidden `gents`; KeePassXC on workspace 5 (not in view).
pub(crate) fn desktop() -> Desktop {
    Desktop {
        monitors: vec![MonitorInfo {
            name: "eDP-1".into(),
            geometry: Rect::new(0, 0, 1600, 1000),
            scale: 1.6,
            focused: true,
            active_workspace: "4".into(),
        }],
        workspaces: ["4", "gents", "5"]
            .iter()
            .map(|n| WorkspaceInfo {
                name: (*n).into(),
                monitor: "eDP-1".into(),
                windows: 1,
                visible: *n == "4",
            })
            .collect(),
        windows: vec![
            win(1, "4", "foot", true),
            win(2, "gents", "chromium", false),
            win(3, "5", "org.keepassxc.KeePassXC", false),
        ],
    }
}

struct Env {
    comp: Arc<FakeComp>,
    watch: Watch,
    prompt: FakePrompt,
    activity: Activity,
    opener: Arc<FakeOpener>,
    sink: CountingSink,
    rec: Recordings,
    dir: tempfile::TempDir,
    agent: AgentWorkspace,
}

fn now() -> u64 {
    1
}

fn env(answer: PromptOutcome, close_after: Option<u64>) -> Env {
    let comp = Arc::new(FakeComp {
        desktop: Mutex::new(desktop()),
        locked: AtomicBool::new(false),
        notes: Mutex::new(vec![]),
    });
    let dir = tempfile::tempdir().unwrap();
    let sink = CountingSink::default();
    let opener = Arc::new(FakeOpener {
        close_after,
        opened: Mutex::new(vec![]),
    });
    let rec = Recordings::new(
        RecordSettings {
            videos_dir: Some(dir.path().join("rec")),
            pilot: false,
        },
        Some(RecordBackends {
            opener: opener.clone(),
            encoder: Arc::new(FakeEncoder(sink.clone())),
        }),
    );
    Env {
        watch: Watch {
            compositor: comp.clone(),
            session: Arc::new(NoSession),
            latch: Arc::new(StopLatch::new()),
        },
        comp,
        prompt: FakePrompt {
            answer,
            asked: Mutex::new(vec![]),
        },
        activity: Activity::default(),
        opener,
        sink,
        rec,
        dir,
        agent: AgentWorkspace::default(),
    }
}

impl Env {
    async fn start(
        &self,
        target: RecordTarget,
        pilot: bool,
    ) -> Result<(u64, RecordingStatus), ApiError> {
        let ctx = PromptCtx {
            prompt: Some(&self.prompt),
            activity: &self.activity,
            timeout: Duration::from_secs(1),
            now_ms: now,
        };
        self.rec
            .start(
                &self.watch,
                Some(&ctx),
                &self.agent,
                StartRequest {
                    target,
                    fps: 20,
                    max_secs: 60,
                    pilot,
                },
            )
            .await
    }

    fn asked(&self) -> usize {
        self.prompt.asked.lock().unwrap().len()
    }

    fn files(&self) -> Vec<String> {
        std::fs::read_dir(self.dir.path().join("rec"))
            .map(|d| {
                d.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default()
    }
}

pub(crate) fn window(t: &str) -> RecordTarget {
    RecordTarget::Window(t.parse().unwrap())
}

pub(crate) fn code(e: &ApiError) -> ErrorCode {
    e.body().code
}

#[tokio::test]
async fn agent_window_records_without_a_prompt_and_stop_finalises() {
    let e = env(PromptOutcome::Deny, None);
    let (_, st) = e.start(window("agent"), false).await.unwrap();
    assert_eq!(e.asked(), 0, "no prompt for the agent workspace");
    assert_eq!(st.target, "w2 (chromium)");
    assert!(
        st.path.contains("/rec/gents-") && st.path.ends_with("-w2-chromium.mp4"),
        "{}",
        st.path
    );
    assert_eq!(e.rec.status(), Some(st.clone()));
    assert_eq!(
        e.opener.opened.lock().unwrap().as_slice(),
        [CaptureSubject::Toplevel("top2".into())]
    );
    let notes = e.comp.notes.lock().unwrap().clone();
    assert_eq!(
        notes,
        ["show gents is recording w2 (chromium) \u{2014} SUPER+CTRL+ALT+Escape to stop"]
    );
    // One at a time.
    let busy = e.start(window("w1"), false).await.unwrap_err();
    assert_eq!(code(&busy), ErrorCode::RecordingBusy);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let f = e.rec.stop(EndReason::StopRequested).await.unwrap();
    assert_eq!(f.result.ended_by, "stop_requested");
    assert!(f.result.frames >= 3, "{:?}", f.result);
    assert_eq!(
        (f.result.width, f.result.height, f.result.codec.as_str()),
        (64, 48, "h264")
    );
    assert!(e.sink.log.lock().unwrap().1, "finalised");
    assert!(f.sheet.as_ref().is_some_and(|s| s.mime == "image/jpeg"));
    assert_eq!(e.rec.status(), None);
    let notes = e.comp.notes.lock().unwrap().clone();
    assert!(
        notes[1].starts_with("end gents is recording w2"),
        "{notes:?}"
    );
    // Stop again: the same result.
    assert_eq!(e.rec.stop(EndReason::StopRequested).await, Some(f));
}

#[tokio::test]
async fn outside_the_agent_workspace_asks_first() {
    let e = env(PromptOutcome::Allow, None);
    e.start(window("w1"), false).await.unwrap();
    assert_eq!(e.asked(), 1);
    let asked = e.prompt.asked.lock().unwrap()[0].clone();
    assert!(
        asked.reason.starts_with("record_outside_agent_workspace"),
        "{asked:?}"
    );
    assert_eq!(asked.window_class.as_deref(), Some("foot"));
    assert!(asked.line.contains("record w1 (foot)"));
    e.rec.stop(EndReason::StopRequested).await.unwrap();

    for answer in [PromptOutcome::Deny, PromptOutcome::Closed] {
        let e = env(answer, None);
        let err = e.start(window("focused"), false).await.unwrap_err();
        assert_eq!(code(&err), ErrorCode::Denied);
        assert!(err.body().message.contains("denied_by_operator"));
        assert!(e.files().is_empty(), "nothing created");
        assert!(e.comp.notes.lock().unwrap().is_empty(), "no indicator");
        assert_eq!(e.rec.status(), None);
    }
    let e = env(PromptOutcome::Timeout, None);
    let err = e.start(window("w1"), false).await.unwrap_err();
    assert_eq!(code(&err), ErrorCode::NeedsConfirmation);
    // No prompt at all.
    let err = e
        .rec
        .start(
            &e.watch,
            None,
            &e.agent,
            StartRequest {
                target: window("w1"),
                fps: 10,
                max_secs: 5,
                pilot: false,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(code(&err), ErrorCode::NeedsConfirmation);
    // A pilot audit recording was opted into: no prompt.
    let e = env(PromptOutcome::Deny, None);
    e.start(window("w1"), true).await.unwrap();
    assert_eq!(e.asked(), 0);
    assert!(e.rec.status().unwrap().pilot);
}

#[tokio::test]
async fn outputs_always_ask_and_never_show_a_password_manager() {
    let e = env(PromptOutcome::Allow, None);
    let (_, st) = e
        .start(
            RecordTarget::Output(OutputTarget::Named("eDP-1".into())),
            false,
        )
        .await
        .unwrap();
    assert_eq!(e.asked(), 1);
    assert_eq!(st.target, "output eDP-1");
    assert!(st.path.ends_with("-eDP-1.mp4"));
    let asked = e.prompt.asked.lock().unwrap()[0].clone();
    assert_eq!(asked.target.as_deref(), Some("the whole screen eDP-1"));
    // A password manager comes into view: the recording ends.
    {
        let mut d = e.comp.desktop.lock().unwrap();
        d.windows[2].workspace = "4".into();
    }
    assert_eq!(ends_by(&e).await, "denied_window");
    // ... and an output showing one is refused up front, without a prompt.
    let err = e
        .start(
            RecordTarget::Output(OutputTarget::Named("eDP-1".into())),
            false,
        )
        .await
        .unwrap_err();
    assert_eq!(code(&err), ErrorCode::Denied);
    assert_eq!(e.asked(), 1);
    // The agent workspace is not in view anywhere.
    let err = e
        .start(RecordTarget::Output(OutputTarget::Agent), false)
        .await
        .unwrap_err();
    assert_eq!(code(&err), ErrorCode::NotFound);
    let err = e
        .start(
            RecordTarget::Output(OutputTarget::Named("HDMI-9".into())),
            false,
        )
        .await
        .unwrap_err();
    assert_eq!(code(&err), ErrorCode::NotFound);
}

#[tokio::test]
async fn denied_classes_and_a_locked_session_are_refused() {
    let e = env(PromptOutcome::Allow, None);
    let err = e.start(window("w3"), false).await.unwrap_err();
    assert_eq!(code(&err), ErrorCode::Denied);
    assert!(err.body().message.contains("denied_window_class"));
    let err = e.start(window("w3"), true).await.unwrap_err();
    assert_eq!(code(&err), ErrorCode::Denied, "pilot audit too");
    assert_eq!(e.asked(), 0);
    e.comp.locked.store(true, Ordering::SeqCst);
    let err = e.start(window("agent"), false).await.unwrap_err();
    assert_eq!(code(&err), ErrorCode::Locked);
    assert!(e.files().is_empty());
    // The slot was released by the failed starts.
    e.comp.locked.store(false, Ordering::SeqCst);
    e.start(window("agent"), false).await.unwrap();
    e.rec.stop(EndReason::StopRequested).await.unwrap();
}

async fn ends_by(e: &Env) -> String {
    for _ in 0..50 {
        if e.rec.status().is_none()
            && let Some(f) = e.rec.last()
        {
            assert!(e.sink.log.lock().unwrap().1, "finalised");
            return f.result.ended_by.clone();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the recording did not end");
}

#[tokio::test]
async fn the_stop_latch_the_lock_and_a_closed_window_end_it() {
    let e = env(PromptOutcome::Allow, None);
    e.start(window("agent"), false).await.unwrap();
    e.watch.latch.stop();
    assert_eq!(ends_by(&e).await, "stopped");

    let e = env(PromptOutcome::Allow, None);
    e.start(window("agent"), false).await.unwrap();
    e.comp.locked.store(true, Ordering::SeqCst);
    assert_eq!(ends_by(&e).await, "locked");

    let e = env(PromptOutcome::Allow, Some(4));
    e.start(window("agent"), false).await.unwrap();
    assert_eq!(ends_by(&e).await, "window_closed");

    // Shutdown finalises a running recording.
    let e = env(PromptOutcome::Allow, None);
    e.start(window("agent"), false).await.unwrap();
    e.rec.shutdown().await;
    assert_eq!(e.rec.last().unwrap().result.ended_by, "shutdown");
    assert!(e.sink.log.lock().unwrap().1);
}

#[tokio::test]
async fn doctor_reports_the_encoder_and_flags_parse() {
    let e = env(PromptOutcome::Allow, None);
    let c = e.rec.doctor().await;
    assert_eq!(c.status, CheckStatus::Ok);
    assert!(
        c.detail.contains("libx264") && c.detail.contains("/rec"),
        "{}",
        c.detail
    );
    assert_eq!(
        Recordings::default().doctor().await.status,
        CheckStatus::Skipped
    );
    assert_eq!(parse_flag(None), Ok(false));
    assert_eq!(parse_flag(Some("1")), Ok(true));
    assert_eq!(parse_flag(Some(" yes ")), Ok(true));
    assert_eq!(parse_flag(Some("0")), Ok(false));
    assert!(parse_flag(Some("maybe")).is_err());
    let s = RecordSettings::from_env(
        |k| (k == ENV_RECORD_PILOT).then(|| "1".into()),
        Some("rel/dir".into()),
    )
    .unwrap();
    assert!(s.pilot && s.videos_dir.unwrap().is_absolute());
}

#[test]
fn pilot_target_prefers_the_snapshot_then_the_lines_then_focus() {
    let d = desktop();
    let w = |n| WindowTarget::Window(WindowRef::new(n).unwrap());
    assert_eq!(pilot_target(Some("0x2"), WindowRef::new(1), &d), Some(w(2)));
    assert_eq!(
        pilot_target(Some("0x99"), WindowRef::new(1), &d),
        Some(w(1))
    );
    assert_eq!(
        pilot_target(None, WindowRef::new(9), &d),
        Some(WindowTarget::Focused)
    );
    assert_eq!(pilot_target(None, None, &Desktop::default()), None);
}
