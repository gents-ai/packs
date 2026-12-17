import copy
from pathlib import Path
import subprocess
import tempfile
import unittest

from handoff import verify


class Handoff(unittest.TestCase):
    def test_receipt_binds_tree_and_scope(self):
        with tempfile.TemporaryDirectory() as tmp:
            def git(*args):
                return subprocess.check_output(["git", "-C", tmp, *args]).decode().strip()

            git("init", "-q")
            git("-c", "user.name=Test", "-c", "user.email=test@example.org",
                "commit", "--allow-empty", "--no-gpg-sign", "-qm", "base")
            file = Path(tmp, "app.py")
            file.write_text("pass")
            git("add", "app.py")
            tree = git("write-tree")
            row = dict(work_unit_id="job", plan_id="plan", workspace_id="ws", attempt=1,
                       repository_id="app", base_sha=git("rev-parse", "HEAD"),
                       owned_files='["app.py"]', changed_files='["app.py"]')
            records = dict(request=row, plan=dict(row, status="ready"),
                           approval=dict(row, status="approved"),
                           implementation=dict(row, status="ready", baseline_tests="passed",
                                               target_tests="passed", upgrade_evidence="parity"),
                           receipt=dict(row, kind="writer", receipt_id="receipt", seal_hash=tree),
                           review=dict(row, status="accepted", writer_receipt_id="receipt",
                                       writer_seal_hash=tree, findings="passed", handoff="rehearse"))
            self.assertEqual(verify(tmp, records)["tree"], tree)
            file.write_text("different")
            git("add", "app.py")
            other = git("write-tree")
            self.assertNotEqual(other, verify(tmp, records)["tree"])
            for name, field, value in [
                ("review", "status", "rejected"), ("review", "writer_receipt_id", "stale"),
                ("receipt", "seal_hash", other), ("receipt", "kind", "reader"),
                ("implementation", "baseline_tests", ""), ("implementation", "changed_files", "[]"),
                ("approval", "owned_files", '["outside"]'), ("plan", "base_sha", other),
            ]:
                bad = copy.deepcopy(records)
                bad[name][field] = value
                with self.subTest(field=field), self.assertRaises(ValueError):
                    verify(tmp, bad)
            del records["receipt"]
            with self.assertRaises(KeyError):
                verify(tmp, records)


if __name__ == "__main__":
    unittest.main()
