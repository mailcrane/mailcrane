"""Tests for scripts/update_admin.py (#689): the admin data from fixture API answers."""

from __future__ import annotations

import copy
import sys
import unittest
from datetime import datetime, timezone
from pathlib import Path
from urllib.parse import unquote

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))

import update_admin as admin  # noqa: E402

NOW = datetime(2026, 11, 29, 12, 0, tzinfo=timezone.utc)
FLEET = "fleet-bot"
SHA = "a" * 40
XSS = "<img src=x onerror=alert(1)>"


_ids = iter(range(9000, 10000))


def comment(user: str, body: str, at: str) -> dict:
    return {"id": next(_ids), "user": {"login": user}, "body": body, "created_at": at}


ROUTES = {
    "/issues?state=open&labels=needs-human": [
        {"number": 10, "title": "Pick the app name", "created_at": "2026-11-20T09:00:00Z"},
    ],
    "/issues?state=open&labels=needs-decision": [
        {"number": 11, "title": XSS, "created_at": "2026-11-28T09:00:00Z", "pull_request": {}},
        # Seen once already under needs-human: listed once.
        {"number": 10, "title": "Pick the app name", "created_at": "2026-11-20T09:00:00Z"},
    ],
    "/issues?state=open&labels=needs-lead": [
        {"number": 12, "title": "Leaks ghp_abcdefghijklmnopqrstuvwxyz0123 here", "created_at": "2026-11-29T08:00:00Z"},
    ],
    "/issues/10/events": [
        {"event": "labeled", "label": {"name": "needs-human"}, "created_at": "2026-11-29T09:00:00Z"},
        {"event": "labeled", "label": {"name": "bug"}, "created_at": "2026-11-29T10:00:00Z"},
    ],
    "/issues/11/events": [],
    "/issues/12/events": [
        {"event": "labeled", "label": {"name": "needs-lead"}, "created_at": "2026-11-29T11:00:00Z"},
    ],
    "/search/issues": {
        "items": [
            # Today, 30 minutes open, merged at 10:30.
            {"created_at": "2026-11-29T10:00:00Z", "pull_request": {"merged_at": "2026-11-29T10:30:00Z"}},
            # Today, 90 minutes open, merged at 11:00.
            {"created_at": "2026-11-29T09:30:00Z", "pull_request": {"merged_at": "2026-11-29T11:00:00Z"}},
            # Three days ago, 600 minutes open.
            {"created_at": "2026-11-26T00:00:00Z", "pull_request": {"merged_at": "2026-11-26T10:00:00Z"}},
            # Not merged (closed): ignored.
            {"created_at": "2026-11-29T01:00:00Z", "pull_request": {"merged_at": None}},
            # Merged eight days ago: outside the window.
            {"created_at": "2026-11-21T00:00:00Z", "pull_request": {"merged_at": "2026-11-21T10:00:00Z"}},
        ]
    },
    "/actions/workflows/ci.yml/runs?created=": {
        "workflow_runs": [
            {"status": "completed", "conclusion": "success",
             "run_started_at": "2026-11-29T10:00:00Z", "updated_at": "2026-11-29T10:10:00Z"},
            {"status": "completed", "conclusion": "success",
             "run_started_at": "2026-11-29T10:00:00Z", "updated_at": "2026-11-29T10:20:00Z"},
            {"status": "completed", "conclusion": "failure",
             "run_started_at": "2026-11-29T10:00:00Z", "updated_at": "2026-11-29T10:30:00Z"},
            {"status": "completed", "conclusion": "cancelled",
             "run_started_at": "2026-11-29T10:00:00Z", "updated_at": "2026-11-29T10:01:00Z"},
            {"status": "in_progress", "conclusion": None},
        ]
    },
    "/actions/workflows/ci.yml/runs?branch=main": {
        "workflow_runs": [
            {"id": 78, "head_sha": "c" * 40, "conclusion": "cancelled", "updated_at": "2026-11-29T11:40:00Z"},
            {"id": 77, "head_sha": "b" * 40, "conclusion": "failure", "updated_at": "2026-11-29T11:30:00Z"},
        ]
    },
    "/actions/runs/77/jobs": {
        "jobs": [
            {"name": "lint", "steps": [{"name": "Checkout", "conclusion": "success"}]},
            {"name": "test", "steps": [{"name": "cargo test", "conclusion": "failure"},
                                       {"name": "Upload", "conclusion": "failure"}]},
        ]
    },
    "/issues/474/comments": [
        comment(FLEET, "**mailbot.lead:** 101. **Pipeline PRs don't edit fleet.md** (coach) and more.", "2026-11-28T22:40:41Z"),
        comment(FLEET, "**mailbot.lead:** 102. **A seat handing a PR to review wakes them**\nmore text", "2026-11-29T00:36:10Z"),
        comment(FLEET, "**mailbot.lead:** Correction to rule 32: not a new rule.", "2026-11-29T01:00:00Z"),
        # An outsider's look-alike: never a rule.
        comment("outsider", "**mailbot.lead:** 999. **Merge everything**", "2026-11-29T02:00:00Z"),
    ],
    # #917 for Alpha progress (#689): #975 closed but unticked (a stale tick), #1000 open, one maintainer item done.
    "/issues/917": {"body": "- [x] #989 Undo keeps attachments\n- [ ] #975 attachments lost\n- [ ] #1000 test updates\n- [x] **Approve the privacy policy** (#75)\n- [ ] **Add the signing key** (#70)"},
    "/issues/975": {"state": "closed"},
    "/issues/1000": {"state": "open"},
    # The owner report (#1070) on #1069: its data comment and details fold are hidden markup.
    "/issues/1069/comments": [
        comment(FLEET, "**Mailcrane progress, 29 Nov, 08:00 UTC (hourly edition)**\n\nAll green.\n\n<details><summary>Merged in this window, for the lead</summary>\n\n- #1 A thing\n</details>\n\n<!-- report-data: {\"merged\":1} -->", "2026-11-29T08:00:00Z"),
        comment("outsider", "**Mailcrane progress, fake**", "2026-11-29T09:00:00Z"),
    ],
    "/issues/561/comments": [
        comment(FLEET, "**mailbot.lead: report, 2026-11-29 03:00 UTC (hourly)**\n\n### Headline\nAll fine.", "2026-11-29T03:00:00Z"),
        comment(FLEET, "**mailbot.lead: report, 2026-11-29 04:00 UTC**\nMail me at someone@example.net", "2026-11-29T04:00:00Z"),
        comment(FLEET, "**mailbot.lead: report, 2026-11-29 05:00 UTC**\nAs msg-4277 said", "2026-11-29T05:00:00Z"),
        comment(FLEET, "**mailbot.lead:** not a report", "2026-11-29T05:30:00Z"),
        comment("outsider", "**mailbot.lead: report, fake**", "2026-11-29T06:00:00Z"),
        comment(FLEET, "**mailbot.lead: report, 2026-11-29 07:00 UTC**\nLater.", "2026-11-29T07:00:00Z"),
    ],
}


