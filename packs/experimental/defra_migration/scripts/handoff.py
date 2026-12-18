"""Check exported Gents records against the sealed Git tree before manual delivery."""
import argparse
import json
from pathlib import Path
import re
import subprocess


def require(condition, message):
    if not condition:
        raise ValueError(message)


def paths(row, field):
    values = json.loads(row[field])
    require(isinstance(values, list) and values and all(
        isinstance(p, str) and not {"", ".", ".."}.intersection(p.split("/"))
        for p in values), f"invalid {field}")
    require(len(values) == len(set(values)), f"duplicate {field}")
    return set(values)


def match(field, *rows):
    value = rows[0][field]
    require(isinstance(value, str) and value.strip() and
            all(row[field] == value for row in rows), f"invalid or inconsistent {field}")
    return value


def verify(repo, records):
    def git(*args):
        return subprocess.check_output(["git", "--no-replace-objects", "-C", repo, *args])

    request, plan, approval, implementation, receipt, review = (
        records[name] for name in ("request", "plan", "approval", "implementation", "receipt", "review"))
    require(receipt["kind"] == "writer", "expected a writer receipt")
    for row, status in ((plan, "ready"), (approval, "approved"),
                        (implementation, "ready"), (review, "accepted")):
        require(row["status"] == status, f"expected {status}")
    match("work_unit_id", request, plan, approval, implementation, receipt, review)
    match("repository_id", request, plan, approval)
    require(request["attempt"] == plan["attempt"] == approval["attempt"], "different attempts")
    match("plan_id", plan, approval, implementation, review)
    match("workspace_id", receipt, implementation, review)
    require(match("receipt_id", receipt) == review["writer_receipt_id"], "different receipt")
    base = match("base_sha", request, plan, approval, receipt, review)
    tree = match("seal_hash", receipt)
    require(tree == review["writer_seal_hash"], "different seal")
    for oid, kind in ((base, b"commit"), (tree, b"tree")):
        require(re.fullmatch(r"[a-f0-9]{40}(?:[a-f0-9]{24})?", oid) and
                git("cat-file", "-t", oid).strip() == kind, "wrong object or type")
    require(git("rev-parse", "HEAD").decode().strip() == base, "workspace base moved")
    changed = set(git("diff", "--no-renames", "--name-only", "-z", base, tree, "--")
                  .decode().split("\0")[:-1])
    require(changed == paths(receipt, "changed_files") == paths(review, "changed_files")
            == paths(implementation, "changed_files"), "changed paths differ")
    require(changed <= paths(approval, "owned_files") == paths(plan, "owned_files"),
            "scope differs from approval")
    for field in ("baseline_tests", "target_tests", "upgrade_evidence"):
        match(field, implementation)
    for field in ("findings", "handoff"):
        match(field, review)
    return dict(base=base, tree=tree, files=sorted(changed), implementation=implementation,
                review=review)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("workspace", type=Path)
    parser.add_argument("records", type=Path)
    args = parser.parse_args()
    try:
        print(json.dumps(verify(args.workspace, json.loads(args.records.read_text())), indent=2))
    except (OSError, KeyError, ValueError, TypeError, subprocess.CalledProcessError) as exc:
        parser.error(str(exc))
