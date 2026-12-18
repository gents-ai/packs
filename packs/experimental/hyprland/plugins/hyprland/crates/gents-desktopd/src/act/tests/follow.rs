//! Follow view: the visible named agent workspace `gents`, the once-per-batch
//! switch (never in a dry run, not when already in view, never back), the
//! special-workspace variant, follow off, `show`/`hide agent`, the pilot
//! end state with follow on and off, and the per-call `view` override.

use super::*;
use crate::act::pilot::{DRIVING_TEXT, ENDED_TEXT};
use desktop_core::AgentWorkspace;
use desktop_core::protocol::{MonitorInfo, View as ViewChoice, ViewReport};

const OPERATOR: &str = "0x1";
const TARGET: &str = "0x2";

fn named(follow: bool) -> Env {
    Env::with_view(View::new(AgentWorkspace::default(), follow))
}

fn special(follow: bool) -> Env {
    Env::with_view(View::new("special:gents".parse().unwrap(), follow))
}

fn switch_to(ws: &str) -> String {
    format!("focus {:?}", [FocusStep::Workspace(ws.into())])
}

fn switches(env: &Env) -> usize {
    env.comp
        .log()
        .iter()
        .filter(|l| l.contains("Workspace(") || l.starts_with("toggle "))
        .count()
}

fn view(switched: bool) -> Option<ViewReport> {
    Some(ViewReport {
        switched,
        workspace: "gents".into(),
    })
}

#[tokio::test]
async fn element_lines_switch_the_view_once_before_the_first_line() {
    let env = named(true);
    let r = env
        .run(&["press #1", "press #2", "wait 5"], Mode::Assist)
        .await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert_eq!(env.comp.log(), [switch_to("name:gents")]);
    assert_eq!(r.view, view(true));
    assert!(
        r.results[0]
            .detail
            .starts_with("switched the operator's view to the agent workspace gents first; press"),
        "{}",
        r.results[0].detail
    );
    assert!(!r.results[1].detail.contains("view"));
    assert_eq!(env.comp.active(), "gents");
    assert_eq!(env.performed(), ["press #1", "press #2"]);
    // Already in view: no second switch, still reported.
    let r = env.run(&["press #1"], Mode::Assist).await;
    assert_eq!(r.view, view(false));
    assert!(!r.results[0].detail.contains("view"));
    assert_eq!(switches(&env), 1);
    // Never switched back.
    assert_eq!(env.comp.active(), "gents");
}

#[tokio::test]
async fn dry_run_never_switches() {
    let env = named(true);
    let r = env
        .run(&["press #1", "launch \"Pinta\""], Mode::DryRun)
        .await;
    assert_eq!(r.view, view(false));
    assert!(
        r.results[0]
            .detail
            .starts_with("would first switch the operator's view to the agent workspace gents; "),
        "{}",
        r.results[0].detail
    );
    assert!(env.comp.log().is_empty());
    assert_eq!(env.comp.active(), "4");
}

#[tokio::test]
async fn batches_off_the_agent_workspace_do_not_switch() {
    let env = named(true);
    for lines in [
        &["wait 5"][..],
        &["window w2 to 3"][..],
        &["close w1"][..],
        // `type` is denied in assist, so it does not count.
        &["type \"x\""][..],
    ] {
        let r = env.run(lines, Mode::Assist).await;
        assert_eq!(r.view, None, "{lines:?}");
    }
    assert_eq!(switches(&env), 0, "{:?}", env.comp.log());
    assert_eq!(env.comp.active(), "4");
}

#[tokio::test]
async fn follow_off_stays_silent() {
    let env = named(false);
    let r = env
        .run(
            &["press #1", "launch \"Pinta\"", "window w1 to agent"],
            Mode::Assist,
        )
        .await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert_eq!(r.view, None);
    assert_eq!(
        env.comp.log(),
        [
            "launch [\"pinta\"] name:gents".to_owned(),
            "move 0x1 name:gents".to_owned()
        ]
    );
    assert_eq!(env.comp.active(), "4");
}

