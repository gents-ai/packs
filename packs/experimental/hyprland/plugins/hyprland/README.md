# hyprland plugin workspace (WASM client + gents-desktopd)

Rust workspace for `gents-desktopd`, the native daemon behind the `gents/hyprland`
pack (design: `omarchy-pack-research/10-design.md` §1, §8). It is a self-contained
cargo workspace so it can later move into its own repo or a generic `linux` pack.

| Crate | Purpose |
|---|---|
| `crates/desktop-core` | Pure core shared by the daemon and the WASM plugin: versioned protocol types (`/v1/*`, `PROTOCOL_VERSION = 1`), the `act.lines` grammar and per-mode table, the deterministic safety policy, snapshots with TTL and the stop latch, target re-verification and snapshot-image → desktop coordinate mapping. No OS dependencies; builds for native targets and `wasm32-wasip1`. |
| `crates/desktop-backend` | The seams the daemon talks to: `Compositor` (windows, binds, version, doctor; from M5 also `launch`, `move_window` (never follows), `close_window`, `toggle_special` and a `WindowEvent` broadcast; from M6 `cursor_pos`, atomic `focus(&[FocusStep])`, `show_driving`/`end_driving` and `mark_window`), `SessionProbe` (lock state, session checks), `WindowCapture`, `Accessibility` (walk; from M5 `identity` (with `focused` since M6), `check_action`, `perform` of an `ElementAction`, all resolved only through the daemon's stored snapshot), `ConfirmPrompt` (the operator prompt; only a click can allow) and, from M6, `PilotInput`/`InputSession` (virtual keyboard and pointer of one pilot lease). Later backends (sway, niri) plug in here. |
| `crates/backend-hyprland` | Own Hyprland IPC client: instance discovery without session env vars, `j/` queries with typed models, Lua dispatch through an injection-safe literal encoder (classic fallback for non-Lua configs), the `.socket2.sock` event stream with reconnect, and the `wN` window model. `exec` turns an argv into a `sh -c` line with every argument single-quoted (Hyprland runs `exec_cmd` through `/bin/sh`), behind `uwsm-app --` when that is on `PATH`; `Hyprland` implements the M5 compositor actions (`exec_cmd` with `{ workspace = "special:gents silent" }`, `window.move` with `follow = false`, `window.close`, `workspace.toggle_special`) and republishes socket2 events as `WindowEvent`s. For pilot (M6) it reads `j/cursorpos`, focuses through one Lua `dispatch function() … end` (`toggle_special` + `focus`, or `focus({ workspace = … })`), shows and dismisses the red `hl.notification.create` indicator (dismissal matches the exact text through `hl.notification.get()`), and sets/unsets `border_color` with `hl.dsp.window.set_prop`. Tested against recorded fixtures in `tests/fixtures/` and a fake socket. |
| `crates/gents-desktopd` | The daemon binary: loopback HTTP API with Bearer auth (`/v1/hello`, `doctor`, `windows`, `observe`, `act`, `status`, `stop`), and the CLI `run \| attach \| status \| stop \| doctor \| windows`. `act` runs assist and dry-run batches (see below); `apps` reads `.desktop` entries from the XDG data dirs. `crates/gents-desktopd/contrib/gents-desktopd.service` is the systemd user unit. |
| `crates/prompt-notify` | The Hyprland-layer confirmation prompt: an `org.freedesktop.Notifications` notification with Allow/Deny actions (zbus). It talks only to the unique bus name owning the notification service, so another client cannot forge an `ActionInvoked`; no `actions` capability means "no prompt available" (a layer-shell fallback is a TODO). Tested against a fake server on a private `dbus-daemon`. |
| `crates/backend-wayland` | Session discovery without `WAYLAND_DISPLAY` (`$XDG_RUNTIME_DIR` or `/run/user/<uid>` `wayland-N`), and `Capturer`: a long-lived connection on a dedicated event thread that keeps the `ext_foreign_toplevel_list_v1` and `wl_output` lists current and captures a toplevel (identifier = Hyprland `stableId`) or an output with `ext-image-copy-capture-v1` into a memfd `wl_shm` buffer, then downscales (SIMD, `fast_image_resize`) and JPEG-encodes. Blocking API: call it from `spawn_blocking`. No `unsafe`: pixels are read back with `pread`, not `mmap`. `input` (M6): `SeatInput`, one connection and thread per pilot lease that reads the seat keymap from `wl_keyboard` (with `pread`), creates a `zwlr_virtual_pointer_v1` and a `zwp_virtual_keyboard_v1` carrying that **same** keymap on first use, tracks everything held down so it is always released, and watches an input-idle notification for operator activity; `KeymapIndex` maps text and chords with `kbvm` (pure-Rust XKB). |
| `crates/backend-atspi` | `A11y` (tokio, a11y bus without `p2p`): `org.a11y.Status` get/set, apps with pids, window → frame matching (pid, title, size), a bounded parallel walk to desktop-core `Element`s in desktop coordinates (Hyprland `at` + `CoordType::Window` extents) with an `#N` → object map, and background actions (`press`, `toggle`, `focus`, `set_text`, `insert_text`, `set_value`, `select`, `scroll_to`) that return `Unsupported { iface }` (→ `failed: needs_pilot`) when the interface is missing. `identity()` feeds `verify_target`; `Node::missing_interface` answers dry runs from the walk without a D-Bus call. |

## Running the daemon

```sh
gents-desktopd run                      # normally: systemctl --user enable --now gents-desktopd
gents-desktopd doctor                   # or --json; exit status 1 when a check fails
gents-desktopd windows --json
gents-desktopd status --json            # for the bar widget
gents-desktopd stop                     # bumps the stop generation (cancels agent work)
gents-desktopd attach --port 18776      # gents service shim: prints {url,token,protocol,version}, waits for SIGTERM
```

`run` writes `$XDG_RUNTIME_DIR/gents-desktop/token` (0600, kept across
restarts) and `endpoint.json` (0600), and listens on `127.0.0.1:18776`
(`--port` or `GENTS_DESKTOP_PORT`). Every subcommand accepts
`--runtime-dir DIR` (or `GENTS_DESKTOP_RUNTIME_DIR`) to use
`DIR/gents-desktop/` instead, e.g. in a sandbox where `$XDG_RUNTIME_DIR` is
read-only: `gents-desktopd --runtime-dir target/rt run --port 18799`. Hyprland
itself is still found under the real runtime dir. `GENTS_DESKTOP_LOG=debug`
logs Hyprland events.

## Build and check

The repo pins the toolchain in `/rust-toolchain.toml` (Rust 1.99.1 with the
`wasm32-wasip1` target); rustup picks it up from any directory below the repo
root. The workspace itself declares `rust-version = "1.85"` (edition 2024);
`backend-wayland` and `gents-desktopd` declare 1.95 because `kbvm` 0.2 needs it.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace                   # prompt-notify's bus tests need dbus-daemon (skipped without)
cargo build -p desktop-core --target wasm32-wasip1
cargo deny check licenses bans sources   # cargo install cargo-deny --locked
```

The repo-root `.cargo/config.toml` sets SIMD `rustflags` only for
`[target.wasm32-wasip1]`, so native builds are unaffected and the wasm build of
`desktop-core` gets the same flags as the pack plugins.

### Live checks (M4, this machine)

Examples read nothing but the compositor and the a11y bus; window geometry comes
from `hyprctl -j clients` (read-only):

```sh
cargo run --release -p backend-wayland --example capture -- --repeat 3 18000016 output:eDP-1
hyprctl -j clients | cargo run --release -p backend-atspi --example a11y -- walk org.gnome.Papers -
cargo test -p backend-wayland --test live -- --ignored --nocapture
cargo test -p backend-atspi --test live -- --ignored --nocapture --test-threads 1
```

Release timings (aarch64 Asahi, scale 1.6, 2026-12-17), warm:
- **Capture.** A 1400×960 window takes 16–38 ms end to end (capture 4–16 ms, read 1 ms, resize 3–5 ms, JPEG 8 ms). A 1250×1570 window (not resized) takes 23–34 ms. A **2560×1664 output** takes 36–41 ms downscaled to 1280, or 57 ms at full width; the first capture after connect takes up to 180 ms. The debug build takes about 0.5 s.
- **Walk.** Papers (41 nodes) takes 5–50 ms. Chromium takes 13–95 ms for 144–234 visited nodes, or 24–80 ms for the whole 230–322-node trees.

Known quirks:
- Chromium on Wayland reports web-content extents in **device** pixels. The walker detects this and rescales them (`model::device_pixel_scale`).
- GTK4 header-bar buttons report extents about 6 px above and left of where they are drawn.
- The toplevel capture of a hidden `special:gents` window does **not** include its open popovers (they are separate `xdg_popup` surfaces). The a11y tree still lists them.
- Chromium's tab names carry live text ("clicked - Memory usage - 25.2 MB"), so a `press` on a tab from an older snapshot can fail `target_changed`; re-observe.
- Pinta's window class is its desktop id (`com.github.PintaProject.Pinta`), not its `StartupWMClass`, and its process is `dotnet`; launch tracking matches the id.

## `/v1/act` (M5: assist and dry run)

`POST /v1/act` takes `{lines, mode, snapshot}` and returns one result per line.

1. **Refusals before anything runs.** A locked session gives 409 `locked`. Any line
   that does not parse gives 400 (all or nothing). A batch with `#N` needs
   `snapshot`, which must be known, unexpired and newer than the last `stop`:
   otherwise 409 `stale_snapshot`.
2. **Before every line.** The stop generation taken at the start must still be
   current (else this and the remaining lines are `skipped: stopped`), and the
   60 s deadline must not have passed (`skipped: deadline`). Prompt waits do not
   count against the deadline.
3. **Per line.** Mode table, then `policy::evaluate` with the live window, the
   snapshot element, the compositor binds (read once per call, only for `key`)
   and whether `launch` resolved to a `.desktop` entry. The resolved `Exec`
   argv also goes through the dangerous-text check.
   - A deny is `denied` with the policy code. `key`, `type` and pointer lines
     are `denied: mode_not_allowed` in assist; pilot runs them (see below).
   - The target is re-verified: the snapshot window must still exist with the
     same address and pid, and the element's live role, name and bounds
     (AT-SPI `identity`) must match the snapshot (`failed: target_changed`).
   - A confirm raises the desktop prompt (one at a time; `/v1/status` says
     `prompt_pending`). Allow re-verifies and runs. Deny or dismiss is `denied:
     denied_by_operator`. A timeout (60 s) is `needs_confirmation:
     prompt_timeout`, and no usable notifier is `needs_confirmation:
     prompt_unavailable`. `stop` withdraws the prompt.
   - Execution: element verbs map to AT-SPI (`check` → toggle, `set` →
     `SetTextContents`, `insert` → `InsertText`, `scroll` → `ScrollTo`); a
     missing interface is `failed: needs_pilot`. `launch` resolves a `.desktop`
     entry by id, `Name` or last id segment, builds the argv with field codes
     dropped, runs it into `special:gents silent`, then follows `openwindow`
     events for up to 8 s (1.5 s after the app's window landed) and moves the
     app's windows that open elsewhere (class match against `StartupWMClass`,
     id, id segment or program, or a process running the program) into
     `special:gents` without following. `window wN to …` moves without
     following; `show/hide agent` toggle only when needed; `close wN` always
     confirms; `wait` lines are bounded and stop-aware.
4. In assist the first line that does not complete ends the batch (`skipped:
   not_reached`). A dry run evaluates every line without side effects or
   prompts: `skipped: dry_run` (would run), `skipped: would_confirm`, or the
   denial or failure it would hit (`needs_pilot` is predicted from the walk's
   interfaces). Since M6 this includes pilot-only lines: `key`, `type` and
   pointer lines go through the full policy (e.g. `key ctrl+q` is
   `would_confirm: confirm_chord`, a compositor bind is `denied`), `@x,y` is
   mapped against the live window (`window_moved`, `outside_window`), and
   `type`/`key` without `to` are evaluated against the window pilot would use
   (the snapshot's window, else the focused one). A dry run opens no input
   session, so unreachable characters are only reported by the real run.

Live check (2026-12-17, this machine, debug build, operator on workspace 4):
Papers Main Menu opened and closed by `press`; Chromium web fields answered
`needs_pilot` for `set`/`insert`; Chromium "Send" is `would_confirm` in a dry run;
`stop` during a `wait` cancelled the batch and staled the snapshot; `launch
"pinta"` opened Pinta in `special:gents` through `uwsm-app` (an
`app-Hyprland-pinta-*.scope`), with the operator's workspace and focus unchanged.

## Pilot mode (M6)

`mode: "pilot"` drives the real seat with a virtual keyboard and pointer. The
assist path is unchanged; everything below only happens in pilot.

- **Lease.** One pilot batch at a time: a second one gets 409 `pilot_busy`;
  assist batches still run. `/v1/status` says `pilot`. At lease start the daemon
  records the cursor position, opens a `SeatInput` (reads the seat keymap,
  starts the activity watch, creates no device) and shows the red Hyprland
  notification *"gents agent is driving: move the mouse or press
  SUPER+CTRL+ALT+Escape to stop"* (timeout: deadline + prompt timeout + 10 s).
  Without the notification no input is sent (`failed: indicator_failed`).
- **Borrow focus.** Before the first input into a window that is not focused,
  the operator's focused window, active workspace and `special:gents` visibility
  are recorded, then one atomic Lua function shows the target's special
  workspace (if hidden) and focuses the target; the target gets a red
  `border_color` (best effort). Input is only sent once the target is the
  focused window (`skipped: focus_lost` if it does not get focus within 0.8 s).
  If focus later leaves the driven window (the operator clicked elsewhere, a
  dialog opened), the batch stops with `focus_lost` instead of taking it back.
- **Restore guard.** After the lines, on every exit path (done, a failed line,
  stop, takeover, deadline, a panic inside a line, which then answers 500): all
  keys and buttons are released and the devices destroyed; `special:gents` is
  hidden again if it was hidden before; focus goes back to the operator's
  window (or workspace) unless the operator already moved it to a window of
  their choice; borders are reset; the notification is replaced by a short
  "gents agent stopped driving". The HTTP handler runs `act` in its own task,
  so a client disconnect cannot skip the guard. `ActResponse.pilot` reports
  `{borrowed_focus, restored, ended_by, detail}`.
- **Takeover detection**, before every input step and between keystrokes and
  drag steps: the stop latch (`stopped`); another confirmation prompt pending
  (`prompt_pending`); the session lock (`locked`, before each input line);
  foreign input from the idle notifier (`operator_took_over`); and
  `cursorpos` more than 2 px from where the last virtual motion left it (or
  from the lease start) (`operator_took_over`). The remaining lines are
  skipped with the same code. Our own focus changes and confirmation prompts
  (the operator moves the mouse to answer) re-arm the baseline.
- **Commands.** `type "…"` maps the text with the seat keymap (characters the
  layout cannot type: `failed: unreachable_text`, listed, before focus is
  borrowed) and types into the target window: the window this batch drives,
  else the snapshot's window, else the focused window. `key <chord> [to wN]`
  re-reads the compositor binds right before sending. `click`, `drag`, `move`
  and `wheel` map `@x,y` through the snapshot's image map against the **live**
  window (`failed: window_moved` on move, resize or scale change) and refuse
  points outside the window's visible part (`failed: outside_window`).
  `set #N`/`insert #N` on an element without `EditableText` focus the window,
  `grab_focus` the element, require AT-SPI `focused` (`failed: focus_failed`),
  then send `ctrl+a` (set) and type. `launch` still opens in `special:gents`.
  Typed text is never logged; details carry counts only.
- **Keymap.** The virtual keyboard gets the seat's own keymap bytes, so the
  operator's layout is kept. Characters are found by search over the keymap's
  lookup table: first layout group first, then fewest level modifiers (none,
  Shift, AltGr, …), then the lowest keycode; Control/Alt/Super are never used
  to reach a character and keycodes above 255 are skipped (Xwayland). TODO:
  dead keys, compose and characters of no layout (a temporary keymap swap).
- **Delays.** 8 ms after each key press and release, 30 ms click hold, 90 ms
  double-click gap, drags in 10 steps of 16 ms.
- **Knobs** (read by `run`): `GENTS_DESKTOP_KEY_DELAY_MS` (default 8) and
  `GENTS_DESKTOP_PILOT_IDLE_MS` (input-idle timeout of the activity watch,
  default 1; `0` turns that signal off and keeps the cursor check).

What takeover detection cannot see: keyboard input when the compositor offers
no `ext_idle_notifier_v1` (or `GENTS_DESKTOP_PILOT_IDLE_MS=0`); operator input
in the ~1 ms between sending one of our events and its roundtrip (it is
attributed to us); pointer movement that ends within 2 px of where it started
between two checks; movement during our own focus change (the baseline is
re-read right after it). Not verified without injecting input: that Hyprland
answers our own virtual events with `resumed` *before* the roundtrip's `done`
(if it did not, every pilot batch would stop with `operator_took_over` after
its first key; set `GENTS_DESKTOP_PILOT_IDLE_MS=0` and report it), and how it
honours a 1 ms idle timeout.

Live checks (read-only, 2026-12-17, operator at the keyboard, no input sent):
`cargo run -p backend-wayland --example input_probe -- 60` bound the seat, both
managers and `ext_idle_notifier_v1` v2, read the 35 663-byte keymap (layout
"English (US)", 1 group), mapped `Hello, World!` to 13 strokes and `ctrl+l` to
keycode 38 + Control, reported `é € ✓` as unreachable, and created and
destroyed a virtual pointer without events (3–14 ms). The input-idle
notification delivered `idled`; no `resumed` arrived during the 60 s watch
(no operator activity then). `j/cursorpos` answered `{"x": 555, "y": 696}`.
`cargo test -p backend-wayland --test live -- --ignored` covers the same.

## Licence

Apache-2.0. `deny.toml` allows only permissive licences (plus MPL-2.0); GPL,
LGPL and AGPL dependencies are rejected.
