"""Cross-platform unit tests for worker/xcode_bridge.py using a mock stdio MCP server."""

from __future__ import annotations

import base64
import json
import sys
import tempfile
import textwrap
import threading
import time
import unittest
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import Request, urlopen

PACK_ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(PACK_ROOT / "worker"))
import xcode_bridge as xb  # noqa: E402

TINY_PNG = base64.b64encode(
    b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15\xc4\x89"
).decode("ascii")

FAKE_BRIDGE_SCRIPT = textwrap.dedent(
    f"""
    import json, os, sys, time

    mode = sys.argv[1] if len(sys.argv) > 1 else "normal"
    for raw in sys.stdin:
        raw = raw.strip()
        if not raw:
            continue
        msg = json.loads(raw)
        method = msg.get("method")
        mid = msg.get("id")
        params = msg.get("params") or {{}}
        if method is None:
            # Response to a server-initiated request (e.g. ping)
            if mid == "srv-ping":
                # Emit the deferred tool response once client answered ping
                reply = {{
                    "jsonrpc": "2.0",
                    "id": deferred_id,
                    "result": {{"content": [{{"type": "text", "text": "ping-ok"}}], "isError": False}},
                }}
                sys.stdout.write(json.dumps(reply) + "\\n")
                sys.stdout.flush()
            continue
        if method == "initialize":
            reply = {{
                "jsonrpc": "2.0",
                "id": mid,
                "result": {{
                    "protocolVersion": "2025-06-18",
                    "capabilities": {{"tools": {{}}}},
                    "serverInfo": {{"name": "fake-xcode-mcpbridge", "version": "1.0"}},
                }},
            }}
        elif method in ("notifications/initialized", "notifications/cancelled"):
            continue
        elif method == "tools/list":
            if mode == "empty_tools":
                reply = {{"jsonrpc": "2.0", "id": mid, "result": {{"tools": []}}}}
            elif params.get("cursor") == "page2":
                reply = {{
                    "jsonrpc": "2.0",
                    "id": mid,
                    "result": {{
                        "tools": [
                            {{
                                "name": "RenderPreview",
                                "description": "Render a SwiftUI preview snapshot.",
                                "inputSchema": {{"type": "object", "properties": {{"sourceFilePath": {{"type": "string"}}}}}},
                            }}
                        ]
                    }},
                }}
            else:
                reply = {{
                    "jsonrpc": "2.0",
                    "id": mid,
                    "result": {{
                        "tools": [
                            {{
                                "name": "BuildProject",
                                "description": "Build the active Xcode workspace.",
                                "inputSchema": {{"type": "object", "properties": {{"tabIdentifier": {{"type": "string"}}}}}},
                            }}
                        ],
                        "nextCursor": "page2",
                    }},
                }}
        elif method == "tools/call":
            name = params.get("name")
            args = params.get("arguments") or {{}}
            if name == "BuildProject":
                reply = {{
                    "jsonrpc": "2.0",
                    "id": mid,
                    "result": {{
                        "content": [
                            {{
                                "type": "text",
                                "text": json.dumps({{
                                    "built": True,
                                    "pid": os.environ.get("MCP_XCODE_PID"),
                                    "session": os.environ.get("MCP_XCODE_SESSION_ID"),
                                    "args": args,
                                }}),
                            }}
                        ],
                        "isError": False,
                    }},
                }}
            elif name == "RenderPreview":
                reply = {{
                    "jsonrpc": "2.0",
                    "id": mid,
                    "result": {{
                        "content": [
                            {{"type": "text", "text": "Rendered ContentView preview."}},
                            {{"type": "image", "data": "{TINY_PNG}", "mimeType": "image/png"}},
                        ],
                        "isError": False,
                    }},
                }}
            elif name == "BadBase64Preview":
                reply = {{
                    "jsonrpc": "2.0",
                    "id": mid,
                    "result": {{
                        "content": [
                            {{"type": "image", "data": "!!!not-base64!!!", "mimeType": "image/png"}},
                        ],
                        "isError": False,
                    }},
                }}
            elif name == "ServerPingCall":
                deferred_id = mid
                sys.stdout.write(json.dumps({{"jsonrpc": "2.0", "id": "srv-ping", "method": "ping"}}) + "\\n")
                sys.stdout.flush()
                continue
            elif name == "SlowBuild":
                time.sleep(0.6)
                reply = {{
                    "jsonrpc": "2.0",
                    "id": mid,
                    "result": {{"content": [{{"type": "text", "text": "slow ok"}}], "isError": False}},
                }}
            elif name == "HangBuild":
                time.sleep(30)
                continue
            elif name == "InternalErrorTool":
                reply = {{
                    "jsonrpc": "2.0",
                    "id": mid,
                    "error": {{"code": -32603, "message": "Permission denied writing build artifact"}},
                }}
            else:
                reply = {{
                    "jsonrpc": "2.0",
                    "id": mid,
                    "error": {{"code": -32602, "message": f"Unknown tool: {{name}}"}},
                }}
        else:
            reply = {{"jsonrpc": "2.0", "id": mid, "error": {{"code": -32601, "message": "not found"}}}}
        sys.stdout.write(json.dumps(reply) + "\\n")
        sys.stdout.flush()
    """
)