#[tokio::test]
async fn launch_switches_first_then_launches_onto_the_visible_workspace() {
    let env = named(true);
    // No agent workspace yet: switching creates it.
    env.comp.edit(|d| {
        d.windows.truncate(1);
        d.workspaces.truncate(1);
    });
    *env.comp.on_launch.lock().unwrap() = vec![WindowEvent::Opened {
        address: "0xa2".into(),
        workspace: "4".into(),
        class: "pinta".into(),
        title: "t".into(),
    }];
    let mut req = env.req(&["launch \"Pinta\""], Mode::Assist);
    req.snapshot = None;
    let r = act(&env.deps(), &req).await.unwrap();
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert_eq!(r.view, view(true));
    assert_eq!(
        env.comp.log(),
        [
            switch_to("name:gents"),
            "launch [\"pinta\"] name:gents".to_owned(),
            // A single-instance app that opened elsewhere is moved in.
            "move 0xa2 name:gents".to_owned(),
        ]
    );
    let d = &r.results[0].detail;
    assert!(d.contains("launched") && d.contains("into gents"), "{d}");
    assert!(env.comp.visible("gents"));
}

#[tokio::test]
async fn moves_into_the_agent_workspace_switch_and_name_gents_means_agent() {
    let env = named(true);
    let r = env.run(&["window w1 to name:gents"], Mode::Assist).await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert_eq!(r.results[0].command, "window w1 to agent");
    assert_eq!(
        env.comp.log(),
        [switch_to("name:gents"), "move 0x1 name:gents".to_owned()]
    );
    // `gents` also names it; already there now.
    let r = env.run(&["window w2 to gents"], Mode::Assist).await;
    assert!(r.results[0].detail.contains("already on gents"), "{r:?}");
}

#[tokio::test]
async fn numbered_agent_workspace() {
    let env = Env::with_view(View::new("9".parse().unwrap(), true));
    let r = env.run(&["press #1"], Mode::Assist).await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert_eq!(env.comp.log(), [switch_to("9")]);
    assert_eq!(
        r.view,
        Some(ViewReport {
            switched: true,
            workspace: "9".into()
        })
    );
    assert_eq!(env.comp.active(), "9");
}

#[tokio::test]
async fn special_follow_shows_it_and_leaves_it_shown() {
    let env = special(true);
    let r = env.run(&["press #1"], Mode::Assist).await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert_eq!(env.comp.log(), ["toggle gents"]);
    assert_eq!(
        r.view,
        Some(ViewReport {
            switched: true,
            workspace: "special:gents".into()
        })
    );
    assert!(env.comp.agent_visible());
    let r = env.run(&["press #2"], Mode::Assist).await;
    assert!(!r.view.unwrap().switched);
    assert_eq!(env.comp.log(), ["toggle gents"]);
    assert!(env.comp.agent_visible());
    // `hide agent` hides it again.
    env.run(&["hide agent"], Mode::Assist).await;
    assert!(!env.comp.agent_visible());
}

#[tokio::test]
async fn hide_agent_returns_to_where_the_operator_was() {
    let env = named(true);
    env.run(&["press #1"], Mode::Assist).await;
    assert_eq!(env.comp.active(), "gents");
    let r = env.run(&["hide agent"], Mode::Assist).await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert_eq!(r.view, None);
    assert!(
        r.results[0].detail.contains("from gents to workspace 4"),
        "{r:?}"
    );
    assert_eq!(env.comp.log().last().unwrap(), &switch_to("4"));
    assert_eq!(env.comp.active(), "4");
    assert_eq!(env.comp.focused().as_deref(), Some(OPERATOR));
    // Hidden already: nothing to do.
    let r = env.run(&["hide agent"], Mode::Assist).await;
    assert!(r.results[0].detail.contains("already hidden"), "{r:?}");
    // The operator moves on to `mail`; show records it, hide goes back there.
    env.comp
        .focus(&[FocusStep::Workspace("name:mail".into())])
        .await
        .unwrap();
    let r = env.run(&["show agent", "wait 1"], Mode::Assist).await;
    assert!(
        r.results[0]
            .detail
            .contains("switched the operator's view to gents"),
        "{r:?}"
    );
    assert_eq!(env.comp.active(), "gents");
    env.run(&["hide agent"], Mode::Assist).await;
    assert_eq!(env.comp.log().last().unwrap(), &switch_to("name:mail"));
    assert_eq!(env.comp.active(), "mail");
}

