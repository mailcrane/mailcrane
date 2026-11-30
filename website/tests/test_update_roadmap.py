"""Tests for the roadmap page built from the app board (#1065, spec #1062 part 2)."""

import re
import shutil
import subprocess
import tempfile
import unittest
from datetime import datetime, timezone
from pathlib import Path

from scripts.update_roadmap import build_snapshot

NOW = datetime(2026, 11, 30, 5, 0, tzinfo=timezone.utc)
SITE = Path(__file__).resolve().parents[1]


def item(number, title, status, state="OPEN", labels=(), closed=None, phase=None, kind="Issue", repo="mailcrane/mailcrane", reason=None):
    values = [{"name": status, "field": {"name": "Status"}}]
    if phase:
        values.append({"name": phase, "field": {"name": "Phase"}})
    return {
        "content": {
            "__typename": kind, "number": number, "title": title, "state": state, "stateReason": reason, "closedAt": closed,
            "url": f"https://github.com/{repo}/issues/{number}",
            "repository": {"nameWithOwner": repo},
            "labels": {"nodes": [{"name": name} for name in labels]},
        },
        "fieldValues": {"nodes": values},
    }


def numbers(snapshot, column_id):
    column = next(c for c in snapshot["columns"] if c["id"] == column_id)
    return [entry["number"] for group in column["groups"] for entry in group["items"]]


class BoardSnapshotTests(unittest.TestCase):
    def test_four_columns_from_the_board_statuses(self):
        snapshot = build_snapshot([
            item(1, "Backlog thing", "Backlog"), item(2, "Ready thing", "Ready"),
            item(3, "Building", "In progress"), item(4, "Reviewing", "In review"), item(5, "In QA", "QA"),
            item(6, "Shipped", "Done", state="CLOSED", closed="2026-11-29T10:00:00Z"),
        ], NOW)
        self.assertEqual([c["title"] for c in snapshot["columns"]], ["Planned", "Being built", "Testing", "Done"])
        self.assertEqual(numbers(snapshot, "planned"), [1, 2])
        self.assertEqual(numbers(snapshot, "building"), [3])
        self.assertEqual(numbers(snapshot, "testing"), [4, 5])
        self.assertEqual(numbers(snapshot, "done"), [6])
        self.assertEqual(snapshot["columns"][0]["line"], "On the list. Not started yet.")

    def test_never_shown(self):
        snapshot = build_snapshot([
            item(10, "A pull request", "In review", kind="PullRequest"),
            item(11, "Crash on open", "Ready", labels=["bug"]),
            item(12, "Unfixed hole", "In progress", labels=["security", "bug"]),
            item(14, "Ask mailbot.review", "Ready"),
            item(21, "[M7-03] iOS app shell", "Ready"),
            item(22, "[P-02] Launch checklist", "Ready"),
            item(15, "Fleet pipeline: rules", "Ready"),
            item(16, "Debug-only load delay", "Ready"),
            item(17, "QA-3: batch tests", "Ready"),
            item(18, "Elsewhere", "Ready", repo="someone/else"),
            item(20, "Fixed hole", "Done", state="CLOSED", labels=["security"], closed="2026-11-29T10:00:00Z"),
        ], NOW)
        shown = [n for c in snapshot["columns"] for n in numbers(snapshot, c["id"])]
        self.assertEqual(shown, [20], "only the closed security issue may show, in Done")

    def test_lead_decisions_show_release_work(self):
        # The lead (#1137): needs-human and security features show; only an open security bug hides; area:ci shows.
        snapshot = build_snapshot([
            item(44, "Gmail: OAuth and labels", "Ready", labels=["needs-human"]),
            item(254, "Settings backup", "Ready", labels=["security"]),
            item(70, "Release builds signed in CI", "Ready", labels=["area:ci", "needs-human"]),
        ], NOW)
        self.assertEqual(numbers(snapshot, "planned"), [44, 70, 254])

    def test_closed_with_no_status_reaches_done(self):
        bare = item(95, "Shipped off-board", "Ready", state="CLOSED", closed="2026-11-29T00:00:00Z", reason="COMPLETED")
        bare["fieldValues"] = {"nodes": []}
        self.assertEqual(numbers(build_snapshot([bare], NOW), "done"), [95])

    def test_phase_codes_read_as_names(self):
        snapshot = build_snapshot([item(96, "Rules", "Ready", phase="M4"), item(97, "Later", "Ready", phase="M8"),
                                   item(98, "Much later", "Ready", phase="post-1.0")], NOW)
        planned = next(c for c in snapshot["columns"] if c["id"] == "planned")
        self.assertEqual([g["phase"] for g in planned["groups"]], ["Everyday features", "After 1.0"])

    def test_fleet_label_alone_doesnt_hide(self):
        # Most app issues are labelled fleet because the fleet filed them; fleet work lives on another board.
        snapshot = build_snapshot([item(30, "Templates", "Ready", labels=["fleet", "agent-ready"])], NOW)
        self.assertEqual(numbers(snapshot, "planned"), [30])

    def test_done_keeps_only_the_last_30_days(self):
        snapshot = build_snapshot([
            item(40, "Recent", "Done", state="CLOSED", closed="2026-11-20T00:00:00Z"),
            item(41, "Old", "Done", state="CLOSED", closed="2026-10-01T00:00:00Z"),
            item(42, "Closed but not moved", "In review", state="CLOSED", closed="2026-11-29T00:00:00Z"),
        ], NOW)
        self.assertEqual(numbers(snapshot, "done"), [40, 42])
        self.assertEqual(numbers(snapshot, "testing"), [])

    def test_titles_lose_prefixes_and_group_by_phase(self):
        snapshot = build_snapshot([
            item(50, "[M4-02] Rules", "Ready", phase="M4"),
            item(51, "(feat) About screen", "Ready", phase="post-1.0"),
            item(52, "No phase", "Ready"),
            item(53, "Earlier", "Ready", phase="M3"),
        ], NOW)
        planned = next(c for c in snapshot["columns"] if c["id"] == "planned")
        self.assertEqual([g["phase"] for g in planned["groups"]], ["Providers & sign-in", "Everyday features", "After 1.0", "Not scheduled yet"])
        titles = [e["title"] for g in planned["groups"] for e in g["items"]]
        self.assertIn("Rules", titles)
        self.assertIn("About screen", titles)


