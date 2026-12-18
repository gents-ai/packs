# hyprland plugin workspace (WASM client + gents-desktopd)

Rust workspace for `gents-desktopd`, the native daemon behind the `gents/hyprland`
pack (design: `omarchy-pack-research/10-design.md` §1, §8). It is a self-contained
cargo workspace so it can later move into its own repo or a generic `linux` pack.

| Crate | Purpose |
|---|---|
| `crates/desktop-core` | Pure core shared by the daemon and the WASM plugin: versioned protocol types (`/v1/*`, `PROTOCOL_VERSION = 1`), the `act.lines` grammar and per-mode table, the deterministic safety policy, snapshots with TTL and the stop latch, target re-verification, snapshot-image → desktop coordinate mapping, and `AgentWorkspace` (the configurable agent workspace: dispatch form `name:gents` / `9` / `special:gents`, `j/` name, `is_special()`), and `apps::file_manager` (file-manager profiles as data, the generic `Categories=FileManager` fallback, and the `browse` folder rules). No OS dependencies; builds for native targets and `wasm32-wasip1`. |
| `crates/desktop-backend` | The seams the daemon talks to: `Compositor` (windows, binds, version, doctor; from M5 also `launch`, `move_window` (never follows), `close_window`, `toggle_special` and a `WindowEvent` broadcast; from M6 `cursor_pos`, atomic `focus(&[FocusStep])`, `show_driving`/`end_driving` and `mark_window`), `SessionProbe` (lock state, session checks), `WindowCapture`, `Accessibility` (walk; from M5 `identity` (with `focused` since M6), `check_action`, `perform` of an `ElementAction`, all resolved only through the daemon's stored snapshot; `focused_line` and `selected_names` read prompt context), `ConfirmPrompt` (the operator prompt; only a click can allow) and, from M6, `PilotInput`/`InputSession` (virtual keyboard and pointer of one pilot lease). Later backends (sway, niri) plug in here. |
| `crates/backend-hyprland` | Own Hyprland IPC client: instance discovery without session env vars, `j/` queries with typed models, Lua dispatch through an injection-safe literal encoder (classic fallback for non-Lua configs), the `.socket2.sock` event stream with reconnect, and the `wN` window model. `exec` turns an argv into a `sh -c` line with every argument single-quoted (Hyprland runs `exec_cmd` through `/bin/sh`), behind `uwsm-app --` when that is on `PATH`; `Hyprland` implements the M5 compositor actions (`exec_cmd` with `{ workspace = "name:gents silent" }`, `window.move` with `follow = false`, `window.close`, `workspace.toggle_special`) and republishes socket2 events as `WindowEvent`s. For pilot (M6) it reads `j/cursorpos`, focuses through one Lua `dispatch function() … end` (`toggle_special` + `focus`, or `focus({ workspace = … })`, which is also the follow-view switch `focus({ workspace = "name:gents" })`), shows and dismisses the red `hl.notification.create` indicator (dismissal matches the exact text through `hl.notification.get()`), and sets/unsets `border_color` with `hl.dsp.window.set_prop`. Tested against recorded fixtures in `tests/fixtures/` and a fake socket. |
| `crates/gents-desktopd` | The daemon binary: loopback HTTP API with Bearer auth (`/v1/hello`, `doctor`, `windows`, `observe`, `act`, `record`, `screenshot`, `status`, `stop`), and the CLI `run \| attach \| status \| stop \| doctor \| windows`. `act` runs assist and dry-run batches (see below); `view` holds the agent workspace and follow view; `apps` reads `.desktop` entries from the XDG data dirs; `files` finds the default file manager (XDG mimeapps), a window's file-manager profile and validates `browse` folders; `record` runs screen recordings and `screenshot` saves PNGs (see below). `crates/gents-desktopd/contrib/gents-desktopd.service` is the systemd user unit (`KillMode=mixed`, so a stop lets the daemon finalise a recording). |
| `crates/recorder` | Screen recording without an async runtime: a capture thread fills one frame slot every `1/fps` (waits for a frame with new content until the slot is due, else repeats the last one), a bounded channel (frames the encoder cannot take are dropped and counted), and a writer thread that pipes `bgr0` frames into an **`ffmpeg` child** started with an argv in its own process group (`libx264` mp4 `+faststart`, else `libvpx-vp9` webm; encoders parsed from `ffmpeg -encoders`). The size is fixed by the first frame (≤ 1920 wide, even); later frames are scaled or letterboxed. Keeps up to 6 evenly spaced thumbnails for a contact sheet; builds `$XDG_VIDEOS_DIR/gents/` paths (0600 files, 0700 directory). ffmpeg is a separate program; no libav* is linked. |
| `crates/prompt-notify` | The Hyprland-layer confirmation prompt: an `org.freedesktop.Notifications` notification with Allow/Deny actions (zbus). It talks only to the unique bus name owning the notification service, so another client cannot forge an `ActionInvoked`; no `actions` capability means "no prompt available" (a layer-shell fallback is a TODO). Tested against a fake server on a private `dbus-daemon`. |
| `crates/backend-wayland` | Session discovery without `WAYLAND_DISPLAY` (`$XDG_RUNTIME_DIR` or `/run/user/<uid>` `wayland-N`), and `Capturer`: a long-lived connection on a dedicated event thread that keeps the `ext_foreign_toplevel_list_v1` and `wl_output` lists current and captures a toplevel (identifier = Hyprland `stableId`) or an output with `ext-image-copy-capture-v1` into a memfd `wl_shm` buffer, then downscales (SIMD, `fast_image_resize`) and JPEG-encodes. `Capturer::stream` keeps one session and one memfd buffer open for recordings (`next_frame(until)`: a frame with new content, or `None` at the deadline). Blocking API: call it from `spawn_blocking`. No `unsafe`: pixels are read back with `pread`, not `mmap`. `input` (M6): `SeatInput`, one connection and thread per pilot lease that reads the seat keymap from `wl_keyboard` (with `pread`), creates a `zwlr_virtual_pointer_v1` and a `zwp_virtual_keyboard_v1` carrying that **same** keymap on first use, tracks everything held down so it is always released, and watches an input-idle notification for operator activity; `KeymapIndex` maps text and chords with `kbvm` (pure-Rust XKB). |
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
- The toplevel capture of a window on a hidden workspace (e.g. `gents` while the operator is elsewhere) does **not** include its open popovers (they are separate `xdg_popup` surfaces). The a11y tree still lists them.
- Chromium's tab names carry live text ("clicked - Memory usage - 25.2 MB"), so a `press` on a tab from an older snapshot can fail `target_changed`; re-observe.
- Pinta's window class is its desktop id (`com.github.PintaProject.Pinta`), not its `StartupWMClass`, and its process is `dotnet`; launch tracking matches the id.

## Agent workspace and follow view

The agent workspace is the normal named workspace `gents` (dispatch
`name:gents`, `gents` in `j/clients`), so it shows up in the bar.
`GENTS_DESKTOP_AGENT_WORKSPACE` (read by `run`) picks a name, a number (`9`) or
`special:<name>` for the old hidden workspace. `launch` opens apps there
(`exec_cmd` rule `<workspace> silent`), stray windows of a launch are moved
there with `follow = false`, `observe window=agent` and `window wN to agent`
mean it, the policy's "assist moves only to or from the agent workspace" uses
it, and `doctor` reports it (`agent_workspace`, `agent_view`).

**Follow view** is on by default (`GENTS_DESKTOP_FOLLOW=0` turns the default
off). `ActRequest.view` (`follow` | `background`, optional, plugin field
`view`) overrides it per call: `background` never switches (silent launch,
full pilot restore), `follow` switches even when the default is off (a
`special:` agent workspace is shown). Without it the daemon default applies.
In the rules below, "follow on" means this call follows:

- An `act` batch that works on the agent workspace (`launch`, `window wN to
  agent`, or any line allowed in the mode whose target window, `wN` or the
  snapshot's window for `#N`, `@x,y`, `wait for …`, `type`/`key`, is on it)
  switches the operator's view there **once, before the first line**, unless it
  is already in view: `focus({ workspace = "name:gents" })`, or for a special
  agent workspace `toggle_special` when hidden. Moving a window *out* of the
  agent workspace, `wait <ms>`, `show/hide agent` and lines not allowed in the
  mode do not count.
- The view is **never switched back**, and nothing else moves focus inside
  the workspace (`launch` switches first, then launches silently onto the now
  visible workspace, which is robust for apps whose window opens elsewhere).
- Never in a dry run (line 1 says "would first switch …"), never for
  `observe` or `windows`, not after `stop`.
- Reported as `view: {switched, workspace}` (omitted when follow is off or the
  batch does not touch the agent workspace) and at the start of line 1's
  `detail`. A failed switch is reported there too and the batch still runs.
- `show agent` switches to the agent workspace and records the workspace the
  operator was on; `hide agent` goes back to it (else Hyprland's `previous`).
  A special agent workspace is toggled. These two work the same with follow off.
- With follow off (or `view: background`) nothing switches the view (the
  previous silent behaviour).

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
     dropped, runs it into `name:gents silent` (the agent workspace), then follows `openwindow`
     events for up to 8 s (1.5 s after the app's window landed) and moves the
     app's windows that open elsewhere (class match against `StartupWMClass`,
     id, id segment or program, or a process running the program) into
     the agent workspace without following. `window wN to …` moves without
     following; `show/hide agent` switch only when needed; `close wN` always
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

## Files: `browse`, file-manager profiles, terminal commands

Operator decision (2026-12-18), after the Pilot agent deleted files by typing
`rm …` + Return into a terminal: file work goes through the file manager,
deletes ask first, and a terminal's Return asks first.

**Profiles** (`desktop_core::apps::file_manager`, data only): `id`,
`classes` (matched like the terminal classes: whole class or last
`.`-segment), `desktop_ids`, the `open_folder` argv template (`{path}` is a
whole argv element), `delete_chords`, `permanent_delete_chords`,
`trash_place_names` (sidebar places that only navigate) and
`files_exposed_to_a11y`.

| Profile | Classes | `.desktop` | Opens with | Verified |
|---|---|---|---|---|
| `folio` (Omarchy Files 0.8.7) | `folio` | `folio` | `folio {path}` | **yes**: file list not in the a11y tree |
| `nautilus` | `org.gnome.nautilus`, `nautilus` | `org.gnome.Nautilus` | `nautilus --new-window {path}` | no |
| `thunar` | `thunar` | `thunar`, `Thunar` | `thunar {path}` | no |
| `dolphin` | `org.kde.dolphin`, `dolphin` | `org.kde.dolphin` | `dolphin --new-window {path}` | no |
| `nemo` | `nemo` | `nemo` | `nemo {path}` | no |
| `pcmanfm`, `pcmanfm-qt` | same | same | `pcmanfm[-qt] {path}` | no |
| `generic` | any app whose entry has `Categories=…FileManager…` | | its `Exec` + path | no |

All use `Delete`/`KP_Delete` (trash) and `shift+Delete`/`shift+KP_Delete`
(permanent); `Trash` is the trash place (`Trash Can` too for pcmanfm).

**Default file manager** (`files.rs`): `inode/directory` from the MIME
application lists in spec order (`$XDG_CONFIG_HOME`, `$XDG_CONFIG_DIRS`,
`$XDG_DATA_HOME/applications`, `$XDG_DATA_DIRS/applications`; each
`$desktop-mimeapps.list` before `mimeapps.list`; defaults, then added
associations minus removed ones), then `mimeinfo.cache`. The first installed
entry with a profile wins; on this machine the cache lists
`disktree.desktop;folio.desktop;` and folio is chosen (disktree is
`Categories=System;Filesystem;`). A window's profile: built-in by class,
else its `.desktop` entry (`StartupWMClass`, id or program) → known id or
`StartupWMClass`, else generic. `doctor` reports the `file_manager` check
(entry, profile, verified, the a11y note; `warn` when none is found).

**`browse "<folder>"`** (assist and pilot): `~` expanded, absolute,
`canonicalize`d (symlinks resolved), must exist (`failed: not_found`) and be
a directory (`failed: invalid_path`). Policy: inside `~/.ssh`, `~/.gnupg`,
`~/.password-store`, `~/.local/share/keyrings`, `~/.config/gents`,
`~/.gents`, `$XDG_CONFIG_HOME/gents`, `$GNUPGHOME`, `$PASSWORD_STORE_DIR`,
`$XDG_RUNTIME_DIR/{gents,gents-desktop,keyring,gnupg}` or the daemon's
runtime dir (also behind a symlink): **hard deny** `sensitive_folder`;
outside `$HOME`: confirm `browse_outside_home`; else allow. No file manager:
`failed: no_file_manager` (after the policy). The argv is the profile
template with the canonical path as one element, then the launch path
(`exec_cmd` with the workspace rule, the stray-window watcher, follow view).
A dry run says `would browse <path> with <profile> (<id>.desktop) into
<workspace> as [argv]`.

**Policy additions** (`policy.rs`):

| Rule | Verdict, reason |
|---|---|
| Terminal window: `key` Return / KP_Enter (any modifiers), `ctrl+m` / `ctrl+j` / `ctrl+o` (± shift/alt); `type`/`set`/`insert` text with `\n` or `\r` | confirm `terminal_command` (replaces `multiline_terminal_text`); hard-deny text checks run first |
| File-manager window: profile `delete_chords` | confirm `file_delete` ("moves the selected file(s) to the trash") |
| File-manager window: profile `permanent_delete_chords` | confirm `permanent_delete` ("deletes the selected file(s) permanently (no trash)") |
| press/check/click/activation key on a name with the stems `wipe`, `destroy`, `shred`, `purge`, `permanently` or the phrases `move to (the) trash`, `empty (the) trash`, `delete permanently`, `throw away` | confirm `destructive_action` (back-out first words still win; bare `trash` is not a stem; a profile's `trash_place_names` never ask) |
| `browse` | see above |

**Prompt context.** The terminal prompt shows the command: the text this
batch typed into that window since its last submit (keys or clicks after it
are shown as `⟨Tab⟩`/`⟨click⟩` and marked as edited), else the terminal's
current line through AT-SPI `Text` (focused element, caret line), else
"(command typed before this batch: unknown)". The delete prompt shows
`Folder: <window title>` and the selected items through AT-SPI `Selection`
on list/table/tree views, else "selection not visible to accessibility"
(folio). Both come from an unstored 1.5 s walk; the text is never logged.

Live check (2026-12-18, debug daemon on port 18793 with
`GENTS_DESKTOP_FOLLOW=0` and `view: background`; operator on workspace 3,
their own folio window on workspace 2): `doctor` reported `file_manager` ok
with Files (`folio.desktop`, profile folio, verified) although
`mimeinfo.cache` lists `disktree.desktop` first. `browse "~/Videos/gents"`
ran `uwsm-app -- folio /home/edjroz/Videos/gents` into `name:gents silent`;
a new folio process opened its window `gents` there (the operator's folio
window was untouched); `j/monitors`, `activewindow` and the client list
were unchanged. Dry runs against that window: `key Delete` / `KP_Delete` →
`would_confirm: file_delete`, `key shift+Delete` → `would_confirm:
permanent_delete`, `key F2` → `dry_run`; `press` on the sidebar `Trash` →
`dry_run`. `Empty Trash` was not in the tree (the trash was empty and
nothing may be deleted live), so that case rests on the policy tests. Also:
`browse "~/.ssh"` → `denied: sensitive_folder`, `browse "/tmp"` →
`would_confirm: browse_outside_home`, `key Return` / `ctrl+j` to a foot
window → `would_confirm: terminal_command`. The window was then closed with
`hl.dsp.window.close` on its address.

## `/v1/record` (screen recording)

`POST /v1/record {action: start|stop|status, target: {window: "agent"|"focused"|"wN"} | {output: "agent"|"<name>"}, fps?, max_secs?}`
(`fps` 1–30, default 10; `max_secs` 1–600, default 60; target, fps and
max_secs only with `start`; default target the agent window).

- **Start** (409 `recording_busy` while one runs; 409 `locked` while locked):
  resolves the target on the live desktop, then the policy
  (`policy::record_verdict`): a deny-listed window, or an output that shows
  one, is 403 `denied`; an agent-workspace window records at once; any other
  window and every output raise the desktop prompt
  (`record_outside_agent_workspace`; Deny/dismiss → 403 `denied`, timeout or
  no prompt → 409 `needs_confirmation`). Then ffmpeg is probed (once), the file
  `gents-YYYYmmdd-HHMMSS-<target>.mp4` is created 0600 in
  `$XDG_VIDEOS_DIR/gents/` (0700 when created; `--videos-dir` /
  `GENTS_DESKTOP_VIDEOS_DIR` override), the orange notification *"gents is
  recording w3 (chromium) — SUPER+CTRL+ALT+Escape to stop"* is shown (failure:
  nothing is recorded), and the capture stream delivers the first frame.
  Returns `{recording: {target, since_ms, path, fps, max_secs, pilot}}`, which
  `/v1/status` also reports as `recording`. Nothing switches the view or focus.
- **Ends** on `action: stop` (`stop_requested`), the stop latch (`op: stop`,
  the stop key, `gents-desktopd stop`: `stopped`), the session locking
  (`locked`), the window closing (`window_closed`), `max_secs`, a deny-listed
  window coming into view on a recorded output (`denied_window`), a capture or
  encoder error, and daemon shutdown (`shutdown`; `run` stops and finalises
  before it exits). A supervisor task checks the latch every 250 ms and the
  lock and output every second. On every path the capture thread closes the
  channel, the writer gives ffmpeg EOF and waits up to 30 s for the trailer,
  and the notification is replaced by a short "gents stopped recording" note.
- **Stop** waits for that and returns `{result: {target, path, duration_ms,
  frames, dropped, width, height, codec, ended_by, size_bytes, fps, timings,
  sheet_ms, error?}, sheet: {mime, width, height, data_base64}}`; after an
  automatic end it returns the last result. 404 when nothing was recorded.
  `status` returns the running recording and the last result (no image).
- **Pilot audit** (`GENTS_DESKTOP_RECORD_PILOT=1`): every pilot batch records
  the window it will drive (the snapshot's window, else the first line's
  `wN`, else the focused one) from lease start to the restore, without a
  prompt (deny-listed windows are still refused), and reports
  `pilot.recording` (the path) plus a note in `pilot.detail`.
- Logs: target, path and counters only.

Live check (2026-12-18, release build, this machine; operator on workspace 4
with foot focused, `gents` not in view): `{"action":"start","target":{"window":"w5"}}`
on "gents test form - Chromium" (781×981 logical, 1250×1570 buffer) for 5 s at
10 fps → `frames 51, dropped 0, duration_ms 5023`, h264 1250×1570, 23.6 KB,
`ended_by stop_requested`; ffprobe decoded 51 frames, 5.1 s; file 0600, dir
0700. Per frame: capture 10.6 ms average (16.4 max), conversion 0 ms (passed
through), ffmpeg write 6.4 ms average (45 max). `j/monitors` and
`activewindow` were identical before and after (no view or focus change).
Hyprland delivered a new frame for every request of the hidden window
(52 fresh frames), so the repeat-last-frame path was not exercised live.

## `/v1/screenshot` (saved screenshots)

`POST /v1/screenshot {target?: {window: "agent"|"focused"|"wN"} | {output: "agent"|"<name>"}}`
(default the agent window). Same target resolution, policy, prompt and
refusals as `/v1/record` start, with the reason
`screenshot_outside_agent_workspace`: agent-workspace window → no prompt;
other windows and outputs → prompt; deny-listed windows (or an output showing
one) → 403 `denied`; locked → 409 `locked`. One raw capture at **native
resolution** (toplevel or output; the view never switches) is encoded as an
upright RGB PNG (`image` png, fast compression) and saved as
`$XDG_PICTURES_DIR/gents/gents-YYYYmmdd-HHMMSS-<target>.png` (from
`user-dirs.dirs`, else `~/Pictures/gents/`; 0600, directory 0700;
`--pictures-dir` / `GENTS_DESKTOP_PICTURES_DIR` override). Returns
`{path, width, height, bytes, target, preview}`, `preview` a JPEG at most
1280 px wide that the plugin attaches as an image part. Doctor's
`screenshots` check names the directory.

Live check (2026-12-18, release build; operator on workspace 1, `gents` not
in view): `{"target":{"window":"w4"}}` on "gents test form - Chromium"
(781×981 logical) saved a 1250×1570 RGB PNG of 97 358 bytes (0600, directory
0700) in 43 ms end to end over HTTP; the preview was 1250×1570 (already under
1280 wide, so not scaled). `j/monitors` and `activewindow` were unchanged.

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
  the operator's focused window, active workspace and agent-workspace
  visibility are recorded (with follow on: before the follow switch), then one
  atomic Lua function shows the target's special workspace (if hidden) and
  focuses the target. With follow on the agent workspace is already in view,
  so only focus moves; the target gets a red
  `border_color` (best effort). Input is only sent once the target is the
  focused window (`skipped: focus_lost` if it does not get focus within 0.8 s).
  If focus later leaves the driven window (the operator clicked elsewhere, a
  dialog opened), the batch stops with `focus_lost` instead of taking it back.
- **Restore guard.** After the lines, on every exit path (done, a failed line,
  stop, takeover, deadline, a panic inside a line, which then answers 500): all
  keys and buttons are released and the devices destroyed; borders are reset.
  **Follow off:** a special agent workspace is hidden again if it was hidden
  before, and focus goes back to the operator's window (or workspace, which
  also leaves a named agent workspace). **Follow on:** the view stays on the
  agent workspace; focus goes back to the operator's window only when that
  window is in view (another monitor; not one covered by a shown special
  workspace), else it stays on the agent window (if the batch drove a window
  outside the agent workspace and the agent workspace is not in view, the
  follow-off restore applies). Either way focus is not taken back when the
  operator already moved it to a window of their choice; the notification is replaced by a short
  "gents agent stopped driving". The HTTP handler runs `act` in its own task,
  so a client disconnect cannot skip the guard. `ActResponse.pilot` reports
  `{borrowed_focus, restored, ended_by, detail}`.
- **Takeover detection**, before every input step and between keystrokes and
  drag steps: the stop latch (`stopped`); another confirmation prompt pending
  (`prompt_pending`); the session lock (`locked`, before each input line);
  foreign input from the idle notifier (`operator_took_over`); and
  `cursorpos` more than 2 px from where the last virtual motion left it (or
  from the lease start) (`operator_took_over`). The remaining lines are
  skipped with the same code. Our own focus changes, every view switch
  (follow, `show/hide agent`; `cursor:warp_on_change_workspace` may move the
  cursor) and confirmation prompts (the operator moves the mouse to answer)
  re-arm the baseline.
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
  then send `ctrl+a` (set) and type. `launch` still opens in the agent workspace.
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
