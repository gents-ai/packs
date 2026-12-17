import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import migrate


class MigrationTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name) / "app"
        migrate.example(self.root)
        vendor = self.root / "Vendor/DefraMac"
        vendor.mkdir(parents=True)
        for name in ("defra.h", "libdefra_ffi.dylib"):
            (vendor / name).touch()
        self.raw = migrate.encode(migrate.plan(self.root))
        self.sha = migrate.digest(self.raw)

    def test_unknown_source_is_review_only(self):
        path = self.root / "Sources/Tasks/Other.swift"
        path.write_text('let sql = "SELECT secret_column FROM private_data"')
        result = migrate.plan(self.root)
        self.assertIsNone(result["adapter"])
        self.assertEqual(result["edits"], {})
        self.assertNotIn("secret_column", str(result))
        self.assertTrue(any(s["file"].endswith("Other.swift") for s in result["sites"]))

    def test_build_dependencies_and_multiline_statements_block_rewrite(self):
        (self.root / "Podfile").write_text("pod 'GRDB'\n")
        (self.root / "schema.sql").write_text(
            "\nCREATE UNIQUE\nINDEX by_name ON tasks(name);\n"
            "INSERT OR IGNORE\nINTO tasks VALUES ('private');"
        )
        result = migrate.plan(self.root)
        self.assertIn("Podfile", result["build_files"])
        self.assertIsNone(result["adapter"])
        self.assertEqual(
            [(s["line"], s["operation"]) for s in result["sites"] if s["file"] == "schema.sql"],
            [(2, "CREATE UNIQUE INDEX"), (4, "INSERT OR IGNORE INTO")],
        )
        self.assertIn({"file": "Podfile", "line": 1, "operation": "GRDB"}, result["sites"])
        self.assertNotIn("private", str(result))

    def test_schema_semantics_are_grouped_without_copying_literals(self):
        (self.root / "upgrade.sqm").write_text(
            "PRAGMA key = 'secret_passphrase';\n"
            "CREATE VIRTUAL TABLE docs USING fts5(body);\n"
            "SAVEPOINT data; CREATE TABLE items (id INTEGER PRIMARY KEY, "
            "doc INTEGER REFERENCES docs ON DELETE CASCADE, data BLOB DEFAULT NULL, "
            "count INTEGER CHECK (count > 0)); RELEASE SAVEPOINT data;"
        )
        result = migrate.plan(self.root)
        self.assertIn("upgrade.sqm", result["schema_files"])
        topics = result["review_topics"]
        for group, token in (("encryption", "PRAGMA KEY"), ("schema", "CREATE VIRTUAL TABLE"),
                             ("constraints", "ON DELETE CASCADE"), ("constraints", "CHECK"),
                             ("values", "BLOB"), ("queries", "FTS5"),
                             ("transactions", "RELEASE SAVEPOINT")):
            self.assertIn(token, topics[group])
        self.assertNotIn("secret_passphrase", str(result))
        self.assertIsNone(result["adapter"])

    def test_build_dependencies_and_test_conventions(self):
        (self.root / "app.csproj").write_text('<PackageReference Include="sqlite-net-pcl"/>')
        (self.root / "Package.resolved").write_text('{"identity":"GRDB"}')
        tests = ["androidTest/Store.kt", "test_store.py", "store.spec.ts", "store_test.go"]
        for name in tests:
            path = self.root / name
            path.parent.mkdir(exist_ok=True)
            path.touch()
        result = migrate.plan(self.root)
        self.assertTrue(set(tests).issubset(result["test_sources"]))
        self.assertIn("app.csproj", result["build_files"])
        self.assertIn("Package.resolved", result["build_files"])
        self.assertIn("SQLITE-NET-PCL", result["review_topics"]["bindings"])
        self.assertIsNone(result["adapter"])

    def test_unrecognized_schema_or_dynamic_query_blocks_rewrite(self):
        for name, text in (("extra.sq", "-- unknown dialect"), ("Store.kt", "db.rawQuery(sql, args)")):
            path = self.root / name
            path.write_text(text)
            result = migrate.plan(self.root)
            self.assertIn(f"Additional persistence candidate: {name}", result["manual_review"])
            self.assertEqual(result["edits"], {})
            path.unlink()

    def test_database_header_and_sidecars_are_excluded(self):
        (self.root / "backup.swift").write_bytes(b"SQLite format 3\0SELECT")
        (self.root / "app.DB-WAL").write_bytes(b"private")
        result = migrate.plan(self.root)
        for name in ("backup.swift", "app.DB-WAL"):
            self.assertNotIn(name, result["files"])
            self.assertFalse(any(site["file"] == name for site in result["sites"]))
            self.assertTrue(any(name in warning for warning in result["manual_review"]))
        self.assertIsNone(result["adapter"])

    def test_existing_destination_is_preserved(self):
        path = self.root / "Sources/Tasks/DefraStore.swift"
        path.write_text("custom")
        self.assertIsNone(migrate.plan(self.root)["adapter"])
        self.assertEqual(path.read_text(), "custom")

    def test_no_symlink_traversal(self):
        (self.root / "outside").symlink_to(self.root.parent, target_is_directory=True)
        with self.assertRaisesRegex(ValueError, "symlink"):
            migrate.plan(self.root)

    def test_no_source_database_in_workspace(self):
        (self.root / "customer.sqlite3-wal").write_bytes(b"private")
        result = migrate.plan(self.root)
        self.assertIsNone(result["adapter"])
        self.assertNotIn("customer.sqlite3-wal", result["files"])

    @patch("migrate.run_tests")
    def test_rejects_drift_and_out_of_order_work(self, run):
        with self.assertRaisesRegex(ValueError, "Approval"):
            migrate.apply(self.root, "rewrite", self.raw, "0" * 64)
        with self.assertRaisesRegex(ValueError, "Workspace changed"):
            migrate.apply(self.root, "upgrade", self.raw, self.sha)
        (self.root / "Package.swift").write_text("changed")
        with self.assertRaisesRegex(ValueError, "no longer matches"):
            migrate.apply(self.root, "rewrite", self.raw, self.sha)
        run.assert_not_called()

    @patch("migrate.run_tests", side_effect=ValueError("failing baseline"))
    def test_failed_baseline_leaves_original_untouched(self, _):
        with self.assertRaisesRegex(ValueError, "baseline"):
            migrate.apply(self.root, "rewrite", self.raw, self.sha)
        self.assertEqual(migrate.encode(migrate.plan(self.root)), self.raw)

    @patch("migrate.run_tests")
    def test_new_tests_cannot_mask_dropped_original_cases(self, run):
        run.side_effect = [{"passed": ["original"]}, {"passed": ["replacement"]}]
        with self.assertRaisesRegex(ValueError, "no longer passing"):
            migrate.apply(self.root, "rewrite", self.raw, self.sha)
        self.assertFalse((self.root / "Sources/Tasks/Upgrade.swift").exists())

    @patch("migrate.run_tests")
    def test_original_test_sources_are_immutable(self, run):
        run.return_value = {"passed": ["original"]}
        results = migrate.apply(self.root, "rewrite", self.raw, self.sha)
        self.assertEqual([call.args[1] for call in run.call_args_list], ["baseline", "rewrite"])
        self.assertNotIn("Sources/Tasks/Upgrade.swift", results["changed"])
        self.assertFalse((self.root / "Sources/Tasks/Upgrade.swift").exists())
        test = self.root / "Tests/TasksTests/TaskStoreTests.swift"
        test.write_text("weakened checks")
        with self.assertRaisesRegex(ValueError, "Workspace changed"):
            migrate.apply(self.root, "upgrade", self.raw, self.sha)
        self.assertEqual(run.call_count, 2)


if __name__ == "__main__":
    unittest.main()
