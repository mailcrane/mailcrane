import contextlib
import io
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import roadmap_to_issues  # noqa: E402
import sync_roadmap  # noqa: E402

REAL_WRITERS = sync_roadmap.writers

ROADMAP = (
    "# Roadmap\n"
    "## M3 Polish\n"
    "- [ ] **M3-01** Dark mode\n"
    "- [ ] **M3-02** Swipe actions\n"
    "- [x] **M3-03** Widgets\n"
)


def issue(number, title, author, state="OPEN", reason=""):
    return {"number": number, "title": title, "state": state, "stateReason": reason,
            "author": {"login": author}}


class HoldTest(unittest.TestCase):
    """#1384: --apply never opens a task's issue while an open "[ID]" issue
    it ignored exists; it names that issue instead."""

    def run_main(self, issues, apply=True):
        """Run main() on ROADMAP with `issues` as the repo's issues; return
        (stdout, the titles `gh issue create` was called with)."""
        return self.run_main_with(lambda: issues, apply)

    def run_main_with(self, list_issues, apply=True):
        """run_main, with `list_issues` answering each read of the issues."""
        created = []
        self.create_args = []
        self.milestones = getattr(self, "milestones", "m3\n")

        def gh(*args, capture=False):
            if args[:2] == ("issue", "create"):
                created.append(args[args.index("--title") + 1])
                self.create_args.append(args)
            if args[:2] == ("label", "list"):
                return '[{"name": "%s"}]' % '"}, {"name": "'.join(roadmap_to_issues.LABELS)
            return self.milestones if capture else None

        def permission(login):
            return {"maintainer": "admin", "former": "read"}.get(login, "none")

        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "ROADMAP.md"
            path.write_text(ROADMAP, encoding="utf-8")
            patches = [
                (roadmap_to_issues, "ROADMAP", path),
                (roadmap_to_issues, "gh", gh),
                (sync_roadmap, "list_issues", list_issues),
                (sync_roadmap, "writers", lambda: REAL_WRITERS(permission)),
                (sys, "argv", ["roadmap_to_issues.py"] + (["--apply"] if apply else [])),
            ]
            for module, name, value in patches:
                self.addCleanup(setattr, module, name, getattr(module, name))
                setattr(module, name, value)
            out = io.StringIO()
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
                roadmap_to_issues.main()
        return out.getvalue(), created

    def test_a_task_gets_its_milestone_not_an_mn_label(self):
        """#1079: the mN labels are gone; the milestone carries it."""
        _, created = self.run_main([])
        self.assertEqual(len(created), 2)
        for args in self.create_args:
            self.assertEqual(args[args.index("--milestone") + 1], "m3")
            labels = [args[i + 1] for i, a in enumerate(args) if a == "--label"]
            self.assertNotIn("m3", labels)
        self.assertFalse([n for n in roadmap_to_issues.LABELS if n[:1] == "m" and n[1:].isdigit()])
        tasks = roadmap_to_issues.parse_roadmap("## M8 Later\n- [ ] **M8-01** Something\n## Before launch\n- [ ] **P-01** Check\n")
        self.assertIn("post-1.0", tasks[0]["labels"])
        self.assertNotIn("m8", tasks[0]["labels"])
        self.assertEqual(tasks[1]["labels"], ["pre-launch"])

    def test_apply_skips_a_task_whose_milestone_is_missing(self):
        """No mN label to fall back on: an issue without its milestone would lose its stage."""
        self.milestones = "m4\n"
        out, created = self.run_main([])
        self.assertEqual(created, [])
        self.assertIn("skip   [M3-01]: milestone m3 doesn't exist", out)

    def test_an_open_issue_whose_author_lost_access_holds_the_task(self):
        out, created = self.run_main([issue(40, "[M3-02] Swipe actions", "former")])
        self.assertEqual(created, ["[M3-01] Dark mode"])
        self.assertIn(
            "held   [M3-02] #40 by @former (can't write to the repository): close it, "
            "or transfer it to a writer, to create the task's issue", out)

    def test_the_same_issue_closed_as_not_planned_holds_nothing(self):
        out, created = self.run_main(
            [issue(40, "[M3-02] Swipe actions", "former", "CLOSED", "NOT_PLANNED")])
        self.assertEqual(created, ["[M3-01] Dark mode", "[M3-02] Swipe actions"])
        self.assertNotIn("held", out)

    def test_a_trusted_issue_wins_over_an_outsiders(self):
        out, created = self.run_main([
            issue(40, "[M3-02] x", "stranger"),
            issue(41, "[M3-02] Swipe actions", "maintainer", "CLOSED", "NOT_PLANNED"),
        ])
        self.assertEqual(created, ["[M3-01] Dark mode"])
        self.assertIn("skip   [M3-02] already has an issue", out)
        self.assertNotIn("held", out)

    def test_two_ignored_issues_are_both_named_and_nothing_is_created(self):
        out, created = self.run_main([
            issue(40, "[M3-02] x", "stranger"),
            issue(42, "[M3-02] y", "former"),
        ])
        self.assertEqual(created, ["[M3-01] Dark mode"])
        self.assertIn("held   [M3-02] #40 by @stranger", out)
        self.assertIn("held   [M3-02] #42 by @former", out)

    def test_the_dry_run_shows_the_hold_and_creates_nothing(self):
        out, created = self.run_main([issue(40, "[M3-02] x", "stranger")], apply=False)
        self.assertEqual(created, [])
        self.assertIn("held   [M3-02] #40 by @stranger", out)
        self.assertIn("issue  [M3-01] Dark mode", out)

    def test_the_dry_run_lists_every_task_when_it_cant_read_the_issues(self):
        def fail():
            raise RuntimeError("no push access")

        out, created = self.run_main_with(fail, apply=False)
        self.assertEqual(created, [])
        self.assertIn("can't read the issues", out)
        self.assertIn("issue  [M3-02] Swipe actions", out)

    def test_apply_reads_twice_so_an_issue_one_read_skipped_still_counts(self):
        # A delete during the first read shifted the trusted [M3-02] issue
        # past a page boundary; the second read sees it.
        reads = iter([[], [issue(41, "[M3-02] Swipe actions", "maintainer")]])
        out, created = self.run_main_with(lambda: next(reads))
        self.assertEqual(created, ["[M3-01] Dark mode"])
        self.assertIn("skip   [M3-02] already has an issue", out)

    def test_the_held_line_names_a_repeated_issue_once(self):
        out, _ = self.run_main([issue(40, "[M3-02] x", "stranger"), issue(40, "[M3-02] x", "stranger")])
        self.assertEqual(out.count("#40"), 1)

    def test_the_dry_run_lists_every_task_when_gh_prints_no_json(self):
        def not_json():
            raise ValueError("Expecting value: line 1 column 1 (char 0)")

        out, created = self.run_main_with(not_json, apply=False)
        self.assertEqual(created, [])
        self.assertIn("can't read the issues", out)

    def test_apply_stops_when_it_cant_read_the_issues(self):
        def fail():
            raise RuntimeError("no push access")

        with self.assertRaises(RuntimeError):
            self.run_main_with(fail)


if __name__ == "__main__":
    unittest.main()