#[tokio::test]
async fn hide_agent_falls_back_to_the_previous_workspace() {
    let env = named(true);
    // The operator went to the agent workspace themselves.
    env.comp
        .focus(&[FocusStep::Workspace("name:gents".into())])
        .await
        .unwrap();
    let r = env.run(&["hide agent"], Mode::Assist).await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert!(r.results[0].detail.contains("previous workspace"), "{r:?}");
    assert_eq!(env.comp.log().last().unwrap(), &switch_to("previous"));
    assert_eq!(env.comp.active(), "4");
}

// ------------------------------------------------------------------ pilot

fn assert_released(env: &Env) {
    let log = env.comp.log();
    assert!(
        log.iter()
            .any(|l| l == &format!("end_driving {DRIVING_TEXT} -> {ENDED_TEXT}")),
        "{log:?}"
    );
    assert!(env.input.log().contains(&"release_all".to_owned()));
    assert!(env.input.pressed.lock().unwrap().is_empty());
    assert_eq!(
        env.input.opened.load(Ordering::SeqCst),
        env.input.closed.load(Ordering::SeqCst)
    );
    // Every border we set is reset.
    let on = log
        .iter()
        .filter(|l| l.ends_with(" true") && l.starts_with("mark "))
        .count();
    let off = log
        .iter()
        .filter(|l| l.ends_with(" false") && l.starts_with("mark "))
        .count();
    assert_eq!(on, off, "{log:?}");
}

/// A second agent window that a workspace switch focuses first, so the
/// target still needs a borrowed focus.
fn other_agent_window_first(env: &Env, ws: &str) {
    env.comp
        .edit(|d| d.windows.insert(0, win(3, ws, "org.gnome.Papers", "doc")));
}

#[tokio::test]
async fn pilot_follow_on_keeps_the_view_and_focus_on_the_agent_window() {
    let env = named(true);
    other_agent_window_first(&env, "gents");
    let r = env.run(&["type \"hi\""], Mode::Pilot).await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert_eq!(r.view, view(true));
    assert_eq!(env.input.keys(), ["key h", "key i"]);
    let focus: Vec<String> = env
        .comp
        .log()
        .into_iter()
        .filter(|l| l.starts_with("focus "))
        .collect();
    // The switch, then a plain focus (nothing hidden to reveal); no switch back.
    assert_eq!(
        focus,
        [
            switch_to("name:gents"),
            format!("focus {:?}", [FocusStep::Window(TARGET.into())]),
        ]
    );
    assert_eq!(env.comp.active(), "gents");
    assert_eq!(env.comp.focused().as_deref(), Some(TARGET));
    let p = r.pilot.unwrap();
    assert!(p.borrowed_focus && p.restored, "{p:?}");
    assert!(p.detail.contains("follow view"), "{p:?}");
    assert_released(&env);
}

