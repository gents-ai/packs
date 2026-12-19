//! Files and terminals: `browse` (validation, policy, the launch path, the
//! file-manager template, follow view), the terminal-command prompt with the
//! command shown, and a file manager's delete keys.

use super::*;
use desktop_core::AgentWorkspace;
use desktop_core::grammar::quote;
use desktop_core::protocol::View as ViewChoice;

fn canon(p: &std::path::Path) -> String {
    std::fs::canonicalize(p)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned()
}

fn browse(path: &str) -> String {
    format!("browse {}", quote(path))
}

/// The snapshot's window (w2, on the agent workspace) becomes `class` / `title`.
fn retarget(env: &Env, class: &str, title: &str) {
    env.comp.edit(|d| {
        d.windows[1].class = class.into();
        d.windows[1].title = title.into();
    });
}

fn launches(env: &Env) -> Vec<String> {
    env.comp
        .log()
        .into_iter()
        .filter(|l| l.starts_with("launch "))
        .collect()
}

// ------------------------------------------------------------------ browse

#[tokio::test]
async fn browse_dry_run_names_the_canonical_folder_and_profile() {
    let env = Env::new();
    let gents = canon(&env.home.join("Videos/gents"));
    for line in [
        browse("~/Videos/gents"),
        browse("~/Videos/../Videos/gents/"),
        browse(&format!("{}/Videos/gents", env.home.display())),
    ] {
        let r = env.run(&[&line], Mode::DryRun).await;
        assert_eq!(
            rows(&r),
            [row(LineStatus::Skipped, Some(codes::DRY_RUN))],
            "{line}"
        );
        let d = &r.results[0].detail;
        assert!(
            d.starts_with(&format!(
                "would browse {gents} with folio (folio.desktop) into special:gents as [\"folio\", \"{gents}\"]"
            )),
            "{d}"
        );
    }
    assert!(env.comp.log().is_empty() && env.asked().is_empty());
}

#[tokio::test]
async fn browse_opens_the_default_file_manager_in_the_agent_workspace() {
    let env = Env::new();
    let gents = canon(&env.home.join("Videos/gents"));
    let opened = |a: &str, ws: &str| WindowEvent::Opened {
        address: a.into(),
        workspace: ws.into(),
        class: "folio".into(),
        title: "gents".into(),
    };
    // A single-instance file manager may open its window elsewhere: moved.
    *env.comp.on_launch.lock().unwrap() = vec![opened("0xf1", "4")];
    let r = env.run(&[&browse("~/Videos/gents")], Mode::Assist).await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert_eq!(
        env.comp.log(),
        [
            format!("launch [\"folio\", \"{gents}\"] {AGENT_WORKSPACE}"),
            format!("move 0xf1 {AGENT_WORKSPACE}"),
        ]
    );
    let d = &r.results[0].detail;
    assert!(
        d.starts_with(&format!(
            "opened {gents} with folio (folio.desktop) in special:gents; "
        )) && d.contains("moved 0xf1 from 4"),
        "{d}"
    );
    assert!(env.asked().is_empty(), "inside $HOME: no prompt");
    // Pilot runs it the same way (no input needed).
    let env = Env::new();
    let r = env.run(&[&browse("~/Videos/gents")], Mode::Pilot).await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert_eq!(launches(&env).len(), 1);
}

#[tokio::test]
async fn browse_follows_the_view_unless_background() {
    let env = Env::with_view(View::new(AgentWorkspace::default(), true));
    let r = env.run(&[&browse("~/Videos/gents")], Mode::Assist).await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert!(r.view.as_ref().is_some_and(|v| v.switched), "{r:?}");
    assert!(env.comp.log()[0].contains("Workspace(\"name:gents\")"));
    assert!(launches(&env)[0].ends_with(" name:gents"));
    // `view: background` never switches.
    let env = Env::with_view(View::new(AgentWorkspace::default(), true));
    let mut req = env.req(&[&browse("~/Videos/gents")], Mode::Assist);
    req.view = Some(ViewChoice::Background);
    let r = act(&env.deps(), &req).await.unwrap();
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert_eq!(r.view, None);
    assert_eq!(env.comp.log().len(), 1, "{:?}", env.comp.log());
    assert!(launches(&env)[0].ends_with(" name:gents"));
    assert_eq!(env.comp.active(), "4");
}

