"""Plan SQLite conversions and apply the reviewed Swift TaskStore adapter."""

import argparse
import hashlib
import json
import os
import stat
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

PACK = Path(__file__).resolve().parents[1]
FIXTURE = PACK / "fixtures/swift_app"
TEMPLATES = PACK / "templates/swift_sqlite"
EXAMPLE = {
    "App/TasksApp.swift": "tasks_app.swift",
    "Package.swift": "package.swift",
    "README.md": "README.md",
    "Sources/CSQLite/module.modulemap": "module.modulemap",
    "Sources/CSQLite/shim.h": "shim.h",
    "Sources/Tasks/AppStore.swift": "app_store.swift",
    "Sources/Tasks/Models.swift": "models.swift",
    "Sources/Tasks/SQLiteStore.swift": "sqlite_store.swift",
    "Tests/TasksTests/TaskStoreTests.swift": "task_store_tests.swift"
}
STORE = "Sources/Tasks/"
ALIAS = STORE + "AppStore.swift"
CONTRACT = ("Package.swift", ALIAS, STORE + "Models.swift", STORE + "SQLiteStore.swift",
            "Sources/CSQLite/module.modulemap", "Sources/CSQLite/shim.h")
EXCLUDE = {".git", ".build", ".swiftpm", "DerivedData", "node_modules", "target", ".venv"}
SOURCE = {".swift", ".m", ".mm", ".c", ".h", ".cpp", ".cc", ".hpp", ".sql", ".ddl",
          ".sq", ".sqm", ".kt", ".kts", ".java", ".dart", ".ts", ".tsx", ".js", ".jsx",
          ".mjs", ".cjs", ".py", ".rs", ".go", ".gradle", ".toml", ".json", ".cs", ".rb",
          ".php", ".scala", ".vue", ".svelte", ".modulemap", ".sqlx", ".prisma"}
BUILD_FILES = {"Package.swift", "Package.resolved", "Cargo.toml", "Cargo.lock", "build.gradle",
               "build.gradle.kts", "libs.versions.toml", "package.json", "package-lock.json",
               "pnpm-lock.yaml", "yarn.lock", "Podfile", "Podfile.lock", "project.pbxproj",
               "pubspec.yaml", "pubspec.lock", "pyproject.toml", "requirements.txt", "go.mod",
               "Gemfile", "Gemfile.lock", "pom.xml", "CMakeLists.txt", "composer.json"}
SCHEMA_EXTENSIONS = {".sql", ".sq", ".sqm", ".ddl", ".sqlx", ".prisma"}

# Report token names and source positions only. Comments and generated code
# can produce false positives, so these groups identify questions for review.
PATTERNS = {
    "encryption": r"SQLCipher|sqlite3_key(?:_v2)?|sqlite3_rekey(?:_v2)?|PRAGMA\s+(?:key|rekey)",
    "schema": r"CREATE\s+(?:(?:TEMP|TEMPORARY|UNIQUE)\s+)?(?:VIRTUAL\s+)?(?:TABLE|TRIGGER|VIEW|INDEX)"
              r"|(?:ALTER|DROP)\s+TABLE|PRAGMA|user_version|DatabaseMigrator|MigrationStrategy",
    "constraints": r"PRIMARY\s+KEY|FOREIGN\s+KEY|REFERENCES|ON\s+(?:DELETE|UPDATE)\s+CASCADE"
                   r"|NOT\s+NULL|UNIQUE|CHECK(?=\s*\()|DEFAULT(?=\s+[^:])|GENERATED\s+ALWAYS|WITHOUT\s+ROWID",
    "values": r"ROWID|AUTOINCREMENT|BLOB|COLLATE|IS\s+(?:NOT\s+)?NULL|COALESCE|last_insert_rowid",
    "queries": r"SELECT|JOIN|ORDER\s+BY|GROUP\s+BY|HAVING|FTS[345]|RTREE|RETURNING"
               r"|(?:INSERT(?:\s+OR\s+(?:IGNORE|REPLACE|ABORT|FAIL|ROLLBACK))?|REPLACE)\s+INTO"
               r"|UPDATE(?=\s+[\w\"`\[])|DELETE\s+FROM|ON\s+CONFLICT",
    "transactions": r"BEGIN|COMMIT|ROLLBACK|SAVEPOINT|RELEASE\s+SAVEPOINT|END\s+TRANSACTION"
                    r"|ATTACH\s+DATABASE|DETACH\s+DATABASE|beginTransaction|endTransaction",
    "bindings": r"sqlite3_\w+|sqlite-net-pcl|sqlite3?|CSQLite|libsqlite3|SQLiteStore|SQLiteDatabase|SQLiteOpenHelper"
                r"|SQLiteConnection|SQLiteAsyncConnection|SQLitePCLRaw|GRDB|FMDB|FMDatabase"
                r"|RoomDatabase|androidx\.room|SQLDelight|SQLAlchemy|rusqlite|sqflite|drift"
                r"|expo-sqlite|better-sqlite3|SwiftData|CoreData|NSPersistentContainer",
    "query_builders": r"rawQuery|execSQL|prepareStatement|executeSql|executeQuery|executeUpdate"
                      r"|executescript|executemany|rawExecute|QueryBuilder",
}
SQL = re.compile(r"\b(?:" + "|".join(f"(?P<{name}>{pattern})" for name, pattern in PATTERNS.items())
                 + r")\b", re.I)