#[tokio::test]
async fn pilot_follow_on_hands_focus_back_to_an_operator_window_in_view() {
    let env = named(true);
    other_agent_window_first(&env, "gents");
    // The operator works on a second monitor; the agent workspace lives on eDP-1.
    env.comp.edit(|d| {
        d.monitors[0].focused = false;
        d.monitors.push(MonitorInfo {
            name: "DP-1".into(),
            geometry: Rect::new(1600, 0, 1920, 1080),
            scale: 1.0,
            focused: true,
            active_workspace: "7".into(),
        });
        d.workspaces.push(WorkspaceInfo {
            name: "7".into(),
            monitor: "DP-1".into(),
            windows: 1,
            visible: true,
        });
        let w = d
            .windows
            .iter_mut()
            .find(|w| w.address == OPERATOR)
            .unwrap();
        w.workspace = "7".into();
        w.monitor = "DP-1".into();
    });
    let r = env.run(&["type \"hi\""], Mode::Pilot).await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert!(env.comp.visible("gents") && env.comp.visible("7"));
    assert_eq!(env.comp.focused().as_deref(), Some(OPERATOR));
    let p = r.pilot.unwrap();
    assert!(p.restored && p.detail.contains("it is in view"), "{p:?}");
    assert_released(&env);
}

#[tokio::test]
async fn pilot_follow_on_takeover_baseline_survives_a_cursor_warp() {
    let env = named(true);
    other_agent_window_first(&env, "gents");
    // Switching workspaces warps the cursor (cursor:warp_on_change_workspace).
    *env.comp.warp_to.lock().unwrap() = Some(DesktopPoint { x: 800.0, y: 520.0 });
    let r = env.run(&["type \"hi\"", "key Return"], Mode::Pilot).await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert_eq!(env.input.keys(), ["key h", "key i", "key Return"]);
    // A real move after that is still a takeover.
    let env = named(true);
    *env.comp.warp_to.lock().unwrap() = Some(DesktopPoint { x: 800.0, y: 520.0 });
    let cursor = env.comp.cursor.clone();
    env.input.after(1, move || {
        *cursor.lock().unwrap() = DesktopPoint { x: 10.0, y: 10.0 };
    });
    let r = env.run(&["type \"hi\""], Mode::Pilot).await;
    assert_eq!(
        r.results[0].code.as_deref(),
        Some(codes::OPERATOR_TOOK_OVER),
        "{r:?}"
    );
    assert_eq!(env.comp.active(), "gents", "the view is not switched back");
    assert_released(&env);
}

#[tokio::test]
async fn pilot_follow_off_restores_the_operators_view() {
    let env = named(false);
    let r = env.run(&["type \"hi\""], Mode::Pilot).await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert_eq!(r.view, None);
    let focus: Vec<String> = env
        .comp
        .log()
        .into_iter()
        .filter(|l| l.starts_with("focus "))
        .collect();
    assert_eq!(
        focus,
        [
            format!("focus {:?}", [FocusStep::Window(TARGET.into())]),
            format!("focus {:?}", [FocusStep::Window(OPERATOR.into())]),
        ]
    );
    assert_eq!(env.comp.active(), "4");
    assert_eq!(env.comp.focused().as_deref(), Some(OPERATOR));
    assert!(!env.comp.visible("gents"));
    let p = r.pilot.unwrap();
    assert!(p.borrowed_focus && p.restored, "{p:?}");
    assert_released(&env);
}

#[tokio::test]
async fn pilot_special_follow_on_leaves_it_shown() {
    let env = special(true);
    let r = env.run(&["type \"hi\""], Mode::Pilot).await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    let focus: Vec<String> = env
        .comp
        .log()
        .into_iter()
        .filter(|l| l.starts_with("focus ") || l.starts_with("toggle "))
        .collect();
    // Shown by the follow switch, so borrow focus does not toggle it again.
    assert_eq!(
        focus,
        [
            "toggle gents".to_owned(),
            format!("focus {:?}", [FocusStep::Window(TARGET.into())]),
        ]
    );
    assert!(env.comp.agent_visible());
    assert_eq!(env.comp.focused().as_deref(), Some(TARGET));
    assert!(r.pilot.unwrap().restored);
    assert_released(&env);
}

#[tokio::test]
async fn pilot_dry_run_does_not_switch_or_borrow() {
    let env = named(true);
    let r = env.run(&["type \"hi\""], Mode::DryRun).await;
    assert_eq!(r.view, view(false));
    assert!(env.comp.log().is_empty(), "{:?}", env.comp.log());
}

// ------------------------------------------------------------------ per-call view

