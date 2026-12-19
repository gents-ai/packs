# hyprland

Observe and control the operator's Hyprland desktop. Work happens in the
**agent workspace `gents`**, a normal workspace in the operator's bar, unless
the operator asks otherwise: launch apps there and act on them. By default the
operator's view **follows** the agent: an `act` batch that works in `gents`
first switches their view there and leaves it there, so they can watch and
step in. Do not try to switch it back; they move on when they want. Only when
the operator asks for it (e.g. "do this in the background"), pass
`"view": "background"` on that `act` call.

## Loop

1. `{"op": "windows"}`: monitors, workspaces, and windows as `w1`, `w2`, ...
2. `{"op": "observe", "window": "agent"}` (or `"focused"`, or a `wN`): one
   window as an image part, plus a numbered element table and a `snapshot` id:

   ```
   #7 push button "Send" focusable [812,640 96x32]
   #8 entry "Subject" editable value="Q3 report" [80,192 287x35]
   ```

   Pass `"ocr": true` to also get the text read from the image (needs gents/ocr).
3. `{"op": "act", "snapshot": "<id>", "lines": ["press #7"]}`: run 1 to 32
   command lines against that observation. Optional `"view"`: `"follow"`
   (default) or `"background"` (see Modes).
4. Observe again after anything that changes the window. `#N` only means
   something inside its own snapshot, and snapshots expire.

`{"op": "stop"}` cancels everything in flight (including a recording) and
invalidates older snapshots.
`{"op": "doctor"}` explains setup problems. `{"op": "help", "topic": ...}`
(`overview`, `commands`, `modes`, `safety`, `setup`) works offline.

## Commands

In **assist** and **pilot**:

| Command | Does |
|---|---|
| `press #N`, `focus #N`, `select #N`, `check #N` | Accessibility action on the element |
| `set #N "text"` / `insert #N "text"` | Replace the text / insert it at the caret (only where the app exposes editable text) |
| `value #N 42` | Set a slider or spin value |
| `scroll #N up\|down [n]` | Scroll the element |
| `launch "app"` | Open a `.desktop` app (id or name) in the agent workspace |
| `browse "folder"` | Open a folder (absolute, or `~/…`) in the operator's default file manager, in the agent workspace (see Files) |
| `window wN to agent\|<workspace>` | Move a window; in assist only to or from the agent workspace |
| `show agent` / `hide agent` | Switch the operator's view to the agent workspace / back to the workspace they were on |
| `close wN` | Close a window (asks the operator first) |
| `wait <ms>`, `wait for #N`, `wait for title "..."` | Wait, bounded |

**Pilot only** (real keyboard and pointer):

| Command | Does |
|---|---|
| `type "text"` | Type into the focused element |
| `key <chord> [to wN]` | Press a key chord, e.g. `key ctrl+l`, `key Return` |
| `click @x,y [left\|right\|middle] [double]`, `drag @x,y @x,y`, `move @x,y`, `wheel @x,y dy` | Pointer; `@x,y` are pixels of the snapshot image |

## Files

Manage files **through `browse` and the file manager**, never through a
terminal.

- `browse "~/Videos/gents"` opens the folder in the default file manager
  (Omarchy: Files, `folio`) in the agent workspace, like `launch`. A folder
  outside the home folder asks the operator first (`browse_outside_home`);
  `~/.ssh`, `~/.gnupg`, `~/.password-store`, keyrings and the gents
  configuration are refused (`sensitive_folder`). A missing folder fails
  `not_found`; no file manager at all fails `no_file_manager`.
- In **folio** the file list is **not readable by accessibility**: the
  element table has the sidebar (`Documents`, `Videos`, `Trash`, …), the
  toolbar and buttons such as `Empty Trash`, but not the files. Look at the
  observe **image**, then pick files with **pilot**: `click @x,y`, or keys
  (arrows; typing a name filters the folder).
- Deleting asks the operator first: `key Delete` moves the selection to the
  trash (`file_delete`), `key shift+Delete` deletes permanently
  (`permanent_delete`), and pressing `Empty Trash` or `Move to Trash` asks
  too (`destructive_action`). The sidebar place `Trash` only opens the trash
  and does not ask. The prompt shows the folder and, where the app exposes
  it, the selected files.
- **Never use a terminal to work around a missing tool** (deleting, moving or
  renaming files, installing things, …). If `browse` and the file manager
  cannot do it, tell the operator. In a terminal, `key Return` (also
  `KP_Enter`, `ctrl+m`, `ctrl+j`, `ctrl+o`) and text with a line break ask
  the operator first (`terminal_command`); the prompt shows the command.

## Modes (`mode` on `op: "act"`)

- **`assist`** (default): no keyboard or pointer input; the operator's pointer
  and keyboard are never touched. With follow on, a batch that works in the
  agent workspace (`launch`, `#N` of a window there, `window wN to agent`)
  switches the operator's view to it once, before the first line. Chromium and
  Electron apps do not accept `set`/`insert` in the background; those lines
  fail with `needs_pilot`.
- **`pilot`**: the daemon focuses the target and uses a real virtual keyboard
  and pointer. Afterwards the view stays on the agent workspace; keyboard focus
  goes back to the operator's window only if that window is in view. An
  indicator is shown. The operator moving the mouse, the stop key, or
  `op: "stop"` aborts at once. Use pilot only when assist cannot do the job.
- **`dry_run`**: check the lines against the policy; nothing runs and the view
  is never switched.

**`view` on `op: "act"`** chooses per call:

- **`follow`** (the default when omitted): as above. With a hidden `special:`
  agent workspace it is shown and left shown.
- **`background`**: work in the agent workspace without switching the
  operator's view; apps launch there silently, and pilot gives the operator
  their window and workspace back afterwards. Use it only when the operator
  asks.