TEST_NAME = re.compile(r"(^test[_.-]|[_.-](?:test|spec)$|(?:Tests?|Spec)$)")
TEST_DIRS = {"test", "tests", "__tests__", "androidtest", "spec", "integration_test"}


def is_test(name):
    path = Path(name)
    return (any(part.lower() in TEST_DIRS or part.endswith("Tests") for part in path.parts[:-1])
            or bool(TEST_NAME.search(path.stem)))


def is_build(name):
    return Path(name).name in BUILD_FILES or Path(name).suffix.lower() in {".csproj", ".podspec"}


def digest(data):
    return hashlib.sha256(data).hexdigest()


def encode(value):
    return (json.dumps(value, sort_keys=True, indent=2) + "\n").encode()


def inspect(root, *, topics=None):
    """Inventory source locations without copying SQL literals or database contents."""
    files, sites, warnings = {}, [], []
    for directory, dirs, names in os.walk(root, onerror=fail):
        for name in dirs:
            if (Path(directory) / name).is_symlink():
                raise ValueError(f"symlink requires manual review: {name}")
        dirs[:] = sorted(set(dirs) - EXCLUDE)
        for name in sorted(names):
            path = Path(directory) / name
            rel = path.relative_to(root).as_posix()
            if path.is_symlink():
                raise ValueError(f"symlink requires manual review: {rel}")
            if not path.is_file():
                raise ValueError(f"unsupported file: {rel}")
            if path.suffix.lower() in {".db", ".sqlite", ".sqlite3"} or name.lower().endswith(("-wal", "-shm", "-journal")):
                warnings.append(f"Keep database files outside the source workspace: {rel}")
                continue
            if rel.startswith(("Vendor/DefraMac/", "Vendor/DefraFFI.xcframework/")):
                checksum = hashlib.sha256()
                with path.open("rb") as source:
                    for chunk in iter(lambda: source.read(1024 * 1024), b""):
                        checksum.update(chunk)
                files[rel] = checksum.hexdigest()
                continue
            if path.stat().st_size > 4 * 1024 * 1024:
                warnings.append(f"Large file requires review: {rel}")
                continue
            data = path.read_bytes()
            if data.startswith(b"SQLite format 3\0"):
                warnings.append(f"Keep database files outside the source workspace: {rel}")
                continue
            files[rel] = digest(data)
            if path.suffix.lower() not in SOURCE and not is_build(name):
                continue
            try:
                source = data.decode("utf8")
            except UnicodeDecodeError:
                warnings.append(f"Non-UTF8 source: {rel}")
                continue
            line, offset = 1, 0
            for hit in SQL.finditer(source):
                line += source.count("\n", offset, hit.start())
                offset = hit.start()
                operation = " ".join(hit[0].upper().split())
                if topics is not None:
                    topics.setdefault(hit.lastgroup, set()).add(operation)
                sites.append({"file": rel, "line": line, "operation": operation})
    return files, sites, warnings