#[tokio::test]
async fn browse_outside_home_asks_first() {
    let outside = |env: &Env| canon(env.home.parent().unwrap());
    let env = Env::new();
    let dir = outside(&env);
    let r = env.run(&[&browse(&dir)], Mode::Assist).await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    let asked = env.asked();
    assert_eq!(asked.len(), 1);
    assert!(asked[0].reason.starts_with("browse_outside_home:"));
    assert_eq!(
        asked[0].target.as_deref(),
        Some(format!("{dir} with folio (folio.desktop)").as_str())
    );
    assert_eq!(launches(&env).len(), 1);
    let env = Env::with_prompt(Some(PromptOutcome::Deny));
    let dir = outside(&env);
    let r = env.run(&[&browse(&dir)], Mode::Assist).await;
    assert_eq!(
        rows(&r),
        [row(LineStatus::Denied, Some(codes::DENIED_BY_OPERATOR))]
    );
    assert!(launches(&env).is_empty());
    let r = env.run(&[&browse(&dir)], Mode::DryRun).await;
    assert_eq!(
        rows(&r),
        [row(LineStatus::Skipped, Some(codes::WOULD_CONFIRM))]
    );
    assert!(r.results[0].detail.contains("browse_outside_home"));
}

#[tokio::test]
async fn sensitive_folders_are_denied_without_a_prompt() {
    let env = Env::new();
    std::fs::create_dir_all(env.home.join(".ssh/keys")).unwrap();
    std::os::unix::fs::symlink(env.home.join(".ssh"), env.home.join("harmless")).unwrap();
    for line in [
        browse("~/.ssh"),
        browse("~/.ssh/keys"),
        browse("~/harmless"),
        browse("~/Videos/../.ssh"),
    ] {
        for mode in [Mode::Assist, Mode::Pilot, Mode::DryRun] {
            let r = env.run(&[&line], mode).await;
            assert_eq!(
                rows(&r),
                [row(LineStatus::Denied, Some("sensitive_folder"))],
                "{line} {mode}"
            );
        }
    }
    assert!(launches(&env).is_empty() && env.asked().is_empty());
}

#[tokio::test]
async fn browse_refuses_unusable_folders() {
    let env = Env::new();
    std::fs::write(env.home.join("notes.txt"), "x").unwrap();
    for (line, code) in [
        (browse("~/nope"), codes::NOT_FOUND),
        (browse("~/notes.txt"), codes::INVALID_PATH),
        (browse("~root"), codes::INVALID_PATH),
    ] {
        let r = env.run(&[&line], Mode::Assist).await;
        assert_eq!(rows(&r), [row(LineStatus::Failed, Some(code))], "{line}");
    }
    // A relative path is a grammar error: the batch is refused.
    let e = env
        .run_err(env.req(&["browse \"Videos\""], Mode::Assist))
        .await;
    assert_eq!(api(&e).0, 400);
    assert!(env.comp.log().is_empty());
}

#[tokio::test]
async fn no_file_manager_fails_with_a_hint_after_the_policy() {
    let mut env = Env::new();
    env.files = Files::new(Some(env.home.clone()), vec![], vec![], vec![]);
    let r = env.run(&[&browse("~/Videos/gents")], Mode::Assist).await;
    assert_eq!(
        rows(&r),
        [row(LineStatus::Failed, Some(codes::NO_FILE_MANAGER))]
    );
    assert!(r.results[0].detail.contains("xdg-mime default"));
    let r = env.run(&[&browse("~/Videos/gents")], Mode::DryRun).await;
    assert_eq!(
        rows(&r),
        [row(LineStatus::Failed, Some(codes::NO_FILE_MANAGER))]
    );
    // A sensitive folder is still a denial first.
    let r = env.run(&[&browse("~/.ssh")], Mode::Assist).await;
    assert_eq!(
        rows(&r),
        [row(LineStatus::Denied, Some("sensitive_folder"))]
    );
    assert!(env.comp.log().is_empty());
}

