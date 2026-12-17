# Darwin pack (`gents/darwin`)

Self-contained macOS desktop observation, Accessibility (`AXUIElement`)
background control, and safety-gated computer use for Gents agents, inspired by
Freefall and composed directly with [`gents/decision`](../decision/README.md).

## Architecture

- **Sandboxed Rust WASM plugin (`plugins/darwin.afb`):** owns the line-command
  grammar, instant-command parser, mode enforcement (`dry_run` / `background` /
  `drive`), deterministic hard-deny and confirmation floors, safe text-field
  fast path, and batched `gents/decision` (`/v1/systemone`) risk gating via
  `tool_calls`. Mode, fast-path, risk-score, safety-verdict, and multi-round
  `actStep` transitions are modeled in Lean 4 (`proofs/Packs/Darwin.lean`) and
  exhaustively replayed by `cargo test`; concurrent UI-mutation, spoofing, and
  `/stop` interleavings are model-checked in TLA+ (`proofs/tla/DarwinActionSafety.tla`).
- **Self-contained Swift native worker (`worker/darwin_worker.swift`):**
  launched on demand by Gents as a `PluginService` (`/usr/bin/swift`, zero
  Python and zero third-party packages). Binds strictly to `127.0.0.1` with a
  random per-process 64-hex bearer token, serves authoritative Accessibility
  metadata (`/inspect_elements`), captures bounded `ScreenCaptureKit` JPEGs,
  runs Background AX actions with live PID+role re-verification, Drive-mode
  `CGEvent` input, and concurrent `/stop` cancellation.
- **Ready-to-use `Tools/darwin-desktop` wiring:** `pack_config.json` ships a
  `Tools` document selecting `{"plugin": "gents/darwin", "tool_calls": true}`
  and `{"plugin": "gents/decision"}` so `d3_mini` (`vllm-sr/d3-mini`) risk
  gating, DefraDB `DecisionRecord` auditing (`DarwinActionRisk`), and multimodal
  `op=decide` (`visual: true`) work out of the box once attached to an agent. An
  optional `vision` inference slot remains available as a fallback for text-only
  decision backends like `nemotron`.

## Installation and prerequisites

macOS 14+ with Apple Command Line Tools (`/usr/bin/swift`). Grant the launching
host (Terminal or Gents Desktop) **Screen Recording** and **Accessibility** in
System Settings > Privacy & Security.

```sh
gents config pack install ./packs/experimental/darwin --home <home> --preview
gents config pack install ./packs/experimental/darwin --home <home> --grant-authority
```

Optional install-time port overrides:

```sh
GENTS_DARWIN_WORKER_PORT=18775 GENTS_DECISION_PORT=8000 \
  gents config pack install ./packs/experimental/darwin --home <home> --grant-authority
```

## Tool and workspace authority

- `child_process: true` to launch the pack-owned Swift worker (`worker/darwin_worker.swift`).
- `OutboundHttp`: strictly `http://127.0.0.1:${GENTS_DARWIN_WORKER_PORT:-18775}`.
- No filesystem (`fs: "None"`), environment (`env: "None"`), or crypto grants.
- Password and `AXSecureTextField` values are never read or returned.
- Default mode is `dry_run`; `background` refuses raw pointer/keyboard events;
  `drive` requires explicit `allow_drive: true`.

## Inputs, outputs, and failure semantics

See `plugins/darwin/TOOL.md` for all parameters and command lines.

- `op=help` runs completely offline (`skip_when: {"op": "help"}`) without
  starting the Swift worker.
- On non-macOS hosts or when the Swift worker cannot start, `service.optional: true`
  lets the plugin return a structured `status: "unavailable"` response pointing
  to `op=help topic=setup`.
- Mutating actions fail closed: hard-denied commands return `status: "denied"`
  (never overrideable by `confirmed: true`), and unconfirmed risky, malformed,
  or decision-unavailable actions return `status: "needs_confirmation"`.

## Accessibility fallbacks (design notes)

Goal: make the `#N` table useful on apps whose text lives in `AXValue`
(Finder, Reminders), on Electron/Chromium apps, and give the agent a safe way
to act when Accessibility has no handle at all.

- **Values, not just titles.** The walk reads `AXValue` for editable text roles
  (`AXTextField`, `AXTextArea`, `AXComboBox`, `AXSearchField`) and control
  state (checkboxes, sliders, pop-ups) and reports it as a separate `value`.
  It is never read for `AXSecureTextField`, `*secure*`/`*password*` subroles,
  or text fields whose title/description/placeholder/identifier contain a
  credential word (`password`, `passcode`, `otp`, `pin`, `cvv`, `api key`,
  ...); those are flagged `is_password` exactly like secure fields. `value` is
  context for the agent and the decision model only: the irreversible-stem
  name floor still reads `title`/`label`, so draft text cannot trip or clear it.
- **More roles.** `AXRow` (with a short descendant-text label), `AXCell`,
  `AXMenuItem`, `AXMenuButton`, `AXHeading`, `AXDisclosureTriangle`,
  `AXIncrementor`, plus any *named* node advertising `AXPress` (Electron and
  Chromium expose clickable divs/icons as `AXGroup`/`AXImage`). Each element
  lists its useful `actions`.