async fn run_view(env: &Env, lines: &[&str], mode: Mode, view: ViewChoice) -> ActResponse {
    let mut req = env.req(lines, mode);
    req.view = Some(view);
    act(&env.deps(), &req).await.unwrap()
}

#[tokio::test]
async fn background_call_never_switches_and_launches_silently() {
    let env = named(true);
    let r = run_view(
        &env,
        &["press #1", "launch \"Pinta\"", "window w1 to agent"],
        Mode::Assist,
        ViewChoice::Background,
    )
    .await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert_eq!(r.view, None);
    assert!(!r.results[0].detail.contains("view"), "{r:?}");
    assert_eq!(
        env.comp.log(),
        [
            "launch [\"pinta\"] name:gents".to_owned(),
            "move 0x1 name:gents".to_owned()
        ]
    );
    assert_eq!(env.comp.active(), "4");
    // The next call without `view` follows again (the daemon default).
    let r = env.run(&["press #1"], Mode::Assist).await;
    assert_eq!(r.view, view(true));
}

#[tokio::test]
async fn follow_call_overrides_a_daemon_default_of_off() {
    let env = named(false);
    let r = run_view(&env, &["press #1"], Mode::Assist, ViewChoice::Follow).await;
    assert_eq!(r.view, view(true));
    assert_eq!(env.comp.log(), [switch_to("name:gents")]);
    assert_eq!(env.comp.active(), "gents");
    // Special agent workspace: follow shows it.
    let env = special(false);
    let r = run_view(&env, &["press #1"], Mode::Assist, ViewChoice::Follow).await;
    assert!(r.view.unwrap().switched);
    assert_eq!(env.comp.log(), ["toggle gents"]);
    assert!(env.comp.agent_visible());
    // And a dry run still never switches.
    let env = named(false);
    let r = run_view(&env, &["press #1"], Mode::DryRun, ViewChoice::Follow).await;
    assert_eq!(r.view, view(false));
    assert!(env.comp.log().is_empty());
}

#[tokio::test]
async fn pilot_background_call_restores_fully_even_with_follow_on() {
    let env = named(true);
    let r = run_view(&env, &["type \"hi\""], Mode::Pilot, ViewChoice::Background).await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert_eq!(r.view, None);
    let focus: Vec<String> = env
        .comp
        .log()
        .into_iter()
        .filter(|l| l.starts_with("focus "))
        .collect();
    assert_eq!(
        focus,
        [
            format!("focus {:?}", [FocusStep::Window(TARGET.into())]),
            format!("focus {:?}", [FocusStep::Window(OPERATOR.into())]),
        ]
    );
    assert_eq!(env.comp.active(), "4");
    assert_eq!(env.comp.focused().as_deref(), Some(OPERATOR));
    let p = r.pilot.unwrap();
    assert!(
        p.borrowed_focus && p.restored && !p.detail.contains("follow view"),
        "{p:?}"
    );
    assert_released(&env);
}

#[tokio::test]
async fn pilot_ignores_late_echoes_of_its_own_view_switch_and_actions() {
    // Live on Hyprland 0.56: right after the follow switch (and after an
    // AT-SPI action) the idle notifier reported activity and the cursor
    // moved ~10-30 ms later, after the baseline was re-read, so every
    // pilot batch ended at once with operator_took_over.
    let mut env = named(true);
    env.config.own_settle = Duration::from_millis(120);
    other_agent_window_first(&env, "gents");
    let input = env.input.clone();
    let cursor = env.comp.cursor.clone();
    *env.comp.late_echo.lock().unwrap() = Some((
        Duration::from_millis(30),
        Arc::new(move || {
            input.foreign.fetch_add(3, Ordering::SeqCst);
            *cursor.lock().unwrap() = DesktopPoint { x: 640.0, y: 400.0 };
        }),
    ));
    let r = env.run(&["type \"hi\"", "key Return"], Mode::Pilot).await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert_eq!(env.input.keys(), ["key h", "key i", "key Return"]);
}
