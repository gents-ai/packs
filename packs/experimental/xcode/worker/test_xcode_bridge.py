"""Cross-platform unit tests for worker/xcode_bridge.py using a fake stdio MCP server."""

from __future__ import annotations

import base64
import json
import os
import sys
import tempfile
import textwrap
import threading
import unittest
from http.server import ThreadingHTTPServer
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import Request, urlopen

sys.path.insert(0, str(Path(__file__).resolve().parent))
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
        if method == "initialize":
            reply = {{
                "jsonrpc": "2.0",
                "id": mid,
                "result": {{
                    "protocolVersion": "2025-03-26",
                    "capabilities": {{"tools": {{}}}},
                    "serverInfo": {{"name": "fake-xcode-mcpbridge", "version": "1.0"}},
                }},
            }}
        elif method == "notifications/initialized":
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
            elif name == "SlowBuild":
                time.sleep(0.35)
                reply = {{
                    "jsonrpc": "2.0",
                    "id": mid,
                    "result": {{"content": [{{"type": "text", "text": "slow ok"}}], "isError": False}},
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
            self.root / f"state-{mode}",
            bridge_cmd=[sys.executable, str(self.fake_script), mode],
            env_inspector=env_inspector or _fake_macos_env(),
        )

    def test_tools_pagination_schema_and_call_env_forwarding(self) -> None:
        worker = self._worker()
        try:
            listed = worker.call({"op": "tools", "xcode_pid": 4242, "session_id": "sess-99"})
            self.assertEqual(listed["response"]["status"], "ok")
            self.assertEqual(listed["response"]["tool_count"], 2)
            names = [t["name"] for t in listed["response"]["tools"]]
            self.assertEqual(names, ["BuildProject", "RenderPreview"])

            schema = worker.call({"op": "tools", "tool": "BuildProject"})
            self.assertEqual(schema["response"]["tool"]["name"], "BuildProject")
            self.assertIn("inputSchema", schema["response"]["tool"])

            called = worker.call(
                {
                    "op": "call",
                    "tool": "BuildProject",
                    "arguments": {"tabIdentifier": "tab1"},
                    "xcode_pid": 4242,
                    "session_id": "sess-99",
                }
            )
            self.assertEqual(called["response"]["status"], "ok")
            payload = json.loads(called["response"]["text"])
            self.assertTrue(payload["built"])
            self.assertEqual(payload["pid"], "4242")
            self.assertEqual(payload["session"], "sess-99")
            self.assertEqual(payload["args"], {"tabIdentifier": "tab1"})
        finally:
            worker.shutdown()

    def test_preview_image_forwarded_as_part_and_saved_artifact(self) -> None:
        worker = self._worker()
        try:
            res = worker.call({"op": "call", "tool": "RenderPreview", "arguments": {}})
            self.assertEqual(res["response"]["status"], "ok")
            self.assertEqual(len(res["parts"]), 1)
            self.assertEqual(res["parts"][0]["type"], "image")
            self.assertEqual(res["parts"][0]["mimeType"], "image/png")
            artifact = Path(res["response"]["artifacts"]["image_0"])
            self.assertTrue(artifact.is_file())
            self.assertEqual(artifact.read_bytes(), base64.b64decode(TINY_PNG))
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
        self.assertEqual(res["response"]["code_executed"], False)

        closed_worker = xb.XcodeWorker(self.root / "closed", env_inspector=_fake_macos_env(pids=()))
        res2 = closed_worker.call({"op": "doctor"})
        self.assertEqual(res2["response"]["status"], "xcode_not_running")
        self.assertEqual(res2["response"]["code_executed"], False)

    def test_managed_http_auth_origin_and_async_job_polling(self) -> None:
        worker = self._worker()
        token = "f" * 64
        old_wait = xb.INLINE_WAIT_SECS
        xb.INLINE_WAIT_SECS = 0.05
        server = ThreadingHTTPServer(("127.0.0.1", 0), xb.make_managed_handler(worker, token))
        port = server.server_address[1]
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            # Missing auth is rejected with 403.
            with self.assertRaises(HTTPError) as ctx:
                urlopen(Request(f"http://127.0.0.1:{port}/health"))
            self.assertEqual(ctx.exception.code, 403)
            ctx.exception.close()

            # Origin header is rejected even with valid bearer token.
            with self.assertRaises(HTTPError) as ctx2:
                urlopen(
                    Request(
                        f"http://127.0.0.1:{port}/health",
                        headers={"Authorization": f"Bearer {token}", "Origin": "https://evil.example"},
                    )
                )
            self.assertEqual(ctx2.exception.code, 403)
            ctx2.exception.close()

            # Slow call returns 202 running and completes via /jobs/<id>.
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

    def test_mcp_http_streamable_endpoint(self) -> None:
        worker = self._worker()
        server = ThreadingHTTPServer(("127.0.0.1", 0), xb.make_mcp_http_handler(worker))
        port = server.server_address[1]
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            def post(body):
                req = Request(
                    f"http://127.0.0.1:{port}/mcp",
                    data=json.dumps(body).encode(),
                    headers={"Content-Type": "application/json"},
                )
                with urlopen(req, timeout=5) as resp:
                    return resp.status, json.load(resp)

            status, init = post({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}})
            self.assertEqual(status, 200)
            self.assertEqual(init["result"]["protocolVersion"], xb.PROTOCOL_VERSION)

            status, listed = post({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}})
            self.assertEqual(status, 200)
            self.assertEqual(len(listed["result"]["tools"]), 2)

            status, called = post(
                {
                    "jsonrpc": "2.0",
                    "id": 3,
                    "method": "tools/call",
                    "params": {"name": "BuildProject", "arguments": {"tabIdentifier": "t1"}},
                }
            )
            self.assertEqual(status, 200)
            text = called["result"]["content"][0]["text"]
            self.assertTrue(json.loads(text)["built"])
        finally:
            server.shutdown()
            server.server_close()
            worker.shutdown()


if __name__ == "__main__":
    unittest.main()
