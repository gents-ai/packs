//! Live tests against the session's a11y bus. Run with:
//! `cargo test -p backend-atspi --test live -- --ignored --nocapture --test-threads 1`
//!
//! They target only the test apps the M0 spikes left in the agent workspace (`gents`, formerly `special:gents`)
//! (Papers and the throwaway Chromium profile) and never send input.
//! Window positions are not needed here, so bounds are window-relative (`at = 0,0`).

use std::time::Duration;

use backend_atspi::{A11y, A11yError, AppInfo, NodeRef, Walk, WalkOpts, WindowCtx};

async fn app(a: &A11y, name: &str) -> AppInfo {
    a.apps()
        .await
        .expect("apps")
        .into_iter()
        .find(|x| x.name.eq_ignore_ascii_case(name))
        .unwrap_or_else(|| panic!("{name} is not registered on the a11y bus"))
}

async fn walk_first_frame(a: &A11y, app: &AppInfo) -> (NodeRef, Walk) {
    let frames = a.frames(app).await.expect("frames");
    let (frame, cand) = frames
        .into_iter()
        .find(|(_, c)| c.role == "frame")
        .expect("a frame");
    let win = WindowCtx {
        address: "0xtest".into(),
        pid: app.pid.unwrap_or(0),
        at: (0, 0),
    };
    let walk = a
        .walk(
            &frame,
            &win,
            &WalkOpts::default().with_timeout(Duration::from_secs(5)),
        )
        .await
        .expect("walk");
    println!(
        "{} frame {:?}: visited={} listed={} in {:?} (truncated={})",
        app.name,
        cand.name,
        walk.stats.visited,
        walk.stats.listed,
        walk.stats.total,
        walk.truncated
    );
    (frame, walk)
}

#[tokio::test]
#[ignore = "needs the session a11y bus with the test apps"]
async fn status_and_apps() {
    let a = A11y::connect().await.expect("connect");
    assert!(a.is_enabled().await.expect("status"), "a11y is not enabled");
    let apps = a.apps().await.expect("apps");
    assert!(apps.iter().any(|x| x.pid.is_some()), "{apps:?}");
}

#[tokio::test]
#[ignore = "needs Papers in the agent workspace gents"]
async fn papers_walk_and_main_menu() {
    let a = A11y::connect().await.expect("connect");
    let papers = app(&a, "papers").await;
    let (_, walk) = walk_first_frame(&a, &papers).await;
    assert!(walk.elements.len() > 5);
    assert_eq!(walk.elements[0].id.get(), 1);
    // GTK4 exposes a `button` wrapper (no actions) and the inner `toggle button`.
    let menu = walk
        .elements
        .iter()
        .find(|e| e.name == "Main Menu" && e.actions.iter().any(|a| a == "press"))
        .expect("pressable Main Menu");
    let node = walk.node(menu.id).expect("resolvable");
    let id = a
        .identity(
            node,
            &WindowCtx {
                address: "0xtest".into(),
                pid: papers.pid.unwrap_or(0),
                at: (0, 0),
            },
        )
        .await
        .expect("identity");
    assert_eq!(
        (id.role.as_str(), id.name.as_str()),
        (menu.role.as_str(), "Main Menu")
    );
    // Open, then close the menu again (two background presses).
    for expect_open in [true, false] {
        let used = a.press(node).await.expect("press");
        tokio::time::sleep(Duration::from_millis(300)).await;
        let (_, after) = walk_first_frame(&a, &papers).await;
        let open = after
            .elements
            .iter()
            .any(|e| e.role == "menu" && e.name == "Main Menu");
        println!("pressed Main Menu via {used:?}; menu open = {open}");
        assert_eq!(open, expect_open);
    }
}

#[tokio::test]
#[ignore = "needs the Chromium test profile in the agent workspace gents"]
async fn chromium_walk_and_needs_pilot() {
    let a = A11y::connect().await.expect("connect");
    let chromium = app(&a, "chromium").await;
    let (_, walk) = walk_first_frame(&a, &chromium).await;
    assert!(walk.elements.len() > 10);
    let entry = walk
        .elements
        .iter()
        .find(|e| e.role == "entry" || e.states.iter().any(|s| s == "editable"))
        .expect("an editable field");
    let node = walk.node(entry.id).expect("resolvable");
    // The interface check fails before anything is sent to the field.
    let err = a
        .set_text(node, "gents")
        .await
        .expect_err("chromium has no EditableText");
    assert!(
        matches!(
            err,
            A11yError::Unsupported {
                iface: "EditableText"
            }
        ),
        "{err}"
    );
    assert!(err.needs_pilot());
}