Omitting `view` uses the operator's setting: follow, unless they turned it off
for the daemon (`GENTS_DESKTOP_FOLLOW=0`). `observe` and `windows` never switch
the view; `show agent` / `hide agent` always do what they say.

## Recording (`op: "record"`)

Record only when the operator asks for a video (e.g. "record this while you
test it"), or to show them a result they asked to see. Never record on your
own initiative, and never to read the screen (use `observe`).

1. `{"op": "record", "action": "start", "window": "agent"}` (or `"focused"`,
   a `wN`, or `"output": "agent"` / `"eDP-1"` for a whole monitor). Optional
   `"fps"` (1–30, default 10) and `"max_secs"` (1–600, default 60). Returns
   `{recording: true, target, path, max_secs}`. One recording at a time.
2. Do the work (`act`, also `pilot`). Recording **never switches the
   operator's view**: a window on a workspace nobody looks at records fine.
3. `{"op": "record", "action": "stop"}` finalises the file and returns
   `{path, duration_ms, frames, dropped, width, height, codec, ended_by}` plus a
   **contact sheet image** (up to 6 evenly spaced frames). Check the sheet to
   confirm the recording shows what was asked, then give the operator the
   `path`. You never get the video itself.

A recording also ends by itself (`ended_by`): `max_secs`, `window_closed`,
`stopped` (`op: "stop"` or the stop key), `locked`; a later `action: "stop"`
still returns its result and sheet. `{"op": "record"}` (status) says what is
recording. Who may be recorded:

- a window in the agent workspace: no prompt;
- any other window, and every whole monitor: the operator is asked first
  (`record_outside_agent_workspace`); Deny returns `denied`;
- never a password manager, polkit/keyring window, or a monitor showing one;
  never while locked.

An orange notification tells the operator while it records. Videos are saved
in `~/Videos/gents/` (their `XDG_VIDEOS_DIR`).

## Screenshots (`op: "screenshot"`)

To **look** at a window, use `observe`. Use `screenshot` only to **save a
file** the operator asked for (e.g. "take a screenshot of the form").

`{"op": "screenshot", "window": "agent"}` (or `"focused"`, a `wN`, or
`"output": "agent"` / `"eDP-1"`) saves a full-resolution PNG and returns
`{path, width, height, bytes}` plus a downscaled **preview image** so you can
check it. Give the operator the `path`. Same rules as recording: a window in
the agent workspace needs no prompt; any other window and every whole monitor
ask first (`screenshot_outside_agent_workspace`); password managers and a
locked screen are never captured; the view never switches. Files go to
`~/Pictures/gents/` (their `XDG_PICTURES_DIR`).

## Safety (enforced by the daemon, not negotiable)

- **Never allowed:**
  - password managers, polkit/pinentry/keyring windows, and password fields;
  - typing `sudo`, `curl … | sh`, `rm -rf /`, `mkfs` or `dd`;
  - the compositor's own key binds and session escapes;
  - anything while the screen is locked.
- **Never allowed (files):** `browse` of `~/.ssh`, `~/.gnupg`,
  `~/.password-store`, keyrings, `~/.config/gents`, `~/.gents` or the daemon's
  runtime folder (`sensitive_folder`).
- **Asks the operator** with a desktop Allow/Deny prompt:
  - pressing things named delete, send, submit, pay, buy, publish, wipe,
    destroy, purge, "empty trash", "move to trash", "delete permanently",
    "throw away"…;
  - `close`;
  - `ctrl+w`, `ctrl+q` and `alt+F4`;
  - in a terminal: `key Return` / `KP_Enter` / `ctrl+m` / `ctrl+j` /
    `ctrl+o`, and `type`/`set`/`insert` text with a line break
    (`terminal_command`; the prompt shows the command being submitted);
  - in a file manager: `Delete` (`file_delete`) and `shift+Delete`
    (`permanent_delete`);
  - `browse` of a folder outside the home folder (`browse_outside_home`);
  - launching something that is not a `.desktop` app.
- **When a prompt is answered or times out:**
  - Allow runs the line.
  - Deny returns `denied_by_operator`.
  - No answer returns `needs_confirmation`. Tell the operator; do not retry in a loop.
- **Before each step the daemon re-checks the target** (window, role, name and
  position). A change fails with `target_changed`: observe again.

## Results

- `act` returns per-line `{line, command, status, code, detail}`, where status
  is `done`, `skipped`, `denied`, `needs_confirmation` or `failed`, plus an
  overall `status`. Codes worth acting on:
  - `needs_pilot`: the app does not accept this in the background; retry the
    line with `mode: "pilot"` if the operator's task needs it.
  - `target_changed`, `stale_snapshot`, `window_moved`: observe again.
  - `operator_took_over`, `focus_lost`, `stopped`: the operator intervened.
    Stop and report; do not retry on your own.
  - `needs_confirmation`, `denied_by_operator`: tell the operator; never loop.
  - `unreachable_text`: the keyboard layout cannot type those characters.
  - `no_file_manager`, `invalid_path`: `browse` cannot open that folder;
    tell the operator (doctor's `file_manager` check says which file manager
    is used).
- When the batch works in the agent workspace and follow is on, `act` also
  returns `view: {switched, workspace}`; `switched: true` means the operator's
  view was moved there before line 1 (line 1's `detail` says so too).
- Pilot batches also return `pilot: {borrowed_focus, restored, ended_by}`
  (plus `recording`, a video path, when the operator turned on audit
  recordings of pilot batches);
  `restored: true` means the desktop is in its end state: input released,
  borders reset, and (follow on) the view left on the agent workspace or
  (follow off) the operator's window back.
- When the daemon is not installed or not running, every op except `help`
  returns `status: "unavailable"` with setup steps.
