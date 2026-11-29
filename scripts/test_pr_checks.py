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
        self.assertEqual(self.run_main("--warn"), 2)

    def test_the_new_commands_and_warn(self):
        d = tempfile.mkdtemp()
        def put(name, text):
            path = os.path.join(d, name)
            with open(path, "w", encoding="utf-8") as f:
                f.write(text)
            return path
        diff = put("diff.txt", STRUCT_DIFF)
        body = put("body.md", "")
        files = put("files.txt", "core/crates/mailcrane-mime/src/auth.rs\n")
        m = "core/crates/mailcrane-store/migrations/"
        main = put("main.txt", m + "0036_a.sql\n")
        mine = put("mine.txt", m + "0037_b.sql\n")
        prs = put("prs.json", json.dumps([{"number": 1, "files": [{"path": m + "0037_c.sql"}]}]))
        self.assertEqual(self.run_main("rule123", diff, body, "[]"), 1)
        self.assertEqual(self.run_main("--warn", "rule123", diff, body, "[]"), 0, "a warning only")
        self.assertEqual(self.run_main("rule123", diff, body, json.dumps(["no-new-field"])), 0)
        self.assertEqual(self.run_main("fixture", files, body, "[]"), 1)
        self.assertEqual(self.run_main("--warn", "fixture", files, body, "[]"), 0)
        self.assertEqual(self.run_main("migration-clash", "2", mine, main, prs), 1)
        self.assertEqual(self.run_main("migration-clash", "1", mine, main, prs), 0)


STRUCT_DIFF = """diff --git a/core/crates/mailcrane-store/src/model.rs b/core/crates/mailcrane-store/src/model.rs
--- a/core/crates/mailcrane-store/src/model.rs
+++ b/core/crates/mailcrane-store/src/model.rs
@@ -1,20 +1,24 @@
 /// A draft.
 pub struct Draft {
     pub id: DraftId,
+    pub priority: Priority,
     pub body: String,
     inner: Inner,
+    hidden: bool,
 }
 impl Draft {
+    pub fn priority(&self) -> Priority { self.priority }
 }
 pub enum State {
     Open,
+    Snoozed { until: i64 },
     Closed,
 }
+pub struct Brand {
+    pub new_field: u8,
+}
"""


class Rule123Tests(unittest.TestCase):
    TABLE = "## Paths (rule 123)\n\n| path | test |\n|---|---|\n| drafts save | t1 |\n"

    def test_new_pub_fields_and_variants_on_existing_items_are_found(self):
        found = pr_checks.new_fields(STRUCT_DIFF)
        self.assertEqual(
            found,
            [
                ("core/crates/mailcrane-store/src/model.rs", "pub priority: Priority,"),
                ("core/crates/mailcrane-store/src/model.rs", "Snoozed { until: i64 },"),
            ],
            "a private field, a method and a whole new struct don't count",
        )

    def test_other_crates_and_test_files_are_ignored(self):
        for path in (
            "core/crates/mailcrane-mime/src/model.rs",
            "core/crates/mailcrane-store/tests/repo.rs",
            "core/crates/mailcrane-core/src/sync/incremental_tests.rs",
        ):
            diff = STRUCT_DIFF.replace("core/crates/mailcrane-store/src/model.rs", path)
            self.assertEqual(pr_checks.new_fields(diff), [], path)

    def test_a_brace_in_a_string_or_comment_doesnt_end_the_struct(self):
        diff = (
            "+++ b/core/crates/mailcrane-core/src/a.rs\n"
            " pub struct A {\n"
            '     pub label: &\'static str, // "}" closes nothing\n'
            "+    pub colour: Colour,\n"
            " }\n"
        )
        self.assertEqual(len(pr_checks.new_fields(diff)), 1)

    def test_the_check_wants_a_table_with_a_row_or_the_label(self):
        self.assertIn("rule 123", pr_checks.rule123_problem(STRUCT_DIFF, "", set()))
        self.assertIsNone(pr_checks.rule123_problem(STRUCT_DIFF, "Intro\n\n" + self.TABLE, set()))
        self.assertIsNone(pr_checks.rule123_problem(STRUCT_DIFF, "", {"no-new-field"}))
        header_only = "## Paths (rule 123)\n\n| path | test |\n|---|---|\n\n## Next\n| a | b |\n"
        self.assertIsNotNone(pr_checks.rule123_problem(STRUCT_DIFF, header_only, set()), "no row")
        self.assertIsNotNone(
            pr_checks.rule123_problem(STRUCT_DIFF, "## Paths\n" + self.TABLE[20:], set()),
            "another heading",
        )
        self.assertIsNone(pr_checks.rule123_problem("", "", set()), "nothing new")


