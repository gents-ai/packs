#!/usr/bin/env python3
"""Authenticated loopback HTTP <-> stdio JSON-RPC 2.0 bridge for Apple's `xcrun mcpbridge`.

Pure Python 3 standard library; zero third-party dependencies.

Modes:
  managed   Pack-owned service started on demand by Gents (`PluginService`).
            Emits `{"endpoint": "http://127.0.0.1:<port>", "token": "<64-hex>"}`
            on stdout line 1 and serves authenticated `/call`, `/jobs/<id>`,
            `/health`, and `/stop` endpoints.
  mcp-http  Authenticated standalone Streamable HTTP MCP endpoint at `POST /mcp`
            (plus `GET /health`) for operators registering Xcode directly via
            `gents config mcp register`.
  doctor    One-shot synchronous diagnostic JSON printed to stdout.
"""

from __future__ import annotations

import argparse
import base64
import collections
import contextlib
import fcntl
import hmac
import json
import os
import platform
import re
import secrets
import shutil
import signal
import socketserver
import stat
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

PROTOCOL_VERSION = "2025-06-18"
SUPPORTED_PROTOCOL_VERSIONS = ("2025-06-18", "2025-03-26")
CLIENT_INFO = {"name": "gents-xcode", "version": "0.1.0"}

INLINE_WAIT_SECS = 12.0
JOB_POLL_WAIT_SECS = 12.0
JOB_RETENTION_SECS = 600.0
MAX_JOBS = 64
MAX_ARTIFACTS = 64
MAX_TIMEOUT_SECS = 480.0
SOCKET_TIMEOUT_SECS = 10.0

MAX_REQUEST_BYTES = 512 * 1024
MAX_RESPONSE_BYTES = 960 * 1024
MAX_BRIDGE_FRAME_BYTES = 16 * 1024 * 1024
MAX_TEXT_CHARS = 180_000
MAX_STRUCTURED_BYTES = 64 * 1024
MAX_OTHER_BYTES = 32 * 1024
MAX_INLINE_IMAGE_BASE64_BYTES = 600_000
MAX_STDERR_BYTES = 8 * 1024
MAX_TOOL_PAGES = 20

CHILD_ENV_ALLOWLIST = ("PATH", "HOME", "TMPDIR", "USER", "LANG", "LC_ALL", "DEVELOPER_DIR")

PERMISSION_NEXT = (
    "Enable Xcode -> Settings -> Intelligence -> Model Context Protocol -> "
    "Allow External Agents to Use Xcode Tools, approve Xcode's confirmation "
    "dialog if shown, then call xcode(op='reset') followed by xcode(op='tools')."
)

SAFE_IMAGE_EXT = {
    "image/png": ".png",
    "image/jpeg": ".jpg",
}


