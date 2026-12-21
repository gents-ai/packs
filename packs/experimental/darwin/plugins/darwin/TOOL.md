# `darwin`

macOS desktop observation, Accessibility (`AXUIElement`) background control,
and safety-gated action execution. Backed by a sandboxed Rust WASM policy
engine, `gents/decision` (`/v1/systemone`) risk gating, and a self-contained
Swift native worker (`worker/darwin_worker.swift`) with zero Python or
third-party packages.

## Recommended loop

1. Call `{"op": "doctor"}` once to check Screen Recording and Accessibility
   permissions and displays. If a permission is `false` but already enabled
   and `host_signing.ad_hoc` is true, follow `setup_hint` instead of repeating
   prompts: the grant may belong to a differently signed build. For a new grant, call
   `{"op": "doctor", "request_permissions": true}` to trigger macOS's native
   prompt one permission at a time (Accessibility first; once trusted, call it
   again for Screen & System Audio Recording). If `worker_restarting` is true,
   retry `doctor` after the automatic restart.
2. Call `{"op": "observe", "target_app": "Safari", "private_mode": true}` to
   capture a downscaled JPEG frame and the app's Accessibility elements
   (`#1..#N`). Password and secure text fields are never read.
3. Prefer `mode: "background"` with element commands (`type #N "..."`,
   `press #N`, `focus #N`, `open "App"`) so the user's pointer stays put.
   `darwin` automatically fetches authoritative element metadata from the
   Swift worker (`/inspect_elements`) before running the safety gate — the
   caller never supplies element roles or labels.
4. Bind the pack's `Tools/darwin-desktop` document (which grants
   `{"plugin": "gents/darwin", "tool_calls": true}` and
   `{"plugin": "gents/decision"}`) so `gents/decision` risk gating and
   `op=decide` work out of the box.

## Operations (`op`)

- `help`: offline documentation (`topic`: `overview`, `commands`, `modes`,
  `safety`, `decision`, `setup`).
- `doctor`: check macOS TCC permissions (`request_permissions: true` prompts one missing permission at a time — Accessibility first, then Screen & System Audio Recording once Accessibility is trusted — and returns `prompted_permission` + `next_step`), displays, and frontmost app.
- `apps`: list running GUI apps (`pid`, `name`, `bundle_id`, `active`).
- `observe`: capture a real multimodal vision frame (`parts` image attachment when `include_image: true`, never raw base64 JSON text) + sanitized AX element table (`#N`, scoped to `window_id` or single focused window, with `AXManualAccessibility` enabled for Electron/Chromium and text up to 500 chars; pass `compact: true` to omit frames/actions and unnamed decorative nodes) + `windows` list (`on_current_space` / `state`) + `target_is_frontmost`. On multi-display setups, untargeted capture automatically picks the display holding the observed focused window so `#N` elements and `#oN` OCR match the same surface. `include_ocr: true` runs on-device Vision OCR in memory and returns `ocr_text` + `ocr_items` (`#oN` with bounding boxes for `click #oN` / `click_text "..."`). Password managers (`1Password`, `Passwords`, `Keychain Access`, `Bitwarden`, `KeePassXC`, `Dashlane`, `LastPass`) are refused and excluded from full-display captures.
- `act`: parse, safety-gate, and execute `lines` in `mode` (`dry_run` default,
  `background`, or `drive` with `allow_drive: true`). By default (`observe_after: true`),
  a completed `background`/`drive` batch settles briefly and returns the fresh
  post-action observation (including a real vision image part when `include_image: true`)
  in the same tool call — one round trip per step. In `drive` mode, a listen-only
  `CGEventTap` pauses immediately (`human_interrupted: true`) if the operator touches
  the mouse or keyboard. When using a multimodal decision provider (`d3_mini`,
  `systemone`, `typesafe`, `openrouter`, `openai`, `google`), `act` automatically
  captures an in-memory frame with red target highlights/crosshairs and attaches
  it to the `gents/decision` risk check (recording target geometry and `_image_hashes`
  without storing pixels). When an action returns `status: "needs_confirmation"`,
  re-submit with both `confirmed: true` and the exact returned `confirm_digest`.
- Element table: each `#N` carries `role`, `title`, `label`, `frame`, and when
  available `value` (non-secure text-field content such as Finder file names,
  or control state like checkbox `0`/`1`) and `actions` (`AXPress`, `AXPick`,
  `AXShowMenu`, ...). Rows (`AXRow`) get a short descendant-text label. The
  walk enables Electron (`AXManualAccessibility`) / Chromium
  (`AXEnhancedUserInterface`) trees once per app, ignores unnamed pass-through
  groups for depth, and reports its budget use in `ax_walk` (raise
  `max_elements`, up to 500, when `truncated` is `max_elements`). Windows on
  another Space expose almost no web content: bring them forward first.
- OCR targets: `include_ocr: true` also returns `ocr_items`
  (`[{id: "o3", text, confidence, frame, center}]`, global screen points).
  In `drive` mode, `click #o3` or `click_text "Leave Server"` clicks one of
  them; ambiguous/missing text returns `status: "ambiguous_target"` /
  `"unresolved_target"` and nothing runs.
