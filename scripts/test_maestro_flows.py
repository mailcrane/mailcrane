import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import maestro_flows  # noqa: E402

SMOKE = ["android/maestro/delete-for-good.yaml", "android/maestro/open-thread.yaml"]


def tree(*files):
    root = Path(tempfile.mkdtemp())
    for f in files:
        p = root / f
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text("appId: x\n---\n")
    return root


def run(event, files, diffed=(), base="abc"):
    warnings = []
    root = tree(*SMOKE, *files)
    out = maestro_flows.flows(event, base, root=root, diff=lambda b: list(diffed), warn=warnings.append)
    return out, warnings


class MaestroFlowsTest(unittest.TestCase):
    def test_pull_request_runs_smoke_plus_added_flow(self):
        out, w = run("pull_request", ["android/maestro/pr/123-example.yaml", "android/maestro/pr/9-old.yaml"],
                     ["android/maestro/pr/123-example.yaml"])
        self.assertEqual(out, SMOKE + ["android/maestro/pr/123-example.yaml"])
        self.assertEqual(w, [])

    def test_pull_request_without_pr_change_is_smoke_only(self):
        out, _ = run("pull_request", ["android/maestro/pr/9-old.yaml"], [])
        self.assertEqual(out, SMOKE)

    def test_deleted_flow_is_not_run(self):
        # --diff-filter=AM drops it from the diff; the file is also gone.
        out, w = run("pull_request", [], ["android/maestro/pr/5-gone.yaml"])
        self.assertEqual(out, SMOKE)
        self.assertEqual(len(w), 1)

    def test_renamed_flow_runs_under_new_name(self):
        out, _ = run("pull_request", ["android/maestro/pr/7-new.yaml"], ["android/maestro/pr/7-new.yaml"])
        self.assertIn("android/maestro/pr/7-new.yaml", out)

    def test_other_events_run_every_pr_flow(self):
        files = ["android/maestro/pr/2-b.yaml", "android/maestro/pr/1-a.yaml"]
        for event in ("push", "schedule", "workflow_dispatch"):
            out, _ = run(event, files)
            self.assertEqual(out, SMOKE + sorted(files), event)

    def test_common_subflows_are_never_run(self):
        out, _ = run("push", ["android/maestro/common/start-with-test-mail.yaml"])
        self.assertEqual(out, SMOKE)

    def test_empty_pr_directory(self):
        root = tree(*SMOKE)
        (root / "android/maestro/pr").mkdir()
        self.assertEqual(maestro_flows.flows("schedule", "", root=root, warn=lambda m: None), SMOKE)

    def test_missing_pr_directory(self):
        self.assertEqual(run("schedule", [])[0], SMOKE)

    def test_refused_paths(self):
        bad = [
            "android/maestro/pr/a b.yaml",
            "android/maestro/pr/a;rm.yaml",
            "android/maestro/pr/$(id).yaml",
            "android/maestro/pr/-x.yaml",
            "android/maestro/pr/.hidden.yaml",
            "android/maestro/pr/\u00e9.yaml",
            "android/maestro/pr/sub/x.yaml",
            "android/maestro/common/x.yaml",
            "android/maestro/x.yaml",
            "../etc/x.yaml",
            "android/maestro/pr/x.yml",
            "android/maestro/pr/x.yaml\n",
        ]
        out, w = run("pull_request", [], bad)
        self.assertEqual(out, SMOKE)
        self.assertEqual(len(w), len(bad))

    def test_existing_file_with_bad_name_is_refused(self):
        out, w = run("pull_request", ["android/maestro/pr/a b.yaml"], ["android/maestro/pr/a b.yaml"])
        self.assertEqual(out, SMOKE)
        self.assertEqual(len(w), 1)

    def test_missing_file_is_skipped(self):
        out, w = run("pull_request", [], ["android/maestro/pr/3-missing.yaml"])
        self.assertEqual(out, SMOKE)
        self.assertIn("does not exist", w[0])

    def test_unfetchable_base_falls_back_to_smoke(self):
        def boom(base):
            raise maestro_flows.subprocess.CalledProcessError(128, "git")
        warnings = []
        root = tree(*SMOKE, "android/maestro/pr/1-a.yaml")
        out = maestro_flows.flows("pull_request", "abc", root=root, diff=boom, warn=warnings.append)
        self.assertEqual(out, SMOKE)
        self.assertEqual(len(warnings), 1)

    def test_pull_request_without_base_is_smoke_only(self):
        out, w = run("pull_request", ["android/maestro/pr/1-a.yaml"], base="")
        self.assertEqual(out, SMOKE)
        self.assertEqual(len(w), 1)

    def test_many_flows_all_run_with_warning(self):
        files = [f"android/maestro/pr/{i}-f.yaml" for i in range(25)]
        out, w = run("pull_request", files, files)
        self.assertEqual(len(out), 27)
        self.assertEqual(len(w), 1)
        self.assertIn("27 flows", w[0])


if __name__ == "__main__":
    unittest.main()
