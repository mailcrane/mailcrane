"""Tests for scripts/pr_checks.py (#606). Run by `cargo xtask ci`'s design step."""

import json
import os
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import pr_checks  # noqa: E402


class LabelTests(unittest.TestCase):
    def test_an_android_change_needs_qa(self):
        labels = pr_checks.labels_for(["android/app/src/main/java/app/mailcrane/ui/MailHome.kt"])
        self.assertIn("needs-qa", labels)
        self.assertIn("area:android", labels)
        self.assertNotIn("qa-light", labels)

    def test_android_tests_only_is_qa_light_never_both(self):
        labels = pr_checks.labels_for(
            [
                "android/app/src/test/java/app/mailcrane/ui/SwipeUiTest.kt",
                "android/app/src/androidTest/java/app/mailcrane/Smoke.kt",
            ]
        )
        self.assertIn("qa-light", labels)
        self.assertNotIn("needs-qa", labels)
        # One UI file as well: needs-qa, and qa-light goes, so it can't let the change through.
        labels = pr_checks.labels_for(
            ["android/app/src/test/java/X.kt", "android/app/src/main/res/values/strings.xml"]
        )
        self.assertEqual({"needs-qa", "area:android"} & labels, {"needs-qa", "area:android"})
        self.assertNotIn("qa-light", labels)

    def test_a_docs_only_change_needs_no_qa(self):
        labels = pr_checks.labels_for(["docs/fleet.md", "README.md", "website/content/_index.md"])
        self.assertEqual(labels, {"area:docs"})

    def test_areas_and_security(self):
        labels = pr_checks.labels_for(
            [
                "core/crates/mailcrane-imap/src/tls.rs",
                ".github/workflows/ci.yml",
                "core/crates/mailcrane-core/src/account/credentials.rs",
            ]
        )
        self.assertEqual(labels, {"area:core", "area:ci", "security"})
        self.assertNotIn("security", pr_checks.labels_for(["core/crates/mailcrane-mime/src/snippet.rs"]))
        # dev-mail.md is read by an xtask test: code, not docs.
        self.assertNotIn("area:docs", pr_checks.labels_for(["docs/dev-mail.md"]))


class FragmentTests(unittest.TestCase):
    def test_code_without_a_fragment_fails_with_a_clear_message(self):
        problem = pr_checks.fragment_problem(["core/crates/mailcrane-store/src/lib.rs"], set())
        self.assertIsNotNone(problem)
        self.assertIn("docs/changelog.d/", problem)
        self.assertIn("no-changelog", problem)

    def test_a_fragment_or_the_label_passes(self):
        files = ["android/app/src/main/java/X.kt", "docs/changelog.d/553.feature.md"]
        self.assertIsNone(pr_checks.fragment_problem(files, set()))
        self.assertIsNone(pr_checks.fragment_problem(["core/x.rs"], {"no-changelog"}))

    def test_changes_outside_the_app_need_none(self):
        for files in (["docs/fleet.md"], ["android/app/src/test/java/X.kt"], [".github/workflows/ci.yml"]):
            self.assertIsNone(pr_checks.fragment_problem(files, set()), files)


class QaGateTests(unittest.TestCase):
    def test_needs_qa_waits_until_verified_or_light(self):
        self.assertIsNotNone(pr_checks.qa_gate_problem({"needs-qa", "fleet"}))
        self.assertIsNone(pr_checks.qa_gate_problem({"needs-qa", "qa-verified"}))
        self.assertIsNone(pr_checks.qa_gate_problem({"needs-qa", "qa-light"}))
        self.assertIsNone(pr_checks.qa_gate_problem({"area:docs"}))


class MainTests(unittest.TestCase):
    def run_main(self, *argv):
        return pr_checks.main(list(argv))

    def test_a_push_to_the_prs_app_code_makes_qa_stale(self):
        pr = ["android/app/src/main/kotlin/a/Inbox.kt", "android/app/src/test/kotlin/a/InboxTest.kt"]
        self.assertTrue(pr_checks.qa_is_stale(pr, ["android/app/src/main/kotlin/a/Inbox.kt"]))
        # Only the PR's tests changed: QA's verdict on the app still holds.
        self.assertFalse(pr_checks.qa_is_stale(pr, ["android/app/src/test/kotlin/a/InboxTest.kt"]))
        # A merge of main brings main's files, not the PR's.
        self.assertFalse(
            pr_checks.qa_is_stale(pr, ["android/app/src/main/kotlin/a/Other.kt", "core/x.rs", ""])
        )
        # A push that couldn't be compared counts as stale.
        self.assertTrue(pr_checks.qa_is_stale(pr, None))
        self.assertFalse(pr_checks.qa_is_stale(["core/x.rs"], None))

    def test_the_commands(self):
        with tempfile.NamedTemporaryFile("w", suffix=".txt", delete=False, encoding="utf-8") as f:
            f.write("core/crates/mailcrane-core/src/lib.rs\n")
            files = f.name
        try:
            self.assertEqual(self.run_main("fragment", files, json.dumps([])), 1)
            self.assertEqual(self.run_main("fragment", files, json.dumps(["no-changelog"])), 0)
            self.assertEqual(self.run_main("labels", files), 0)
        finally:
            os.unlink(files)
        self.assertEqual(self.run_main("qa-gate", json.dumps(["needs-qa"])), 1)
        self.assertEqual(self.run_main("qa-gate", json.dumps(["needs-qa", "qa-verified"])), 0)
        self.assertEqual(self.run_main("nonsense"), 2)