def fail(error):
    raise error


def changes(stage):
    if stage == "rewrite":
        files = {"Sources/CDefra/module.modulemap": "cdefra.modulemap",
                 "Tests/TasksTests/VerificationTests.swift": "verification_tests.swift",
                 "Package.swift": "package.swift", STORE + "DefraStore.swift": "defra_store.swift"}
        result = {ALIAS: b"public typealias AppStore = DefraStore\n"}
    else:
        files = {ALIAS: "upgraded_app_store.swift", STORE + "Upgrade.swift": "upgrade.swift",
                 STORE + "SQLiteSnapshot.swift": "sqlite_snapshot.swift",
                 "Tests/TasksTests/UpgradeTests.swift": "upgrade_tests.swift"}
        result = {}
    for dest, source in files.items():
        result[dest] = (TEMPLATES / source).read_bytes()
    return result


def hashes(edits):
    return {key: digest(data) for key, data in edits.items()}


def plan(root):
    topics = {}
    files, sites, reasons = inspect(root, topics=topics)
    for name in CONTRACT:
        if files.get(name) != digest((FIXTURE / EXAMPLE[name]).read_bytes()):
            reasons.append(f"Custom storage contract: {name}")
    if not any(k.startswith("Tests/TasksTests/") and k.endswith(".swift") for k in files):
        reasons.append("Missing application tests")
    schema_files = {k for k in files if Path(k).suffix.lower() in SCHEMA_EXTENSIONS}
    schema_files.update(site["file"] for site in sites if site["operation"] in topics.get("schema", ()))
    for name in sorted(({s["file"] for s in sites} | schema_files) - set(CONTRACT)):
        if not name.startswith("Tests/"):
            reasons.append(f"Additional persistence candidate: {name}")
    stages = {stage: hashes(changes(stage)) for stage in ("rewrite", "upgrade")}
    destinations = set(stages["rewrite"]) | set(stages["upgrade"])
    for name in sorted((destinations & set(files)) - set(CONTRACT)):
        reasons.append(f"Destination already exists: {name}")
    return {"format": 1, "files": files, "sites": sites, "manual_review": reasons,
            "schema_files": sorted(schema_files),
            "review_topics": {topic: sorted(ops) for topic, ops in topics.items()},
            "test_sources": sorted(k for k in files if is_test(k)),
            "build_files": sorted(k for k in files if is_build(k)),
            "languages": sorted({Path(k).suffix.lower() for k in files if Path(k).suffix.lower() in SOURCE}),
            "coverage": "Lexical candidates only. Review dynamic SQL and excluded directories.",
            "excluded_directories": sorted(EXCLUDE),
            "adapter": None if reasons else "swift_tasks",
            "mapping": {} if reasons else {
                "tasks": "MigratedTask documents, preserve signed Int64 application ID",
                "title": "required text", "note": "optional text, distinguish NULL from empty",
                "done": "0/1 to Boolean", "put": "replace by application ID",
                "all": "ascending application ID", "remove": "missing ID is a no-op"},
            "edits": {} if reasons else stages}


def check_files(root, expected):
    current, _, warnings = inspect(root)
    if warnings or current != expected:
        raise ValueError("Workspace changed. Review the diff and regenerate the plan in a clean checkout.")


def run_tests(root, stage):
    start = time.monotonic()
    proc = subprocess.run(["swift", "test"], cwd=root, stdout=subprocess.PIPE,
                          stderr=subprocess.STDOUT, text=True, errors="replace")
    sys.stdout.write(proc.stdout)
    if proc.returncode or not re.search(r"Executed [1-9]\d* tests?, with 0 failures?", proc.stdout):
        raise ValueError(f"{stage}: Swift tests failed or no passing XCTest suite was found")
    passed = re.findall(r"^Test Case '([^']+)' passed", proc.stdout, re.MULTILINE)
    if not passed:
        raise ValueError(f"{stage}: no individual XCTest results to compare")
    return {"stage": stage, "passed": sorted(passed),
            "seconds": round(time.monotonic() - start, 3),
            "output_sha256": digest(proc.stdout.encode())}


