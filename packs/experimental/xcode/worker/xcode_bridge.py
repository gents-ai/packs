#!/usr/bin/env python3
"""Authenticated loopback HTTP <-> stdio JSON-RPC 2.0 bridge for Apple's `xcrun mcpbridge`.

Pure Python 3 standard library; zero third-party dependencies.

Modes:
  managed   Pack-owned service started on demand by Gents (`PluginService`).
            Emits `{"endpoint": "http://127.0.0.1:<port>", "token": "<64-hex>"}`
            on stdout line 1 and serves authenticated `/call`, `/jobs/<id>`,
            `/health`, and `/stop` endpoints.
  mcp-http  Standalone Streamable HTTP MCP endpoint at `POST /mcp` (plus
            `GET /health`) for operators registering Xcode directly via
            `gents config mcp register`.
  doctor    One-shot diagnostic JSON printed to stdout.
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
import subprocess
import sys
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

PROTOCOL_VERSION = "2025-03-26"
CLIENT_INFO = {"name": "gents-xcode", "version": "0.1.0"}
INLINE_WAIT_SECS = 12.0
JOB_POLL_WAIT_SECS = 12.0
JOB_RETENTION_SECS = 600.0
MAX_REQUEST_BYTES = 512 * 1024
MAX_RESPONSE_BYTES = 2 * 1024 * 1024
MAX_TEXT_CHARS = 200_000
MAX_INLINE_IMAGE_BASE64_BYTES = 1_500_000
MAX_STDERR_BYTES = 8 * 1024
MAX_TOOL_PAGES = 20

PERMISSION_NEXT = (
    "Enable Xcode -> Settings -> Intelligence -> Model Context Protocol -> "
    "Allow External Agents to Use Xcode Tools, approve Xcode's confirmation "
    "dialog if shown, then call xcode(op='reset') followed by xcode(op='tools')."
)

SAFE_IMAGE_EXT = {
    "image/png": ".png",
    "image/jpeg": ".jpg",
    "image/webp": ".webp",
    "image/gif": ".gif",
}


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


def write_json_private(path: Path, value: dict) -> None:
    tmp = path.with_suffix(".tmp")
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            json.dump(value, handle)
    except BaseException:
        with contextlib.suppress(OSError):
            tmp.unlink()
        raise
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


def parse_xcode_major_minor(version_output: str) -> tuple[int, int] | None:
    match = re.search(r"Xcode\s+(\d+)\.(\d+)", version_output)
    if not match:
        return None
    return int(match.group(1)), int(match.group(2))


def inspect_host_environment() -> dict:
    is_macos = platform.system() == "Darwin"
    info: dict = {
        "platform": platform.system(),
        "is_macos": is_macos,
        "xcrun_path": None,
        "mcpbridge_path": None,
        "xcode_version": None,
        "xcode_version_supported": None,
        "xcode_pids": [],
        "env_mcp_xcode_pid": os.environ.get("MCP_XCODE_PID"),
        "env_mcp_xcode_session_id": os.environ.get("MCP_XCODE_SESSION_ID"),
        "env_developer_dir": os.environ.get("DEVELOPER_DIR"),
    }
    if not is_macos:
        return info

    xcrun = shutil.which("xcrun") or ("/usr/bin/xcrun" if Path("/usr/bin/xcrun").is_file() else None)
    info["xcrun_path"] = xcrun
    if xcrun:
        rc, out, _ = run_probe_cmd([xcrun, "--find", "mcpbridge"])
        if rc == 0 and out:
            info["mcpbridge_path"] = out.splitlines()[0].strip()

    xcodebuild = shutil.which("xcodebuild") or (
        "/usr/bin/xcodebuild" if Path("/usr/bin/xcodebuild").is_file() else None
    )
    if xcodebuild:
        rc, out, _ = run_probe_cmd([xcodebuild, "-version"])
        if rc == 0 and out:
            first_line = out.splitlines()[0].strip()
            info["xcode_version"] = first_line
            parsed = parse_xcode_major_minor(first_line)
            if parsed is not None:
                info["xcode_version_supported"] = parsed >= (26, 3)

    rc, out, _ = run_probe_cmd(["pgrep", "-x", "Xcode"])
    if rc == 0 and out:
        pids = []
        for line in out.splitlines():
            line = line.strip()
            if line.isdigit():
                pids.append(int(line))
        info["xcode_pids"] = sorted(pids)

    return info


class BridgeError(RuntimeError):
    def __init__(self, message: str, *, status: str = "error", phase: str = "bridge", next_step: str | None = None):
        super().__init__(message)
        self.status = status
        self.phase = phase
        self.next_step = next_step


class McpBridgeClient:
    """Manages one stdio JSON-RPC 2.0 `xcrun mcpbridge` child process."""

    def __init__(
        self,
        bridge_cmd: list[str] | None = None,
        xcode_pid: int | None = None,
        session_id: str | None = None,
    ) -> None:
        self.bridge_cmd = bridge_cmd
        self.xcode_pid = xcode_pid
        self.session_id = session_id or os.environ.get("MCP_XCODE_SESSION_ID") or str(uuid.uuid4())
        self._proc: subprocess.Popen | None = None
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
        return self._proc is not None and self._proc.poll() is None

    def stderr_tail(self) -> str:
        with self._state_lock:
            return "".join(self._stderr_chunks).strip()

    def status_snapshot(self) -> dict:
        with self._state_lock:
            return {
                "running": self.is_running(),
                "bridge_pid": self._proc.pid if self.is_running() else None,
                "initialized": self._initialized,
                "protocol_version": self._protocol_version,
                "server_info": self._server_info,
                "xcode_pid": self.xcode_pid,
                "session_id": self.session_id,
                "cached_tool_count": len(self._cached_tools) if self._cached_tools is not None else None,
                "closed_reason": self._closed_reason,
                "stderr_tail": "".join(self._stderr_chunks).strip()[-1000:] or None,
            }

    def start(self, timeout_s: float = 20.0) -> None:
        if self.is_running() and self._initialized:
            return
        self.close()

        cmd = self.bridge_cmd
        if cmd is None:
            xcrun = shutil.which("xcrun") or "/usr/bin/xcrun"
            cmd = [xcrun, "mcpbridge"]

        env = os.environ.copy()
        if self.xcode_pid is not None:
            env["MCP_XCODE_PID"] = str(self.xcode_pid)
        if self.session_id:
            env["MCP_XCODE_SESSION_ID"] = self.session_id

        with self._state_lock:
            self._stderr_chunks.clear()
            self._stderr_bytes = 0
            self._closed_reason = None
            self._initialized = False
            self._cached_tools = None

        try:
            self._proc = subprocess.Popen(
                cmd,
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                env=env,
                start_new_session=True,
                bufsize=0,
            )
        except OSError as exc:
            raise BridgeError(
                f"Failed to launch {' '.join(cmd)}: {exc}",
                status="unavailable",
                phase="startup",
                next_step="Verify macOS with Xcode 26.3+ and `xcrun --find mcpbridge`.",
            ) from exc

        threading.Thread(target=self._read_stdout, name="xcode-mcp-stdout", daemon=True).start()
        threading.Thread(target=self._read_stderr, name="xcode-mcp-stderr", daemon=True).start()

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
                self._initialized = True
                if isinstance(init_result, dict):
                    self._server_info = init_result.get("serverInfo")
                    self._protocol_version = init_result.get("protocolVersion")
        except BaseException:
            self.close()
            raise

    def close(self) -> None:
        proc = self._proc
        self._proc = None
        terminate_process(proc)
        with self._state_lock:
            self._initialized = False
            self._cached_tools = None
            pending = list(self._pending.values())
            self._pending.clear()
        for event, box in pending:
            box.setdefault("error", "Bridge closed")
            event.set()

    def _read_stderr(self) -> None:
        proc = self._proc
        if proc is None or proc.stderr is None:
            return
        while True:
            chunk = proc.stderr.read(4096)
            if not chunk:
                break
            text = chunk.decode("utf-8", errors="replace")
            with self._state_lock:
                self._stderr_chunks.append(text)
                self._stderr_bytes += len(text)
                while self._stderr_bytes > MAX_STDERR_BYTES and self._stderr_chunks:
                    dropped = self._stderr_chunks.popleft()
                    self._stderr_bytes -= len(dropped)

    def _read_one_message(self, stream) -> dict | None:
        while True:
            line = stream.readline()
            if not line:
                return None
            stripped = line.strip()
            if not stripped:
                continue
            # Support LSP-style Content-Length framing if ever emitted.
            if stripped.lower().startswith(b"content-length:"):
                length = int(stripped.split(b":", 1)[1].strip())
                while True:
                    hdr = stream.readline()
                    if not hdr or hdr in (b"\r\n", b"\n"):
                        break
                payload = stream.read(length)
                if not payload:
                    return None
                return json.loads(payload.decode("utf-8", errors="replace"))
            # Standard MCP stdio: one JSON-RPC message per line.
            try:
                return json.loads(stripped.decode("utf-8", errors="replace"))
            except json.JSONDecodeError:
                # Ignore stray non-JSON diagnostic lines on stdout rather than crashing the reader.
                continue

    def _read_stdout(self) -> None:
        proc = self._proc
        if proc is None or proc.stdout is None:
            return
        try:
            while True:
                msg = self._read_one_message(proc.stdout)
                if msg is None:
                    break
                if not isinstance(msg, dict):
                    continue
                msg_id = msg.get("id")
                if msg_id is not None:
                    with self._state_lock:
                        waiter = self._pending.pop(msg_id, None)
                    if waiter is not None:
                        event, box = waiter
                        box["message"] = msg
                        event.set()
        except Exception as exc:
            with self._state_lock:
                self._closed_reason = f"stdout reader failed: {exc}"
        finally:
            rc = proc.poll()
            tail = self.stderr_tail()
            reason = f"xcrun mcpbridge exited (code {rc})" + (f": {tail[-500:]}" if tail else "")
            with self._state_lock:
                if self._closed_reason is None:
                    self._closed_reason = reason
                self._initialized = False
                pending = list(self._pending.values())
                self._pending.clear()
            for event, box in pending:
                box.setdefault("error", reason)
                event.set()

    def _send_json(self, message: dict) -> None:
        proc = self._proc
        if proc is None or proc.stdin is None or proc.poll() is not None:
            raise BridgeError(
                "xcrun mcpbridge is not running",
                status="error",
                phase="transport",
                next_step="Call op=reset or op=doctor to inspect and restart the bridge.",
            )
        encoded = (json.dumps(message, separators=(",", ":")) + "\n").encode("utf-8")
        with self._write_lock:
            try:
                proc.stdin.write(encoded)
                proc.stdin.flush()
            except OSError as exc:
                raise BridgeError(
                    f"Writing to xcrun mcpbridge failed: {exc}",
                    status="error",
                    phase="transport",
                    next_step="Call op=reset or op=doctor.",
                ) from exc

    def _classify_bridge_failure(self, detail: str, phase: str) -> BridgeError:
        lower = detail.lower()
        if any(
            token in lower
            for token in ("permission", "denied", "not authorized", "allow external", "unauthorized")
        ):
            return BridgeError(
                detail,
                status="permission_required",
                phase=phase,
                next_step=PERMISSION_NEXT,
            )
        if any(token in lower for token in ("not running", "no xcode", "could not connect to xcode")):
            return BridgeError(
                detail,
                status="xcode_not_running",
                phase=phase,
                next_step="Open Xcode with your project or workspace, then call op=doctor.",
            )
        return BridgeError(detail, status="error", phase=phase)

    def request(self, method: str, params: dict | None, timeout_s: float) -> dict:
        with self._state_lock:
            req_id = self._next_id
            self._next_id += 1
            event = threading.Event()
            box: dict = {}
            self._pending[req_id] = (event, box)

        payload: dict = {"jsonrpc": "2.0", "id": req_id, "method": method}
        if params is not None:
            payload["params"] = params

        try:
            self._send_json(payload)
        except BaseException:
            with self._state_lock:
                self._pending.pop(req_id, None)
            raise

        if not event.wait(timeout_s):
            with self._state_lock:
                self._pending.pop(req_id, None)
            raise BridgeError(
                f"MCP request {method!r} timed out after {int(timeout_s)}s",
                status="timeout",
                phase="execution",
                next_step=(
                    "If Xcode displayed an Allow permission prompt, approve it and call "
                    "op=reset followed by op=tools. For slow builds or tests, retry with "
                    "a larger timeout_s (up to 600) after checking Issue Navigator / build logs."
                ),
            )

        if "error" in box:
            raise self._classify_bridge_failure(box["error"], "transport")

        msg = box.get("message", {})
        if "error" in msg and msg["error"] is not None:
            err = msg["error"]
            detail = err.get("message", str(err)) if isinstance(err, dict) else str(err)
            raise self._classify_bridge_failure(f"Xcode MCP error on {method}: {detail}", "mcp_error")

        return msg.get("result", {})

    def list_tools(self, timeout_s: float = 30.0) -> list[dict]:
        self.start(timeout_s=min(timeout_s, 30.0))
        tools: list[dict] = []
        cursor: str | None = None
        for _ in range(MAX_TOOL_PAGES):
            params = {"cursor": cursor} if cursor else {}
            result = self.request("tools/list", params, timeout_s=timeout_s)
            batch = result.get("tools")
            if isinstance(batch, list):
                tools.extend(item for item in batch if isinstance(item, dict))
            next_cursor = result.get("nextCursor")
            if not next_cursor or not isinstance(next_cursor, str):
                break
            cursor = next_cursor
        with self._state_lock:
            self._cached_tools = tools
        return tools

    def call_tool(self, name: str, arguments: dict | None, timeout_s: float = 180.0) -> dict:
        self.start(timeout_s=min(timeout_s, 30.0))
        params = {"name": name, "arguments": arguments if arguments is not None else {}}
        return self.request("tools/call", params, timeout_s=timeout_s)


class XcodeWorker:
    """Coordinates bridge lifecycle, preflight diagnostics, artifact saving, and job polling."""

    def __init__(
        self,
        state_dir: Path,
        *,
        bridge_cmd: list[str] | None = None,
        env_inspector=inspect_host_environment,
        default_xcode_pid: int | None = None,
        default_session_id: str | None = None,
    ) -> None:
        self.state_dir = state_dir
        self.artifacts_dir = state_dir / "artifacts"
        self.artifacts_dir.mkdir(parents=True, exist_ok=True, mode=0o700)
        self.bridge_cmd = bridge_cmd
        self.env_inspector = env_inspector
        self.default_xcode_pid = default_xcode_pid
        self.default_session_id = default_session_id
        self.lock = threading.Lock()
        self.bridge_lock = threading.Lock()
        self.client: McpBridgeClient | None = None
        self.jobs: dict[str, dict] = {}

    def shutdown(self) -> None:
        with self.bridge_lock:
            if self.client is not None:
                self.client.close()
                self.client = None

    def _effective_pid(self, requested: int | None) -> int | None:
        if requested is not None:
            return requested
        if self.default_xcode_pid is not None:
            return self.default_xcode_pid
        env_pid = os.environ.get("MCP_XCODE_PID", "").strip()
        return int(env_pid) if env_pid.isdigit() else None

    def _effective_session_id(self, requested: str | None) -> str | None:
        if requested is not None:
            return requested
        if self.default_session_id is not None:
            return self.default_session_id
        return os.environ.get("MCP_XCODE_SESSION_ID") or None

    def _preflight_block(self, env_info: dict, xcode_pid: int | None) -> dict | None:
        # When bridge_cmd is explicitly overridden (tests), skip real macOS/Xcode presence checks.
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
                "Install Xcode 26.3+ and run `sudo xcode-select -s /Applications/Xcode.app/Contents/Developer` (or set DEVELOPER_DIR), then retry op=doctor.",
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
                f"Pass one of the running Xcode PIDs ({pids}) as xcode_pid, or omit xcode_pid to use the default Xcode.",
                environment=env_info,
            )
        return None

    def _ensure_client(self, xcode_pid: int | None, session_id: str | None, *, force_reset: bool = False) -> McpBridgeClient:
        pid = self._effective_pid(xcode_pid)
        sid = self._effective_session_id(session_id)
        if self.client is not None:
            same_pid = self.client.xcode_pid == pid
            same_sid = sid is None or self.client.session_id == sid
            if not force_reset and same_pid and same_sid and self.client.is_running():
                return self.client
            self.client.close()
        self.client = McpBridgeClient(
            bridge_cmd=self.bridge_cmd,
            xcode_pid=pid,
            session_id=sid,
        )
        return self.client

    def _save_artifact(self, prefix: str, suffix: str, payload: bytes) -> str:
        name = f"{prefix}-{secrets.token_hex(6)}{suffix}"
        path = self.artifacts_dir / name
        fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, "wb") as handle:
            handle.write(payload)
        return str(path)

    def _format_tool_result(self, tool_name: str, raw: dict) -> dict:
        content = raw.get("content") if isinstance(raw, dict) else None
        is_error = bool(raw.get("isError")) if isinstance(raw, dict) else False
        structured = raw.get("structuredContent") if isinstance(raw, dict) else None

        texts: list[str] = []
        parts: list[dict] = []
        artifacts: dict[str, str] = {}
        other_items: list[dict] = []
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
                    ext = SAFE_IMAGE_EXT.get(mime, ".bin")
                    with contextlib.suppress(Exception):
                        decoded = base64.b64decode(data_b64, validate=True)
                        artifacts[f"image_{image_idx}"] = self._save_artifact("preview", ext, decoded)
                    image_idx += 1
                    if mime in SAFE_IMAGE_EXT and inline_image_bytes + len(data_b64) <= MAX_INLINE_IMAGE_BASE64_BYTES:
                        parts.append({"type": "image", "data": data_b64, "mimeType": mime})
                        inline_image_bytes += len(data_b64)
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
            response["structured_content"] = structured
        if other_items:
            response["other_content"] = other_items
        if artifacts:
            response["artifacts"] = artifacts

        envelope: dict = {"response": response}
        if parts:
            envelope["parts"] = parts
        return envelope

    def _execute_sync(self, data: dict) -> dict:
        op = data.get("op", "doctor")
        timeout_s = float(data.get("timeout_s", 180))
        xcode_pid = data.get("xcode_pid")
        session_id = data.get("session_id")
        tool_name = data.get("tool")

        if op == "status":
            with self.bridge_lock:
                snap = self.client.status_snapshot() if self.client is not None else {
                    "running": False,
                    "initialized": False,
                    "xcode_pid": self._effective_pid(xcode_pid),
                    "session_id": self._effective_session_id(session_id),
                }
            return make_response(
                "ok",
                "Call op=doctor to inspect macOS/Xcode availability or op=tools to list Xcode MCP tools.",
                bridge=snap,
                code_executed=False,
            )

        if op == "close":
            self.shutdown()
            return make_response(
                "closed",
                "Bridge child process stopped. Call op=doctor or op=tools to start a fresh bridge session.",
                code_executed=False,
            )

        if op == "doctor":
            env_info = self.env_inspector()
            probe = bool(data.get("probe", False))
            block = self._preflight_block(env_info, self._effective_pid(xcode_pid))
            if block is not None:
                return block

            multiple = len(env_info.get("xcode_pids") or []) > 1 and self._effective_pid(xcode_pid) is None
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

            with self.bridge_lock:
                try:
                    client = self._ensure_client(xcode_pid, session_id)
                    tools = client.list_tools(timeout_s=min(timeout_s, 30.0))
                except BridgeError as exc:
                    return make_failure(
                        exc.status,
                        str(exc),
                        exc.phase,
                        False,
                        exc.next_step or PERMISSION_NEXT,
                        environment=env_info,
                    )
            if not tools:
                return make_failure(
                    "permission_required",
                    "xcrun mcpbridge connected but returned 0 tools (likely Xcode Intelligence permission disabled or cold-start race before clicking Allow).",
                    "discovery",
                    False,
                    PERMISSION_NEXT,
                    environment=env_info,
                    tool_count=0,
                    next_call={"op": "reset"},
                )
            return make_response(
                "ready",
                f"Connected to Xcode ({len(tools)} tools). Call op=tools to view tool names or op=call to run one.",
                environment=env_info,
                probed=True,
                tool_count=len(tools),
                multiple_xcode_instances=multiple,
                code_executed=False,
            )

        if op == "reset":
            env_info = self.env_inspector()
            block = self._preflight_block(env_info, self._effective_pid(xcode_pid))
            if block is not None:
                return block
            with self.bridge_lock:
                try:
                    client = self._ensure_client(xcode_pid, session_id, force_reset=True)
                    tools = client.list_tools(timeout_s=min(timeout_s, 30.0))
                except BridgeError as exc:
                    return make_failure(
                        exc.status,
                        str(exc),
                        exc.phase,
                        False,
                        exc.next_step or PERMISSION_NEXT,
                        environment=env_info,
                    )
            if not tools:
                return make_failure(
                    "permission_required",
                    "Bridge restarted, but xcrun mcpbridge still returned 0 tools.",
                    "discovery",
                    False,
                    PERMISSION_NEXT,
                    tool_count=0,
                    next_call={"op": "reset"},
                )
            return make_response(
                "ready",
                f"Bridge restarted cleanly with {len(tools)} Xcode tools available. Call op=tools to inspect names or schemas.",
                tool_count=len(tools),
                bridge=client.status_snapshot(),
                code_executed=False,
            )

        if op == "tools":
            env_info = self.env_inspector()
            block = self._preflight_block(env_info, self._effective_pid(xcode_pid))
            if block is not None:
                return block
            with self.bridge_lock:
                try:
                    client = self._ensure_client(xcode_pid, session_id)
                    tools = client.list_tools(timeout_s=min(timeout_s, 30.0))
                except BridgeError as exc:
                    return make_failure(
                        exc.status,
                        str(exc),
                        exc.phase,
                        False,
                        exc.next_step or PERMISSION_NEXT,
                    )
            if not tools:
                return make_failure(
                    "permission_required",
                    "xcrun mcpbridge returned 0 tools (Xcode MCP permission not granted or cold-start race before clicking Allow).",
                    "discovery",
                    False,
                    PERMISSION_NEXT,
                    tool_count=0,
                    next_call={"op": "reset"},
                )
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
                    )
                return make_response(
                    "ok",
                    f"Call op=call with tool={tool_name!r} and arguments matching tool.inputSchema.",
                    tool=match,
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
            return make_response(
                "ok",
                "Call op=tools with tool=<name> to inspect a tool's full inputSchema, or op=call to invoke it.",
                tool_count=len(summary),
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
            env_info = self.env_inspector()
            block = self._preflight_block(env_info, self._effective_pid(xcode_pid))
            if block is not None:
                return block
            with self.bridge_lock:
                try:
                    client = self._ensure_client(xcode_pid, session_id)
                    raw = client.call_tool(
                        tool_name,
                        data.get("arguments") or {},
                        timeout_s=timeout_s,
                    )
                except BridgeError as exc:
                    return make_failure(
                        exc.status,
                        str(exc),
                        exc.phase,
                        None if exc.phase in ("execution", "transport") else False,
                        exc.next_step
                        or "Inspect Xcode workspace / Issue Navigator state before repeating a mutating call.",
                        tool=tool_name,
                    )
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
        if op in ("status", "close") or (op == "doctor" and not data.get("probe", False)):
            return self._execute_sync(data)

        job_id = secrets.token_hex(16)
        record = {"done": threading.Event(), "result": None, "finished_at": 0.0}
        with self.lock:
            self.jobs[job_id] = record

        def runner() -> None:
            try:
                record["result"] = self._execute_sync(data)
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
            return record["result"]
        return {"status": "running", "job": job_id}

    def poll_job(self, job_id: str) -> tuple[int, dict]:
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
            return 200, record["result"]
        return 202, {"status": "running", "job": job_id}

    def handle_mcp_jsonrpc(self, message: dict) -> tuple[int, dict | None]:
        """Handles one Streamable HTTP MCP JSON-RPC 2.0 request for `mcp-http` mode."""
        method = message.get("method")
        msg_id = message.get("id")
        params = message.get("params") if isinstance(message.get("params"), dict) else {}

        if method == "notifications/initialized":
            return 202, None
        if method == "ping":
            return 200, {"jsonrpc": "2.0", "id": msg_id, "result": {}}
        if method == "initialize":
            return 200, {
                "jsonrpc": "2.0",
                "id": msg_id,
                "result": {
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "gents-xcode-mcp-http", "version": "0.1.0"},
                },
            }

        env_info = self.env_inspector()
        block = self._preflight_block(env_info, self._effective_pid(None))
        if block is not None:
            err = block["response"]
            return 200, {
                "jsonrpc": "2.0",
                "id": msg_id,
                "error": {"code": -32001, "message": f"{err['error']} {err['next']}"},
            }

        with self.bridge_lock:
            try:
                client = self._ensure_client(None, None)
                if method == "tools/list":
                    tools = client.list_tools(timeout_s=30.0)
                    return 200, {"jsonrpc": "2.0", "id": msg_id, "result": {"tools": tools}}
                if method == "tools/call":
                    name = params.get("name")
                    if not isinstance(name, str) or not name:
                        return 200, {
                            "jsonrpc": "2.0",
                            "id": msg_id,
                            "error": {"code": -32602, "message": "tools/call requires string params.name"},
                        }
                    result = client.call_tool(
                        name,
                        params.get("arguments") if isinstance(params.get("arguments"), dict) else {},
                        timeout_s=180.0,
                    )
                    return 200, {"jsonrpc": "2.0", "id": msg_id, "result": result}
                return 200, {
                    "jsonrpc": "2.0",
                    "id": msg_id,
                    "error": {"code": -32601, "message": f"Method not found: {method}"},
                }
            except BridgeError as exc:
                return 200, {
                    "jsonrpc": "2.0",
                    "id": msg_id,
                    "error": {
                        "code": -32002,
                        "message": f"{exc}" + (f" {exc.next_step}" if exc.next_step else ""),
                    },
                }


def make_managed_handler(worker: XcodeWorker, token: str):
    class ManagedHandler(BaseHTTPRequestHandler):
        def log_message(self, format, *args):  # noqa: A002
            return

        def respond(self, status: int, value: dict) -> None:
            body = json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
            if len(body) > MAX_RESPONSE_BYTES:
                fallback = make_failure(
                    "output_too_large",
                    "Encoded Xcode bridge response exceeded the 2 MiB transport limit.",
                    "output",
                    True,
                    "Request a smaller slice or inspect the saved artifact files.",
                )
                body = json.dumps(fallback, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            with contextlib.suppress(BrokenPipeError, ConnectionResetError):
                self.wfile.write(body)

        def authorized(self) -> bool:
            if self.headers.get("Origin") or not hmac.compare_digest(
                self.headers.get("Authorization", ""), "Bearer " + token
            ):
                self.respond(
                    403,
                    make_failure(
                        "error",
                        "Bridge authorization required",
                        "authorization",
                        None,
                        "Requests must include the per-run bearer token and no Origin header.",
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
                self.respond(200, {"response": {"status": "stopping"}})
                threading.Thread(target=self.server.shutdown, daemon=True).start()
                return
            if self.path != "/call":
                self.respond(404, {"error": "Unknown route"})
                return
            try:
                length = int(self.headers.get("Content-Length", "0"))
                if not 0 < length <= MAX_REQUEST_BYTES:
                    raise ValueError(f"Request body must be 1..{MAX_REQUEST_BYTES} bytes")
                self.connection.settimeout(5)
                data = json.loads(self.rfile.read(length))
                if not isinstance(data, dict):
                    raise ValueError("Request body must be a JSON object")
                result = worker.call(data)
                self.respond(202 if result.get("status") == "running" else 200, result)
            except (ValueError, RuntimeError, OSError) as exc:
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

    return ManagedHandler


def make_mcp_http_handler(worker: XcodeWorker):
    class McpHttpHandler(BaseHTTPRequestHandler):
        def log_message(self, format, *args):  # noqa: A002
            return

        def respond(self, status: int, value: dict | None) -> None:
            if value is None:
                self.send_response(status)
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            body = json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            with contextlib.suppress(BrokenPipeError, ConnectionResetError):
                self.wfile.write(body)

        def do_GET(self) -> None:
            if self.headers.get("Origin"):
                self.respond(403, {"error": "Cross-origin requests are refused"})
                return
            if self.path == "/health":
                self.respond(200, worker.call({"op": "doctor", "probe": False}))
            else:
                self.respond(404, {"error": "Unknown route"})

        def do_POST(self) -> None:
            if self.headers.get("Origin"):
                self.respond(403, {"error": "Cross-origin requests are refused"})
                return
            if self.path != "/mcp":
                self.respond(404, {"error": "Use POST /mcp for Streamable HTTP MCP"})
                return
            try:
                length = int(self.headers.get("Content-Length", "0"))
                if not 0 < length <= MAX_REQUEST_BYTES:
                    raise ValueError(f"Request body must be 1..{MAX_REQUEST_BYTES} bytes")
                data = json.loads(self.rfile.read(length))
                if not isinstance(data, dict):
                    raise ValueError("JSON-RPC payload must be an object")
            except (ValueError, OSError) as exc:
                self.respond(
                    400,
                    {"jsonrpc": "2.0", "id": None, "error": {"code": -32700, "message": str(exc)}},
                )
                return
            status, reply = worker.handle_mcp_jsonrpc(data)
            self.respond(status, reply)

    return McpHttpHandler


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["managed", "mcp-http", "doctor"])
    parser.add_argument("--port", type=int, default=18766)
    parser.add_argument("--state", type=Path, default=Path("/tmp/gents-xcode-bridge"))
    parser.add_argument("--xcode-pid", type=int, default=None)
    parser.add_argument("--session-id", type=str, default=None)
    parser.add_argument("--probe", action="store_true")
    args = parser.parse_args()

    if not 1 <= args.port <= 65535:
        parser.error("--port must be 1..65535")

    state = args.state.expanduser().resolve()
    state.mkdir(parents=True, exist_ok=True, mode=0o700)
    os.chmod(state, 0o700)

    worker = XcodeWorker(
        state,
        default_xcode_pid=args.xcode_pid,
        default_session_id=args.session_id,
    )

    if args.command == "doctor":
        print(json.dumps(worker.call({"op": "doctor", "probe": args.probe}), indent=2))
        worker.shutdown()
        return

    lock_file = state / f"{args.command}.lock"
    with open(lock_file, "a", encoding="utf-8") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if args.command == "managed":
            token = secrets.token_hex(32)
            origin = f"http://127.0.0.1:{args.port}"
            connection = {"endpoint": origin, "token": token}
            write_json_private(state / "connection.json", connection)
            server = ThreadingHTTPServer(
                ("127.0.0.1", args.port),
                make_managed_handler(worker, token),
            )
            print(json.dumps(connection), flush=True)
        else:
            server = ThreadingHTTPServer(
                ("127.0.0.1", args.port),
                make_mcp_http_handler(worker),
            )
            print(
                json.dumps(
                    {
                        "status": "listening",
                        "endpoint": f"http://127.0.0.1:{args.port}/mcp",
                        "health": f"http://127.0.0.1:{args.port}/health",
                    }
                ),
                flush=True,
            )

        def stop(*_):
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