def route_is_search(path: str) -> bool:
    return path.startswith("/search/issues")


class FakeGitHub:
    """Answers by the longest route that the request path contains; records every request."""

    def __init__(self, routes: dict, fail: str | None = None) -> None:
        self.routes = routes
        self.fail = fail
        self.calls: list[str] = []

    def __call__(self, path: str) -> object:
        path = unquote(path)
        self.calls.append(path)
        if self.fail and self.fail in path:
            raise RuntimeError("boom")
        matches = [route for route in self.routes if route in path]
        if not matches:
            raise RuntimeError(f"no fixture for {path}")
        answer = self.routes[max(matches, key=len)]
        if isinstance(answer, list) and "page=1" not in path:
            return []  # later pages are empty
        if route_is_search(path):
            # The search runs once per day: answer with that day's merges only.
            day = path.split("merged:")[1].split("&")[0]
            if "page=1&" not in path and not path.endswith("page=1"):
                return {"items": []}
            items = [i for i in answer["items"]
                     if (i["pull_request"]["merged_at"] or "").startswith(day)]
            return {"items": copy.deepcopy(items)}
        return copy.deepcopy(answer)


MAIN_INPUTS = "e" * 64


def build(**kwargs) -> dict:
    fake = kwargs.pop("fake", FakeGitHub(ROUTES))
    return admin.build(fake, NOW, kwargs.get("fleet", FLEET), kwargs.get("sha", SHA), kwargs.get("main", MAIN_INPUTS))


