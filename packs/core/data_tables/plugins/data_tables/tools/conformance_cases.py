#!/usr/bin/env python3
"""Writes or checks tests/fixtures/conformance/cases.json from the contract program.

    (cd proofs && lake exe contracts) | python3 tools/conformance_cases.py            write
    (cd proofs && lake exe contracts) | python3 tools/conformance_cases.py --check    fail when stale

proofs/families.schema.json lists each conformance family of proofs/Packs/DataTables.lean with
its wire shape but without its cases. This file holds the same families with every case the
Lean model emits; `cargo test` (source/conformance_tests.rs) replays them all against the
plugin's own functions and checks the shapes against the schema.
"""
import json
import sys
from pathlib import Path

CASES = Path(__file__).resolve().parents[1] / "tests" / "fixtures" / "conformance" / "cases.json"
BEGIN = "---BEGIN GENTS LEAN CONTRACT JSON---"
END = "---END GENTS LEAN CONTRACT JSON---"
PREFIX = "packs_data_tables_"


def compact(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def render(stdout):
    lines = stdout.splitlines()
    try:
        begin, end = lines.index(BEGIN), lines.index(END)
    except ValueError:
        raise SystemExit("conformance_cases: the input has no contract JSON markers")
    families = json.loads("\n".join(lines[begin + 1:end]))["families"]
    blocks = []
    for key, family in sorted(families.items()):
        if not key.startswith(PREFIX):
            continue
        cases = ",\n".join("   " + compact(case) for case in family["cases"])
        blocks.append(f' {json.dumps(key)}: {{\n  "input": {compact(family["input"])},\n'
                      f'  "output": {compact(family["output"])},\n  "cases": [\n{cases}\n  ]\n }}')
    return "{\n" + ",\n".join(blocks) + "\n}\n"


def main():
    text = render(sys.stdin.read())
    if sys.argv[1:] == ["--check"]:
        if not CASES.is_file() or CASES.read_text() != text:
            raise SystemExit(f"conformance_cases: {CASES} is stale; regenerate it (see this script's help)")
    elif sys.argv[1:]:
        raise SystemExit(__doc__)
    else:
        CASES.write_text(text)


if __name__ == "__main__":
    main()