def apply(root, stage, raw, approved):
    if digest(raw) != approved:
        raise ValueError("Approval does not match the migration plan")
    spec = json.loads(raw)
    if spec.get("format") != 1 or spec.get("adapter") != "swift_tasks" or spec.get("manual_review"):
        raise ValueError("Only an approved Swift TaskStore plan can be applied")
    if stage == "rewrite" and encode(plan(root)) != raw:
        raise ValueError("The approved plan no longer matches the project or templates")
    expected = spec["files"].copy()
    if stage == "upgrade":
        if spec["edits"]["rewrite"] != hashes(changes("rewrite")):
            raise ValueError("Rewrite template changed since approval")
        expected.update(spec["edits"]["rewrite"])
    check_files(root, expected)
    edits = changes(stage)
    if spec["edits"][stage] != hashes(edits):
        raise ValueError("Template changed since approval")
    if not all((root / "Vendor/DefraMac" / name).is_file() for name in ("defra.h", "libdefra_ffi.dylib")):
        raise ValueError("Stage the verified FFI artifacts before planning")
    before = "baseline" if stage == "rewrite" else "rewrite"
    results = [run_tests(root, before)]
    check_files(root, expected)
    for name, data in edits.items():
        path = root / name
        path.parent.mkdir(exist_ok=True)
        with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as tmp:
            tmp.write(data)
            os.fchmod(tmp.fileno(), stat.S_IMODE(path.stat().st_mode) if path.exists() else 0o644)
        os.replace(tmp.name, path)
    expected.update(hashes(edits))
    check_files(root, expected)
    results.append(run_tests(root, stage))
    missing = set(results[0]["passed"]) - set(results[1]["passed"])
    if missing:
        raise ValueError(f"Tests no longer passing after {stage}: {sorted(missing)}")
    check_files(root, expected)
    return {"plan_sha256": approved, "stage": stage, "tests": results,
            "workspace_sha256": digest(encode(expected)), "changed": sorted(edits)}


def example(root):
    root.mkdir()
    for destination, asset in EXAMPLE.items():
        path = root / destination
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes((FIXTURE / asset).read_bytes())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("example").add_argument("root", type=Path)
    for name in ("plan", "rewrite", "upgrade"):
        cmd = commands.add_parser(name)
        cmd.add_argument("root", type=Path)
        if name == "plan":
            cmd.add_argument("--out", required=True, type=Path)
        else:
            cmd.add_argument("--plan", required=True, type=Path)
            cmd.add_argument("--approve", required=True, metavar="SHA256")
            cmd.add_argument("--run-tests", required=True, action="store_true",
                             help="authorize execution of this project's Swift package and tests")
    args = parser.parse_args()
    if args.command == "example":
        example(args.root)
        return
    root = args.root.resolve(strict=True)
    if not root.is_dir() or root == PACK or PACK in root.parents or root in PACK.parents:
        raise ValueError("Use a separate application workspace outside the pack")
    path = (args.out if args.command == "plan" else args.plan).resolve()
    if root in path.parents:
        raise ValueError("Keep the migration plan outside the application workspace")
    if args.command == "plan":
        raw = encode(plan(root))
        with path.open("xb") as output:
            output.write(raw)
        print(digest(raw))
    else:
        evidence = path.with_name(path.name + "." + args.command + ".json")
        if evidence.exists() or evidence.is_symlink():
            raise ValueError(f"Evidence already exists: {evidence}")
        if args.command == "upgrade":
            rewrite = json.loads(path.with_name(path.name + ".rewrite.json").read_bytes())
            if (rewrite.get("plan_sha256") != args.approve or rewrite.get("stage") != "rewrite"
                    or rewrite.get("workspace_sha256") != digest(encode(inspect(root)[0]))):
                raise ValueError("Missing or stale proof of a successful rewrite")
        result = apply(root, args.command, path.read_bytes(), args.approve)
        with evidence.open("xb") as report:
            report.write(encode(result))
        print(encode(result).decode())


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, TypeError) as error:
        sys.exit(f"Migration stopped: {error}")
