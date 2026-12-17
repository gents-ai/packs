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

## Spaces, focus, and drive-mode input (design note)

**Problem.** Windows on another macOS Space were invisible (`windows: []`) and
private observes failed with a misleading "Screen Recording not granted"
error. ScreenCaptureKit cannot capture off-Space windows at all (SCStreamError
-3811), background `open -g` never switches Spaces, and drive-mode `CGEvent`s go
to whatever app is frontmost, so keystrokes could land in the user's terminal.

**Design.** Only public APIs (`CGWindowListCopyWindowInfo`, `NSRunningApplication`,
LaunchServices `open`, AX); no private CGS/SkyLight Space calls.

- *Window listing* uses `.optionAll` and reports `on_current_space` / `state`
  per window. Off-screen entries are kept only if titled or matched to a
  minimized AX window, so per-Space menu-bar strips and ordered-out helper
  panels stay hidden. Public APIs cannot tell an off-Space window from an
  ordered-out one, so both report `off_space`.
- *Capture errors* are classified (`window_off_space`, `window_minimized`,
  `app_hidden`, `no_windows`, `window_not_found`, `screen_recording_denied`,
  `capture_failed`) and surfaced by the plugin as structured `worker_error`s.
- *`bring_to_front`* records the frontmost app, calls
  `NSRunningApplication.activate()`, and falls back to `open -b <bundle>` if
  cooperative activation refuses within 400 ms. The fallback sends a reopen
  event, which can create a window. It then polls until the target is frontmost
  and its window frames are unchanged across two polls, because mid-slide
  windows report shifted frames and an unfinished Space switch can re-activate
  the destination Space's app. The poll is bounded to 1.5 s, with no fixed
  sleeps. `restore_focus` re-activates the previous app and re-checks that it
  stuck. It is opt-in because switching Spaces is visible to the user.
- *Drive focus guard*: drive mode always activates the target and pins input
  to it. Each input event (`move`, `click`, `drag`, `scroll`, `type`, `press`,
  `hold`, `hold_mouse`) first verifies the frontmost PID. It re-activates once
  per batch; on the next loss it aborts with `focus_lost`. Pointer events also
  check the topmost normal window at the point (`pointer_target_mismatch`).
  `release`/`release_mouse` are exempt so held input can always be released.
  A `target_pid` that is no longer running never falls back to another app.
- *Safety gate*: `bring_to_front`/`restore_focus` only change focus, never
  what an action does, so they are not part of the `confirm_digest`.

**Known limits / follow-ups.** The guard runs per command, not per typed
character, so a focus flip in the middle of one long `type` line is not
caught. The visual risk frame captured during `/inspect_elements` does not
activate the target (dry_run must stay side-effect free), so for off-Space
targets the decision model falls back to text-only context
(`image_error_code`). Activation can't pick one specific window on a Space
other than the one macOS switches to.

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

- Unreleased: cross-Space window listing, precise capture `error_code`s,
  `bring_to_front` / `restore_focus`, and the drive-mode focus guard.
- `0.1.0`: Initial release with Rust WASM policy/grammar plugin, Lean 4
  conformance proofs (`Packs.Darwin`), `gents/decision` dependency, optional
  `vision` slot, and pure-Swift macOS `PluginService` worker.
