import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import sync_roadmap  # noqa: E402

ROADMAP = (
    "# Roadmap\n"
    "- [ ] **M1-04** Sync the inbox\n"
    "- [x] **M1-05** Send mail\n"
)


def issue(number, title, author, state="OPEN", reason=""):
    return {"number": number, "title": title, "state": state, "stateReason": reason,
            "author": {"login": author} if author is not None else None}


class TrustedIssuesTest(unittest.TestCase):
    """#1378: only issues opened by someone with write access move a box."""

    def setUp(self):
        self.asked = []

        def permission(login):
            self.asked.append(login)
            return {"maintainer": "admin", "helper": "write", "reader": "read"}.get(login, "none")

        self.can_write = sync_roadmap.writers(permission)

    def by_id(self, issues):
        return sync_roadmap.issues_by_id(issues, self.can_write)

    def test_an_outsiders_newer_open_issue_does_not_untick(self):
        issues = [
            issue(10, "[M1-05] Send mail", "maintainer", "CLOSED", "COMPLETED"),
            issue(20, "[M1-05] anything", "stranger"),
        ]
        text, changes = sync_roadmap.sync(ROADMAP, self.by_id(issues))
        self.assertEqual((text, changes), (ROADMAP, []))

    def test_an_outsiders_issue_closed_as_completed_does_not_tick(self):
        issues = [issue(20, "[M1-04] anything", "stranger", "CLOSED", "COMPLETED")]
        self.assertEqual(sync_roadmap.sync(ROADMAP, self.by_id(issues)), (ROADMAP, []))

    def test_read_access_is_not_enough(self):
        issues = [issue(20, "[M1-04] anything", "reader", "CLOSED", "COMPLETED")]
        self.assertEqual(self.by_id(issues), {})

    def test_writers_issues_still_tick_and_untick(self):
        issues = [
            issue(10, "[M1-04] Sync the inbox", "helper", "CLOSED", "COMPLETED"),
            issue(11, "[M1-05] Send mail", "maintainer"),
        ]
        text, changes = sync_roadmap.sync(ROADMAP, self.by_id(issues))
        self.assertEqual(changes, ["M1-04: ticked", "M1-05: unticked"])
        self.assertIn("- [x] **M1-04**", text)
        self.assertIn("- [ ] **M1-05**", text)

    def test_the_newest_trusted_issue_wins(self):
        issues = [
            issue(30, "[M1-04] again", "maintainer", "CLOSED", "COMPLETED"),
            issue(10, "[M1-04] Sync the inbox", "maintainer"),
            issue(40, "[M1-04] newer, untrusted", "stranger"),
        ]
        self.assertEqual(self.by_id(issues), {"M1-04": ("CLOSED", "COMPLETED")})

    def test_missing_or_odd_authors_are_untrusted_and_never_asked(self):
        issues = [
            issue(1, "[M1-04] a", None),
            issue(2, "[M1-04] b", ""),
            issue(3, "[M1-04] c", "app/github-actions"),
            issue(4, "[M1-04] d", "../../orgs/x"),
            issue(5, "[M1-04] e", "-leadinghyphen"),
        ]
        self.assertEqual(self.by_id(issues), {})
        self.assertEqual(self.asked, [])

    def test_asks_once_per_author_and_only_for_roadmap_titles(self):
        issues = [
            issue(1, "[M1-04] a", "maintainer"),
            issue(2, "[M1-05] b", "maintainer"),
            issue(3, "Not a roadmap issue", "stranger"),
        ]
        self.by_id(issues)
        self.assertEqual(self.asked, ["maintainer"])

    def gh_answers(self, returncode, stdout="", stderr=""):
        result = sync_roadmap.subprocess.CompletedProcess([], returncode, stdout, stderr)
        original = sync_roadmap.subprocess.run
        sync_roadmap.subprocess.run = lambda *a, **k: result
        self.addCleanup(setattr, sync_roadmap.subprocess, "run", original)

    def test_reads_the_permission(self):
        self.gh_answers(0, "write\n")
        self.assertEqual(sync_roadmap.gh_permission("helper"), "write")

    def test_an_unknown_user_has_no_permission(self):
        self.gh_answers(1, stderr="gh: Not Found (HTTP 404)")
        self.assertEqual(sync_roadmap.gh_permission("ghost"), "none")

    def test_any_other_failure_stops_the_run_rather_than_ignoring_every_issue(self):
        # A rate limit or a token without push access must not look like
        # "no writers": that would close a pending sync PR (#1378 review).
        self.gh_answers(1, stderr="gh: Must have push access to view repository collaborators. (HTTP 403)")
        with self.assertRaises(RuntimeError):
            sync_roadmap.gh_permission("maintainer")


if __name__ == "__main__":
    unittest.main()
