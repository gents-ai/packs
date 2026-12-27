# Xcode

`gents/xcode` connects Gents agents to an open macOS Xcode workspace over
Apple's built-in `xcrun mcpbridge` (Xcode 26.3+). It ships:

- **Plugin `gents/xcode`** — a Rust WASM tool backed by a pack-owned,
  stdlib-only Python 3 loopback bridge (`worker/xcode_bridge.py`) managed by
  Gents's native `PluginService`. It exposes `doctor`, `tools`, `call`,
  `status`, `reset`, `close`, and offline `help`, automatically polls
  long-running Xcode builds/tests, and forwards SwiftUI `RenderPreview`
  snapshots as multimodal image parts.
- **Skill `xcode::workflow`** — concise, progressive-disclosure guidance for
  the Xcode workspace loop (preflight, tool discovery, `XcodeListWindows`,
  `BuildProject`, `XcodeListNavigatorIssues`, `GetBuildLog`, `XCTest`,
  `RenderPreview`, `DocumentationSearch`, and permission/cold-start recovery).

Because Gents's native `ToolServiceRegistry` speaks Streamable HTTP MCP while
Apple's `xcrun mcpbridge` speaks stdio JSON-RPC 2.0, the pack bridges stdio to
authenticated loopback HTTP automatically on demand—and also provides a
standalone `mcp-http` mode for operators who want to register Xcode directly
with `gents config mcp register`.

## Prerequisites

- **macOS** with **Xcode 26.3 or later** (providing `xcrun mcpbridge`).
- **Python 3** on `PATH` (standard library only; no `uv` or third-party
  packages).
- **Xcode open** with the target `.xcodeproj` or `.xcworkspace`.
- **Xcode Intelligence MCP permission enabled:**
  1. Open **Xcode → Settings → Intelligence → Model Context Protocol**.
  2. Enable **Allow External Agents to Use Xcode Tools**.
  3. Approve Xcode's confirmation prompt the first time an external agent
     connects.

If multiple Xcode versions are installed, select Xcode 26.3+ via
`sudo xcode-select -s /Applications/Xcode.app/Contents/Developer` or export
`DEVELOPER_DIR`. If multiple Xcode instances are running simultaneously, pass
`xcode_pid` (or set `MCP_XCODE_PID`) to pin the target instance; optionally
pass `session_id` (or set `MCP_XCODE_SESSION_ID`).

## Installation and wiring

Build from this checkout, install with `--grant-authority`, and wire the tool
onto an agent:

```sh
gents config pack build ./packs/experimental/xcode --out gents.xcode.pack
gents config pack install ./gents.xcode.pack --grant-authority
gents config pack wire gents/xcode --agent <agent-did>
```

Optionally attach the `xcode::workflow` skill to the agent's Context
`skill_ids` so the model loads the Xcode loop and recovery checklist on demand.
After registry publication, use `gents/xcode` in place of `./gents.xcode.pack`.

The default loopback bridge port is `18766`. Override it at install time with
`GENTS_XCODE_BRIDGE_PORT=<port>` before running `gents config pack install`.

### Optional standalone Streamable HTTP MCP mode

To expose `xcrun mcpbridge` directly as a Gents `ToolServiceRegistry` endpoint
instead of (or alongside) the managed plugin tool:

```sh
python3 <pack>/worker/xcode_bridge.py mcp-http --port 18766
gents config mcp register xcode --endpoint http://127.0.0.1:18766/mcp --display-name "Xcode MCP"
gents config mcp probe xcode
```

## Authority and boundaries

- `gents/xcode` declares `child_process: true`, `OutboundHttp` restricted to
  `http://127.0.0.1:${GENTS_XCODE_BRIDGE_PORT:-18766}`, and an environment
  allowlist limited to `DEVELOPER_DIR`, `MCP_XCODE_PID`, and
  `MCP_XCODE_SESSION_ID`. No standing filesystem grant is declared (`fs: None`).
- The pack-owned bridge runs as the local OS user, binds only to `127.0.0.1`,
  rejects requests carrying an `Origin` header, and authenticates every request
  with a per-run 256-bit bearer token handed to Gents on stdout line 1.
- Xcode itself owns workspace edits, builds, tests, previews, and permission
  prompts. The pack never clicks macOS approval dialogs or silently falls back
  to fake results on non-macOS hosts.

## Inputs, outputs, and failure semantics

| `op` | Purpose | Key inputs |
| --- | --- | --- |
| `doctor` | Preflight check (macOS, `xcodebuild`, `xcrun --find mcpbridge`, running Xcode PIDs); set `probe: true` for a live `initialize` + `tools/list` check | `probe`, `xcode_pid`, `session_id`, `timeout_s` |
| `tools` | List live Xcode MCP tools (`name` + concise description), or inspect one tool's full `inputSchema` when `tool` is supplied | `tool`, `xcode_pid`, `session_id`, `timeout_s` |
| `call` | Invoke a discovered Xcode MCP tool; long builds/tests poll automatically up to `timeout_s` (1–600s, default 180s) | `tool`, `arguments`, `xcode_pid`, `session_id`, `timeout_s` |
| `status` | Inspect active bridge state (running PID, pinned Xcode PID, session ID, cached tool count) | `xcode_pid`, `session_id` |
| `reset` | Restart the `xcrun mcpbridge` child process (resolves the 0-tools cold-start race after clicking Allow in Xcode) | `xcode_pid`, `session_id`, `timeout_s` |
| `close` | Stop the `xcrun mcpbridge` child process | — |
| `help` | Offline help by `topic` (`overview`, `setup`, `workflow`, `tools`, `recovery`, `mcp_http`); never launches the bridge | `topic` |

Every response carries `status`, `code_executed`, and `next` (plus `next_call`
where actionable). On `unavailable`, `xcode_not_running`, or
`permission_required`, `code_executed` is `false`. On transport/timeout errors
after submission, `code_executed` is `null` so the model inspects Xcode state
before repeating a write or build. When an Xcode tool returns MCP image content
(such as `RenderPreview`), bounded PNG/JPEG images are returned in `parts` and
full files are written to `response.artifacts`.

## Validation

Run the full pack build, digest verification, Rust unit tests, golden plugin
cases, cross-platform bridge unit tests (against a mock stdio MCP server), and
install/reinstall/remove suite:

```sh
scripts/test-pack.sh packs/experimental/xcode
```

Or via Make:

```sh
make test-xcode
```

All tests pass without requiring Xcode to be installed or running, including on
Linux CI runners.

## Operational history

- `0.1.0`: Initial release — managed `xcrun mcpbridge` loopback bridge plugin
  (`gents/xcode`), optional standalone Streamable HTTP MCP mode (`mcp-http`),
  and `xcode::workflow` progressive-disclosure skill.