/// Quotes, `$()`, backticks, newlines and spaces in a folder name reach the
/// file manager as one argv element (the Lua/sh layers are tested in
/// backend-hyprland with the same argv).
#[tokio::test]
async fn folder_names_cannot_inject() {
    let env = Env::new();
    let name = "a \"b\" $(touch pwned) `id`; c\nd' e";
    let dir = env.home.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let r = env
        .run(&[&browse(&format!("~/{name}"))], Mode::Assist)
        .await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    let want: Vec<String> = vec!["folio".into(), canon(&dir)];
    assert_eq!(
        launches(&env),
        [format!("launch {want:?} {AGENT_WORKSPACE}")]
    );
    assert!(!env.home.join("pwned").exists());
}

// ------------------------------------------------------------------ terminal

#[tokio::test]
async fn terminal_return_asks_and_shows_the_typed_command() {
    let env = Env::with_prompt(Some(PromptOutcome::Deny));
    retarget(&env, "Alacritty", "~");
    let r = env
        .run(&["type \"rm -v file\"", "key Return"], Mode::Pilot)
        .await;
    assert_eq!(
        rows(&r),
        [
            row(LineStatus::Done, None),
            row(LineStatus::Denied, Some(codes::DENIED_BY_OPERATOR)),
        ]
    );
    let keys = env.input.keys();
    assert!(!keys.iter().any(|k| k.contains("Return")), "{keys:?}");
    let asked = env.asked();
    assert_eq!(asked.len(), 1);
    assert!(asked[0].reason.starts_with("terminal_command:"));
    assert_eq!(
        asked[0].details,
        ["Command (typed by this batch): rm -v file"]
    );
    // The typed text is never echoed in the results.
    assert!(r.results.iter().all(|l| !l.detail.contains("rm -v")));
    // Allow sends it.
    let env = Env::new();
    retarget(&env, "Alacritty", "~");
    let r = env
        .run(&["type \"rm -v file\"", "key Return"], Mode::Pilot)
        .await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    assert_eq!(
        env.input.keys().last().map(String::as_str),
        Some("key Return")
    );
}

#[tokio::test]
async fn every_submit_in_a_batch_asks_with_its_own_command() {
    let env = Env::new();
    retarget(&env, "foot", "shell");
    let r = env
        .run(
            &[
                "type \"ls -la\\n\"",
                "type \"echo hi\"",
                "key ctrl+j",
                "type \"rm -v fil\"",
                "key Tab",
                "key KP_Enter",
            ],
            Mode::Pilot,
        )
        .await;
    assert_eq!(r.status, ActStatus::Done, "{r:?}");
    let details: Vec<Vec<String>> = env.asked().into_iter().map(|a| a.details).collect();
    assert_eq!(
        details,
        [
            // Nothing was typed before it in this batch.
            vec!["Command: (command typed before this batch: unknown) followed by ls -la ⏎".to_owned()],
            vec!["Command (typed by this batch): echo hi".to_owned()],
            vec![
                "Command (typed by this batch, then edited with keys the daemon cannot follow): rm -v fil⟨Tab⟩"
                    .to_owned()
            ],
        ]
    );
}

#[tokio::test]
async fn terminal_command_falls_back_to_accessibility_then_unknown() {
    let env = Env::with_prompt(Some(PromptOutcome::Deny));
    retarget(&env, "org.gnome.Console", "~");
    *env.a11y.focused_line.lock().unwrap() = Some("git push --force".into());
    env.run(&["key Return"], Mode::Pilot).await;
    *env.a11y.focused_line.lock().unwrap() = None;
    env.run(&["key Return"], Mode::Pilot).await;
    env.run(&["type \"make\\n\""], Mode::Pilot).await;
    let details: Vec<Vec<String>> = env.asked().into_iter().map(|a| a.details).collect();
    assert_eq!(
        details,
        [
            vec!["Command (current line, read via accessibility): git push --force".to_owned()],
            vec!["Command: (command typed before this batch: unknown)".to_owned()],
            vec![
                "Command: (command typed before this batch: unknown) followed by make ⏎".to_owned()
            ],
        ]
    );
}