class SelfReviewTests(unittest.TestCase):
    def test_closed_as_not_planned_or_duplicate_is_not_done(self):
        snapshot = build_snapshot([
            item(60, "OpenPGP", "Done", state="CLOSED", closed="2026-11-29T00:00:00Z", reason="NOT_PLANNED"),
            item(61, "Same as 60", "Done", state="CLOSED", closed="2026-11-29T00:00:00Z", reason="DUPLICATE"),
            item(62, "Shipped", "Done", state="CLOSED", closed="2026-11-29T00:00:00Z", reason="COMPLETED"),
            item(63, "Dropped in review", "In review", state="CLOSED", closed="2026-11-29T00:00:00Z", reason="NOT_PLANNED"),
        ], NOW)
        self.assertEqual(numbers(snapshot, "done"), [62])
        self.assertEqual(numbers(snapshot, "testing"), [])

    def test_ios_and_launch_phases_never_show(self):
        snapshot = build_snapshot([item(70, "iOS app", "Ready", phase="M7"), item(71, "Launch check", "Ready", phase="P"),
                                   item(72, "Android thing", "Ready", phase="M4")], NOW)
        self.assertEqual(numbers(snapshot, "planned"), [72])

    def test_qa_tooling_and_null_nodes(self):
        snapshot = build_snapshot([None, item(80, "QA tooling: forget bodies", "Done", state="CLOSED", closed="2026-11-29T00:00:00Z"),
                                   item(81, "Templates", "Ready")], NOW)
        self.assertEqual([n for c in snapshot["columns"] for n in numbers(snapshot, c["id"])], [81])

    def test_columns_carry_the_sites_pill_style(self):
        snapshot = build_snapshot([], NOW)
        self.assertEqual([c["tag"] for c in snapshot["columns"]], ["stage-later", "stage-now", "stage-next", "stage-done"])

    def test_phases_sort_earliest_first(self):
        snapshot = build_snapshot([item(90, "Late", "Done", state="CLOSED", closed="2026-11-29T00:00:00Z", phase="post-1.0"),
                                   item(91, "Early", "Done", state="CLOSED", closed="2026-11-29T00:00:00Z", phase="M2")], NOW)
        done = next(c for c in snapshot["columns"] if c["id"] == "done")
        self.assertEqual([g["phase"] for g in done["groups"]], ["Send mail", "After 1.0"])


class NoJavaScriptTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which("zola"), "Zola isn't installed")
    def test_the_page_is_plain_html_with_no_outside_hosts(self):
        with tempfile.TemporaryDirectory() as out:
            done = subprocess.run(["zola", "build", "--output-dir", out, "--force"], cwd=SITE,
                                  capture_output=True, text=True, check=False)
            self.assertEqual(done.returncode, 0, done.stderr)
            html = (Path(out) / "roadmap" / "index.html").read_text(encoding="utf-8")
        main = re.search(r"<main\b.*?</main>", html, re.S | re.I)
        self.assertIsNotNone(main)
        self.assertNotRegex(main.group(0), r"(?i)<script", "the roadmap's content runs no script")
        # Every src and href, quoted or not (the HTML is minified), is GitHub or this site.
        hosts = set(re.findall(r'(?i)(?:src|href)=["\']?https?://([^/"\'\s>]+)', html))
        self.assertTrue(hosts <= {"github.com", "mailcrane.app"}, hosts)


if __name__ == "__main__":
    unittest.main()