def _fake_macos_env(pids=(4242,)):
    return lambda: {
        "platform": "Darwin",
        "is_macos": True,
        "xcrun_path": "/usr/bin/xcrun",
        "mcpbridge_path": "/Applications/Xcode.app/Contents/Developer/usr/bin/mcpbridge",
        "xcode_version": "Xcode 26.3",
        "xcode_version_supported": True,
        "xcode_pids": list(pids),
    }


class XcodeBridgeTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.fake_script = self.root / "fake_bridge.py"
        self.fake_script.write_text(FAKE_BRIDGE_SCRIPT, encoding="utf-8")

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def _worker(self, mode: str = "normal", env_inspector=None) -> xb.XcodeWorker:
        return xb.XcodeWorker(
            self.root / f"state-{mode}-{time.monotonic_ns()}",
            bridge_cmd=[sys.executable, str(self.fake_script), mode],
            env_inspector=env_inspector or _fake_macos_env(),
        )

    def test_tools_pagination_pin_persistence_and_call_env_forwarding(self) -> None:
        worker = self._worker()
        try:
            listed = worker.call({"op": "tools", "xcode_pid": 4242, "session_id": "sess-99"})
            self.assertEqual(listed["response"]["status"], "ok")
            self.assertEqual(listed["response"]["tool_count"], 2)
            self.assertFalse(listed["response"]["truncated_catalog"])
            names = [t["name"] for t in listed["response"]["tools"]]
            self.assertEqual(names, ["BuildProject", "RenderPreview"])

            # Subsequent calls preserve pinned xcode_pid and session_id when omitted.
            called = worker.call({"op": "call", "tool": "BuildProject", "arguments": {"tabIdentifier": "tab1"}})
            self.assertEqual(called["response"]["status"], "ok")
            payload = json.loads(called["response"]["text"])
            self.assertEqual(payload["pid"], "4242")
            self.assertEqual(payload["session"], "sess-99")

            # op=close clears pins; next call leaves MCP_XCODE_SESSION_ID unset when not passed.
            closed = worker.call({"op": "close"})
            self.assertEqual(closed["response"]["status"], "closed")
            called2 = worker.call({"op": "call", "tool": "BuildProject", "arguments": {}})
            payload2 = json.loads(called2["response"]["text"])
            self.assertIsNone(payload2["pid"])
            self.assertIsNone(payload2["session"])
        finally:
            worker.shutdown()

    def test_server_initiated_ping_handled_asynchronously(self) -> None:
        worker = self._worker()
        try:
            res = worker.call({"op": "call", "tool": "ServerPingCall", "arguments": {}})
            self.assertEqual(res["response"]["status"], "ok")
            self.assertEqual(res["response"]["text"], "ping-ok")
        finally:
            worker.shutdown()

    def test_preview_image_validation_and_artifacts(self) -> None:
        worker = self._worker()
        try:
            res = worker.call({"op": "call", "tool": "RenderPreview", "arguments": {}})
            self.assertEqual(res["response"]["status"], "ok")
            self.assertEqual(len(res["parts"]), 1)
            self.assertEqual(res["parts"][0]["mimeType"], "image/png")
            artifact = Path(res["response"]["artifacts"]["image_0"])
            self.assertTrue(artifact.is_file())
            self.assertEqual(artifact.read_bytes(), base64.b64decode(TINY_PNG))

            bad = worker.call({"op": "call", "tool": "BadBase64Preview", "arguments": {}})
            self.assertEqual(bad["response"]["status"], "ok")
            self.assertNotIn("parts", bad)
            self.assertTrue(bad["response"]["warnings"])
        finally:
            worker.shutdown()

    def test_post_dispatch_error_does_not_misclassify_permission_and_marks_unknown(self) -> None:
        worker = self._worker()
        try:
            res = worker.call({"op": "call", "tool": "InternalErrorTool", "arguments": {}})
            self.assertEqual(res["response"]["status"], "error")
            self.assertIsNone(res["response"]["code_executed"])

            invalid = worker.call({"op": "call", "tool": "NoSuchTool", "arguments": {}})
            self.assertEqual(invalid["response"]["status"], "error")
            self.assertIs(invalid["response"]["code_executed"], False)
        finally:
            worker.shutdown()

    def test_status_is_lock_free_busy_rejects_overlap_and_close_unblocks_inflight(self) -> None:
        worker = self._worker()
        try:
            # Warm up bridge first.
            self.assertEqual(worker.call({"op": "tools"})["response"]["status"], "ok")

            result_box: dict = {}

            def run_hang():
                result_box["res"] = worker._execute_sync(
                    {"op": "call", "tool": "HangBuild", "arguments": {}, "timeout_s": 30}
                )

            t = threading.Thread(target=run_hang, daemon=True)
            t.start()
            # Wait until bridge_lock is held.
            deadline = time.monotonic() + 5.0
            while worker.bridge_lock.acquire(blocking=False):
                worker.bridge_lock.release()
                if time.monotonic() > deadline:
                    self.fail("HangBuild did not acquire bridge_lock")
                time.sleep(0.02)

            # op=status must return immediately without blocking on bridge_lock.
            t0 = time.monotonic()
            st = worker.call({"op": "status"})
            self.assertLess(time.monotonic() - t0, 0.5)
            self.assertEqual(st["response"]["status"], "ok")
            self.assertTrue(st["response"]["bridge"]["running"])

            # Concurrent op=call fails fast with busy + code_executed=False.
            busy = worker.call({"op": "call", "tool": "BuildProject", "arguments": {}})
            self.assertEqual(busy["response"]["status"], "busy")
            self.assertIs(busy["response"]["code_executed"], False)

            # op=close immediately unblocks the hanging call.
            closed = worker.call({"op": "close"})
            self.assertEqual(closed["response"]["status"], "closed")
            t.join(timeout=3.0)
            self.assertFalse(t.is_alive())
            self.assertEqual(result_box["res"]["response"]["status"], "error")
            self.assertIsNone(result_box["res"]["response"]["code_executed"])

            # Fresh generation after reset works cleanly and is unaffected by the old exited child.
            reset_res = worker.call({"op": "reset"})
            self.assertEqual(reset_res["response"]["status"], "ready")
            self.assertEqual(reset_res["response"]["tool_count"], 2)
            self.assertTrue(worker.call({"op": "status"})["response"]["bridge"]["initialized"])
        finally:
            worker.shutdown()

    def test_zero_tools_detected_as_permission_required_cold_start(self) -> None:
        worker = self._worker(mode="empty_tools")
        try:
            res = worker.call({"op": "tools"})
            self.assertEqual(res["response"]["status"], "permission_required")
            self.assertEqual(res["response"]["next_call"], {"op": "reset"})
            self.assertIn("Allow External Agents", res["response"]["next"])
        finally:
            worker.shutdown()

    def test_preflight_blocks_non_macos_and_closed_xcode(self) -> None:
        linux_worker = xb.XcodeWorker(
            self.root / "linux",
            env_inspector=lambda: {
                "platform": "Linux",
                "is_macos": False,
                "xcrun_path": None,
                "mcpbridge_path": None,
                "xcode_version": None,
                "xcode_version_supported": None,
                "xcode_pids": [],
            },
        )
        res = linux_worker.call({"op": "doctor"})
        self.assertEqual(res["response"]["status"], "unavailable")
        self.assertIs(res["response"]["code_executed"], False)

        closed_worker = xb.XcodeWorker(self.root / "closed", env_inspector=_fake_macos_env(pids=()))
        res2 = closed_worker.call({"op": "doctor"})
        self.assertEqual(res2["response"]["status"], "xcode_not_running")
        self.assertIs(res2["response"]["code_executed"], False)

    def test_managed_http_auth_host_origin_non_ascii_and_job_polling(self) -> None:
        worker = self._worker()
        token = "f" * 64
        old_wait = xb.INLINE_WAIT_SECS
        xb.INLINE_WAIT_SECS = 0.05
        server = xb.BoundedThreadingHTTPServer(("127.0.0.1", 0), xb.make_managed_handler(worker, token))
        port = server.server_address[1]
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            for hdrs in [
                {},
                {"Authorization": f"Bearer {token}", "Origin": ""},
                {"Authorization": f"Bearer {token}", "Origin": "https://evil.example"},
                {"Authorization": f"Bearer {token}", "Host": "evil.example"},
                {"Authorization": "Bearer café"},
            ]:
                with self.assertRaises(HTTPError) as ctx:
                    urlopen(Request(f"http://127.0.0.1:{port}/health", headers=hdrs))
                self.assertEqual(ctx.exception.code, 403)
                err_body = json.loads(ctx.exception.read().decode())
                self.assertIs(err_body["response"]["code_executed"], False)
                ctx.exception.close()

            req = Request(
                f"http://127.0.0.1:{port}/call",
                data=json.dumps({"op": "call", "tool": "SlowBuild", "arguments": {}}).encode(),
                headers={"Authorization": f"Bearer {token}", "Content-Type": "application/json"},
            )
            with urlopen(req, timeout=5) as resp:
                self.assertEqual(resp.status, 202)
                first = json.load(resp)
            self.assertEqual(first["status"], "running")
            job_id = first["job"]

            poll_req = Request(
                f"http://127.0.0.1:{port}/jobs/{job_id}",
                headers={"Authorization": f"Bearer {token}"},
            )
            with urlopen(poll_req, timeout=5) as resp2:
                self.assertEqual(resp2.status, 200)
                done = json.load(resp2)
            self.assertEqual(done["response"]["text"], "slow ok")
        finally:
            xb.INLINE_WAIT_SECS = old_wait
            server.shutdown()
            server.server_close()
            worker.shutdown()

    def test_mcp_http_auth_compliance_and_validation(self) -> None:
        worker = self._worker()
        token = "e" * 64
        server = xb.BoundedThreadingHTTPServer(("127.0.0.1", 0), xb.make_mcp_http_handler(worker, token))
        port = server.server_address[1]
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            # Unauthenticated POST rejected with 403.
            with self.assertRaises(HTTPError) as unauth:
                urlopen(
                    Request(
                        f"http://127.0.0.1:{port}/mcp",
                        data=b"{}",
                        headers={"Content-Type": "application/json"},
                    )
                )
            self.assertEqual(unauth.exception.code, 403)
            unauth.exception.close()

            # GET /mcp and DELETE /mcp return 405 Method Not Allowed.
            for method in ("GET", "DELETE"):
                with self.assertRaises(HTTPError) as m_err:
                    urlopen(
                        Request(
                            f"http://127.0.0.1:{port}/mcp",
                            method=method,
                            headers={"Authorization": f"Bearer {token}"},
                        )
                    )
                self.assertEqual(m_err.exception.code, 405)
                m_err.exception.close()

            def post(body):
                req = Request(
                    f"http://127.0.0.1:{port}/mcp",
                    data=json.dumps(body).encode(),
                    headers={"Authorization": f"Bearer {token}", "Content-Type": "application/json"},
                )
                with urlopen(req, timeout=5) as resp:
                    raw = resp.read()
                    return resp.status, (json.loads(raw) if raw else None)

            status, init = post({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}})
            self.assertEqual(status, 200)
            self.assertEqual(init["result"]["protocolVersion"], "2025-06-18")

            # Notifications return empty 202.
            status, notif = post({"jsonrpc": "2.0", "method": "notifications/initialized"})
            self.assertEqual(status, 202)
            self.assertIsNone(notif)

            # Unknown method returns -32601 before preflight.
            status, unk = post({"jsonrpc": "2.0", "id": 2, "method": "resources/list", "params": {}})
            self.assertEqual(status, 200)
            self.assertEqual(unk["error"]["code"], -32601)

            # Non-dict arguments returns -32602.
            status, bad_args = post(
                {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "BuildProject", "arguments": [1, 2]}}
            )
            self.assertEqual(status, 200)
            self.assertEqual(bad_args["error"]["code"], -32602)

            status, listed = post({"jsonrpc": "2.0", "id": 4, "method": "tools/list", "params": {}})
            self.assertEqual(status, 200)
            self.assertEqual(len(listed["result"]["tools"]), 2)

            status, called = post(
                {
                    "jsonrpc": "2.0",
                    "id": 5,
                    "method": "tools/call",
                    "params": {"name": "BuildProject", "arguments": {"tabIdentifier": "t1"}},
                }
            )
            self.assertEqual(status, 200)
            self.assertTrue(json.loads(called["result"]["content"][0]["text"])["built"])
        finally:
            server.shutdown()
            server.server_close()
            worker.shutdown()


if __name__ == "__main__":
    unittest.main()