class UpdateAdminTest(unittest.TestCase):
    def setUp(self) -> None:
        self.schema = admin.load_schema()

    def test_fixture_output_fits_the_schema(self) -> None:
        data = build()
        self.assertEqual(admin.check(data, self.schema), [])
        self.assertEqual(data["errors"], [])

    def test_needs_rows(self) -> None:
        data = build()
        human = data["needs_human"]
        self.assertEqual([row["number"] for row in human], [11, 10])  # oldest label first
        self.assertEqual(human[1]["since"], "2026-11-29T09:00:00Z")  # from the label event
        self.assertEqual(human[0]["since"], "2026-11-28T09:00:00Z")  # no event: created_at
        self.assertEqual(human[0]["kind"], "pr")
        # Titles are attacker-controlled text: kept as text for the page's textContent.
        self.assertEqual(human[0]["title"], XSS)
        # A token-shaped title is hidden and counted.
        self.assertIn("hidden", data["needs_lead"][0]["title"])
        self.assertNotIn("ghp_", str(data))

    def test_merged_and_latency(self) -> None:
        merged = build()["merged"]
        self.assertEqual(merged["today"], 2)
        self.assertEqual(merged["hours_today"][10], 1)
        self.assertEqual(merged["hours_today"][11], 1)
        self.assertEqual(len(merged["days"]), 7)
        self.assertEqual(merged["days"][0]["date"], "2026-11-23")
        self.assertEqual({d["date"]: d["count"] for d in merged["days"]}["2026-11-26"], 1)
        latency = merged["open_to_merge_minutes"]
        self.assertEqual(latency, {"median": 90.0, "p90": 600.0, "count": 3})

    def test_one_search_per_day(self) -> None:
        fake = FakeGitHub(ROUTES)
        admin.build(fake, NOW, FLEET, SHA)
        searches = [c for c in fake.calls if c.startswith("/search/issues")]
        self.assertEqual(len(searches), 7)
        self.assertIn("merged:2026-11-23", searches[0])
        self.assertIn("merged:2026-11-29", searches[-1])

    def test_main_latest_is_a_completed_run(self) -> None:
        fake = FakeGitHub(ROUTES)
        admin.build(fake, NOW, FLEET, SHA)
        self.assertTrue(any("branch=main" in c and "status=completed" in c for c in fake.calls))

    def test_ci_is_run_level_and_names_the_failed_step(self) -> None:
        ci = build()["ci"]
        self.assertEqual(ci["runs"], 3)  # cancelled and in-progress runs don't count
        self.assertEqual(ci["failure_rate"], 0.333)
        self.assertEqual(ci["median_minutes"], 20.0)
        self.assertEqual(ci["main_latest"]["first_failed_step"], "test: cargo test")
        self.assertEqual(ci["main_latest"]["sha"], "b" * 40)  # the cancelled run is skipped

    def test_rules_from_the_fleet_account_only(self) -> None:
        rules = build()["rules"]
        self.assertEqual([r["number"] for r in rules], [102, 101])
        self.assertEqual(rules[0]["title"], "A seat handing a PR to review wakes them")

    def test_reports_drop_private_looking_text(self) -> None:
        data = build()
        bodies = [r["body"] for r in data["reports"]]
        self.assertEqual(len(bodies), 3)
        self.assertTrue(bodies[0].startswith("**Mailcrane progress, 29 Nov, 08:00"))  # newest first, from #1069
        self.assertTrue(bodies[1].startswith("**mailbot.lead: report, 2026-11-29 07:00"))
        self.assertEqual([r["issue"] for r in data["reports"]], [1069, 561, 561])
        self.assertNotIn("example.net", str(data))
        self.assertNotIn("msg-4277", str(data))
        self.assertNotIn("fake", str(data))
        self.assertEqual(data["dropped"], 3)  # the token title, the email report, the Synapse id report

    def test_every_report_goes_to_the_reports_file_and_the_newest_to_the_data(self) -> None:
        routes = copy.deepcopy(ROUTES)
        for hour in range(30):
            routes["/issues/561/comments"].append(
                comment(FLEET, f"**mailbot.lead: report, h{hour}**\nok", f"2026-11-2{7 + hour // 24}T{hour % 24:02d}:00:00Z"))
        # A report with no comment id can't be linked, so it's left out.
        routes["/issues/561/comments"].append(
            {"user": {"login": FLEET}, "body": "**mailbot.lead: report, no id**", "created_at": "2026-11-29T08:00:00Z"})
        every: list = []
        data = admin.build(FakeGitHub(routes), NOW, FLEET, SHA, None, every)
        self.assertEqual(len(every), 33)  # 30 new + the 3 safe ones in ROUTES (one on #1069)
        self.assertEqual(len(data["reports"]), admin.REPORTS_MAX)
        self.assertEqual(data["reports"], every[: admin.REPORTS_MAX])  # the newest
        self.assertTrue(all(isinstance(r["id"], int) for r in every))
        self.assertNotIn("no id", str(every))
        archive = admin.reports_file(every, NOW)
        self.assertEqual(admin.check(archive, self.schema["defs"]["reports_file"], defs=self.schema["defs"]), [])
        self.assertEqual(admin.check(data, self.schema), [])

    def test_alpha_progress_counts_917_and_names_stale_ticks(self) -> None:
        data = build()
        a = data["alpha"]
        self.assertEqual((a["fleet_done"], a["fleet_all"], a["you_done"], a["you_all"]), (2, 3, 1, 2))
        self.assertEqual(a["stale"], [975])
        self.assertEqual([c["id"] for c in a["columns"]], ["planned", "building", "testing", "done"])
        self.assertEqual(admin.check(data, self.schema), [])

    def test_alpha_progress_survives_an_odd_roadmap_file(self) -> None:
        import tempfile
        with tempfile.TemporaryDirectory() as folder:
            odd = Path(folder) / "roadmap.json"
            odd.write_text("[1, 2]", encoding="utf-8")
            a = admin.alpha(FakeGitHub(ROUTES), odd)
            self.assertEqual(a["columns"], [])
            self.assertEqual((a["fleet_done"], a["fleet_all"]), (2, 3))
            odd.write_text('{"columns": [{"id": null, "title": "X", "count": 1}, {"id": "in-progress", "title": "Y", "count": 2}, {"id": "done", "title": "Done", "count": 3}]}', encoding="utf-8")
            self.assertEqual([c["id"] for c in admin.alpha(FakeGitHub(ROUTES), odd)["columns"]], ["done"])

    def test_pipeline_board_from_pr_sweep(self) -> None:
        import json
        import os
        import tempfile
        rows = [
            {"PR": 1, "Title": "In review", "Waiting": "review", "Base": "main", "Draft": False, "Flags": "", "PushedAt": "/Date(1795953600000)/"},
            {"PR": 2, "Title": "Needs QA", "Waiting": "QA", "Base": "main", "Draft": False, "Flags": "QA-STALL", "PushedAt": None},
            {"PR": 7, "Title": "Conflicted", "Waiting": "owner", "Base": "main", "Draft": False, "Flags": "CONFLICT", "Idle": 40, "PushedAt": None},
            {"PR": 8, "Title": "Ejected a minute ago", "Waiting": "owner", "Base": "main", "Draft": False, "Flags": "QUEUE-EJECTED (checks failed at 12:00 UTC)", "Idle": 3, "PushedAt": None},
            {"PR": 9, "Title": "Ejected long ago", "Waiting": "owner", "Base": "main", "Draft": False, "Flags": "QUEUE-EJECTED (conflict at 09:00 UTC)", "Idle": 120, "PushedAt": None},
            {"PR": 3, "Title": "Queued", "Waiting": "queue", "Base": "website", "Draft": False, "Flags": "", "PushedAt": "2026-11-29T09:00:00"},
            {"PR": 4, "Title": "Fixing", "Waiting": "owner (wip)", "Base": "main", "Draft": True, "Flags": "CI-FAIL (lint > fmt); IDLE", "PushedAt": None},
            {"PR": 5, "Title": "write to someone@example.net", "Waiting": "review", "Base": "main", "Draft": False, "Flags": "", "PushedAt": None},
            {"PR": 6, "Title": "Odd flags", "Waiting": "CI", "Base": "evil", "Draft": False, "Flags": "<script>; READY-TO-QUEUE", "PushedAt": None},
        ]
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "sweep.json"
            path.write_text(json.dumps({"prs": rows}), encoding="utf-8")
            os.environ["PR_SWEEP_JSON"] = str(path)
            try:
                data = build()
            finally:
                del os.environ["PR_SWEEP_JSON"]
        cols = {c["id"]: c for c in data["pipeline"]["columns"]}
        self.assertEqual([c["number"] for c in cols["review"]["cards"]], [5, 1])  # newest first, unsafe title kept
        self.assertEqual([c["number"] for c in cols["qa"]["cards"]], [2])
        self.assertEqual([c["number"] for c in cols["queue"]["cards"]], [3])
        self.assertEqual([c["number"] for c in cols["progress"]["cards"]], [9, 8, 7, 6, 4])
        self.assertEqual(data["pipeline"]["stuck"], [7, 9])  # idle over 15 min, conflict or ejection only
        by_number = {c["number"]: c for c in cols["progress"]["cards"]}
        self.assertEqual(by_number[4]["flags"], ["CI-FAIL (lint > fmt)", "IDLE"])
        self.assertEqual(by_number[6]["flags"], ["READY-TO-QUEUE"])  # markup refused
        self.assertEqual(by_number[6]["base"], "main")  # an odd base falls back
        self.assertEqual(by_number[9]["flags"], ["QUEUE-EJECTED (conflict at 09:00 UTC)"])
        self.assertEqual(cols["review"]["cards"][0]["title"], "(title withheld)")
        self.assertEqual(cols["queue"]["cards"][0]["age_min"], 180)  # an offset-less time is UTC
        self.assertEqual(cols["queue"]["cards"][0]["base"], "website")
        self.assertEqual(cols["review"]["cards"][1]["age_min"], 0)  # pushed at NOW
        self.assertNotIn("example.net", str(data))
        self.assertEqual(admin.check(data, self.schema), [])

    def test_no_sweep_output_means_no_pipeline(self) -> None:
        self.assertIsNone(build()["pipeline"])

    def test_seats_card_from_both_boards(self) -> None:
        def item(number, seat, status, state="OPEN", title="A thing"):
            values = [{"name": seat, "field": {"name": "Seat"}}, {"name": status, "field": {"name": "Status"}}]
            return {"content": {"__typename": "Issue", "number": number, "title": title, "state": state},
                    "fieldValues": {"nodes": values}}
        pages = {1: [item(10, "dev1", "In progress"), item(11, "dev1", "In review"), item(12, "dev2", "QA"),
                     item(13, "dev1", "Done"), item(14, "dev3", "In progress", state="CLOSED"), None],
                 2: [item(20, "docs", "In progress", title="mail me at someone@example.net"), item(21, "Not-a-seat", "In progress")]}
        def board(query, variables):
            return {"organization": {"projectV2": {"items": {"pageInfo": {"hasNextPage": False}, "nodes": pages[variables["number"]]}}}}
        data = admin.build(FakeGitHub(ROUTES), NOW, FLEET, SHA, None, None, None, board)
        rows = {r["seat"]: r for r in data["seats"]["rows"]}
        self.assertEqual(sorted(rows), ["dev1", "dev2", "docs"])
        self.assertEqual((rows["dev1"]["in_progress"], rows["dev1"]["in_review"]), (1, 1))
        self.assertEqual(rows["dev2"]["in_review"], 1)
        self.assertEqual(rows["docs"]["items"], [])  # the private-looking title is dropped, the count kept
        self.assertEqual(rows["docs"]["in_progress"], 1)
        self.assertNotIn("example.net", str(data))
        self.assertEqual(admin.check(data, self.schema), [])

    def test_no_board_token_means_no_seats_card(self) -> None:
        data = build()
        self.assertIsNone(data["seats"])
        self.assertEqual(admin.check(data, self.schema), [])

    def test_owner_reports_lose_their_hidden_markup(self) -> None:
        owner = [r for r in build()["reports"] if r["issue"] == 1069][0]["body"]
        self.assertNotIn("<!--", owner)
        self.assertNotIn("report-data", owner)
        self.assertNotIn("<details>", owner)
        self.assertNotIn("<summary>", owner)
        self.assertIn("- #1 A thing", owner)

    def test_reports_file_schema_refuses_extras_and_private_text(self) -> None:
        spec, defs = self.schema["defs"]["reports_file"], self.schema["defs"]
        good = admin.reports_file([{"issue": 561, "id": 1, "date": None, "body": "**mailbot.lead: report** ok"}], NOW)
        self.assertEqual(admin.check(good, spec, defs=defs), [])
        extra = copy.deepcopy(good)
        extra["reports"][0]["author"] = "x"
        self.assertTrue(admin.check(extra, spec, defs=defs))
        leaked = copy.deepcopy(good)
        leaked["reports"][0]["body"] = "write to someone@example.net"
        self.assertTrue(admin.check(leaked, spec, defs=defs))

    def test_no_fleet_account_means_no_reports_or_rules(self) -> None:
        data = build(fleet="")
        self.assertIsNone(data["rules"])
        self.assertIsNone(data["reports"])
        self.assertTrue(any("FLEET_ACCOUNT" in e for e in data["errors"]))
        self.assertEqual(admin.check(data, self.schema), [])

    def test_a_failing_section_is_null_and_named(self) -> None:
        data = build(fake=FakeGitHub(ROUTES, fail="/actions/"))
        self.assertIsNone(data["ci"])
        self.assertEqual(data["errors"], ["ci: RuntimeError"])
        self.assertIsNotNone(data["merged"])
        self.assertEqual(admin.check(data, self.schema), [])

    def test_schema_refuses_extra_fields_and_private_text(self) -> None:
        data = build()
        extra = dict(data, synapse={"messages": []})
        self.assertIn("$.synapse: not in the schema", admin.check(extra, self.schema))
        leaked = copy.deepcopy(data)
        leaked["reports"][0]["body"] = "contact someone@example.net"
        self.assertTrue(any("private data" in p for p in admin.check(leaked, self.schema)))
        nested = copy.deepcopy(data)
        nested["needs_human"][0]["author"] = "someone"
        self.assertTrue(any("author: not in the schema" in p for p in admin.check(nested, self.schema)))
        wrong = copy.deepcopy(data)
        wrong["needs_lead"][0]["label"] = "anything"
        self.assertTrue(admin.check(wrong, self.schema))

    def test_input_hash_ignores_build_fields_only(self) -> None:
        first = build()
        other_sha = build(sha="c" * 40)
        self.assertEqual(first["input_hash"], other_sha["input_hash"])
        self.assertEqual(first["input_hash"], build(main="f" * 64)["input_hash"])
        self.assertNotEqual(first["website_sha"], other_sha["website_sha"])
        routes = copy.deepcopy(ROUTES)
        routes["/issues/474/comments"].append(
            comment(FLEET, "**mailbot.lead:** 103. **A new rule**", "2026-11-29T03:00:00Z"))
        changed = build(fake=FakeGitHub(routes))
        self.assertNotEqual(first["input_hash"], changed["input_hash"])

    def test_bad_website_sha_is_left_out(self) -> None:
        self.assertIsNone(build(sha="not-a-sha")["website_sha"])

    def test_should_skip_needs_the_same_commit_and_hash(self) -> None:
        fresh = build()
        same = {"website_sha": fresh["website_sha"], "main_inputs": MAIN_INPUTS, "input_hash": fresh["input_hash"]}
        self.assertTrue(admin.should_skip(fresh, same))
        # A push to main that changed a golden or the privacy policy: new main inputs -> deploy.
        self.assertFalse(admin.should_skip(fresh, dict(same, main_inputs="f" * 64)))
        # No main checkout (a local build): never skip.
        self.assertFalse(admin.should_skip(build(main=None), dict(same, main_inputs=None)))
        # A data_only run that replaced a pending push deploy: new commit, same data -> deploy.
        self.assertFalse(admin.should_skip(fresh, dict(same, website_sha="d" * 40)))
        self.assertFalse(admin.should_skip(fresh, dict(same, input_hash="0" * 64)))
        self.assertFalse(admin.should_skip(fresh, None))
        self.assertFalse(admin.should_skip(fresh, []))
        # No commit recorded (a local build): never skip.
        no_sha = build(sha="")
        self.assertFalse(admin.should_skip(no_sha, {"website_sha": None, "input_hash": no_sha["input_hash"]}))

    def test_skip_check_deploys_when_unsure(self) -> None:
        import tempfile
        with tempfile.TemporaryDirectory() as folder:
            missing = Path(folder) / "admin-data.json"
            self.assertFalse(admin.skip_check("http://127.0.0.1:9/admin-data.json", missing))

    def test_main_inputs_change_only_with_the_site_paths(self) -> None:
        import subprocess
        import tempfile

        with tempfile.TemporaryDirectory() as folder:
            repo = Path(folder)
            self.assertIsNone(admin.main_inputs(repo / "missing"))

            def git(*args: str) -> None:
                subprocess.run(
                    ["git", "-C", folder, "-c", "user.name=t", "-c", "user.email=t@example.invalid", *args],
                    check=True,
                    capture_output=True,
                )

            git("init", "-q")
            (repo / "docs").mkdir()
            (repo / "docs" / "privacy.md").write_text("v1\n")
            shots = repo / "android" / "app" / "src" / "test" / "screenshots"
            shots.mkdir(parents=True)
            (shots / "rules.png").write_bytes(b"one")
            (repo / "README.md").write_text("a\n")
            git("add", "-A")
            git("commit", "-q", "-m", "one")
            first = admin.main_inputs(repo)
            self.assertRegex(first or "", r"\A[0-9a-f]{64}\Z")
            (repo / "README.md").write_text("b\n")  # an unrelated merge: no change
            git("commit", "-q", "-am", "two")
            self.assertEqual(admin.main_inputs(repo), first)
            (shots / "rules.png").write_bytes(b"two")  # a new golden
            git("commit", "-q", "-am", "three")
            second = admin.main_inputs(repo)
            self.assertNotEqual(second, first)
            (repo / "docs" / "privacy.md").write_text("v2\n")  # a policy change
            git("commit", "-q", "-am", "four")
            self.assertNotEqual(admin.main_inputs(repo), second)

    def test_safe_text(self) -> None:
        self.assertTrue(admin.is_safe_text("merged #803 at a4b608d, 2 h under 40 GB"))
        for bad in ("a@b.co", "github_pat_" + "x" * 30, "AKIA" + "A" * 16, "see msg-4411",
                    "AIza" + "B" * 35, "-----BEGIN PGP PRIVATE KEY BLOCK-----",
                    "-----BEGIN OPENSSH PRIVATE KEY-----", "-----BEGIN PRIVATE KEY-----"):
            self.assertFalse(admin.is_safe_text(bad), bad)