class BoundedThreadingHTTPServer(ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True

    def server_bind(self) -> None:
        # Avoid HTTPServer's reverse-DNS socket.getfqdn() call, which can stall >15s on macOS VMs.
        socketserver.TCPServer.server_bind(self)
        host, port = self.server_address[:2]
        self.server_name = host
        self.server_port = port


def make_response(status: str, next_step: str, **fields) -> dict:
    body = {"status": status, "next": next_step}
    body.update(fields)
    return {"response": body}


def make_failure(
    status: str,
    error: str,
    phase: str,
    code_executed,
    next_step: str,
    **details,
) -> dict:
    body = {
        "status": status,
        "error": str(error),
        "phase": phase,
        "code_executed": code_executed,
        "next": next_step,
    }
    body.update(details)
    return {"response": body}


def ensure_private_dir(path: Path) -> Path:
    """Creates or verifies a user-owned, non-symlink 0o700 directory."""
    if path.is_symlink():
        raise RuntimeError(f"Refusing symlink directory: {path}")
    path.mkdir(parents=True, exist_ok=True, mode=0o700)
    st = os.lstat(path)
    if stat.S_ISLNK(st.st_mode) or not stat.S_ISDIR(st.st_mode):
        raise RuntimeError(f"Expected real directory at {path}")
    if hasattr(os, "getuid") and st.st_uid != os.getuid():
        raise RuntimeError(f"Directory {path} is not owned by the current user")
    os.chmod(path, 0o700)
    return path


def default_state_dir() -> Path:
    home = Path.home()
    if home.is_dir():
        return home / ".cache" / "gents-xcode-bridge"
    return Path(tempfile.mkdtemp(prefix="gents-xcode-bridge-"))


def write_secret_file(path: Path, text: str) -> None:
    if path.is_symlink():
        raise RuntimeError(f"Refusing to write secret through symlink: {path}")
    tmp = path.with_suffix(".tmp")
    flags = os.O_WRONLY | os.O_CREAT | os.O_TRUNC | getattr(os, "O_NOFOLLOW", 0)
    fd = os.open(tmp, flags, 0o600)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            handle.write(text)
    except BaseException:
        with contextlib.suppress(OSError):
            tmp.unlink()
        raise
    os.chmod(tmp, 0o600)
    tmp.replace(path)


def terminate_process(proc: subprocess.Popen | None) -> None:
    if proc is None:
        return
    with contextlib.suppress(ProcessLookupError, OSError):
        if os.getpgid(proc.pid) == os.getpgrp():
            proc.terminate()
        else:
            os.killpg(proc.pid, signal.SIGTERM)
    try:
        proc.wait(timeout=3)
    except subprocess.TimeoutExpired:
        with contextlib.suppress(ProcessLookupError, OSError):
            if os.getpgid(proc.pid) == os.getpgrp():
                proc.kill()
            else:
                os.killpg(proc.pid, signal.SIGKILL)
        with contextlib.suppress(subprocess.TimeoutExpired):
            proc.wait(timeout=2)
    for stream in (proc.stdin, proc.stdout, proc.stderr):
        if stream is not None:
            with contextlib.suppress(OSError):
                stream.close()


def run_probe_cmd(argv: list[str], timeout: float = 5.0) -> tuple[int, str, str]:
    try:
        proc = subprocess.run(
            argv,
            capture_output=True,
            text=True,
            timeout=timeout,
            check=False,
        )
        return proc.returncode, proc.stdout.strip(), proc.stderr.strip()
    except (OSError, subprocess.TimeoutExpired) as exc:
        return 127, "", str(exc)


def resolve_macos_binary(system_path: str, name: str) -> str | None:
    if Path(system_path).is_file():
        return system_path
    return shutil.which(name)


def parse_xcode_major_minor(version_output: str) -> tuple[int, int] | None:
    match = re.search(r"Xcode\s+(\d+)\.(\d+)", version_output)
    if not match:
        return None
    return int(match.group(1)), int(match.group(2))


def inspect_static_environment() -> dict:
    is_macos = platform.system() == "Darwin"
    info: dict = {
        "platform": platform.system(),
        "is_macos": is_macos,
        "xcrun_path": None,
        "mcpbridge_path": None,
        "xcode_version": None,
        "xcode_version_supported": None,
        "env_developer_dir": os.environ.get("DEVELOPER_DIR"),
    }
    if not is_macos:
        return info

    xcrun = resolve_macos_binary("/usr/bin/xcrun", "xcrun")
    info["xcrun_path"] = xcrun
    if xcrun:
        rc, out, _ = run_probe_cmd([xcrun, "--find", "mcpbridge"])
        if rc == 0 and out:
            info["mcpbridge_path"] = out.splitlines()[0].strip()

    xcodebuild = resolve_macos_binary("/usr/bin/xcodebuild", "xcodebuild")
    if xcodebuild:
        rc, out, _ = run_probe_cmd([xcodebuild, "-version"])
        if rc == 0 and out:
            first_line = out.splitlines()[0].strip()
            info["xcode_version"] = first_line
            parsed = parse_xcode_major_minor(first_line)
            if parsed is not None:
                info["xcode_version_supported"] = parsed >= (26, 3)
    return info


def inspect_running_xcode_pids() -> list[int]:
    if platform.system() != "Darwin":
        return []
    pgrep = resolve_macos_binary("/usr/bin/pgrep", "pgrep")
    if not pgrep:
        return []
    rc, out, _ = run_probe_cmd([pgrep, "-x", "Xcode"])
    if rc != 0 or not out:
        return []
    return sorted(int(line.strip()) for line in out.splitlines() if line.strip().isdigit())


def inspect_host_environment(static_cache: dict | None = None) -> dict:
    base = dict(static_cache) if static_cache is not None else inspect_static_environment()
    base["xcode_pids"] = inspect_running_xcode_pids() if base.get("is_macos") else []
    base["env_mcp_xcode_pid"] = os.environ.get("MCP_XCODE_PID")
    base["env_mcp_xcode_session_id"] = os.environ.get("MCP_XCODE_SESSION_ID")
    return base


class BridgeError(RuntimeError):
    def __init__(
        self,
        message: str,
        *,
        status: str = "error",
        phase: str = "bridge",
        code_executed=False,
        next_step: str | None = None,
    ) -> None:
        super().__init__(message)
        self.status = status
        self.phase = phase
        self.code_executed = code_executed
        self.next_step = next_step


class McpBridgeClient:
    """Manages one NDJSON stdio JSON-RPC 2.0 `xcrun mcpbridge` child process."""

    def __init__(
        self,
        bridge_cmd: list[str] | None = None,
        xcode_pid: int | None = None,
        session_id: str | None = None,
    ) -> None:
        self.bridge_cmd = bridge_cmd
        self.xcode_pid = xcode_pid
        self.session_id = session_id
        self._proc: subprocess.Popen | None = None
        self._generation = 0
        self._write_lock = threading.Lock()
        self._state_lock = threading.Lock()
        self._next_id = 1
        self._pending: dict[int, tuple[threading.Event, dict]] = {}
        self._stderr_chunks: collections.deque[str] = collections.deque()
        self._stderr_bytes = 0
        self._initialized = False
        self._server_info: dict | None = None
        self._protocol_version: str | None = None
        self._cached_tools: list[dict] | None = None
        self._closed_reason: str | None = None

    def is_running(self) -> bool:
        proc = self._proc
        return proc is not None and proc.poll() is None

    def stderr_tail(self) -> str:
        with self._state_lock:
            return "".join(self._stderr_chunks).strip()

    def status_snapshot(self) -> dict:
        with self._state_lock:
            proc = self._proc
            running = proc is not None and proc.poll() is None
            return {
                "running": running,
                "bridge_pid": proc.pid if running else None,
                "generation": self._generation,
                "initialized": self._initialized,
                "protocol_version": self._protocol_version,
                "server_info": self._server_info,
                "xcode_pid": self.xcode_pid,
                "session_id": self.session_id,
                "cached_tool_count": len(self._cached_tools) if self._cached_tools is not None else None,
                "closed_reason": self._closed_reason,
                "stderr_tail": "".join(self._stderr_chunks).strip()[-1000:] or None,
            }

    def _child_env(self) -> dict[str, str]:
        env = {k: os.environ[k] for k in CHILD_ENV_ALLOWLIST if k in os.environ}
        if self.xcode_pid is not None:
            env["MCP_XCODE_PID"] = str(self.xcode_pid)
        if self.session_id:
            env["MCP_XCODE_SESSION_ID"] = self.session_id
        return env

    def start(self, timeout_s: float = 20.0) -> None:
        if self.is_running() and self._initialized:
            return
        self.close()

        cmd = self.bridge_cmd
        if cmd is None:
            xcrun = resolve_macos_binary("/usr/bin/xcrun", "xcrun") or "/usr/bin/xcrun"
            cmd = [xcrun, "mcpbridge"]

        with self._state_lock:
            self._generation += 1
            gen = self._generation
            self._stderr_chunks.clear()
            self._stderr_bytes = 0
            self._closed_reason = None
            self._initialized = False
            self._cached_tools = None

        try:
            proc = subprocess.Popen(
                cmd,
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                env=self._child_env(),
                start_new_session=not bool(os.environ.get("GENTS_MANAGED_SERVICE")),
            )
            with self._state_lock:
                self._proc = proc
        except OSError as exc:
            raise BridgeError(
                f"Failed to launch {' '.join(cmd)}: {exc}",
                status="unavailable",
                phase="startup",
                code_executed=False,
                next_step="Verify macOS with Xcode 26.3+ and `xcrun --find mcpbridge`.",
            ) from exc

        threading.Thread(
            target=self._read_stdout, args=(proc, gen), name=f"xcode-mcp-stdout-{gen}", daemon=True
        ).start()
        threading.Thread(
            target=self._read_stderr, args=(proc, gen), name=f"xcode-mcp-stderr-{gen}", daemon=True
        ).start()

        try:
            init_result = self.request(
                "initialize",
                {
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": CLIENT_INFO,
                },
                timeout_s=timeout_s,
            )
            self._send_json({"jsonrpc": "2.0", "method": "notifications/initialized"})
            with self._state_lock:
                if self._proc is proc and self._generation == gen:
                    self._initialized = True
                    if isinstance(init_result, dict):
                        self._server_info = init_result.get("serverInfo")
                        self._protocol_version = init_result.get("protocolVersion")
        except BaseException:
            self.close()
            raise

    def close(self, reason: str = "Bridge closed") -> None:
        with self._state_lock:
            self._generation += 1
            proc = self._proc
            self._proc = None
            self._initialized = False
            self._cached_tools = None
            self._closed_reason = reason
            pending = list(self._pending.values())
            self._pending.clear()
        for event, box in pending:
            box.setdefault("error", reason)
            event.set()
        terminate_process(proc)

    def _read_stderr(self, proc: subprocess.Popen, gen: int) -> None:
        if proc.stderr is None:
            return
        try:
            while True:
                chunk = proc.stderr.read(4096)
                if not chunk:
                    break
                text = chunk.decode("utf-8", errors="replace")
                with self._state_lock:
                    if self._generation != gen:
                        break
                    self._stderr_chunks.append(text)
                    self._stderr_bytes += len(text)
                    while self._stderr_bytes > MAX_STDERR_BYTES and self._stderr_chunks:
                        dropped = self._stderr_chunks.popleft()
                        self._stderr_bytes -= len(dropped)
        except OSError:
            return

    def _respond_server_request(self, proc: subprocess.Popen, gen: int, req_id, method: str) -> None:
        if method == "ping":
            reply = {"jsonrpc": "2.0", "id": req_id, "result": {}}
        else:
            reply = {
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {"code": -32601, "message": f"Method not found: {method}"},
            }
        with self._state_lock:
            if self._proc is not proc or self._generation != gen:
                return
        with contextlib.suppress(BridgeError):
            self._send_json(reply, expected_proc=proc)

    def _read_stdout(self, proc: subprocess.Popen, gen: int) -> None:
        if proc.stdout is None:
            return
        frame_error: str | None = None
        try:
            while True:
                line = proc.stdout.readline(MAX_BRIDGE_FRAME_BYTES + 1)
                if not line:
                    break
                if len(line) > MAX_BRIDGE_FRAME_BYTES and not line.endswith(b"\n"):
                    # Drain the oversized line cleanly and fail active requests.
                    while True:
                        rest = proc.stdout.readline(65536)
                        if not rest or rest.endswith(b"\n"):
                            break
                    frame_error = f"xcrun mcpbridge emitted a frame exceeding {MAX_BRIDGE_FRAME_BYTES} bytes"
                    break
                stripped = line.strip()
                if not stripped:
                    continue
                try:
                    decoded = stripped.decode("utf-8")
                    msg = json.loads(decoded)
                except (UnicodeDecodeError, json.JSONDecodeError, RecursionError) as exc:
                    frame_error = f"xcrun mcpbridge emitted malformed NDJSON frame: {exc}"
                    break
                if not isinstance(msg, dict):
                    continue

                if "id" in msg and "method" in msg:
                    # Server-to-client JSON-RPC request: answer off the reader thread to avoid stdin deadlock.
                    req_id = msg["id"]
                    method = msg["method"] if isinstance(msg["method"], str) else ""
                    threading.Thread(
                        target=self._respond_server_request,
                        args=(proc, gen, req_id, method),
                        daemon=True,
                    ).start()
                    continue

                if "id" in msg and "method" not in msg and ("result" in msg or "error" in msg):
                    msg_id = msg["id"]
                    with self._state_lock:
                        if self._generation != gen:
                            break
                        waiter = self._pending.pop(msg_id, None)
                    if waiter is not None:
                        event, box = waiter
                        box["message"] = msg
                        event.set()
        except OSError as exc:
            frame_error = f"stdout reader failed: {exc}"
        finally:
            with contextlib.suppress(subprocess.TimeoutExpired, OSError):
                proc.wait(timeout=0.5)
            rc = proc.poll()
            with self._state_lock:
                if self._proc is proc and self._generation == gen:
                    tail = "".join(self._stderr_chunks).strip()
                    reason = frame_error or (
                        f"xcrun mcpbridge exited (code {rc})"
                        + (f": {tail[-500:]}" if tail else "")
                    )
                    if self._closed_reason is None:
                        self._closed_reason = reason
                    self._initialized = False
                    pending = list(self._pending.values())
                    self._pending.clear()
                else:
                    pending = []
                    reason = "Bridge closed"
            for event, box in pending:
                box.setdefault("error", reason)
                event.set()

    def _send_json(self, message: dict, *, expected_proc: subprocess.Popen | None = None) -> None:
        proc = expected_proc if expected_proc is not None else self._proc
        if proc is None or proc.stdin is None or proc.poll() is not None:
            raise BridgeError(
                "xcrun mcpbridge is not running",
                status="error",
                phase="transport",
                code_executed=False,
                next_step="Call op=reset or op=doctor to inspect and restart the bridge.",
            )
        encoded = (json.dumps(message, separators=(",", ":")) + "\n").encode("utf-8")
        with self._write_lock:
            try:
                proc.stdin.write(encoded)
                proc.stdin.flush()
            except OSError as exc:
                self.close(f"Writing to xcrun mcpbridge failed: {exc}")
                raise BridgeError(
                    f"Writing to xcrun mcpbridge failed: {exc}",
                    status="error",
                    phase="transport",
                    code_executed=None,
                    next_step="Call op=reset or op=doctor and inspect Xcode state before retrying.",
                ) from exc

    def _classify_handshake_failure(self, detail: str, phase: str) -> BridgeError:
        lower = detail.lower()
        if any(
            token in lower
            for token in ("permission", "denied", "not authorized", "allow external", "unauthorized")
        ):
            return BridgeError(
                detail,
                status="permission_required",
                phase=phase,
                code_executed=False,
                next_step=PERMISSION_NEXT,
            )
        if any(token in lower for token in ("not running", "no xcode", "could not connect to xcode")):
            return BridgeError(
                detail,
                status="xcode_not_running",
                phase=phase,
                code_executed=False,
                next_step="Open Xcode with your project or workspace, then call op=doctor.",
            )
        return BridgeError(detail, status="error", phase=phase, code_executed=False)

    def request(self, method: str, params: dict | None, timeout_s: float) -> dict:
        if timeout_s <= 0:
            raise BridgeError(
                f"Deadline expired before dispatching {method!r}",
                status="timeout",
                phase="admission",
                code_executed=False,
                next_step="Retry with a larger timeout_s (up to 480).",
            )
        with self._state_lock:
            req_id = self._next_id
            self._next_id += 1
            event = threading.Event()
            box: dict = {}
            self._pending[req_id] = (event, box)

        payload: dict = {"jsonrpc": "2.0", "id": req_id, "method": method}
        if params is not None:
            payload["params"] = params

        dispatched = False
        try:
            self._send_json(payload)
            dispatched = True
        except BaseException:
            with self._state_lock:
                self._pending.pop(req_id, None)
            raise

        is_tool_call = method == "tools/call"
        if not event.wait(timeout_s):
            with self._state_lock:
                self._pending.pop(req_id, None)
            with contextlib.suppress(BridgeError):
                self._send_json(
                    {
                        "jsonrpc": "2.0",
                        "method": "notifications/cancelled",
                        "params": {"requestId": req_id, "reason": "timeout"},
                    }
                )
            raise BridgeError(
                f"MCP request {method!r} timed out after {int(max(1, timeout_s))}s",
                status="timeout",
                phase="execution",
                code_executed=None if (is_tool_call and dispatched) else False,
                next_step=(
                    "Inspect Xcode workspace, Issue Navigator, and build logs before repeating a mutating call. "
                    "If Xcode showed an Allow prompt, approve it and call op=reset followed by op=tools."
                ),
            )

        if "error" in box:
            detail = box["error"]
            if is_tool_call:
                raise BridgeError(
                    detail,
                    status="error",
                    phase="transport",
                    code_executed=None if dispatched else False,
                    next_step="Bridge disconnected after dispatch; inspect Xcode state and call op=reset before retrying.",
                )
            raise self._classify_handshake_failure(detail, "transport")

        msg = box.get("message", {})
        if "error" in msg and msg["error"] is not None:
            err = msg["error"]
            code = err.get("code") if isinstance(err, dict) else None
            detail = err.get("message", str(err)) if isinstance(err, dict) else str(err)
            if is_tool_call:
                # -32601 (method not found) and -32602 (invalid params) fail before execution;
                # other post-dispatch errors (-32603 etc.) have indeterminate side effects.
                executed = False if code in (-32601, -32602) else None
                raise BridgeError(
                    f"Xcode MCP error on {method} (code {code}): {detail}",
                    status="error",
                    phase="mcp_error",
                    code_executed=executed,
                    next_step=(
                        "Fix the tool name or arguments (call op=tools to inspect inputSchema)."
                        if executed is False
                        else "Inspect Xcode workspace / Issue Navigator state before repeating a mutating call."
                    ),
                )
            raise self._classify_handshake_failure(f"Xcode MCP error on {method}: {detail}", "mcp_error")

        return msg.get("result", {})

    def list_tools(self, timeout_s: float = 30.0) -> tuple[list[dict], bool]:
        deadline = time.monotonic() + timeout_s
        self.start(timeout_s=min(timeout_s, 30.0))
        tools: list[dict] = []
        cursor: str | None = None
        truncated = False
        for page in range(MAX_TOOL_PAGES):
            remaining = deadline - time.monotonic()
            params = {"cursor": cursor} if cursor else {}
            result = self.request("tools/list", params, timeout_s=remaining)
            batch = result.get("tools")
            if isinstance(batch, list):
                tools.extend(item for item in batch if isinstance(item, dict))
            next_cursor = result.get("nextCursor")
            if not next_cursor or not isinstance(next_cursor, str):
                break
            if page == MAX_TOOL_PAGES - 1:
                truncated = True
                break
            cursor = next_cursor
        with self._state_lock:
            self._cached_tools = tools
        return tools, truncated

    def call_tool(self, name: str, arguments: dict | None, timeout_s: float = 180.0) -> dict:
        deadline = time.monotonic() + timeout_s
        self.start(timeout_s=min(timeout_s, 30.0))
        remaining = deadline - time.monotonic()
        params = {"name": name, "arguments": arguments if arguments is not None else {}}
        return self.request("tools/call", params, timeout_s=remaining)


class XcodeWorker:
    """Coordinates bridge lifecycle, preflight diagnostics, artifacts, and bounded job polling."""

    def __init__(
        self,
        state_dir: Path,
        *,
        bridge_cmd: list[str] | None = None,
        env_inspector=None,
        default_xcode_pid: int | None = None,
        default_session_id: str | None = None,
    ) -> None:
        self.state_dir = ensure_private_dir(state_dir)
        self.artifacts_dir = ensure_private_dir(self.state_dir / "artifacts")
        self.bridge_cmd = bridge_cmd
        self._custom_env_inspector = env_inspector
        self._static_env_cache: dict | None = None
        self.default_xcode_pid = default_xcode_pid
        self.default_session_id = default_session_id

        self.lock = threading.Lock()
        self.bridge_lock = threading.Lock()
        self._ctrl_lock = threading.Lock()
        self._generation = 0
        self._shutting_down = False
        self._pinned_pid: int | None = default_xcode_pid
        self._pinned_session_id: str | None = default_session_id
        self.client: McpBridgeClient | None = None
        self.jobs: dict[str, dict] = {}

    def _inspect_env(self) -> dict:
        if self._custom_env_inspector is not None:
            return self._custom_env_inspector()
        if self._static_env_cache is None:
            self._static_env_cache = inspect_static_environment()
        return inspect_host_environment(self._static_env_cache)

    def _invalidate_active_client(self, reason: str, *, clear_pins: bool = False, shutdown: bool = False) -> int:
        with self._ctrl_lock:
            self._generation += 1
            gen = self._generation
            if shutdown:
                self._shutting_down = True
            if clear_pins:
                self._pinned_pid = self.default_xcode_pid
                self._pinned_session_id = self.default_session_id
            client = self.client
            self.client = None
        if client is not None:
            client.close(reason)
        return gen

    def shutdown(self) -> None:
        self._invalidate_active_client("Worker shutting down", clear_pins=True, shutdown=True)

    def _resolve_pins(self, requested_pid: int | None, requested_sid: str | None) -> tuple[int | None, str | None]:
        with self._ctrl_lock:
            pid = requested_pid if requested_pid is not None else self._pinned_pid
            if pid is None:
                env_pid = os.environ.get("MCP_XCODE_PID", "").strip()
                pid = int(env_pid) if env_pid.isdigit() else None
            sid = requested_sid if requested_sid is not None else self._pinned_session_id
            if sid is None:
                sid = os.environ.get("MCP_XCODE_SESSION_ID") or None
        return pid, sid

    def _preflight_block(self, env_info: dict, xcode_pid: int | None) -> dict | None:
        if self.bridge_cmd is not None:
            return None
        if not env_info["is_macos"]:
            return make_failure(
                "unavailable",
                f"xcrun mcpbridge requires macOS with Xcode 26.3+; current platform is {env_info['platform']}.",
                "preflight",
                False,
                "Run Gents on macOS with Xcode 26.3+ installed and your project open. Do not claim builds or tests ran.",
                environment=env_info,
            )
        if not env_info["mcpbridge_path"]:
            return make_failure(
                "unavailable",
                "xcrun could not locate mcpbridge.",
                "preflight",
                False,
                "Install Xcode 26.3+ and run `sudo xcode-select -s /Applications/Xcode.app/Contents/Developer`, then retry op=doctor.",
                environment=env_info,
            )
        pids = env_info.get("xcode_pids") or []
        if not pids:
            return make_failure(
                "xcode_not_running",
                "No running Xcode process detected; xcrun mcpbridge requires an open Xcode instance.",
                "preflight",
                False,
                "Open Xcode with the target .xcodeproj or .xcworkspace, enable Xcode -> Settings -> Intelligence -> Model Context Protocol -> Allow External Agents to Use Xcode Tools, then call op=doctor.",
                environment=env_info,
            )
        if xcode_pid is not None and xcode_pid not in pids:
            return make_failure(
                "xcode_pid_not_found",
                f"Requested xcode_pid {xcode_pid} is not among running Xcode PIDs {pids}.",
                "preflight",
                False,
                f"Pass one of the running Xcode PIDs ({pids}) as xcode_pid, or call op=close to clear the pin.",
                environment=env_info,
            )
        return None

    def _ensure_client(
        self,
        xcode_pid: int | None,
        session_id: str | None,
        expected_gen: int,
        *,
        force_reset: bool = False,
    ) -> McpBridgeClient:
        pid, sid = self._resolve_pins(xcode_pid, session_id)
        old_client: McpBridgeClient | None = None
        with self._ctrl_lock:
            if self._shutting_down or self._generation != expected_gen:
                raise BridgeError(
                    "Bridge was closed or reset while starting",
                    status="error",
                    phase="startup",
                    code_executed=False,
                    next_step="Retry the operation once reset/close finishes.",
                )
            if xcode_pid is not None:
                self._pinned_pid = xcode_pid
            if session_id is not None:
                self._pinned_session_id = session_id

            if self.client is not None:
                same_pid = self.client.xcode_pid == pid
                same_sid = self.client.session_id == sid
                if not force_reset and same_pid and same_sid and self.client.is_running():
                    return self.client
                old_client = self.client
                self.client = None

            new_client = McpBridgeClient(
                bridge_cmd=self.bridge_cmd,
                xcode_pid=pid,
                session_id=sid,
            )
            self.client = new_client

        if old_client is not None:
            old_client.close("Re-pinning or resetting bridge")
        return new_client

    def _prune_artifacts(self) -> None:
        with contextlib.suppress(OSError):
            entries = sorted(
                (p for p in self.artifacts_dir.iterdir() if p.is_file() and not p.is_symlink()),
                key=lambda p: p.stat().st_mtime,
            )
            excess = len(entries) - MAX_ARTIFACTS
            for stale in entries[: max(0, excess)]:
                with contextlib.suppress(OSError):
                    stale.unlink()

    def _save_artifact(self, prefix: str, suffix: str, payload: bytes) -> str:
        flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0)
        for _ in range(8):
            name = f"{prefix}-{secrets.token_hex(8)}{suffix}"
            path = self.artifacts_dir / name
            try:
                fd = os.open(path, flags, 0o600)
            except FileExistsError:
                continue
            with os.fdopen(fd, "wb") as handle:
                handle.write(payload)
            self._prune_artifacts()
            return str(path)
        raise RuntimeError("Could not allocate unique artifact filename")

    def _format_tool_result(self, tool_name: str, raw: dict) -> dict:
        content = raw.get("content") if isinstance(raw, dict) else None
        is_error = bool(raw.get("isError")) if isinstance(raw, dict) else False
        structured = raw.get("structuredContent") if isinstance(raw, dict) else None

        texts: list[str] = []
        parts: list[dict] = []
        artifacts: dict[str, str] = {}
        other_items: list[dict] = []
        warnings: list[str] = []
        inline_image_bytes = 0

        if isinstance(content, list):
            image_idx = 0
            for item in content:
                if not isinstance(item, dict):
                    continue
                kind = item.get("type")
                if kind == "text" and isinstance(item.get("text"), str):
                    texts.append(item["text"])
                elif kind == "image" and isinstance(item.get("data"), str):
                    mime = item.get("mimeType") or "image/png"
                    data_b64 = item["data"]
                    try:
                        decoded = base64.b64decode(data_b64, validate=True)
                    except Exception:
                        warnings.append(f"Skipped invalid base64 image item #{image_idx}")
                        image_idx += 1
                        continue
                    ext = SAFE_IMAGE_EXT.get(mime)
                    if ext is None:
                        warnings.append(f"Saved unsupported image mimeType {mime!r} as binary artifact only")
                        artifacts[f"image_{image_idx}"] = self._save_artifact("preview", ".bin", decoded)
                        image_idx += 1
                        continue
                    artifacts[f"image_{image_idx}"] = self._save_artifact("preview", ext, decoded)
                    if inline_image_bytes + len(data_b64) <= MAX_INLINE_IMAGE_BASE64_BYTES:
                        parts.append({"type": "image", "data": data_b64, "mimeType": mime})
                        inline_image_bytes += len(data_b64)
                    else:
                        warnings.append(
                            f"Image #{image_idx} exceeded inline base64 budget; inspect response.artifacts.image_{image_idx}"
                        )
                    image_idx += 1
                else:
                    other_items.append(item)

        joined = "\n".join(texts)
        truncated = False
        if len(joined) > MAX_TEXT_CHARS:
            artifacts["full_text"] = self._save_artifact("output", ".txt", joined.encode("utf-8"))
            joined = joined[:MAX_TEXT_CHARS] + "\n...[truncated; full output saved in response.artifacts.full_text]"
            truncated = True

        response: dict = {
            "status": "tool_error" if is_error else "ok",
            "tool": tool_name,
            "is_error": is_error,
            "code_executed": True,
            "text": joined,
            "truncated": truncated,
            "next": (
                "Inspect the tool error output (and XcodeListNavigatorIssues / GetBuildLog for build errors) before retrying."
                if is_error
                else "Inspect the returned output and continue your Xcode workflow."
            ),
        }

        if structured is not None:
            encoded_struct = json.dumps(structured, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
            if len(encoded_struct) <= MAX_STRUCTURED_BYTES:
                response["structured_content"] = structured
            else:
                artifacts["structured_content"] = self._save_artifact("structured", ".json", encoded_struct)
                warnings.append("structured_content exceeded 64 KiB; saved to response.artifacts.structured_content")

        if other_items:
            encoded_other = json.dumps(other_items, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
            if len(encoded_other) <= MAX_OTHER_BYTES:
                response["other_content"] = other_items
            else:
                artifacts["other_content"] = self._save_artifact("content", ".json", encoded_other)
                warnings.append("other_content exceeded 32 KiB; saved to response.artifacts.other_content")

        if warnings:
            response["warnings"] = warnings
        if artifacts:
            response["artifacts"] = artifacts

        envelope: dict = {"response": response}
        if parts:
            envelope["parts"] = parts
        return envelope

    def _status_snapshot(self) -> dict:
        with self._ctrl_lock:
            client = self.client
            pid = self._pinned_pid
            sid = self._pinned_session_id
            gen = self._generation
        if client is not None:
            return client.status_snapshot()
        return {
            "running": False,
            "bridge_pid": None,
            "generation": gen,
            "initialized": False,
            "xcode_pid": pid,
            "session_id": sid,
        }

    def _discover_tools(
        self,
        xcode_pid: int | None,
        session_id: str | None,
        deadline: float,
        *,
        force_reset: bool = False,
        env_info: dict | None = None,
    ) -> tuple[list[dict] | None, bool, McpBridgeClient | None, dict | None]:
        """Shared discovery helper for doctor(probe=true), reset, and tools."""
        env = env_info if env_info is not None else self._inspect_env()
        effective_pid, _ = self._resolve_pins(xcode_pid, session_id)
        block = self._preflight_block(env, effective_pid)
        if block is not None:
            return None, False, None, block

        if force_reset:
            expected_gen = self._invalidate_active_client("Reset requested")
        else:
            with self._ctrl_lock:
                expected_gen = self._generation

        if not self.bridge_lock.acquire(blocking=False):
            return (
                None,
                False,
                None,
                make_failure(
                    "busy",
                    "Another Xcode bridge operation is already in flight.",
                    "admission",
                    False,
                    "Wait for the active call to finish, check op=status, or call op=reset to cancel and restart the bridge.",
                ),
            )
        try:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                return (
                    None,
                    False,
                    None,
                    make_failure(
                        "timeout",
                        "Deadline expired before starting Xcode tool discovery.",
                        "admission",
                        False,
                        "Retry with a larger timeout_s (up to 480).",
                    ),
                )
            try:
                client = self._ensure_client(
                    xcode_pid, session_id, expected_gen, force_reset=force_reset
                )
                tools, truncated = client.list_tools(timeout_s=min(remaining, 30.0))
            except BridgeError as exc:
                return (
                    None,
                    False,
                    None,
                    make_failure(
                        exc.status,
                        str(exc),
                        exc.phase,
                        exc.code_executed,
                        exc.next_step or PERMISSION_NEXT,
                        environment=env,
                    ),
                )
        finally:
            self.bridge_lock.release()

        if not tools:
            return (
                None,
                False,
                client,
                make_failure(
                    "permission_required",
                    "xcrun mcpbridge connected but returned 0 tools (Xcode Intelligence permission disabled or cold-start race before clicking Allow).",
                    "discovery",
                    False,
                    PERMISSION_NEXT,
                    environment=env,
                    tool_count=0,
                    next_call={"op": "reset"},
                ),
            )
        return tools, truncated, client, None

    def _execute_sync(self, data: dict, deadline: float | None = None) -> dict:
        op = data.get("op", "doctor")
        timeout_s = min(max(1.0, float(data.get("timeout_s", 180))), MAX_TIMEOUT_SECS)
        if deadline is None:
            deadline = time.monotonic() + timeout_s
        xcode_pid = data.get("xcode_pid")
        session_id = data.get("session_id")
        tool_name = data.get("tool")

        if op == "status":
            return make_response(
                "ok",
                "Call op=doctor to inspect macOS/Xcode availability or op=tools to list Xcode MCP tools.",
                bridge=self._status_snapshot(),
                code_executed=False,
            )

        if op == "close":
            self._invalidate_active_client("Closed by op=close", clear_pins=True)
            return make_response(
                "closed",
                "Bridge child process stopped and pinned xcode_pid/session_id cleared. Call op=doctor or op=tools to start a fresh session.",
                code_executed=False,
            )

        if op == "doctor":
            env_info = self._inspect_env()
            effective_pid, _ = self._resolve_pins(xcode_pid, session_id)
            probe = bool(data.get("probe", False))
            block = self._preflight_block(env_info, effective_pid)
            if block is not None:
                return block
            multiple = len(env_info.get("xcode_pids") or []) > 1 and effective_pid is None
            if not probe:
                next_step = (
                    f"Multiple Xcode instances are running ({env_info['xcode_pids']}). Pass xcode_pid to pin one, then call op=tools."
                    if multiple
                    else "Xcode and xcrun mcpbridge are ready. Call op=tools to discover available Xcode tools (first connection may show an Xcode Allow prompt)."
                )
                return make_response(
                    "ready",
                    next_step,
                    environment=env_info,
                    probed=False,
                    multiple_xcode_instances=multiple,
                    code_executed=False,
                )

            tools, truncated, _, err = self._discover_tools(
                xcode_pid, session_id, deadline, env_info=env_info
            )
            if err is not None:
                return err
            assert tools is not None
            return make_response(
                "ready",
                f"Connected to Xcode ({len(tools)} tools). Call op=tools to view tool names or op=call to run one.",
                environment=env_info,
                probed=True,
                tool_count=len(tools),
                truncated_catalog=truncated,
                multiple_xcode_instances=multiple,
                code_executed=False,
            )

        if op == "reset":
            tools, truncated, client, err = self._discover_tools(
                xcode_pid, session_id, deadline, force_reset=True
            )
            if err is not None:
                return err
            assert tools is not None and client is not None
            return make_response(
                "ready",
                f"Bridge restarted cleanly with {len(tools)} Xcode tools available. Call op=tools to inspect names or schemas.",
                tool_count=len(tools),
                truncated_catalog=truncated,
                bridge=client.status_snapshot(),
                code_executed=False,
            )

        if op == "tools":
            tools, truncated, _, err = self._discover_tools(xcode_pid, session_id, deadline)
            if err is not None:
                return err
            assert tools is not None
            if tool_name:
                match = next((t for t in tools if t.get("name") == tool_name), None)
                if match is None:
                    names = sorted(t.get("name", "") for t in tools if t.get("name"))
                    return make_failure(
                        "not_found",
                        f"Xcode tool {tool_name!r} is not in the live tool catalog.",
                        "discovery",
                        False,
                        "Choose an exact tool name from available_tools.",
                        available_tools=names,
                        truncated_catalog=truncated,
                    )
                return make_response(
                    "ok",
                    f"Call op=call with tool={tool_name!r} and arguments matching tool.inputSchema.",
                    tool=match,
                    truncated_catalog=truncated,
                    code_executed=False,
                )

            summary = [
                {
                    "name": t.get("name"),
                    "description": (t.get("description") or "").strip()[:240],
                }
                for t in tools
                if t.get("name")
            ]
            next_msg = (
                "Catalog pagination hit the 20-page limit; some tools may be omitted. "
                if truncated
                else ""
            ) + "Call op=tools with tool=<name> to inspect a tool's full inputSchema, or op=call to invoke it."
            return make_response(
                "ok",
                next_msg,
                tool_count=len(summary),
                truncated_catalog=truncated,
                tools=summary,
                code_executed=False,
            )

        if op == "call":
            if not tool_name:
                return make_failure(
                    "error",
                    "tool is required for op=call",
                    "validation",
                    False,
                    "Call op=tools first to discover tool names.",
                )
            env_info = self._inspect_env()
            effective_pid, _ = self._resolve_pins(xcode_pid, session_id)
            block = self._preflight_block(env_info, effective_pid)
            if block is not None:
                return block
            with self._ctrl_lock:
                expected_gen = self._generation
            if not self.bridge_lock.acquire(blocking=False):
                return make_failure(
                    "busy",
                    "Another Xcode bridge operation is already in flight.",
                    "admission",
                    False,
                    "Wait for the active call to finish, check op=status, or call op=reset to cancel and restart the bridge.",
                    tool=tool_name,
                )
            try:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    return make_failure(
                        "timeout",
                        "Deadline expired before dispatching Xcode tool call.",
                        "admission",
                        False,
                        "Retry with a larger timeout_s (up to 480).",
                        tool=tool_name,
                    )
                try:
                    client = self._ensure_client(xcode_pid, session_id, expected_gen)
                    raw = client.call_tool(
                        tool_name,
                        data.get("arguments") or {},
                        timeout_s=remaining,
                    )
                except BridgeError as exc:
                    return make_failure(
                        exc.status,
                        str(exc),
                        exc.phase,
                        exc.code_executed,
                        exc.next_step
                        or "Inspect Xcode workspace / Issue Navigator state before repeating a mutating call.",
                        tool=tool_name,
                    )
            finally:
                self.bridge_lock.release()
            return self._format_tool_result(tool_name, raw)

        return make_failure(
            "error",
            f"Unsupported op {op!r}",
            "validation",
            False,
            "Use doctor, tools, call, status, reset, close, or help.",
        )

    def _prune_jobs(self) -> None:
        cutoff = time.monotonic() - JOB_RETENTION_SECS
        with self.lock:
            expired = [
                job_id
                for job_id, rec in self.jobs.items()
                if rec["done"].is_set() and rec["finished_at"] < cutoff
            ]
            for job_id in expired:
                self.jobs.pop(job_id, None)

    def call(self, data: dict) -> dict:
        self._prune_jobs()
        op = data.get("op", "doctor")
        timeout_s = min(max(1.0, float(data.get("timeout_s", 180))), MAX_TIMEOUT_SECS)
        deadline = time.monotonic() + timeout_s

        if op in ("status", "close") or (op == "doctor" and not data.get("probe", False)):
            return self._execute_sync(data, deadline=deadline)

        job_id = secrets.token_hex(16)
        record = {"done": threading.Event(), "result": None, "finished_at": 0.0}
        with self.lock:
            if len(self.jobs) >= MAX_JOBS:
                completed = sorted(
                    ((rec["finished_at"], jid) for jid, rec in self.jobs.items() if rec["done"].is_set())
                )
                if completed:
                    self.jobs.pop(completed[0][1], None)
                else:
                    return make_failure(
                        "busy",
                        f"Bridge job limit ({MAX_JOBS}) reached.",
                        "admission",
                        False,
                        "Wait for active jobs to complete or call op=reset.",
                    )
            self.jobs[job_id] = record

        def runner() -> None:
            try:
                record["result"] = self._execute_sync(data, deadline=deadline)
            except Exception as exc:
                record["result"] = make_failure(
                    "error",
                    f"Unhandled bridge worker error: {exc}",
                    "internal",
                    None,
                    "Call op=doctor or op=status before retrying.",
                )
            finally:
                record["finished_at"] = time.monotonic()
                record["done"].set()

        threading.Thread(target=runner, name=f"xcode-job-{job_id[:8]}", daemon=True).start()
        if record["done"].wait(INLINE_WAIT_SECS):
            with self.lock:
                self.jobs.pop(job_id, None)
            return record["result"]
        return {"status": "running", "job": job_id}

    def poll_job(self, job_id: str) -> tuple[int, dict]:
        self._prune_jobs()
        with self.lock:
            record = self.jobs.get(job_id)
        if record is None:
            return (
                404,
                make_failure(
                    "error",
                    "Unknown or expired Xcode bridge job",
                    "polling",
                    None,
                    "The submitted action outcome is unknown. Inspect Xcode state before repeating a write or build.",
                ),
            )
        if record["done"].wait(JOB_POLL_WAIT_SECS):
            with self.lock:
                self.jobs.pop(job_id, None)
            return 200, record["result"]
        return 202, {"status": "running", "job": job_id}

    def handle_mcp_jsonrpc(self, message: dict) -> tuple[int, dict | None]:
        """Handles one Streamable HTTP MCP JSON-RPC 2.0 message for `mcp-http` mode."""
        if message.get("jsonrpc") not in (None, "2.0"):
            return 200, {
                "jsonrpc": "2.0",
                "id": message.get("id"),
                "error": {"code": -32600, "message": "jsonrpc must be '2.0'"},
            }

        has_id = "id" in message
        method = message.get("method")

        # Client notifications (no id) and client responses (no method) -> empty HTTP 202.
        if not has_id or (method is None and ("result" in message or "error" in message)):
            return 202, None

        msg_id = message.get("id")
        if not isinstance(method, str) or not method:
            return 200, {
                "jsonrpc": "2.0",
                "id": msg_id,
                "error": {"code": -32600, "message": "Invalid JSON-RPC request: missing method"},
            }

        params = message.get("params")
        if params is None:
            params = {}
        elif not isinstance(params, dict):
            return 200, {
                "jsonrpc": "2.0",
                "id": msg_id,
                "error": {"code": -32602, "message": "params must be an object"},
            }

        if method == "ping":
            return 200, {"jsonrpc": "2.0", "id": msg_id, "result": {}}

        if method == "initialize":
            requested = params.get("protocolVersion")
            negotiated = requested if requested in SUPPORTED_PROTOCOL_VERSIONS else PROTOCOL_VERSION
            return 200, {
                "jsonrpc": "2.0",
                "id": msg_id,
                "result": {
                    "protocolVersion": negotiated,
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "gents-xcode-mcp-http", "version": "0.1.0"},
                },
            }

        if method not in ("tools/list", "tools/call"):
            return 200, {
                "jsonrpc": "2.0",
                "id": msg_id,
                "error": {"code": -32601, "message": f"Method not found: {method}"},
            }

        if method == "tools/call":
            name = params.get("name")
            arguments = params.get("arguments", {})
            if not isinstance(name, str) or not name:
                return 200, {
                    "jsonrpc": "2.0",
                    "id": msg_id,
                    "error": {"code": -32602, "message": "tools/call requires non-empty string params.name"},
                }
            if not isinstance(arguments, dict):
                return 200, {
                    "jsonrpc": "2.0",
                    "id": msg_id,
                    "error": {"code": -32602, "message": "tools/call params.arguments must be an object"},
                }

        env_info = self._inspect_env()
        effective_pid, _ = self._resolve_pins(None, None)
        block = self._preflight_block(env_info, effective_pid)
        if block is not None:
            err = block["response"]
            return 200, {
                "jsonrpc": "2.0",
                "id": msg_id,
                "error": {"code": -32001, "message": f"{err['error']} {err['next']}"},
            }

        with self._ctrl_lock:
            expected_gen = self._generation
        if not self.bridge_lock.acquire(blocking=False):
            return 200, {
                "jsonrpc": "2.0",
                "id": msg_id,
                "error": {"code": -32003, "message": "Xcode bridge is busy with another request"},
            }
        try:
            client = self._ensure_client(None, None, expected_gen)
            if method == "tools/list":
                tools, _ = client.list_tools(timeout_s=30.0)
                if not tools:
                    return 200, {
                        "jsonrpc": "2.0",
                        "id": msg_id,
                        "error": {
                            "code": -32002,
                            "message": f"xcrun mcpbridge returned 0 tools. {PERMISSION_NEXT}",
                        },
                    }
                return 200, {"jsonrpc": "2.0", "id": msg_id, "result": {"tools": tools}}

            result = client.call_tool(
                params["name"],
                params.get("arguments", {}),
                timeout_s=180.0,
            )
            return 200, {"jsonrpc": "2.0", "id": msg_id, "result": result}
        except BridgeError as exc:
            return 200, {
                "jsonrpc": "2.0",
                "id": msg_id,
                "error": {
                    "code": -32002,
                    "message": f"{exc}" + (f" {exc.next_step}" if exc.next_step else ""),
                },
            }
        finally:
            self.bridge_lock.release()


def _authorized_loopback(headers, expected_auth_bytes: bytes, allowed_hosts: set[str]) -> bool:
    if "Origin" in headers:
        return False
    host = (headers.get("Host") or "").strip().lower()
    if host not in allowed_hosts:
        return False
    auth = headers.get("Authorization") or ""
    return hmac.compare_digest(auth.encode("latin-1", errors="ignore"), expected_auth_bytes)


def make_managed_handler(worker: XcodeWorker, token: str):
    expected_auth = f"Bearer {token}".encode("ascii")

    class ManagedHandler(BaseHTTPRequestHandler):
        timeout = SOCKET_TIMEOUT_SECS

        def log_message(self, format, *args):  # noqa: A002
            return

        def _allowed_hosts(self) -> set[str]:
            port = self.server.server_address[1]
            return {f"127.0.0.1:{port}", f"localhost:{port}"}

        def respond(self, status: int, value: dict) -> None:
            body = json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
            if len(body) > MAX_RESPONSE_BYTES:
                orig = value.get("response") if isinstance(value, dict) else {}
                orig = orig if isinstance(orig, dict) else {}
                fallback = make_failure(
                    "output_too_large",
                    f"Encoded Xcode bridge response exceeded the {MAX_RESPONSE_BYTES} byte transport limit.",
                    "output",
                    orig.get("code_executed"),
                    "Request a smaller slice or inspect the saved artifact files in response.artifacts.",
                    artifacts=orig.get("artifacts") or {},
                )
                body = json.dumps(fallback, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            with contextlib.suppress(BrokenPipeError, ConnectionResetError):
                self.wfile.write(body)

        def authorized(self) -> bool:
            if not _authorized_loopback(self.headers, expected_auth, self._allowed_hosts()):
                self.respond(
                    403,
                    make_failure(
                        "error",
                        "Bridge authorization required",
                        "authorization",
                        False,
                        "Requests must target 127.0.0.1/localhost with the per-run bearer token and no Origin header.",
                    ),
                )
                return False
            return True

        def do_GET(self) -> None:
            if not self.authorized():
                return
            if self.path == "/health":
                self.respond(200, worker.call({"op": "doctor", "probe": False}))
            elif self.path.startswith("/jobs/"):
                status, payload = worker.poll_job(self.path[6:])
                self.respond(status, payload)
            else:
                self.respond(404, {"error": "Unknown route"})

        def do_POST(self) -> None:
            if not self.authorized():
                return
            if self.path == "/stop":
                self.respond(200, {"response": {"status": "stopping", "code_executed": False}})
                threading.Thread(target=self.server.shutdown, daemon=True).start()
                return
            if self.path != "/call":
                self.respond(404, {"error": "Unknown route"})
                return
            try:
                length = int(self.headers.get("Content-Length", "0"))
                if not 0 < length <= MAX_REQUEST_BYTES:
                    raise ValueError(f"Request body must be 1..{MAX_REQUEST_BYTES} bytes")
                raw = self.rfile.read(length)
                data = json.loads(raw)
                if not isinstance(data, dict):
                    raise ValueError("Request body must be a JSON object")
            except (ValueError, RecursionError, OSError) as exc:
                self.respond(
                    400,
                    make_failure(
                        "error",
                        str(exc),
                        "admission",
                        False,
                        f"{exc} This request was not executed.",
                    ),
                )
                return

            try:
                result = worker.call(data)
            except Exception as exc:
                self.respond(
                    500,
                    make_failure(
                        "error",
                        f"Internal bridge dispatch error: {exc}",
                        "internal",
                        None,
                        "Call op=status or op=doctor and inspect Xcode state before retrying.",
                    ),
                )
                return
            self.respond(202 if result.get("status") == "running" else 200, result)

    return ManagedHandler


def make_mcp_http_handler(worker: XcodeWorker, token: str):
    expected_auth = f"Bearer {token}".encode("latin-1", errors="ignore")

    class McpHttpHandler(BaseHTTPRequestHandler):
        timeout = SOCKET_TIMEOUT_SECS

        def log_message(self, format, *args):  # noqa: A002
            return

        def _allowed_hosts(self) -> set[str]:
            port = self.server.server_address[1]
            return {f"127.0.0.1:{port}", f"localhost:{port}"}

        def respond(self, status: int, value: dict | None, extra_headers: dict[str, str] | None = None) -> None:
            self.send_response(status)
            if extra_headers:
                for k, v in extra_headers.items():
                    self.send_header(k, v)
            if value is None:
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            body = json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            with contextlib.suppress(BrokenPipeError, ConnectionResetError):
                self.wfile.write(body)

        def authorized(self) -> bool:
            if not _authorized_loopback(self.headers, expected_auth, self._allowed_hosts()):
                self.respond(
                    403,
                    {
                        "jsonrpc": "2.0",
                        "id": None,
                        "error": {
                            "code": -32000,
                            "message": "Authorization required (127.0.0.1/localhost Host, Bearer token, no Origin header)",
                        },
                    },
                )
                return False
            return True

        def do_GET(self) -> None:
            if not self.authorized():
                return
            if self.path == "/health":
                self.respond(200, worker.call({"op": "doctor", "probe": False}))
            elif self.path == "/mcp":
                self.respond(405, {"error": "GET /mcp SSE stream is not supported; use POST /mcp"}, {"Allow": "POST"})
            else:
                self.respond(404, {"error": "Unknown route"})

        def do_DELETE(self) -> None:
            if not self.authorized():
                return
            if self.path == "/mcp":
                self.respond(405, {"error": "DELETE /mcp session termination is not supported"}, {"Allow": "POST"})
            else:
                self.respond(404, {"error": "Unknown route"})

        def do_POST(self) -> None:
            if not self.authorized():
                return
            if self.path != "/mcp":
                self.respond(404, {"error": "Use POST /mcp for Streamable HTTP MCP"})
                return
            try:
                length = int(self.headers.get("Content-Length", "0"))
                if not 0 < length <= MAX_REQUEST_BYTES:
                    raise ValueError(f"Request body must be 1..{MAX_REQUEST_BYTES} bytes")
                data = json.loads(self.rfile.read(length))
            except (ValueError, RecursionError, OSError) as exc:
                self.respond(
                    400,
                    {"jsonrpc": "2.0", "id": None, "error": {"code": -32700, "message": str(exc)}},
                )
                return
            if not isinstance(data, dict):
                self.respond(
                    400,
                    {
                        "jsonrpc": "2.0",
                        "id": None,
                        "error": {"code": -32600, "message": "JSON-RPC payload must be a single object"},
                    },
                )
                return
            status, reply = worker.handle_mcp_jsonrpc(data)
            self.respond(status, reply)

    return McpHttpHandler


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["managed", "mcp-http", "doctor"])
    parser.add_argument("--port", type=int, default=18766)
    parser.add_argument("--state", type=Path, default=None)
    parser.add_argument("--xcode-pid", type=int, default=None)
    parser.add_argument("--session-id", type=str, default=None)
    parser.add_argument("--token", type=str, default=None, help="Bearer token for mcp-http mode (otherwise generated into a 0600 file in --state)")
    parser.add_argument("--probe", action="store_true")
    args = parser.parse_args()

    if not 1 <= args.port <= 65535:
        parser.error("--port must be 1..65535")

    state_input = args.state if args.state is not None else default_state_dir()
    state = ensure_private_dir(state_input.expanduser().resolve())

    if args.command == "managed":
        os.environ["GENTS_MANAGED_SERVICE"] = "1"

    worker = XcodeWorker(
        state,
        default_xcode_pid=args.xcode_pid,
        default_session_id=args.session_id,
    )

    if args.command == "doctor":
        print(json.dumps(worker._execute_sync({"op": "doctor", "probe": args.probe}), indent=2))
        worker.shutdown()
        return

    lock_file = state / f"{args.command}.lock"
    with open(lock_file, "a", encoding="utf-8") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if args.command == "managed":
            token = secrets.token_hex(32)
            connection = {"endpoint": f"http://127.0.0.1:{args.port}", "token": token}
            server = BoundedThreadingHTTPServer(
                ("127.0.0.1", args.port),
                make_managed_handler(worker, token),
            )
            print(json.dumps(connection), flush=True)
        else:
            token = args.token if args.token else secrets.token_hex(32)
            token_file = state / "mcp_http_token"
            write_secret_file(token_file, token + "\n")
            server = BoundedThreadingHTTPServer(
                ("127.0.0.1", args.port),
                make_mcp_http_handler(worker, token),
            )
            print(
                json.dumps(
                    {
                        "status": "listening",
                        "endpoint": f"http://127.0.0.1:{args.port}/mcp",
                        "health": f"http://127.0.0.1:{args.port}/health",
                        "token_file": str(token_file),
                    }
                ),
                flush=True,
            )

        def stop(*_):
            worker.shutdown()
            threading.Thread(target=server.shutdown, daemon=True).start()

        signal.signal(signal.SIGTERM, stop)
        signal.signal(signal.SIGINT, stop)
        try:
            server.serve_forever()
        finally:
            server.server_close()
            worker.shutdown()


if __name__ == "__main__":
    try:
        main()
    except Exception as exc:
        print(json.dumps({"status": "error", "error": str(exc)}), file=sys.stderr)
        sys.exit(1)
