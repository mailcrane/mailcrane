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



class RefsTest(unittest.TestCase):
    """#1075: a fleet PR names its issue so it closes on merge, or says what's left."""

    def test_a_closing_keyword_passes(self):
        for body in ["Closes #12.", "fixes: #3", "Resolves mailcrane/mailcrane#7", "Some text\nCloses #1, then more"]:
            self.assertIsNone(pr_checks.refs_problem(body, {"fleet"}), body)

    def test_part_of_needs_whats_left_or_an_item(self):
        self.assertIsNone(pr_checks.refs_problem("Part of #748, remaining: the Android half.", {"fleet"}))
        self.assertIsNone(pr_checks.refs_problem("Part of #579, item 3", {"fleet"}))
        self.assertIsNone(pr_checks.refs_problem("Part of: #579, items 2 and 4", {"fleet"}))
        problem = pr_checks.refs_problem("Part of #748.", {"fleet"})
        self.assertIn("remaining", problem)

    def test_no_issue_needs_a_reason(self):
        self.assertIsNone(pr_checks.refs_problem("No issue: a docs note for rules 122 and 123.", {"fleet"}))
        self.assertIsNotNone(pr_checks.refs_problem("No issue:", {"fleet"}))

    def test_a_fleet_pr_with_no_reference_fails(self):
        self.assertIn("names no issue", pr_checks.refs_problem("Tidies the parser. See #12.", {"fleet"}))
        self.assertIsNotNone(pr_checks.refs_problem("", {"fleet"}))

    def test_other_prs_arent_checked(self):
        self.assertIsNone(pr_checks.refs_problem("Bumps a dependency.", {"dependencies"}))

    def test_the_command_reads_the_body_from_a_file(self):
        with tempfile.NamedTemporaryFile("w", suffix=".md", delete=False, encoding="utf-8") as f:
            f.write("Part of #748.")
            path = f.name
        try:
            self.assertEqual(pr_checks.main(["refs", path, '["fleet"]']), 1)
        finally:
            os.unlink(path)

if __name__ == "__main__":
    unittest.main()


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