class FixtureTests(unittest.TestCase):
    MIME = "core/crates/mailcrane-mime/src/auth.rs"

    def test_a_mime_change_needs_a_fixture(self):
        self.assertIn("fixture", pr_checks.fixture_problem([self.MIME], "", set()))
        self.assertIsNone(
            pr_checks.fixture_problem([self.MIME, "tests/fixtures/mime/auth-x.eml"], "", set())
        )

    def test_the_label_needs_a_reason_in_the_body(self):
        self.assertIn("No fixture", pr_checks.fixture_problem([self.MIME], "", {"no-fixture"}))
        self.assertIn(
            "No fixture", pr_checks.fixture_problem([self.MIME], "No fixture:   ", {"no-fixture"})
        )
        self.assertIsNone(
            pr_checks.fixture_problem([self.MIME], "x\nNo fixture: a doc comment only\n", {"no-fixture"})
        )

    def test_the_sanitiser_tests_and_other_crates_dont_count(self):
        for path in (
            "core/crates/mailcrane-mime/src/sanitize.rs",
            "core/crates/mailcrane-mime/src/sanitize/visible.rs",
            "core/crates/mailcrane-mime/src/auth/tests.rs",
            "core/crates/mailcrane-mime/tests/sanitize.rs",
            "core/crates/mailcrane-core/src/phishing.rs",
            "",
        ):
            self.assertIsNone(pr_checks.fixture_problem([path], "", set()), path)


class MigrationClashTests(unittest.TestCase):
    M = "core/crates/mailcrane-store/migrations/"
    MAIN = [M + "0035_draft_attachments.sql", M + "0036_trusted_image_senders.sql"]

    def prs(self, *pairs):
        return [{"number": n, "files": [{"path": self.M + f} for f in files]} for n, files in pairs]

    def test_only_the_later_pr_fails_and_is_told_the_next_free_number(self):
        open_prs = self.prs((1027, ["0037_colour.sql"]), (1040, ["0037_other.sql"]), (1050, ["0038_x.sql"]))
        later = pr_checks.migration_clash(1040, [self.M + "0037_other.sql"], self.MAIN, open_prs)
        self.assertIn("#1027", later)
        self.assertIn("0039", later, "after main's 0036 and the open PRs' 0037 and 0038")
        self.assertIsNone(
            pr_checks.migration_clash(1027, [self.M + "0037_colour.sql"], self.MAIN, open_prs),
            "the earlier PR keeps its number",
        )

    def test_no_clash_cases(self):
        open_prs = self.prs((1027, ["0037_colour.sql"]))
        self.assertIsNone(pr_checks.migration_clash(1040, ["core/x.rs"], self.MAIN, open_prs))
        self.assertIsNone(pr_checks.migration_clash(1040, [self.M + "0038_y.sql"], self.MAIN, open_prs))
        # A PR whose list still shows a migration main already has (a stale base) isn't a clash.
        stale = self.prs((900, ["0036_trusted_image_senders.sql"]))
        self.assertIsNone(
            pr_checks.migration_clash(1040, [self.M + "0036_trusted_image_senders.sql"], self.MAIN, stale)
        )
        self.assertIsNone(pr_checks.migration_clash(1040, [self.M + "0037_a.sql"], self.MAIN, []))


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