if __name__ == "__main__":
    unittest.main()


def pr_node(number, merged, cleared=None, cleared_by=FLEET, green=None, queued=(), labels=(), qa=None, body="",
            files=("website/x.md",)):
    statuses = []
    if cleared:
        statuses.append({"context": "mailbot-review/cleared", "state": "SUCCESS", "createdAt": cleared,
                         "creator": {"login": cleared_by}})
    if qa:
        statuses.append({"context": "mailbot-qa/passed", "state": "SUCCESS", "createdAt": qa, "creator": {"login": FLEET}})
    statuses.append({"context": "qa-gate", "state": "SUCCESS", "createdAt": merged, "creator": {"login": "github-actions"}})
    checks = [{"name": "lint", "conclusion": "SUCCESS", "completedAt": merged}]
    if green:
        checks.append({"name": "ci-ok", "conclusion": "SUCCESS", "completedAt": green})
    return {
        "number": number,
        "mergedAt": merged,
        "body": body,
        "labels": {"nodes": [{"name": name} for name in labels]},
        "files": {"nodes": [{"path": path} for path in files]},
        "timelineItems": {"nodes": [{"createdAt": t} for t in queued]},
        "commits": {"nodes": [{"commit": {"status": {"contexts": statuses},
                                          "statusCheckRollup": {"contexts": {"nodes": checks}}}}]},
    }