- **Budget instead of a depth cap.** The old walk stopped at depth 10, which a
  WebKit page with 45 nested `<div>`s (or Chromium's `AXGroup` chains) never
  gets past. Depth now only counts *named or non-container* nodes (unnamed
  `AXGroup`/`AXScrollArea`/`AXWebArea`/... are free); the walk is bounded by
  `max_elements` (default 200, max 500), 6,000 visited nodes, raw depth 120,
  semantic depth 32, and a 2.5 s wall clock. Each node costs one batched
  `AXUIElementCopyMultipleAttributeValues` IPC, tables/outlines only walk
  `AXVisibleRows` (+ header), and the app's AX messaging timeout is 1 s. The
  response's `ax_walk` reports nodes, depths, elapsed time and which budget
  (if any) truncated the table.
- **Electron / Chromium.** Once per pid the worker sets
  `AXManualAccessibility` (Electron, CEF, Chromium) and, only for known
  Chromium browsers where that attribute is unsupported (Chrome/Brave return
  `-25205`), `AXEnhancedUserInterface`. Trade-off: `AXEnhancedUserInterface`
  is the VoiceOver signal; it costs Chromium CPU/memory and is known to disturb
  window-manager animations, so it is never set on other apps and stays on for
  the browser process's lifetime (it is not toggled per observation). Web
  content trees are built lazily on first request, so a (nearly) empty first
  walk is retried once after 0.5 s.
  Observation from a live session: a Discord/Brave window on *another Space*
  exposes only its frame (the web-content group has zero children) even with
  the switches on; it has to be brought to the current Space first (owned by
  the Spaces/activation work).
- **Press fallbacks / `select #N`.** `press #N` tries `AXPress`, then
  `AXPick`, then selection: rows are selected through their owning
  outline/table's `AXSelectedRows` (this is what fires the app's
  selection-changed handler, e.g. Finder sidebar navigation), else
  `AXSelected` on the element or its `AXRow`/`AXCell` ancestor. It only falls
  back on `kAXErrorActionUnsupported` (-25206), never on `cannotComplete`, so
  a busy app is not acted on twice. Results report `via`.
- **OCR targets.** `include_ocr: true` returns `ocr_items` with ids `#o1..`,
  confidence, and a `frame`/`center` in global screen points
  (`x = src.x + bbox.minX*src.w`, `y = src.y + (1-bbox.maxY)*src.h`; Vision
  boxes are normalized, so Retina backing scale never enters). Drive-mode
  `click #oN` / `click_text "text"` are resolved by the worker against its
  cached OCR table during `/inspect_elements`: an exact (case/diacritic/
  punctuation-insensitive) line match wins, else exactly one whole-word
  occurrence (with the sub-word box from Vision); zero, several, or
  low-confidence (< 0.35) matches fail closed (`ambiguous_target` /
  `unresolved_target`, with candidates). The clicked text is the target name for
  the existing floor (new stems: `leave`, `kick`, `ban`, `block`, `deactivate`,
  `revoke`, `discard`), the confirm digest binds the resolved text and box,
  and right before clicking the worker checks the OCR epoch and re-OCRs the
  box: if the text is gone or moved, nothing is clicked.
- **Typing.** Drive `type` maps each character to a real virtual keycode +
  shift/option for the *current* keyboard layout (`TIS` + `UCKeyTranslate`,
  rebuilt when the layout changes) and also attaches the unicode string;
  characters the layout cannot produce in one keystroke (emoji, dead-key
  accents) fall back to unicode-only events. `paste "text"` puts the text on
  the clipboard (marked transient/concealed for clipboard managers), sends
  cmd+v, and restores the previous clipboard (all types) unless something else
  wrote to it meanwhile. Both keep the `type` verb, so hard-deny, batch
  hard-deny, and multiline confirmation apply unchanged.
- **Not implemented: scripting fallback.** Design for a follow-up:
  an `op=script` with a fixed allow-list of AppleEvent verbs per bundle
  (Reminders `list`/`get`, Finder `reveal`/`get selection`, Mail `count`/`get
  subject`), compiled from templates in the worker (no free-form AppleScript,
  arguments passed as typed AppleEvent descriptors, never string-spliced),
  read-only by default; mutating verbs (`delete`, `move`, `send`, `complete`)
  map to the same confirmation floor and digest; it needs the Automation
  (AppleEvents) TCC permission per target app and `osascript -e` stays
  hard-denied for typed text.

## Validation

```sh
cargo test --manifest-path packs/experimental/darwin/plugins/darwin/Cargo.toml
gents config pack check packs/experimental/darwin
gents config pack test packs/experimental/darwin
GENTS=gents scripts/test-pack.sh packs/experimental/darwin
```

Smoke-testing the Swift worker offline in `--fake` mode (macOS):

```sh
/usr/bin/swift packs/experimental/darwin/worker/darwin_worker.swift --port 18779 --fake
```

## Operational history

- `0.1.0`: Initial release with Rust WASM policy/grammar plugin, Lean 4
  conformance proofs (`Packs.Darwin`), `gents/decision` dependency, optional
  `vision` slot, and pure-Swift macOS `PluginService` worker.