if __name__ == "__main__":
    unittest.main()


class CiPassedTests(unittest.TestCase):
    def test_only_ci_workflow_jobs_count(self):
        runs = [
            {"id": 1, "path": ".github/workflows/ci.yml"},
            # Another workflow with a job named like CI's: it must not count (#606 review, rule 93).
            {"id": 2, "path": ".github/workflows/other.yml"},
        ]
        jobs = {
            "1": [{"name": "lint", "conclusion": "success"}, {"name": "test", "conclusion": "failure"}],
            "2": [{"name": "test", "conclusion": "success"}],
        }
        self.assertEqual(pr_checks.ci_passed_jobs(runs, jobs), {"lint"})

    def test_a_job_that_passed_in_any_ci_run_for_the_head_counts(self):
        runs = [{"id": 1, "path": ".github/workflows/ci.yml"}, {"id": 3, "path": ".github/workflows/ci.yml"}]
        jobs = {"1": [{"name": "test", "conclusion": "cancelled"}], "3": [{"name": "test", "conclusion": "success"}]}
        self.assertEqual(pr_checks.ci_passed_jobs(runs, jobs), {"test"})

    def test_the_command_reads_runs_and_jobs_files(self):
        with tempfile.TemporaryDirectory() as d:
            with open(os.path.join(d, "runs.json"), "w", encoding="utf-8") as f:
                json.dump([{"id": 7, "path": ".github/workflows/ci.yml"}, {"id": 8, "path": ".github/workflows/x.yml"}], f)
            with open(os.path.join(d, "7.json"), "w", encoding="utf-8") as f:
                json.dump([{"name": "windows", "conclusion": "success"}], f)
            with open(os.path.join(d, "8.json"), "w", encoding="utf-8") as f:
                json.dump([{"name": "test", "conclusion": "success"}], f)
            import io
            from contextlib import redirect_stdout

            out = io.StringIO()
            with redirect_stdout(out):
                code = pr_checks.main(["ci-passed", os.path.join(d, "runs.json"), d])
            self.assertEqual(code, 0)
            self.assertEqual(out.getvalue().split(), ["windows"])


class QaStatusGateTests(unittest.TestCase):
    """#762: with QA's per-commit status given, the labels don't decide."""

    def test_needs_qa_without_a_pass_on_the_head_waits_even_with_the_label(self):
        self.assertIsNotNone(pr_checks.qa_gate_problem({"needs-qa", "qa-verified"}, qa_passed=False))

    def test_a_pass_on_the_head_satisfies_it_without_any_label(self):
        self.assertIsNone(pr_checks.qa_gate_problem({"needs-qa"}, qa_passed=True))

    def test_no_needs_qa_never_waits(self):
        self.assertIsNone(pr_checks.qa_gate_problem({"area:core"}, qa_passed=False))

    def test_the_command_takes_the_status(self):
        self.assertEqual(pr_checks.main(["qa-gate", '["needs-qa", "qa-light"]', "false"]), 1)
        self.assertEqual(pr_checks.main(["qa-gate", '["needs-qa"]', "true"]), 0)


class QaPassedTests(unittest.TestCase):
    """#762 review: the status counts only from the fleet's account, and never without one."""

    def status(self, state="success", login="fleet-account", context="mailbot-qa/passed"):
        return {"context": context, "state": state, "creator": {"login": login}}

    def test_a_success_by_the_fleet_account_counts(self):
        self.assertTrue(pr_checks.qa_passed([self.status()], "fleet-account"))

    def test_without_a_fleet_account_nothing_counts(self):
        self.assertFalse(pr_checks.qa_passed([self.status()], ""))

    def test_a_status_by_anyone_else_does_not_count(self):
        self.assertFalse(pr_checks.qa_passed([self.status(login="github-actions[bot]")], "fleet-account"))

    def test_the_newest_for_the_context_decides(self):
        statuses = [self.status(state="failure"), self.status()]
        self.assertFalse(pr_checks.qa_passed(statuses, "fleet-account"))

    def test_other_contexts_are_ignored(self):
        self.assertFalse(pr_checks.qa_passed([self.status(context="mailbot-review/cleared")], "fleet-account"))