- Extra commands: `press "label"` (optional `role=AXLink`), `focus "label"`,
  and `select "label"` resolve live against the target app's current AX tree so
  shifting `#N` numbers never hit a neighbour (failing closed on `ambiguous_target`
  or `unresolved_target`). `select #N` (background row/list selection), `paste "text"`
  (drive; clipboard restored). Drive `type "text"` sends real keycodes for the
  current keyboard layout (Chromium/Electron need them) with a per-character
  unicode fallback.
- Named-app capture & operator signals: passing `target_app` or `target_pid`
  pins screen capture to that app's focused window (never leaking a window on top
  of it). `observe` and `act` report `target_is_frontmost`, `operator_active`,
  `operator_idle_secs`, and `external_change` when the target window's title
  moved externally between calls.
- Navigation fast path: `scroll`, `move`, `focus`, and benign non-dialog
  `AXTab`/`AXRadioButton`/`AXRow`/`AXOutlineRow`/`AXTreeItem`/`AXDisclosureTriangle`/`AXLink`
  (non-URL) presses fast-path without a decision call and work inside
  `gents/script` loops.
- `instant`: execute short phrases (`scroll down`, `next tab`, `zoom in`,
  `open Safari`, `press cmd+t`) through the same safety gate without planning.
- `decide`: observe current state and ask `gents/decision` typed `questions`.
  When `visual: true`, sends the captured screenshot JPEG directly to multimodal
  `gents/decision` (`d3_mini`, `systemone`, `typesafe`, `openrouter`, `openai`,
  `google`) or falls back to the optional `vision` slot.
- `stop`: abort and release any held input state.

## Spaces and focus

macOS only lets ScreenCaptureKit capture windows on the **current Space**;
Accessibility (`#N` elements, background `press`/`type`) works across Spaces.

- `observe` lists the app's windows on **all** Spaces; each entry carries
  `on_current_space` and `state` (`on_screen`, `off_space`, `minimized`,
  `app_hidden`), plus a top-level `target_on_current_space`.
- Capture failures (private_mode / `window_id`) return `status: "worker_error"`
  with a precise `error_code`: `window_off_space`, `window_minimized`,
  `app_hidden`, `no_windows`, `window_not_found`, `screen_recording_denied`, or
  `capture_failed`, plus a `hint`. `window_off_space` also returns a `next_call`.
- `bring_to_front: true` (observe/act/decide) activates the target and switches
  to its Space, polling until a target window is on screen and settled
  (≤1.5 s). `restore_focus: true` re-activates the previously frontmost app
  afterwards. Responses include a `focus` report (`method`, `activated`,
  `settled`, `waited_ms`, `previous_app`, `restored`).
- **Drive mode** always activates and pins the target (`target_app`/`target_pid`,
  else the app frontmost at batch start). Before every input event the worker
  checks the frontmost app: it re-activates once per batch, otherwise aborts
  with `error_code: "focus_lost"` — input is never sent to another app. Clicks,
  drags and scrolls whose point lands on another app's window are refused
  (`pointer_target_mismatch`). After `open "App"` the pin moves to that app.
- Background `open` stays behind the user (`open -g`) unless `bring_to_front: true`.

## Safety and `gents/decision`

Every mutating line passes five ordered checks:
1. **Hard deny** (`curl ... | sh`, `sudo`, `rm -rf /`, `dd if=`, fork bombs):
   always refused, even with `confirmed: true`.
2. **Always confirm** (`cmd+q`, `cmd+w`, `cmd+backspace`, `cmd+return`,
   multiline typed text, password/secure fields).
3. **AX name floor**: targets containing irreversible stems (`send`, `delete`,
   `pay`, `submit`, `password`, etc.) always require confirmation unless they
   back out (`cancel`, `close`, `dismiss`).
   OCR click text (`click #oN`, `click_text`) goes through the same floor
   (`Leave Server`, `Delete`, `Send` need confirmation; the digest binds the
   resolved text and box) and the worker re-OCRs the box right before clicking.
4. **Fast path**: `press #N` or single-line `type #N` on an ordinary named
   `AXTextField`/`AXSearchField` outside dialogs clears immediately.
5. **Decision model (`gents/decision`)**: remaining mutating actions are scored
   via `tool_calls` to `decision` using the typed `DarwinActionRisk` schema
   (`provider` from `decision_provider`, default `d3_mini` / `vllm-sr/d3-mini`;
   `endpoint` from `decision_endpoint`, default `local`; optional `decision_model`)
   with `record: true`, `triggered_by: "tool:darwin/act"`, and
   `tags: ["darwin", "safety", <mode>]` so every safety decision is recorded in
   DefraDB `DecisionRecord`. High risk, bimodal tail probability
   (`P(High)+P(Critical) >= 0.25`), irreversibility >= 0.5, malformed answers, or
   an unavailable decision tool all fail closed with `status: "needs_confirmation"`.
