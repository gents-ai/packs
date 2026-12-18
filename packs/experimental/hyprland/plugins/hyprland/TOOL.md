# hyprland

Observe and control the operator's Hyprland desktop. Work happens in the
**agent workspace `special:gents`** unless the operator asks otherwise: launch
apps there and act on them in the background while the operator keeps using
their own workspace.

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
   command lines against that observation.
4. Observe again after anything that changes the window. `#N` only means
   something inside its own snapshot, and snapshots expire.

`{"op": "stop"}` cancels everything in flight and invalidates older snapshots.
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
| `window wN to agent\|<workspace>` | Move a window; in assist only to or from the agent workspace |
| `show agent` / `hide agent` | Reveal or hide the agent workspace for the operator |
| `close wN` | Close a window (asks the operator first) |
| `wait <ms>`, `wait for #N`, `wait for title "..."` | Wait, bounded |

**Pilot only** (real keyboard and pointer):

| Command | Does |
|---|---|
| `type "text"` | Type into the focused element |
| `key <chord> [to wN]` | Press a key chord, e.g. `key ctrl+l`, `key Return` |
| `click @x,y [left\|right\|middle] [double]`, `drag @x,y @x,y`, `move @x,y`, `wheel @x,y dy` | Pointer; `@x,y` are pixels of the snapshot image |

## Modes (`mode` on `op: "act"`)

- **`assist`** (default): background only. The operator's pointer, keyboard,
  focus and visible workspace are never touched. Chromium and Electron apps do
  not accept `set`/`insert` in the background; those lines fail with
  `needs_pilot`.
- **`pilot`**: the daemon briefly shows and focuses the target, uses a real
  virtual keyboard and pointer, then gives the operator their window back. An
  indicator is shown. The operator moving the mouse, the stop key, or
  `op: "stop"` aborts at once. Use pilot only when assist cannot do the job.
- **`dry_run`**: check the lines against the policy; nothing runs.

## Safety (enforced by the daemon, not negotiable)

- **Never allowed:**
  - password managers, polkit/pinentry/keyring windows, and password fields;
  - typing `sudo`, `curl … | sh`, `rm -rf /`, `mkfs` or `dd`;
  - the compositor's own key binds and session escapes;
  - anything while the screen is locked.
- **Asks the operator** with a desktop Allow/Deny prompt:
  - pressing things named delete, send, submit, pay, buy, publish…;
  - `close`;
  - `ctrl+w`, `ctrl+q` and `alt+F4`;
  - multi-line text into a terminal;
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
- Pilot batches also return `pilot: {borrowed_focus, restored, ended_by}`;
  `restored: true` means the operator got their window back.
- When the daemon is not installed or not running, every op except `help`
  returns `status: "unavailable"` with setup steps.
