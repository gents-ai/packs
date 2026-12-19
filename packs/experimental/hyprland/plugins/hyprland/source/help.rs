//! Offline help: works without the daemon (`op: "help"` skips the service).

use serde_json::{Value, json};

const OVERVIEW: &str = "\
Control the operator's Hyprland desktop through the gents-desktopd daemon.
Work happens in the agent workspace `gents`, a normal workspace in the
operator's bar: launch apps there and act on them. By default the operator's
view follows the agent to `gents` and stays there, so they watch it work.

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
window from op=windows, `@x,y` = pixel in the snapshot image. op=act also takes
mode=assist|dry_run|pilot and view=follow|background (see topic modes).

assist and pilot:
  press #N | focus #N | select #N | check #N
  set #N \"text\"        replace the text (needs an editable element)
  insert #N \"text\"     insert at the caret
  value #N 42          set a slider/spin value
  scroll #N up|down [n]
  launch \"app\"         .desktop id or name; opens in the agent workspace
  browse \"folder\"      open a folder (absolute or ~/...) in the default file
                       manager, in the agent workspace; outside your home
                       asks first, ~/.ssh and other secret folders never
  window wN to agent|<workspace>   (assist: only to/from the agent workspace)
  show agent | hide agent          switch the operator's view to the agent
                       workspace / back to where they were
  close wN             asks the operator first
  wait <ms> | wait for #N | wait for title \"...\"

pilot only (real keyboard and pointer on a visible window):
  type \"text\" | key <chord> [to wN]     e.g. key ctrl+l, key Return
  click @x,y [left|right|middle] [double] | drag @x,y @x,y | move @x,y | wheel @x,y dy

Files: manage them with browse and the file manager, never through a
terminal. In folio (Omarchy's Files) the file list is not readable by
accessibility: observe the image, then pick files with pilot (click @x,y,
or keys: arrows, type a name to filter). Delete (file_delete) and
shift+Delete (permanent_delete) ask the operator first; so does pressing
Empty Trash or Move to Trash. The sidebar place Trash only opens it.

Screen recording (op=record, not an act line; only when the operator asks
for a video, or to show a result):
  op=record action=start [window=agent|focused|wN | output=agent|<name>]
            [fps=1..30 (10)] [max_secs=1..600 (60)]
      one recording at a time; returns {recording, target, path, max_secs}.
      Never switches the view: a window on a hidden workspace records fine,
      so you can act (also in pilot) while it records.
  op=record action=stop
      finalises the file and returns {path, duration_ms, frames, dropped,
      width, height, codec, ended_by} plus a contact sheet image (up to 6
      evenly spaced frames). You get the path, never the video itself.
  op=record (action=status): what is recording, and the last result.
  It also ends by itself at max_secs, when the window closes, on op=stop or
  the stop key, and when the session locks (ended_by says which).

Saved screenshot (op=screenshot; to look at a window use op=observe instead):
  op=screenshot [window=agent|focused|wN | output=agent|<name>]
      saves a full-resolution PNG and returns {path, width, height, bytes}
      plus a downscaled preview image. Only when the operator wants a file.";

const MODES: &str = "\
mode=assist (default): no keyboard or pointer input. Accessibility actions on
  elements, launching, moving windows. A batch that works in the agent
  workspace first switches the operator's view there (once, reported as
  `view: {switched, workspace}`) and does not switch back: they watch. The
  operator's pointer and keyboard are never touched. Some apps (Chromium,
  Electron) do not accept `set`/`insert` in the background; those lines fail
  with needs_pilot.
mode=pilot: real virtual keyboard and pointer. The daemon focuses the target
  and acts; the view stays on the agent workspace afterwards (focus returns
  to the operator's window only if it is in view). An indicator is shown; the
  operator moving the mouse, pressing the stop key or any op=stop aborts
  immediately. Use it only when assist cannot do the job.
mode=dry_run: parse and check the lines against the policy; nothing runs and
  the view is never switched.
view=follow|background on op=act chooses per call:
  follow (the default) switches the operator's view to the agent workspace
  so they can watch and step in (a special: workspace is shown);
  background works there without switching (silent launch) and pilot gives
  their window and workspace back. Use background only when the operator
  asks (e.g. \"do this in the background\"). Without view, the operator's
  setting applies: follow, unless they set GENTS_DESKTOP_FOLLOW=0.";

const SAFETY: &str = "\
The daemon checks every line before it runs:
- Never: password managers, polkit/pinentry/keyring windows, password fields,
  typing sudo / curl|sh / rm -rf / mkfs / dd, the compositor's own key binds,
  session escapes (ctrl+alt+Delete, ctrl+alt+F1..F12), acting while locked.
- Asks the operator with a desktop prompt (Allow/Deny): pressing things named
  delete, send, submit, pay, buy, publish, wipe, empty trash, move to trash,
  ... ; close wN; ctrl+w / ctrl+q / alt+F4; launching a non-.desktop
  command; in a terminal, Return / KP_Enter / ctrl+m / ctrl+j / ctrl+o or
  text with a line break (terminal_command; the prompt shows the command);
  in a file manager, Delete (file_delete) and shift+Delete
  (permanent_delete); browse of a folder outside the home folder
  (browse_outside_home).
- Never use a terminal to work around a missing tool (deleting, moving or
  renaming files, installing things): use browse and the file manager, or
  ask the operator. browse never opens ~/.ssh, ~/.gnupg, password stores,
  keyrings or the gents configuration (sensitive_folder).
  Allow runs the line; Deny returns denied_by_operator; no answer within 60 s
  returns needs_confirmation: tell the operator, do not retry in a loop.
- Before each step the target is re-checked (window, role, name, position); a
  changed target fails with target_changed: observe again.
- op=stop makes every older snapshot invalid, even for work not yet started.
- Recording and saved screenshots: never a password manager or similar
  window, nor a monitor that shows one; a window in the agent workspace is
  captured without asking, any other window and every whole monitor ask the
  operator first (reasons record_outside_agent_workspace and
  screenshot_outside_agent_workspace); never while locked. An orange
  notification shows while it records; op=stop or the stop key ends it.
  Videos go to ~/Videos/gents/ (XDG_VIDEOS_DIR), screenshots to
  ~/Pictures/gents/ (XDG_PICTURES_DIR); typed text is never logged.";

const SETUP: &str = "\
1. Install gents-desktopd so it is on PATH, without root via the pack's
   packaging/install-user.sh (~/.local/bin + a systemd user unit), or the
   gents-desktop AUR package; then: systemctl --user enable --now gents-desktopd
2. Optional: include the Hyprland snippet it ships (password managers hidden
   from capture, a stop key, SUPER+CTRL+ALT+G to go to the agent workspace
   gents and back).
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
