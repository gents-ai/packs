//! Offline help: works without the daemon (`op: "help"` skips the service).

use serde_json::{Value, json};

const OVERVIEW: &str = "\
Control the operator's Hyprland desktop through the gents-desktopd daemon.
Work happens in the agent workspace `special:gents` by default: launch apps
there and act on them in the background while the operator keeps working.

Typical loop:
1. op=windows: list monitors, workspaces and windows (w1, w2, ...).
2. op=observe window=agent|focused|wN: a screenshot of that one window plus a
   numbered element table (#1, #2, ...) and a `snapshot` id.
3. op=act lines=[...] snapshot=<id>: run commands against that observation.
   Re-observe after anything that changes the window; #N only means something
   inside its own snapshot, and a snapshot expires.
4. op=stop cancels everything in flight; op=doctor explains setup problems.";

const COMMANDS: &str = "\
One command per line, 1 to 32 lines. `#N` = element from the snapshot, `wN` =
window from op=windows, `@x,y` = pixel in the snapshot image.

assist and pilot:
  press #N | focus #N | select #N | check #N
  set #N \"text\"        replace the text (needs an editable element)
  insert #N \"text\"     insert at the caret
  value #N 42          set a slider/spin value
  scroll #N up|down [n]
  launch \"app\"         .desktop id or name; opens in the agent workspace
  window wN to agent|<workspace>   (assist: only to/from the agent workspace)
  show agent | hide agent          reveal/hide the agent workspace for the operator
  close wN             asks the operator first
  wait <ms> | wait for #N | wait for title \"...\"

pilot only (real keyboard and pointer on a visible window):
  type \"text\" | key <chord> [to wN]     e.g. key ctrl+l, key Return
  click @x,y [left|right|middle] [double] | drag @x,y @x,y | move @x,y | wheel @x,y dy";

const MODES: &str = "\
mode=assist (default): background only. Accessibility actions on elements,
  launching, moving windows. The operator's pointer, keyboard, focus and visible
  workspace are never touched. Some apps (Chromium, Electron) do not accept
  `set`/`insert` in the background; those lines fail with needs_pilot.
mode=pilot: real virtual keyboard and pointer. The daemon briefly shows and
  focuses the target, acts, then gives the operator their window back. An
  indicator is shown; the operator moving the mouse, pressing the stop key or
  any op=stop aborts immediately. Use it only when assist cannot do the job.
mode=dry_run: parse and check the lines against the policy; nothing runs.";

const SAFETY: &str = "\
The daemon checks every line before it runs:
- Never: password managers, polkit/pinentry/keyring windows, password fields,
  typing sudo / curl|sh / rm -rf / mkfs / dd, the compositor's own key binds,
  session escapes (ctrl+alt+Delete, ctrl+alt+F1..F12), acting while locked.
- Asks the operator with a desktop prompt (Allow/Deny): pressing things named
  delete, send, submit, pay, buy, publish, ... ; close wN; ctrl+w / ctrl+q /
  alt+F4; multi-line text into a terminal; launching a non-.desktop command.
  Allow runs the line; Deny returns denied_by_operator; no answer within 60 s
  returns needs_confirmation: tell the operator, do not retry in a loop.
- Before each step the target is re-checked (window, role, name, position); a
  changed target fails with target_changed: observe again.
- op=stop makes every older snapshot invalid, even for work not yet started.";

const SETUP: &str = "\
1. Install gents-desktopd so it is on PATH, without root via the pack's
   packaging/install-user.sh (~/.local/bin + a systemd user unit), or the
   gents-desktop AUR package; then: systemctl --user enable --now gents-desktopd
2. Optional: include the Hyprland snippet it ships (password managers hidden
   from capture, a stop key, a key to peek at special:gents).
3. Accessibility: op=doctor reports whether it is on. Apps started before it was
   turned on must be restarted to be observable. Chromium/Electron also need
   --force-renderer-accessibility; Qt apps QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1.
4. OCR (optional): install gents/ocr and wire it with tool_calls, then pass
   ocr=true to op=observe.";

/// The help payload for `topic`.
pub fn topic(topic: &str) -> Result<Value, String> {
    let text = match topic {
        "overview" => OVERVIEW,
        "commands" => COMMANDS,
        "modes" => MODES,
        "safety" => SAFETY,
        "setup" => SETUP,
        other => {
            return Err(format!(
                "unknown help topic {other:?}; use overview, commands, modes, safety or setup"
            ));
        }
    };
    Ok(json!({"ok": true, "op": "help", "topic": topic, "help": text}))
}
