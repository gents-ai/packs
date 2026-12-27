"""Checks of the compiled WebAssembly xcode plugin and Python stdio/HTTP bridge.

Executed automatically by scripts/test-pack.sh with GENTS and PACK_HOME set.
Runs deterministically on both Linux and macOS without requiring Xcode.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
from pathlib import Path

GENTS = os.environ.get("GENTS", "gents")
HOME = os.environ["PACK_HOME"]
PACK_ROOT = Path(__file__).resolve().parents[3]
BRIDGE_TESTS = PACK_ROOT / "worker" / "test_xcode_bridge.py"
TOPICS = ("overview", "setup", "workflow", "tools", "recovery", "mcp_http")


def run_plugin(payload: dict) -> dict:
    proc = subprocess.run(
        [
            GENTS,
            "config",
            "pack",
            "plugin",
            "run",
            "gents/xcode",
            "--home",
            HOME,
            "--input",
            json.dumps(payload),
        ],
        capture_output=True,
        text=True,
        timeout=60,
        env=dict(os.environ, RUST_BACKTRACE="0", RUST_LIB_BACKTRACE="0"),
        check=False,
    )
    if proc.returncode != 0:
        raise AssertionError(
            f"plugin run failed for {payload}: exit={proc.returncode} stderr={proc.stderr.strip()}"
        )
    return json.loads(proc.stdout)


def main() -> None:
    # 1. Verify every offline help topic works through the real compiled .afb without launching the bridge.
    for topic in TOPICS:
        out = run_plugin({"op": "help", "topic": topic})
        resp = out.get("output", out).get("response")
        assert isinstance(resp, dict) and isinstance(resp.get("next"), str), (
            f"help topic {topic!r} returned unexpected payload: {out}"
        )

    # 2. Verify invalid inputs fail cleanly in WASM without panics or traps.
    bad = run_plugin({"op": "call", "tool": "../escape"})
    resp = bad.get("output", bad).get("response")
    assert resp["status"] == "error" and resp["code_executed"] is False, bad

    # 3. Verify op=doctor (probe=false) works end-to-end through the managed loopback service
    #    on both Linux (unavailable) and macOS (ready / xcode_not_running / unavailable) without
    #    launching Xcode or triggering permission dialogs.
    doc = run_plugin({"op": "doctor", "probe": False})
    doc_resp = doc.get("output", doc).get("response")
    assert doc_resp["status"] in ("ready", "unavailable", "xcode_not_running", "limited"), doc
    assert doc_resp["code_executed"] is False, doc

    # 4. Run the Python bridge unit suite (mock stdio MCP server + auth + job polling + mcp-http).
    bridge = subprocess.run(
        [sys.executable, "-m", "unittest", "discover", "-s", str(BRIDGE_TESTS.parent), "-p", "test_*.py", "-v"],
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    if bridge.returncode != 0:
        print(bridge.stdout, file=sys.stderr)
        print(bridge.stderr, file=sys.stderr)
        raise AssertionError(f"bridge tests failed (exit {bridge.returncode})")

    print(f"checked {len(TOPICS)} wasm help topics, validation, managed doctor ({doc_resp['status']}), and python bridge tests")
    print("ok")


if __name__ == "__main__":
    main()
