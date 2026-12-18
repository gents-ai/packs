# `darwin`

macOS desktop observation, Accessibility (`AXUIElement`) background control,
and safety-gated action execution. Backed by a sandboxed Rust WASM policy
engine, `gents/decision` (`/v1/systemone`) risk gating, and a self-contained
Swift native worker (`worker/darwin_worker.swift`) with zero Python or
third-party packages.

## Recommended loop

1. Call `{"op": "doctor"}` once to check Screen Recording and Accessibility
   permissions and displays. If either is `false`, call
   `{"op": "doctor", "request_permissions": true}` to trigger macOS's native
   prompt one permission at a time (Accessibility first; once trusted, call it
   again for Screen & System Audio Recording, then restart the runtime service).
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
- `observe`: capture frame JPEG + sanitized AX element table (`#N`, scoped to the requested `window_id` or single focused window) + `windows` list (`include_ocr: true` runs on-device Vision OCR in memory). Password managers (`1Password`, `Passwords`, `Keychain Access`, `Bitwarden`, `KeePassXC`, `Dashlane`, `LastPass`) are refused and excluded from full-display captures.
- `act`: parse, safety-gate, and execute `lines` in `mode` (`dry_run` default,
  `background`, or `drive` with `allow_drive: true`). When using a multimodal
  decision provider (`d3_mini`, `systemone`, `typesafe`, `openrouter`, `openai`,
  `google`), `act` automatically captures an in-memory frame with red target
  highlights/crosshairs and attaches it to the `gents/decision` risk check
  (recording target geometry and `_image_hashes` without storing pixels). When
  an action returns `status: "needs_confirmation"`, re-submit with both
  `confirmed: true` and the exact returned `confirm_digest`.
- `instant`: execute short phrases (`scroll down`, `next tab`, `zoom in`,
  `open Safari`, `press cmd+t`) through the same safety gate without planning.
- `decide`: observe current state and ask `gents/decision` typed `questions`.
  When `visual: true`, sends the captured screenshot JPEG directly to multimodal
  `gents/decision` (`d3_mini`, `systemone`, `typesafe`, `openrouter`, `openai`,
  `google`) or falls back to the optional `vision` slot.
- `stop`: abort and release any held input state.

## Safety and `gents/decision`

Every mutating line passes five ordered checks:
1. **Hard deny** (`curl ... | sh`, `sudo`, `rm -rf /`, `dd if=`, fork bombs):
   always refused, even with `confirmed: true`.
2. **Always confirm** (`cmd+q`, `cmd+w`, `cmd+backspace`, `cmd+return`,
   multiline typed text, password/secure fields).
3. **AX name floor**: targets containing irreversible stems (`send`, `delete`,
   `pay`, `submit`, `password`, etc.) always require confirmation unless they
   back out (`cancel`, `close`, `dismiss`).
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
