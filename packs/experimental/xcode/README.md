# Xcode

`gents/xcode` connects Gents agents to an open macOS Xcode workspace over
Apple's built-in `xcrun mcpbridge` (Xcode 26.3+). It ships:

- **Plugin `gents/xcode`** — a Rust WASM tool backed by a pack-owned,
  stdlib-only Python 3 loopback bridge (`worker/xcode_bridge.py`) managed by
  Gents's native `PluginService`. It exposes `doctor`, `tools`, `call`,
  `status`, `reset`, `close`, and offline `help`, polls long-running Xcode
  builds/tests automatically, and forwards SwiftUI preview PNG/JPEG snapshots as
  multimodal image parts.
- **Skill `xcode::workflow`** — concise, progressive-disclosure guidance for
  the Xcode workspace loop (preflight, tool discovery, workspace selection,
  builds, Issue Navigator diagnostics, XCTest, SwiftUI Previews, Apple docs,
  and permission/cold-start recovery).

Because Gents's native `ToolServiceRegistry` speaks Streamable HTTP MCP while
Apple's `xcrun mcpbridge` speaks stdio JSON-RPC 2.0, the pack bridges stdio to
authenticated loopback HTTP automatically on demand—and also provides an
authenticated standalone `mcp-http` mode for operators who want to register
Xcode directly with `gents config mcp register`.

## Prerequisites

- **macOS** with **Xcode 26.3 or later** (providing `xcrun mcpbridge`).
- **Python 3** on `PATH` (standard library only; no `uv` or third-party
  packages).
- **Xcode open** with the target `.xcodeproj` or `.xcworkspace`.
- **Xcode Intelligence MCP permission enabled:** open
  **Xcode → Settings → Intelligence → Model Context Protocol**, enable
  **Allow External Agents to Use Xcode Tools**, and approve Xcode's
  confirmation dialog on first connection.

If multiple Xcode versions are installed, select Xcode 26.3+ with
`sudo xcode-select -s /Applications/Xcode.app/Contents/Developer`. If multiple
Xcode instances are running, pass `xcode_pid` (forwarded as `MCP_XCODE_PID`)
and optionally `session_id` (forwarded as `MCP_XCODE_SESSION_ID`); both stay
pinned across calls until `op=close` or a new value is provided.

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

The default managed loopback port is `18766`. Override it at install time with
`GENTS_XCODE_BRIDGE_PORT=<port>` before running `gents config pack install`.

### Optional standalone Streamable HTTP MCP mode

To expose `xcrun mcpbridge` directly on a separate loopback port (`18767`,
avoiding collision with managed mode's `18766`):

```sh
python3 <pack>/worker/xcode_bridge.py mcp-http --port 18767
gents config mcp register xcode --endpoint http://127.0.0.1:18767/mcp --display-name "Xcode MCP"
gents config mcp probe xcode
```

Standalone `mcp-http` mode enforces `Host` and `Origin` checks and requires
`Authorization: Bearer <token>` (generated into a `0600` token file inside
`--state`, or supplied via `--token`). In normal agent use, wire the managed
`gents/xcode` plugin directly instead of running `mcp-http`.

## Authority and boundaries

- `gents/xcode` declares `child_process: true`, `OutboundHttp` restricted to
  `http://127.0.0.1:${GENTS_XCODE_BRIDGE_PORT:-18766}`, `env: "None"`, and
  `fs: "None"`.
- The pack-owned bridge runs as the local OS user, binds only to `127.0.0.1`,
  enforces `Host` allowlisting (`127.0.0.1:<port>` / `localhost:<port>`),
  refuses any request carrying an `Origin` header, and authenticates every
  request with a per-run 256-bit bearer token handed to Gents on stdout line 1.
- Managed `xcrun mcpbridge` child processes inherit a minimal allowlisted
  environment (`PATH`, `HOME`, `TMPDIR`, `USER`, `LANG`, `LC_ALL`, plus
  explicit `MCP_XCODE_PID` / `MCP_XCODE_SESSION_ID` when pinned) and stay inside
  Gents's managed process group so runtime teardown never orphans them.
- Xcode itself owns workspace edits, builds, tests, previews, and permission
  prompts. The pack never clicks macOS approval dialogs or silently falls back
  to fake results on non-macOS hosts.

## Inputs, outputs, and failure semantics

| `op` | Purpose | Key inputs |
| --- | --- | --- |
| `doctor` | Preflight check (macOS, `xcodebuild`, `xcrun --find mcpbridge`, running Xcode PIDs); set `probe: true` for a live `initialize` + `tools/list` check | `probe`, `xcode_pid`, `session_id`, `timeout_s` |
| `tools` | List live Xcode MCP tools (`name` + concise description), or inspect one tool's full `inputSchema` when `tool` is supplied | `tool`, `xcode_pid`, `session_id`, `timeout_s` |
| `call` | Invoke a discovered Xcode MCP tool; long builds/tests poll automatically up to `timeout_s` (1–480s, default 180s) | `tool`, `arguments`, `xcode_pid`, `session_id`, `timeout_s` |
| `status` | Lock-free snapshot of active bridge state (running PID, pinned Xcode PID, session ID, cached tool count) | — |
| `reset` | Immediately terminate and restart the `xcrun mcpbridge` child process (resolves the 0-tools cold-start race after clicking Allow in Xcode) | `xcode_pid`, `session_id`, `timeout_s` |
| `close` | Immediately stop the `xcrun mcpbridge` child process and clear pinned `xcode_pid`/`session_id` | — |
| `help` | Offline help by `topic` (`overview`, `setup`, `workflow`, `tools`, `recovery`, `mcp_http`); never launches the bridge | `topic` |

Every response carries `status`, `code_executed`, and `next` (plus `next_call`
where actionable). On `unavailable`, `xcode_not_running`, `xcode_pid_not_found`,
`permission_required`, or `busy`, `code_executed` is `false`. On transport
errors, timeouts, or ambiguous post-dispatch MCP errors, `code_executed` is
`null` so the model inspects Xcode state before repeating a write or build.
When an Xcode tool returns valid PNG/JPEG MCP image content, bounded images are
forwarded in `parts` (under 600 KB base64) and decoded files are written to
`response.artifacts` (mode `0600`).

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
  (`gents/xcode`), authenticated standalone Streamable HTTP MCP mode
  (`mcp-http`), and `xcode::workflow` progressive-disclosure skill.
