//! Screenshot policy, paths and encoding against fakes (shared with the
//! recording tests).

use std::os::unix::fs::PermissionsExt;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use desktop_backend::{ConfirmPrompt, PromptOutcome};
use desktop_core::protocol::OutputTarget;
use desktop_core::snapshot::StopLatch;

use super::*;
use crate::act::Activity;
use crate::record::tests::{FakeComp, FakePrompt, NoSession, code, desktop, window};

struct FakeStill(Mutex<Vec<CaptureSubject>>);

impl StillCapture for FakeStill {
    fn capture_raw(&self, subject: &CaptureSubject) -> Result<RawImage, BackendError> {
        self.0.lock().unwrap().push(subject.clone());
        Ok(recorder::testing::pattern(2400, 1500, 3))
    }
}

struct Env {
    comp: Arc<FakeComp>,
    watch: Watch,
    prompt: FakePrompt,
    activity: Activity,
    still: Arc<FakeStill>,
    shots: Screenshots,
    dir: tempfile::TempDir,
}

fn now() -> u64 {
    1
}

fn env(answer: PromptOutcome) -> Env {
    let comp = Arc::new(FakeComp {
        desktop: Mutex::new(desktop()),
        locked: AtomicBool::new(false),
        notes: Mutex::new(vec![]),
    });
    let dir = tempfile::tempdir().unwrap();
    let still = Arc::new(FakeStill(Mutex::new(vec![])));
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
        shots: Screenshots::new(Some(dir.path().join("shots")), Some(still.clone())),
        still,
        dir,
    }
}

impl Env {
    async fn take(&self, target: RecordTarget) -> Result<ScreenshotResponse, ApiError> {
        let ctx = PromptCtx {
            prompt: Some(&self.prompt as &dyn ConfirmPrompt),
            activity: &self.activity,
            timeout: Duration::from_secs(1),
            now_ms: now,
        };
        self.shots
            .take(&self.watch, Some(&ctx), &AgentWorkspace::default(), target)
            .await
    }

    fn asked(&self) -> Vec<desktop_backend::PromptRequest> {
        self.prompt.asked.lock().unwrap().clone()
    }

    fn files(&self) -> usize {
        std::fs::read_dir(self.dir.path().join("shots")).map_or(0, |d| d.count())
    }
}

#[tokio::test]
async fn agent_window_is_saved_at_full_resolution_without_a_prompt() {
    let e = env(PromptOutcome::Deny);
    let r = e.take(window("agent")).await.unwrap();
    assert!(e.asked().is_empty(), "no prompt on the agent workspace");
    assert_eq!(
        e.still.0.lock().unwrap().as_slice(),
        [CaptureSubject::Toplevel("top2".into())]
    );
    assert_eq!(r.target, "w2 (chromium)");
    assert_eq!((r.width, r.height), (2400, 1500), "never downscaled");
    assert!(
        r.path.contains("/shots/gents-") && r.path.ends_with("-w2-chromium.png"),
        "{}",
        r.path
    );
    let meta = std::fs::metadata(&r.path).unwrap();
    assert_eq!(meta.len(), r.bytes);
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    assert_eq!(
        std::fs::metadata(e.dir.path().join("shots"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    let png = image::load_from_memory(&std::fs::read(&r.path).unwrap()).unwrap();
    assert_eq!((png.width(), png.height()), (2400, 1500));
    let p = r.preview.unwrap();
    assert_eq!(
        (p.mime.as_str(), p.width, p.height),
        ("image/jpeg", 1280, 800)
    );
    // A second one gets its own file.
    let r2 = e.take(window("agent")).await.unwrap();
    assert_ne!(r2.path, r.path);
    assert_eq!(e.files(), 2);
}

#[tokio::test]
async fn other_windows_and_outputs_ask_with_their_own_reason() {
    let e = env(PromptOutcome::Allow);
    e.take(window("w1")).await.unwrap();
    let r = e
        .take(RecordTarget::Output(OutputTarget::Named("eDP-1".into())))
        .await
        .unwrap();
    assert!(r.path.ends_with("-eDP-1.png"));
    let asked = e.asked();
    assert_eq!(asked.len(), 2);
    assert!(
        asked
            .iter()
            .all(|a| a.reason.starts_with("screenshot_outside_agent_workspace"))
    );
    assert_eq!(asked[0].line, "save a screenshot of w1 (foot)");
    assert_eq!(asked[1].target.as_deref(), Some("the whole screen eDP-1"));

    for (answer, want) in [
        (PromptOutcome::Deny, ErrorCode::Denied),
        (PromptOutcome::Closed, ErrorCode::Denied),
        (PromptOutcome::Timeout, ErrorCode::NeedsConfirmation),
    ] {
        let e = env(answer);
        let err = e.take(window("focused")).await.unwrap_err();
        assert_eq!(code(&err), want);
        assert!(e.still.0.lock().unwrap().is_empty(), "nothing captured");
        assert_eq!(e.files(), 0);
    }
    let e = env(PromptOutcome::Deny);
    let err = e
        .take(RecordTarget::Output(OutputTarget::Named("eDP-1".into())))
        .await
        .unwrap_err();
    assert!(
        err.body()
            .message
            .contains("the operator denied this screenshot")
    );
}

#[tokio::test]
async fn denied_classes_and_a_locked_session_are_never_captured() {
    let e = env(PromptOutcome::Allow);
    let err = e.take(window("w3")).await.unwrap_err();
    assert_eq!(code(&err), ErrorCode::Denied);
    assert!(err.body().message.contains("never captured"));
    // An output showing the password manager.
    e.comp.desktop.lock().unwrap().windows[2].workspace = "4".into();
    let err = e
        .take(RecordTarget::Output(OutputTarget::Named("eDP-1".into())))
        .await
        .unwrap_err();
    assert_eq!(code(&err), ErrorCode::Denied);
    assert!(e.asked().is_empty());
    e.comp.locked.store(true, Ordering::SeqCst);
    let err = e.take(window("agent")).await.unwrap_err();
    assert_eq!(code(&err), ErrorCode::Locked);
    assert!(e.still.0.lock().unwrap().is_empty());
    assert_eq!(e.files(), 0);
}

#[test]
fn encode_and_save_write_a_png_and_a_preview() {
    let enc = encode_shot(&recorder::testing::pattern(640, 400, 1)).unwrap();
    assert_eq!((enc.width, enc.height), (640, 400));
    assert_eq!(
        (enc.preview.width, enc.preview.height),
        (640, 400),
        "small images are not upscaled"
    );
    assert!(enc.png.starts_with(b"\x89PNG"));
    let d = tempfile::tempdir().unwrap();
    let (path, bytes) = save(&d.path().join("a/b"), "w1-foot", &enc.png).unwrap();
    assert_eq!(bytes, enc.png.len() as u64);
    assert!(
        path.file_name()
            .unwrap()
            .to_string_lossy()
            .ends_with("-w1-foot.png")
    );
    assert_eq!(std::fs::read(&path).unwrap(), enc.png);
    let s = Screenshots::default();
    assert_eq!(s.doctor().status, CheckStatus::Skipped);
    let e = env(PromptOutcome::Allow);
    let c = e.shots.doctor();
    assert_eq!(c.status, CheckStatus::Ok);
    assert!(c.detail.contains("/shots"), "{}", c.detail);
}