#[tokio::test]
async fn terminal_dry_run_reports_would_confirm() {
    let env = Env::new();
    retarget(&env, "kitty", "~");
    let r = env
        .run(
            &[
                "type \"ls\"",
                "key Return",
                "key ctrl+m",
                "type \"a\\nb\"",
                "type \"sudo ls\\n\"",
            ],
            Mode::DryRun,
        )
        .await;
    assert_eq!(
        rows(&r),
        [
            row(LineStatus::Skipped, Some(codes::DRY_RUN)),
            row(LineStatus::Skipped, Some(codes::WOULD_CONFIRM)),
            row(LineStatus::Skipped, Some(codes::WOULD_CONFIRM)),
            row(LineStatus::Skipped, Some(codes::WOULD_CONFIRM)),
            row(LineStatus::Denied, Some("dangerous_text")),
        ]
    );
    assert!(r.results[1].detail.contains("terminal_command"));
    assert!(env.asked().is_empty() && env.input.keys().is_empty());
}

// ------------------------------------------------------------------ delete keys

#[tokio::test]
async fn file_manager_delete_keys_ask_with_the_folder_and_selection() {
    let env = Env::with_prompt(Some(PromptOutcome::Deny));
    retarget(&env, "folio", "gents");
    let r = env
        .run(&["key Delete", "key shift+Delete"], Mode::Pilot)
        .await;
    assert_eq!(
        rows(&r),
        [
            row(LineStatus::Denied, Some(codes::DENIED_BY_OPERATOR)),
            row(LineStatus::Skipped, Some(codes::NOT_REACHED)),
        ]
    );
    assert!(env.input.keys().is_empty());
    let asked = env.asked();
    assert_eq!(
        asked[0].reason,
        "file_delete: moves the selected file(s) to the trash"
    );
    assert_eq!(asked[0].window_title.as_deref(), Some("gents"));
    assert_eq!(
        asked[0].details,
        [
            "Folder: gents",
            "Selected: selection not visible to accessibility"
        ]
    );
    // A view that exposes its selection is named.
    *env.a11y.selection.lock().unwrap() = Some(vec!["a.mp4".into(), "b.mp4".into()]);
    env.run(&["key shift+KP_Delete"], Mode::Pilot).await;
    let asked = env.asked();
    assert_eq!(
        asked[1].reason,
        "permanent_delete: deletes the selected file(s) permanently (no trash)"
    );
    assert_eq!(
        asked[1].details,
        ["Folder: gents", "Selected: a.mp4, b.mp4"]
    );
    *env.a11y.selection.lock().unwrap() = Some((0..20).map(|i| format!("f{i}")).collect());
    env.run(&["key Delete"], Mode::Pilot).await;
    assert!(env.asked()[2].details[1].ends_with("f11, …"));
}

#[tokio::test]
async fn delete_keys_by_profile_dry_run() {
    let env = Env::new();
    let dry = |line: &'static str| {
        let env = &env;
        async move {
            let r = env.run(&[line], Mode::DryRun).await;
            (rows(&r)[0].clone(), r.results[0].detail.clone())
        }
    };
    let confirm = row(LineStatus::Skipped, Some(codes::WOULD_CONFIRM));
    retarget(&env, "folio", "gents");
    let (r, d) = dry("key Delete").await;
    assert_eq!(r, confirm);
    assert!(d.contains("file_delete"), "{d}");
    let (r, d) = dry("key shift+Delete").await;
    assert_eq!(r, confirm);
    assert!(d.contains("permanent_delete"), "{d}");
    assert_eq!(
        dry("key F2").await.0,
        row(LineStatus::Skipped, Some(codes::DRY_RUN))
    );
    // Generic profile through the window's .desktop entry (Categories=FileManager).
    retarget(&env, "SpaceFM", "home");
    let (r, d) = dry("key Delete").await;
    assert_eq!(r, confirm);
    assert!(d.contains("file_delete"), "{d}");
    // Not a file manager.
    retarget(&env, "chromium", "page");
    assert_eq!(
        dry("key Delete").await.0,
        row(LineStatus::Skipped, Some(codes::DRY_RUN))
    );
    assert!(env.asked().is_empty());
}
