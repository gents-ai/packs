//! Live AT-SPI check. Window data comes from Hyprland, read-only, on stdin:
//!
//! ```sh
//! hyprctl -j clients | cargo run --release -p backend-atspi --example a11y -- status
//! hyprctl -j clients | cargo run --release -p backend-atspi --example a11y -- apps
//! hyprctl -j clients | cargo run --release -p backend-atspi --example a11y -- walk CLASS [TITLE] [--print N] [--all] [--concurrency N]
//! hyprctl -j clients | cargo run --release -p backend-atspi --example a11y -- press CLASS TITLE ROLE NAME
//! hyprctl -j clients | cargo run --release -p backend-atspi --example a11y -- set CLASS TITLE ROLE NAME TEXT
//! ```
//! `TITLE` may be `-` (first window of the class). Only the agent-workspace (`gents`) test
//! windows should be targeted by `press`/`set`.

use std::io::Read;
use std::time::{Duration, Instant};

use backend_atspi::{A11y, WalkOpts, WindowCtx, WindowHint};
use desktop_core::snapshot::verify_target;

struct Client {
    address: String,
    pid: u32,
    class: String,
    title: String,
    workspace: String,
    at: (i32, i32),
    size: (u32, u32),
}

fn clients() -> Result<Vec<Client>, Box<dyn std::error::Error>> {
    let mut s = String::new();
    std::io::stdin().read_to_string(&mut s)?;
    let v: serde_json::Value = serde_json::from_str(&s)?;
    let num = |v: &serde_json::Value, i: usize| v[i].as_i64().unwrap_or(0);
    Ok(v.as_array()
        .ok_or("expected hyprctl -j clients JSON")?
        .iter()
        .map(|c| Client {
            address: c["address"].as_str().unwrap_or_default().to_owned(),
            pid: c["pid"].as_u64().unwrap_or(0) as u32,
            class: c["class"].as_str().unwrap_or_default().to_owned(),
            title: c["title"].as_str().unwrap_or_default().to_owned(),
            workspace: c["workspace"]["name"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            at: (num(&c["at"], 0) as i32, num(&c["at"], 1) as i32),
            size: (num(&c["size"], 0) as u32, num(&c["size"], 1) as u32),
        })
        .collect())
}

fn pick<'a>(cs: &'a [Client], class: &str, title: &str) -> Result<&'a Client, String> {
    cs.iter()
        .find(|c| c.class == class && (title == "-" || c.title == title))
        .ok_or_else(|| format!("no window class={class} title={title}"))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).map(String::as_str).unwrap_or("-");
    let print_n = args
        .iter()
        .position(|a| a == "--print")
        .and_then(|i| args.get(i + 1))
        .and_then(|n| n.parse().ok());
    let t = Instant::now();
    let a = A11y::connect().await?;
    println!(
        "connected in {:?}; a11y enabled = {}",
        t.elapsed(),
        a.is_enabled().await?
    );
    match arg(0) {
        "status" => {}
        "apps" => {
            let t = Instant::now();
            let apps = a.apps().await?;
            println!("{} apps in {:?}", apps.len(), t.elapsed());
            for app in apps {
                println!(
                    "  {} {:?} pid={:?} toolkit={}",
                    app.bus_name, app.name, app.pid, app.toolkit
                );
            }
        }
        cmd @ ("walk" | "press" | "set") => {
            let cs = clients()?;
            let c = pick(&cs, arg(1), arg(2))?;
            println!(
                "window {} {} {:?} ws={} at={:?} size={:?}",
                c.address, c.class, c.title, c.workspace, c.at, c.size
            );
            let t = Instant::now();
            let hint = WindowHint {
                pid: c.pid,
                title: c.title.clone(),
                size: c.size,
            };
            let m = a.find_frame(&hint).await?.ok_or("no matching frame")?;
            println!(
                "frame {} {} {:?} app={:?} reason={:?} ambiguous={} in {:?}",
                m.frame,
                m.role,
                m.name,
                m.app.name,
                m.reason,
                m.ambiguous,
                t.elapsed()
            );
            let win = WindowCtx {
                address: c.address.clone(),
                pid: c.pid,
                at: c.at,
            };
            let mut opts = WalkOpts::default().with_timeout(Duration::from_secs(5));
            if args.iter().any(|a| a == "--all") {
                // Whole tree: no pruning of hidden subtrees, list every node.
                (opts.only_showing, opts.skip_structural) = (false, false);
            }
            if let Some(c) = args
                .iter()
                .position(|a| a == "--concurrency")
                .and_then(|i| args.get(i + 1))
            {
                opts.concurrency = c.parse()?;
            }
            let walk = a.walk(&m.frame, &win, &opts).await?;
            let s = walk.stats;
            println!(
                "walk: visited={} listed={} hidden_subtrees={} errors={} depth={} truncated={} fetch={:?} total={:?}",
                s.visited,
                s.listed,
                s.hidden_subtrees,
                s.errors,
                s.max_depth,
                walk.truncated,
                s.fetch,
                s.total
            );
            if cmd == "walk" {
                for e in walk.elements.iter().take(print_n.unwrap_or(40)) {
                    let raw = walk
                        .node(e.id)
                        .map(|n| n.raw_actions.clone())
                        .unwrap_or_default();
                    let obj = walk
                        .node(e.id)
                        .map(|n| n.obj.path.clone())
                        .unwrap_or_default();
                    println!(
                        "  {}  verbs={:?} atspi_actions={raw:?} {obj}",
                        e.to_line(),
                        e.actions
                    );
                }
                return Ok(());
            }
            let (role, name) = (arg(3), arg(4));
            let el = walk
                .find(role, name)
                .ok_or_else(|| format!("no {role} {name:?} in walk"))?;
            println!("target {}", el.to_line());
            let node = walk.node(el.id).ok_or("unresolvable id")?;
            println!(
                "  raw actions {:?} interfaces {:?}",
                node.raw_actions, node.interfaces
            );
            let snap = desktop_core::snapshot::ElementIdentity {
                window_address: win.address.clone(),
                pid: win.pid,
                role: el.role.clone(),
                name: el.name.clone(),
                bounds: el.bounds,
                focused: false,
            };
            let live = a.identity(node, &win).await?;
            println!("  verify_target -> {:?}", verify_target(&snap, &live));
            let t = Instant::now();
            if cmd == "press" {
                let r = a.press(node).await;
                println!("press -> {r:?} in {:?}", t.elapsed());
            } else {
                let r = a.set_text(node, arg(5)).await;
                let needs_pilot = r.as_ref().err().is_some_and(|e| e.needs_pilot());
                println!(
                    "set_text -> {r:?} needs_pilot={needs_pilot} in {:?}",
                    t.elapsed()
                );
            }
        }
        other => return Err(format!("unknown command {other}").into()),
    }
    Ok(())
}
