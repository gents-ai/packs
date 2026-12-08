#!/usr/bin/env python3
"""Writes or checks proofs/families.schema.json from the contract program.

  lake exe contracts | families_schema.py            write the schema
  lake exe contracts | families_schema.py --check    fail when it is stale

The schema lists every conformance family key with its wire shape, in the
layout Gents's `gents_lean_vocab::family::render_family_schema` writes, so
`tla_check.py --schema` and the Gents family tools read it as they read
Gents's own. Each family also carries its `cases`, the model's answer on
every input of its domain: a pack plugin's `cargo test` runs without Lean, so
its conformance test replays the cases checked in here, and `--check` keeps
them the ones the model emits.
"""
import json
import sys
from pathlib import Path

SCHEMA = Path(__file__).resolve().parents[1] / "families.schema.json"
BEGIN = "---BEGIN GENTS LEAN CONTRACT JSON---"
END = "---END GENTS LEAN CONTRACT JSON---"


def snapshot(stdout):
    lines = stdout.splitlines()
    try:
        begin, end = lines.index(BEGIN), lines.index(END)
    except ValueError:
        raise SystemExit("families_schema: the input has no contract JSON markers")
    return json.loads("\n".join(lines[begin + 1:end]))


def render(contract):
    def compact(value):
        return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False)

    kinds = {
        "functions": {key: {"input": family["input"], "output": family["output"],
                            "cases": family["cases"]}
                      for key, family in contract["families"].items()},
        "vocabularies": contract["family_vocabularies"],
    }
    blocks = []
    for kind, families in sorted(kinds.items()):
        rows = ",\n".join(f"  {json.dumps(key)}: {compact(shape)}" for key, shape in sorted(families.items()))
        blocks.append(f" {json.dumps(kind)}: {{\n{rows}\n }}")
    return "{\n" + ",\n".join(blocks) + "\n}\n"


def main():
    text = render(snapshot(sys.stdin.read()))
    if sys.argv[1:] == ["--check"]:
        if not SCHEMA.is_file() or SCHEMA.read_text() != text:
            raise SystemExit(f"families_schema: {SCHEMA} is stale; regenerate it with `make proofs-regen`")
    elif sys.argv[1:]:
        raise SystemExit(__doc__)
    else:
        SCHEMA.write_text(text)


if __name__ == "__main__":
    main()