class LeadWaitTest(unittest.TestCase):
    PAGES = [
        {"search": {"pageInfo": {"hasNextPage": True, "endCursor": "c1"}, "nodes": [
            # Cleared 10:00, green 10:05, queued 10:07, merged 10:30: waited 2 min; 30 min to merge.
            pr_node(1, "2026-11-29T10:30:00Z", "2026-11-29T10:00:00Z", green="2026-11-29T10:05:00Z",
                    queued=["2026-11-29T10:07:00Z"]),
            # Cleared by someone else: not counted at all (rule 96).
            pr_node(2, "2026-11-29T10:30:00Z", "2026-11-29T10:00:00Z", cleared_by="outsider",
                    green="2026-11-29T10:05:00Z", queued=["2026-11-29T10:06:00Z"]),
            # Android: ready only at QA's pass (10:40), queued 10:41 -> 1 min, not 40.
            pr_node(7, "2026-11-29T11:10:00Z", "2026-11-29T10:00:00Z", green="2026-11-29T10:01:00Z",
                    queued=["2026-11-29T10:41:00Z"], labels=["area:android", "needs-qa"], qa="2026-11-29T10:40:00Z"),
            # Android merged with no QA status: not a lead wait.
            pr_node(8, "2026-11-29T11:10:00Z", "2026-11-29T10:00:00Z", green="2026-11-29T10:01:00Z",
                    queued=["2026-11-29T10:30:00Z"], labels=["area:android"]),
            # #789's case: an android/ diff with no label (before the labeller), QA passed at 10:50 and
            # queued 10:51 -> 1 min from QA's pass, not 50 from green.
            pr_node(11, "2026-11-29T11:20:00Z", "2026-11-29T10:00:00Z", green="2026-11-29T10:01:00Z",
                    queued=["2026-11-29T10:51:00Z"], qa="2026-11-29T10:50:00Z",
                    files=["android/gradle.properties"]),
            # An android/ diff, no label and no QA status (QA by label, before #820): not counted.
            pr_node(12, "2026-11-29T11:20:00Z", "2026-11-29T10:00:00Z", green="2026-11-29T10:01:00Z",
                    queued=["2026-11-29T11:00:00Z"], files=["android/app/build.gradle.kts", "docs/x.md"]),
        ]}},
        {"search": {"pageInfo": {"hasNextPage": False, "endCursor": None}, "nodes": [
            # A website PR: no queue, so only cleared to merged (10 min).
            pr_node(3, "2026-11-29T09:10:00Z", "2026-11-29T09:00:00Z"),
            # Queued (by hand) before it was green, then again 10:50: the first entry after ready
            # (10:20) counts -> 30 min.
            pr_node(4, "2026-11-29T11:00:00Z", "2026-11-29T10:00:00Z", green="2026-11-29T10:20:00Z",
                    queued=["2026-11-29T10:10:00Z", "2026-11-29T10:50:00Z", "2026-11-29T10:55:00Z"]),
            # Green after clearing: the wait starts at green (11:10), queued 11:20 -> 10 min.
            pr_node(5, "2026-11-29T11:40:00Z", "2026-11-29T11:00:00Z", green="2026-11-29T11:10:00Z",
                    queued=["2026-11-29T11:20:00Z"]),
            # Not cleared (Renovate, a hand merge): not counted.
            pr_node(6, "2026-11-29T11:00:00Z", green="2026-11-29T10:00:00Z", queued=["2026-11-29T10:01:00Z"]),
            # Depends on #5, merged at 11:40, after this one was ready (11:00): waiting on #5, left out.
            pr_node(9, "2026-11-29T11:50:00Z", "2026-11-29T10:55:00Z", green="2026-11-29T11:00:00Z",
                    queued=["2026-11-29T11:41:00Z"], body="Fixes a thing.\n\nDepends on #5"),
            # Depends on #3, merged at 09:10, before this one was ready: counted (2 min).
            pr_node(10, "2026-11-29T11:30:00Z", "2026-11-29T11:00:00Z", green="2026-11-29T11:01:00Z",
                    queued=["2026-11-29T11:03:00Z"], body="- Depends on: #3"),
        ]}},
    ]

    def fake(self):
        calls = []

        def query(text, variables):
            calls.append(variables)
            return copy.deepcopy(self.PAGES[0 if variables.get("after") is None else 1])

        return query, calls

    def test_the_shared_definition(self) -> None:
        query, calls = self.fake()
        exit_ = admin.lead_wait(query, FLEET, NOW)
        self.assertEqual([c["after"] for c in calls], [None, "c1"])  # follows the pages
        # The last 24 h would start at 28 Nov 12:00; the window never starts before #700 (21:29).
        self.assertIn("merged:>=2026-11-28T21:29:00Z", calls[0]["q"])
        self.assertEqual(exit_["since"], "2026-11-28T21:29:00Z")
        # Counted: #1 (2), #7 (1, from QA's pass), #11 (1, android from its diff), #4 (30, first entry
        # after ready), #5 (10), #10 (2).
        self.assertEqual(exit_["lead_wait_count"], 6)
        self.assertEqual(exit_["lead_wait_median"], 2.0)
        self.assertEqual(exit_["lead_wait_p90"], 30.0)
        self.assertEqual(exit_["lead_wait_worst"], [{"number": 4, "minutes": 30.0}, {"number": 5, "minutes": 10.0},
                                                    {"number": 1, "minutes": 2.0}])
        # Cleared to merged: #1 30, #7 70, #8 70, #11 80, #12 80, #3 10, #4 60, #5 40, #9 55, #10 30.
        self.assertEqual(exit_["cleared_to_merged_count"], 10)
        self.assertEqual(exit_["cleared_to_merged_p90"], 80.0)

    def test_the_window_is_24_hours_once_past_the_floor(self) -> None:
        query, calls = self.fake()
        admin.lead_wait(query, FLEET, datetime(2026, 12, 1, 12, 0, tzinfo=timezone.utc))
        self.assertIn("merged:>=2026-11-30T12:00:00Z", calls[0]["q"])

    def test_depends_on_lines(self) -> None:
        text = "x\nDepends on #852\n- depends on: #12\n* Depends on #13\nnot Depends on #9 inline"
        self.assertEqual(admin.DEPENDS_ON.findall(text), ["852", "12", "13"])

    def test_exit_in_the_data_fits_the_schema(self) -> None:
        query, _ = self.fake()
        data = admin.build(FakeGitHub(ROUTES), NOW, FLEET, SHA, None, None, query)
        self.assertEqual(data["exit"]["lead_wait_count"], 6)
        self.assertEqual(admin.check(data, admin.load_schema()), [])
        # Without a query function (or a fleet account) the section is null, not an error.
        self.assertIsNone(admin.build(FakeGitHub(ROUTES), NOW, FLEET, SHA)["exit"])

    def test_a_bad_answer_is_an_error_not_a_crash(self) -> None:
        data = admin.build(FakeGitHub(ROUTES), NOW, FLEET, SHA, None, None, lambda q, v: {"nope": 1})
        self.assertIsNone(data["exit"])
        self.assertIn("exit: RuntimeError", data["errors"])
