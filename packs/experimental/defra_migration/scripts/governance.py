"""Review and exercise a fixed, disposable DefraDB task ownership policy."""
import argparse
import ctypes
import hashlib
import json
import platform
import tempfile
from contextlib import contextmanager
from pathlib import Path

from stage_ffi import SHA256, VERSION, stage


POLICY = """name: Migrated tasks
resources:
  - name: task
    relations:
      - name: reader
    permissions:
      - name: read
        expr: reader
      - name: update
      - name: delete
"""
SCHEMA = 'type MigratedTask @policy(id: "$POLICY", resource: "task") { legacyId: Int title: String }'
PLAN = {
    "scope": "Disposable local fixture only. No replication or application changes.",
    "release": VERSION,
    "archives": {target: sha for target, sha in SHA256.items() if target.startswith("darwin_")},
    "tasks": [
        {"legacyId": 7, "title": "study", "owner": "alice"},
        {"legacyId": 8, "title": "exercise", "owner": "bob"},
    ],
    "grant_then_revoke": {"legacyId": 7, "reader": "carol"},
    "policy": POLICY,
    "schema": SCHEMA,
}


class Result(ctypes.Structure):
    _fields_ = [("status", ctypes.c_int), ("error", ctypes.c_void_p), ("value", ctypes.c_void_p)]


class Opened(ctypes.Structure):
    _fields_ = Result._fields_[:2] + [("handle", ctypes.c_size_t)]


class Defra:
    def __init__(self, library):
        self.lib = ctypes.CDLL(str(library))
        self.free = self.lib.defra_free_string
        self.free.argtypes = [ctypes.c_void_p]
        self.free.restype = None
        self.call("defra_mobile_init")

    def call(self, name, *args):
        fn = getattr(self.lib, name)
        fn.restype = Opened if name == "defra_mobile_open_node" else Result
        fn.argtypes = [ctypes.c_size_t if isinstance(arg, int) else ctypes.c_char_p for arg in args]
        result = fn(*(arg.encode() if isinstance(arg, str) else arg for arg in args))
        try:
            if result.status:
                raise ValueError(f"{name} failed")
            if isinstance(result, Opened):
                return result.handle
            if result.value:
                return json.loads(ctypes.string_at(result.value))
        finally:
            if result.error:
                self.free(result.error)
            if isinstance(result, Result) and result.value:
                self.free(result.value)

    @contextmanager
    def open(self, path):
        config = json.dumps({"dbPath": str(path), "inMemory": False})
        node = self.call("defra_mobile_open_node", config)
        try:
            yield node
        finally:
            self.call("defra_mobile_close_node", node)

    def query(self, node, actor, request, *, deny=False):
        reply = self.call("exec_request", node, actor, request, None, None, None)
        if deny:
            errors = reply.get("errors", [])
            if reply.get("data") or len(errors) != 1 or "not authorized" not in errors[0]["message"]:
                raise ValueError("Expected an authorization denial")
        elif reply.get("errors") or not reply.get("data"):
            raise ValueError("Expected a successful request")
        return reply.get("data")


def verify(db, path):
    identities = {user: db.call("create_identity")["did"] for user in ("alice", "bob", "carol")}
    if len(set(identities.values())) != 3:
        raise ValueError("Expected three distinct identities")
    grant = PLAN["grant_then_revoke"]
    reader = identities[grant["reader"]]
    documents = {}
    owners = {}

    def check_access(node, granted):
        for user, did in identities.items():
            allowed = {key for key, owner in owners.items() if owner == did}
            if granted and did == reader:
                allowed.add(grant["legacyId"])
            rows = db.query(node, did, "{ MigratedTask { _docID legacyId title } }")["MigratedTask"]
            if sorted(rows, key=lambda row: row["legacyId"]) != [documents[k] for k in sorted(allowed)]:
                raise ValueError(f"Unexpected task visibility or content for {user}")

    with db.open(path) as node:
        admin = identities["alice"]
        policy = db.call("add_dac_policy", node, admin, POLICY)
        db.call("add_schema", node, admin, SCHEMA.replace("$POLICY", policy["PolicyID"]))
        for task in PLAN["tasks"]:
            key = task["legacyId"]
            owners[key] = identities[task["owner"]]
            request = ('mutation { add_MigratedTask(input: {legacyId: %d, title: %s}) { _docID } }'
                       % (key, json.dumps(task["title"])))
            row, = db.query(node, owners[key], request)["add_MigratedTask"]
            documents[key] = dict(row, legacyId=key, title=task["title"])
        check_access(node, False)
        key = grant["legacyId"]
        relation = (owners[key], reader, "MigratedTask", documents[key]["_docID"], "reader")
        if db.call("add_dac_actor_relationship", node, *relation).get("added") is not True:
            raise ValueError("Grant failed")
        check_access(node, True)
        update = ('mutation { update_MigratedTask(filter:{legacyId:{_eq:%d}}, input:{title:"edited"})'
                  ' { _docID } }' % key)
        db.query(node, reader, update, deny=True)
        check_access(node, True)
        db.query(node, owners[key], update)
        documents[key]["title"] = "edited"
        check_access(node, True)

    with db.open(path) as node:
        check_access(node, True)
        if db.call("delete_dac_actor_relationship", node, *relation).get("deleted") is not True:
            raise ValueError("Revocation failed")
        check_access(node, False)
    with db.open(path) as node:
        check_access(node, False)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    commands.add_parser("plan")
    run = commands.add_parser("verify")
    run.add_argument("cache", type=Path)
    run.add_argument("--approve", required=True)
    args = parser.parse_args()
    plan = json.dumps(PLAN, sort_keys=True, indent=2) + "\n"
    digest = hashlib.sha256(plan.encode()).hexdigest()
    if args.action == "plan":
        print(plan, end="")
        return
    if args.approve != digest:
        parser.error("Review the current plan and supply its SHA-256 digest")
    target = "darwin_" + platform.machine()
    if platform.system() != "Darwin" or target not in PLAN["archives"]:
        parser.error("Verification requires macOS on arm64 or x86_64")
    with tempfile.TemporaryDirectory() as tmp:
        vendor = Path(tmp) / "Vendor"
        stage(args.cache, vendor, target)
        verify(Defra(vendor / "DefraMac/libdefra_ffi.dylib"), Path(tmp) / "db")
    print(json.dumps({"verified": digest, "scope": PLAN["scope"], "release": VERSION}))


if __name__ == "__main__":
    main()
