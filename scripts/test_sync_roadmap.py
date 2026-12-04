import contextlib
import io
import json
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



def rest_issue(number, title, login="maintainer", state="open", reason=None, pr=False):
    """An item of GET /repos/{owner}/{repo}/issues, with the fields GitHub's
    documented issue schema gives and the script reads."""
    item = {"number": number, "title": title, "state": state, "state_reason": reason,
            "user": {"login": login} if login is not None else None}
    if pr:
        item["pull_request"] = {"url": f"https://api.github.com/repos/o/r/pulls/{number}"}
    return item


class ListIssuesTest(unittest.TestCase):
    """#1384: every issue is read, page by page, with no fixed cap."""

    def gh_prints(self, stdout, returncode=0):
        self.calls = []

        def run(args, **kwargs):
            self.calls.append(args)
            if returncode and kwargs.get("check"):
                raise sync_roadmap.subprocess.CalledProcessError(returncode, args, stdout, "HTTP 403")
            return sync_roadmap.subprocess.CompletedProcess(args, returncode, stdout, "")

        original = sync_roadmap.subprocess.run
        sync_roadmap.subprocess.run = run
        self.addCleanup(setattr, sync_roadmap.subprocess, "run", original)

    def pages(self):
        """13 pages as `gh api --paginate` prints them: 1,250 issues and 40
        pull requests, 100 a page, the last one short."""
        items, issue_numbers = [], []
        for n in range(1, 1291):
            if n % 32 == 0 and len(items) - len(issue_numbers) < 40:
                items.append(rest_issue(n, f"[M1-04] pr {n}", pr=True))
            else:
                title = "[M0-01] First task" if n == 1290 else f"Issue {n}"
                items.append(rest_issue(n, title, state="closed", reason="completed"))
                issue_numbers.append(n)
        pages = [items[i:i + 100] for i in range(0, len(items), 100)]
        # Pages follow each other directly or after a newline.
        text = "".join(json.dumps(page) + ("\n" if i % 2 else "") for i, page in enumerate(pages))
        return text, issue_numbers, len(pages)

    def test_reads_every_page_and_drops_pull_requests(self):
        text, expected, page_count = self.pages()
        self.assertEqual(page_count, 13)
        self.assertEqual(len(expected), 1250)
        self.gh_prints(text)
        issues = sync_roadmap.list_issues()
        self.assertEqual([i["number"] for i in issues], expected)
        self.assertNotIn("--limit", self.calls[0])
        self.assertIn("--paginate", self.calls[0])
        self.assertIn("state=all&sort=created&direction=asc", " ".join(self.calls[0]))

    def test_a_task_whose_issue_is_on_the_last_page_still_ticks(self):
        text, _, _ = self.pages()
        self.gh_prints(text)
        can_write = sync_roadmap.writers(lambda login: "admin")
        by_id = sync_roadmap.issues_by_id(sync_roadmap.list_issues(), can_write)
        roadmap = "- [ ] **M0-01** First task\n- [ ] **M1-04** Sync\n"
        new, changes = sync_roadmap.sync(roadmap, by_id)
        # The pull requests titled [M1-04] count for nothing.
        self.assertEqual(changes, ["M0-01: ticked"])
        self.assertEqual(new, "- [x] **M0-01** First task\n- [ ] **M1-04** Sync\n")

    def test_maps_to_the_shape_gh_issue_list_gave(self):
        self.assertEqual(
            sync_roadmap.from_rest(rest_issue(7, "[M1-04] Sync", "helper", "closed", "completed")),
            issue(7, "[M1-04] Sync", "helper", "CLOSED", "COMPLETED"),
        )
        self.assertEqual(sync_roadmap.from_rest(rest_issue(8, "[M1-04] Sync")),
                         issue(8, "[M1-04] Sync", "maintainer", "OPEN", ""))
        for reason, want in [("not_planned", "NOT_PLANNED"), ("reopened", "REOPENED"),
                             ("duplicate", "DUPLICATE")]:
            mapped = sync_roadmap.from_rest(rest_issue(9, "x", state="closed", reason=reason))
            self.assertEqual(mapped["stateReason"], want)
        # REOPENED and DUPLICATE leave the box as it is.
        self.assertEqual(sync_roadmap.wanted_box("x", ("CLOSED", "DUPLICATE")), "x")
        self.assertEqual(sync_roadmap.wanted_box(" ", ("CLOSED", "REOPENED")), " ")

    def test_bot_and_deleted_authors_stay_untrusted(self):
        asked = []
        can_write = sync_roadmap.writers(lambda login: asked.append(login) or "admin")
        for item in [rest_issue(1, "[M1-04] x", "github-actions[bot]"),
                     rest_issue(2, "[M1-04] x", None)]:
            self.assertFalse(can_write(sync_roadmap.author_login(sync_roadmap.from_rest(item))))
        self.assertEqual(asked, [])

    def test_empty_last_page_and_a_repeated_issue_are_fine(self):
        page = [rest_issue(1, "[M1-04] x"), rest_issue(2, "y")]
        self.gh_prints(json.dumps(page) + json.dumps([page[1]]) + "[]\n")
        # An issue repeated across pages is kept once.
        self.assertEqual([i["number"] for i in sync_roadmap.list_issues()], [1, 2])

    def test_a_failure_on_any_page_stops_the_run(self):
        # A partial list would close the sync PR and make --apply create
        # every issue again.
        self.gh_prints(json.dumps([rest_issue(1, "[M1-04] x")]), returncode=1)
        with self.assertRaises(sync_roadmap.subprocess.CalledProcessError):
            sync_roadmap.list_issues()

    def test_an_error_object_instead_of_a_page_stops_the_run(self):
        self.gh_prints('{"message": "API rate limit exceeded"}')
        with self.assertRaises(RuntimeError):
            sync_roadmap.list_issues()

    def test_ignored_issues_are_returned_and_still_reported(self):
        can_write = sync_roadmap.writers(lambda login: {"maintainer": "admin"}.get(login, "read"))
        issues = [issue(5, "[M3-02] x", "former"), issue(3, "[M3-02] y", "maintainer")]
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            trusted, ignored = sync_roadmap.split_roadmap_issues(issues, can_write)
        self.assertEqual([(t, i["number"]) for t, i in trusted], [("M3-02", 3)])
        self.assertEqual([(t, i["number"]) for t, i in ignored], [("M3-02", 5)])
        self.assertIn("ignored #5", err.getvalue())
        # The sync leaves a box with only an ignored issue as it is.
        with contextlib.redirect_stderr(io.StringIO()):
            by_id = sync_roadmap.issues_by_id(issues[:1], can_write)
        self.assertEqual(sync_roadmap.sync("- [x] **M3-02** t\n", by_id)[1], [])


class WorkflowGateTest(unittest.TestCase):
    """#1384: an issue event starts the jobs only for a writer's issue."""

    GATE = ("contains(fromJSON('[\"OWNER\",\"MEMBER\",\"COLLABORATOR\"]'), "
            "github.event.issue.author_association)")

    def test_both_jobs_need_a_trusted_association_on_issue_events(self):
        workflow = (Path(__file__).resolve().parent.parent
                    / ".github" / "workflows" / "roadmap-sync.yml").read_text(encoding="utf-8")
        ifs = [line.strip() for line in workflow.splitlines() if line.startswith("    if: ")]
        self.assertEqual(len(ifs), 2, ifs)
        for line in ifs:
            self.assertIn(f"(startsWith(github.event.issue.title, '[') && {self.GATE})", line)
            self.assertIn("github.event_name != 'issues' || (", line)
        for outsider in ("NONE", "CONTRIBUTOR", "FIRST_TIME_CONTRIBUTOR"):
            self.assertNotIn(f'"{outsider}"', workflow)


if __name__ == "__main__":
    unittest.main()
