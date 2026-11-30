#!/usr/bin/env python3
"""Write static/admin-data.json: the data behind /admin (#689).

Built in the website build and deployed with the site, never committed
(plan: website/plans/689-admin.md). The page reads this one same-origin file
instead of calling GitHub from the browser.

Everything here is already public on GitHub, but the file is public too, so it
holds only the fields in data/admin-schema.json:
- numbers, states, label names, run timings, SHAs and timestamps;
- PR and issue titles (attacker-controlled text: the page shows them with
  textContent only);
- report bodies from #1069 (the owner report, #1070) and the older #561, and
  rule lines from #474, written by the fleet account only (FLEET_ACCOUNT).
Never other bodies or comments, emails, review text, or anything from Synapse,
Claude Docs or seat memory. Any text with an email address, a token-shaped
string or a Synapse message id is dropped, and the drop is counted.

The pipeline board and the blocked-PR counts come later, from
`pr-sweep.ps1 -Out json -NoBoard` (#852), so the rules live in one place.
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import subprocess
import sys
from datetime import datetime, timedelta, timezone
from pathlib import Path
from statistics import median
from typing import Callable
from urllib.error import HTTPError, URLError
from urllib.parse import quote
from urllib.request import Request, urlopen

REPOSITORY = "mailcrane/mailcrane"
API = "https://api.github.com"
ROOT = Path(__file__).resolve().parents[1]
OUTPUT = ROOT / "static" / "admin-data.json"
# Every report, loaded only when the page asks for older ones (#660).
REPORTS_OUTPUT = ROOT / "static" / "admin-reports.json"
SCHEMA_FILE = ROOT / "data" / "admin-schema.json"
# The roadmap snapshot the site is built from (update_roadmap.py, #1065): its column counts.
ROADMAP_FILE = ROOT / "data" / "roadmap.json"
ALPHA_ISSUE = 917
# The Seats card (#689): the app board and the fleet board (board-setup.ps1 made it project 2).
BOARDS = (1, 2)
SEAT_STATUSES = ("In progress", "In review", "QA")
# The pipeline board (#689, #852): pr-sweep.ps1 -Out json -NoBoard, run by an earlier step of the website
# build, writes its rows to the file this names; the rules stay in one place (pr-sweep).
SWEEP_FILE_ENV = "PR_SWEEP_JSON"
PIPELINE_COLUMNS = (("progress", "In progress"), ("review", "Review"), ("qa", "QA"), ("queue", "Merge queue"))
STUCK_MINUTES = 15
FLAG = re.compile(r"[A-Z][A-Z-]{1,30}( \([^()]{0,40}\))?")
BOARD_QUERY = """
query($org: String!, $number: Int!, $after: String) {
  organization(login: $org) {
    projectV2(number: $number) {
      items(first: 100, after: $after) {
        pageInfo { hasNextPage endCursor }
        nodes {
          content { __typename ... on Issue { number title state } ... on PullRequest { number title state } }
          fieldValues(first: 20) {
            nodes { ... on ProjectV2ItemFieldSingleSelectValue { name field { ... on ProjectV2FieldCommon { name } } } }
          }
        }
      }
    }
  }
}
"""
CHECKBOX = re.compile(r"^\s*[-*]\s+\[([ xX])\]\s+(.*)$")
# The website build's sparse checkout of main (privacy policy and screenshot goldens).
MAIN_CHECKOUT = ROOT / ".policy"
# The paths of main that the site is built from (build_privacy.py, export_screens.py).
MAIN_PATHS = ("docs/privacy.md", "android/app/src/test/screenshots")
SCHEMA_VERSION = 1

RULES_ISSUE = 474
REPORTS_ISSUE = 561
REPORT_START = "**mailbot.lead: report"
# The owner report (#1070, pr-sweep -Report) goes on #1069 from 30 Nov; #561 keeps the older history. Each
# issue, with how its reports start.
REPORT_SOURCES = ((1069, "**Mailcrane progress"), (REPORTS_ISSUE, REPORT_START))
# An owner report's hidden parts: its data comment and any LEAD placeholder left in, and the <details> fold
# around the merged list. The page shows report text as plain text, so they'd show as raw markup.
HIDDEN_MARKUP = re.compile(r"<!--.*?-->|</?details>|</?summary>", re.S)
# The data file carries the newest day or so; admin-reports.json has the rest.
REPORTS_MAX = 24
# Pages of 100 comments read from each reports issue: hourly reports fill about 4 days a page.
REPORT_PAGES = 30
# "**mailbot.lead:** 102. **A seat handing a PR ..." (the shape every new rule has used).
RULE = re.compile(r"\A\*\*mailbot\.lead:\*\*\s+(\d{1,4})\.\s+\*\*(.+?)\*\*", re.S)
HUMAN_LABELS = ("needs-human", "needs-decision")
LEAD_LABELS = ("needs-lead",)
NEEDS_MAX = 25

# Text that must never reach the public file (#689 review, point 3).
EMAIL = re.compile(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}")
TOKEN = re.compile(
    r"\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|sk-[A-Za-z0-9_-]{20,}"
    r"|xox[abprs]-[A-Za-z0-9-]{10,}|AKIA[0-9A-Z]{16}|AIza[0-9A-Za-z_-]{35})"
    # Any private key armor, PGP's included ("-----BEGIN PGP PRIVATE KEY BLOCK-----").
    r"|-----BEGIN [A-Z ]*PRIVATE KEY"
)
SYNAPSE_ID = re.compile(r"\bmsg-\d{3,}\b")

Get = Callable[[str], object]
# GraphQL: (query, variables) -> the answer's "data".
Query = Callable[[str, dict], object]

REVIEW_STATUS = "mailbot-review/cleared"
QA_STATUS = "mailbot-qa/passed"
EXIT_HOURS = 24
# The lead-wait window never starts before #700's merge (auto-queue): earlier waits measure a
# process that no longer exists (the coach's definition, 29 Nov 09:01).
EXIT_FLOOR = datetime(2026, 11, 28, 21, 29, tzinfo=timezone.utc)
# A PR's own "Depends on #N" lines: it can't be queued before N merges.
DEPENDS_ON = re.compile(r"(?im)^\s*(?:[-*]\s*)?depends on:?\s*#(\d+)")
LEAD_WAIT_WORST = 3
LEAD_WAIT_QUERY = """
query($q: String!, $after: String) {
  search(query: $q, type: ISSUE, first: 50, after: $after) {
    pageInfo { hasNextPage endCursor }
    nodes {
      ... on PullRequest {
        number
        mergedAt
        body
        labels(first: 30) { nodes { name } }
        files(first: 100) { nodes { path } }
        timelineItems(first: 20, itemTypes: [ADDED_TO_MERGE_QUEUE_EVENT]) {
          nodes { ... on AddedToMergeQueueEvent { createdAt } }
        }
        commits(last: 1) {
          nodes {
            commit {
              status { contexts { context state createdAt creator { login } } }
              statusCheckRollup { contexts(first: 60) { nodes { ... on CheckRun { name conclusion completedAt } } } }
            }
          }
        }
      }
    }
  }
}
"""


def is_safe_text(text: str) -> bool:
    """No email address, token-shaped string or Synapse message id."""
    return not (EMAIL.search(text) or TOKEN.search(text) or SYNAPSE_ID.search(text))


def parse_time(value: object) -> datetime | None:
    if not isinstance(value, str):
        return None
    try:
        return datetime.fromisoformat(value.replace("Z", "+00:00"))
    except ValueError:
        return None


def iso(moment: datetime) -> str:
    return moment.astimezone(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def percentile(values: list[float], fraction: float) -> float | None:
    """Nearest-rank percentile; None for no values."""
    if not values:
        return None
    ordered = sorted(values)
    rank = max(1, -(-len(ordered) * fraction // 1))  # ceil without math
    return round(ordered[int(rank) - 1], 1)


class Dropped:
    """Counts text left out by the safety check, so the page can say so."""

    def __init__(self) -> None:
        self.count = 0

    def title(self, text: object) -> str:
        value = text if isinstance(text, str) else ""
        if is_safe_text(value):
            return value[:300]
        self.count += 1
        return "(title hidden: it looked like private data)"


def pages(get: Get, path: str, limit: int = 5) -> list:
    """Up to `limit` pages of a list endpoint (100 per page)."""
    items: list = []
    joiner = "&" if "?" in path else "?"
    for page in range(1, limit + 1):
        batch = get(f"{path}{joiner}per_page=100&page={page}")
        if not isinstance(batch, list):
            raise RuntimeError(f"{path}: expected a list")
        items.extend(batch)
        if len(batch) < 100:
            break
    return items


# ---------- Sections ----------


def labelled_at(get: Get, number: int, label: str) -> str | None:
    """When `label` was last added to the issue or PR, from its events."""
    events = pages(get, f"/repos/{REPOSITORY}/issues/{number}/events", limit=3)
    times = [
        e.get("created_at")
        for e in events
        if isinstance(e, dict)
        and e.get("event") == "labeled"
        and isinstance(e.get("label"), dict)
        and e["label"].get("name") == label
    ]
    times = [t for t in times if parse_time(t)]
    return max(times) if times else None


def needs(get: Get, labels: tuple[str, ...], dropped: Dropped) -> list[dict]:
    """Open issues and PRs carrying any of `labels`, oldest label first."""
    found: dict[int, dict] = {}
    for label in labels:
        for item in pages(get, f"/repos/{REPOSITORY}/issues?state=open&labels={quote(label)}", limit=2):
            if not isinstance(item, dict) or not isinstance(item.get("number"), int):
                continue
            number = item["number"]
            if number in found or len(found) >= NEEDS_MAX:
                continue
            found[number] = {
                "number": number,
                "title": dropped.title(item.get("title")),
                "kind": "pr" if "pull_request" in item else "issue",
                "label": label,
                "since": labelled_at(get, number, label) or item.get("created_at"),
            }
    return sorted(found.values(), key=lambda row: row["since"] or "")


def merged(get: Get, now: datetime) -> dict:
    """Merges today (UTC) by hour, the last 7 days by day, and open-to-merge minutes."""
    start = (now - timedelta(days=6)).date()
    items: list = []
    # One search per day: a single 7-day search would hit the per-query page cap on a busy week.
    for offset in range(7):
        day = (start + timedelta(days=offset)).isoformat()
        query = quote(f"repo:{REPOSITORY} is:pr is:merged merged:{day}")
        for page in range(1, 11):
            answer = get(f"/search/issues?q={query}&per_page=100&page={page}")
            batch = answer.get("items") if isinstance(answer, dict) else None
            if not isinstance(batch, list):
                raise RuntimeError("search: expected items")
            items.extend(batch)
            if len(batch) < 100:
                break
    days = {(start + timedelta(days=i)).isoformat(): 0 for i in range(7)}
    hours = [0] * 24
    latency: list[float] = []
    today = now.date().isoformat()
    for item in items:
        pull = item.get("pull_request") if isinstance(item, dict) else None
        merged_at = parse_time(pull.get("merged_at")) if isinstance(pull, dict) else None
        opened = parse_time(item.get("created_at"))
        if merged_at is None:
            continue
        day = merged_at.date().isoformat()
        if day in days:
            days[day] += 1
        if day == today:
            hours[merged_at.hour] += 1
        if opened is not None and merged_at >= opened:
            latency.append((merged_at - opened).total_seconds() / 60)
    return {
        "today": days.get(today, 0),
        "hours_today": hours,
        "days": [{"date": d, "count": c} for d, c in days.items()],
        "open_to_merge_minutes": {
            "median": round(median(latency), 1) if latency else None,
            "p90": percentile(latency, 0.9),
            "count": len(latency),
        },
    }


def first_failed_step(get: Get, run_id: int) -> str | None:
    """The first failed step of a run (rule 82), from its jobs."""
    answer = get(f"/repos/{REPOSITORY}/actions/runs/{run_id}/jobs?filter=latest&per_page=100")
    jobs = answer.get("jobs") if isinstance(answer, dict) else None
    for job in jobs if isinstance(jobs, list) else []:
        for step in job.get("steps") or [] if isinstance(job, dict) else []:
            if isinstance(step, dict) and step.get("conclusion") == "failure":
                return f"{job.get('name', '?')}: {step.get('name', '?')}"[:200]
    return None


def ci(get: Get, now: datetime) -> dict:
    """Run-level CI health for 24 hours (qa-gate is its own workflow, so it isn't here)."""
    since = iso(now - timedelta(hours=24))
    answer = get(f"/repos/{REPOSITORY}/actions/workflows/ci.yml/runs?created=%3E%3D{since}&per_page=100")
    runs = answer.get("workflow_runs") if isinstance(answer, dict) else None
    if not isinstance(runs, list):
        raise RuntimeError("ci runs: expected workflow_runs")
    walls: list[float] = []
    passed = failed = 0
    for run in runs:
        if not isinstance(run, dict) or run.get("status") != "completed":
            continue
        if run.get("conclusion") == "success":
            passed += 1
        elif run.get("conclusion") == "failure":
            failed += 1
        else:
            continue  # cancelled or skipped runs aren't a pass or a failure
        start, end = parse_time(run.get("run_started_at")), parse_time(run.get("updated_at"))
        if start and end and end >= start:
            walls.append((end - start).total_seconds() / 60)
    latest = get(f"/repos/{REPOSITORY}/actions/workflows/ci.yml/runs?branch=main&event=push&status=completed&per_page=20")
    latest_runs = latest.get("workflow_runs") if isinstance(latest, dict) else None
    main_latest = None
    # The newest run that passed or failed: a cancelled one says nothing about main's health.
    decided_runs = [
        r for r in (latest_runs if isinstance(latest_runs, list) else [])
        if isinstance(r, dict) and r.get("conclusion") in ("success", "failure")
    ]
    if decided_runs:
        run = decided_runs[0]
        conclusion = run.get("conclusion") if isinstance(run.get("conclusion"), str) else None
        main_latest = {
            "sha": str(run.get("head_sha", ""))[:40],
            "conclusion": conclusion,
            "at": run.get("updated_at") if parse_time(run.get("updated_at")) else None,
            "first_failed_step": first_failed_step(get, run["id"])
            if conclusion == "failure" and isinstance(run.get("id"), int)
            else None,
        }
    decided = passed + failed
    return {
        "runs": decided,
        "failure_rate": round(failed / decided, 3) if decided else None,
        "median_minutes": round(median(walls), 1) if walls else None,
        "main_latest": main_latest,
    }


def fleet_comments(get: Get, issue: int, fleet: str, limit: int = 10) -> list[dict]:
    path = f"/repos/{REPOSITORY}/issues/{issue}/comments"
    return [
        c
        for c in pages(get, path, limit=limit)
        if isinstance(c, dict)
        and isinstance(c.get("user"), dict)
        and c["user"].get("login") == fleet
        and isinstance(c.get("body"), str)
    ]


def rules(get: Get, fleet: str, dropped: Dropped) -> list[dict]:
    """Every numbered rule from #474, newest first: its number, first sentence and date."""
    found: dict[int, dict] = {}
    for comment in fleet_comments(get, RULES_ISSUE, fleet):
        match = RULE.match(comment["body"])
        if not match:
            continue
        title = " ".join(match.group(2).split())[:200]
        if not is_safe_text(title):
            dropped.count += 1
            continue
        found[int(match.group(1))] = {
            "number": int(match.group(1)),
            "title": title,
            "date": comment.get("created_at"),
        }
    return sorted(found.values(), key=lambda row: row["number"], reverse=True)


def reports(get: Get, fleet: str, dropped: Dropped) -> list[dict]:
    """Every fleet report on #1069 and #561, newest first: its issue, comment id, time and body."""
    rows = []
    for issue, start in REPORT_SOURCES:
        for comment in fleet_comments(get, issue, fleet, limit=REPORT_PAGES):
            body = comment["body"]
            if not body.startswith(start) or not isinstance(comment.get("id"), int):
                continue
            if not is_safe_text(body):
                dropped.count += 1
                continue
            body = re.sub(r"\n{3,}", "\n\n", HIDDEN_MARKUP.sub("", body)).strip()
            date = comment.get("created_at") if parse_time(comment.get("created_at")) else None
            rows.append({"issue": issue, "id": comment["id"], "date": date, "body": body[:20000]})
    rows.sort(key=lambda row: row["date"] or "", reverse=True)
    return rows


def alpha(get: Get, roadmap_file: Path = ROADMAP_FILE) -> dict:
    """Alpha progress (#689, in place of milestone bars until #1064 fills the board's Phase): #917's two
    sections, a fleet line whose issue is closed counted done and named as a stale tick (as pr-sweep -Report
    does), and the roadmap's column counts."""
    issue = get(f"/repos/{REPOSITORY}/issues/{ALPHA_ISSUE}")
    body = issue.get("body") if isinstance(issue, dict) else None
    if not isinstance(body, str):
        raise ValueError("#917 has no body")
    tally = {"fleet_done": 0, "fleet_all": 0, "you_done": 0, "you_all": 0}
    stale: list[int] = []
    for line in body.splitlines():
        match = CHECKBOX.match(line)
        if not match:
            continue
        ticked, text = match.group(1) != " ", match.group(2)
        ref = re.match(r"#(\d+)", text)
        if ref:
            tally["fleet_all"] += 1
            closed = False
            if not ticked:
                state = get(f"/repos/{REPOSITORY}/issues/{ref.group(1)}")
                closed = isinstance(state, dict) and state.get("state") == "closed"
                # Every closed line counts as done; the list of them is capped for the schema.
                if closed and len(stale) < 30:
                    stale.append(int(ref.group(1)))
            if ticked or closed:
                tally["fleet_done"] += 1
        elif text.startswith("**"):
            tally["you_all"] += 1
            if ticked:
                tally["you_done"] += 1
    columns = []
    roadmap_at = None
    try:
        roadmap = json.loads(roadmap_file.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        roadmap = None
    if isinstance(roadmap, dict):
        roadmap_at = roadmap.get("generated_at") if parse_time(roadmap.get("generated_at")) else None
        for column in roadmap.get("columns") or []:
            # Only a column the schema accepts: an id of lower-case letters, a title, a count.
            if (isinstance(column, dict) and isinstance(column.get("id"), str) and re.fullmatch(r"[a-z]{1,20}", column["id"])
                    and isinstance(column.get("count"), int) and isinstance(column.get("title"), str)):
                columns.append({"id": column["id"], "title": column["title"][:40], "count": column["count"]})
    return {**tally, "stale": stale, "columns": columns, "roadmap_at": roadmap_at}


def seats(board: Query, dropped: Dropped) -> dict:
    """The Seats card (#689): each seat's open board items that are being worked on (In progress, In review,
    QA), from both boards' Seat and Status fields, with up to five of them per seat. Needs the roadmap app's
    token (ROADMAP_TOKEN): GITHUB_TOKEN can't read organisation projects."""
    rows: dict[str, dict] = {}
    for number in BOARDS:
        after = None
        for _ in range(20):
            data = board(BOARD_QUERY, {"org": REPOSITORY.split("/")[0], "number": number, "after": after})
            page = (((data or {}).get("organization") or {}).get("projectV2") or {}).get("items")
            if page is None:
                raise RuntimeError(f"board {number} couldn't be read")
            for item in page.get("nodes") or []:
                if not isinstance(item, dict):
                    continue
                content = item.get("content") or {}
                if content.get("state") not in ("OPEN",) or not isinstance(content.get("number"), int):
                    continue
                fields = {}
                for value in (item.get("fieldValues") or {}).get("nodes") or []:
                    if isinstance(value, dict) and isinstance((value.get("field") or {}).get("name"), str):
                        fields[value["field"]["name"]] = value.get("name")
                seat, status = fields.get("Seat"), fields.get("Status")
                if not isinstance(seat, str) or not re.fullmatch(r"[a-z0-9]{1,12}", seat) or status not in SEAT_STATUSES:
                    continue
                row = rows.setdefault(seat, {"seat": seat, "in_progress": 0, "in_review": 0, "items": []})
                row["in_progress" if status == "In progress" else "in_review"] += 1
                title = " ".join(str(content.get("title") or "").split())[:200]
                if not is_safe_text(title):
                    dropped.count += 1
                    continue
                if len(row["items"]) < 5:
                    row["items"].append({"number": content["number"], "title": title})
            if not (page.get("pageInfo") or {}).get("hasNextPage"):
                break
            after = page["pageInfo"].get("endCursor")
    return {"rows": sorted(rows.values(), key=lambda r: r["seat"])[:20]}


def pipeline_column(waiting: str) -> str:
    """The board column for a sweep row's 'Waiting': review, QA, the merge queue, or in progress (the owner,
    CI)."""
    if waiting == "review":
        return "review"
    if waiting == "QA":
        return "qa"
    if waiting in ("queue", "lead"):
        return "queue"
    return "progress"


def pipeline(sweep_file: Path, now: datetime, dropped: Dropped) -> dict:
    """The pipeline board (#689): pr-sweep's open fleet PRs in columns, each card with its number, title,
    base, minutes since its last push and pr-sweep's flags."""
    sweep = json.loads(sweep_file.read_text(encoding="utf-8-sig"))
    if not isinstance(sweep, dict) or not isinstance(sweep.get("prs"), list):
        raise ValueError("pr-sweep's output has no prs")
    columns = {key: [] for key, _ in PIPELINE_COLUMNS}
    stuck = []
    for row in sweep["prs"]:
        if not isinstance(row, dict) or not isinstance(row.get("PR"), int):
            continue
        title = " ".join(str(row.get("Title") or "").split())[:200]
        if not is_safe_text(title):
            # Keep the row (a stuck PR must still count); only the text is withheld.
            dropped.count += 1
            title = "(title withheld)"
        pushed = None
        match = re.fullmatch(r"/Date\((\d+)\)/", str(row.get("PushedAt") or ""))
        if match:
            pushed = datetime.fromtimestamp(int(match.group(1)) / 1000, tz=timezone.utc)
        else:
            pushed = parse_time(row.get("PushedAt"))
        if pushed and pushed.tzinfo is None:
            pushed = pushed.replace(tzinfo=timezone.utc)
        age = max(0, int((now - pushed).total_seconds() // 60)) if pushed else None
        raw_flags = [part.strip() for part in str(row.get("Flags") or "").split(";") if part.strip()]
        flags = [f for f in raw_flags if FLAG.fullmatch(f)][:6]
        base = row.get("Base") if row.get("Base") in ("main", "website") else "main"
        # The exit card's "conflicts or ejections waiting over 15 min" (lead's decision on #689): a CONFLICT or
        # QUEUE-EJECTED flag on a PR with no activity for over 15 minutes (pr-sweep's Idle).
        idle = row.get("Idle")
        if (any(f.startswith(("CONFLICT", "QUEUE-EJECTED")) for f in raw_flags)
                and isinstance(idle, int) and not isinstance(idle, bool) and idle > STUCK_MINUTES):
            stuck.append(row["PR"])
        columns[pipeline_column(str(row.get("Waiting") or ""))].append(
            {"number": row["PR"], "title": title, "base": base, "draft": bool(row.get("Draft")), "age_min": age,
             "flags": flags})
    return {"columns": [{"id": key, "title": name, "count": len(columns[key]),
                         "cards": sorted(columns[key], key=lambda c: -c["number"])[:20]}
                        for key, name in PIPELINE_COLUMNS],
            "stuck": sorted(stuck)[:20]}


def fleet_status_times(contexts: list, name: str, fleet: str) -> list[datetime]:
    """When the fleet account set status `name` to success on a commit (rule 96: only its own count)."""
    times = [
        parse_time(c.get("createdAt"))
        for c in contexts
        if isinstance(c, dict)
        and c.get("context") == name
        and c.get("state") == "SUCCESS"
        and (c.get("creator") or {}).get("login") == fleet
    ]
    return [t for t in times if t]


def lead_wait(query: Query, fleet: str, now: datetime) -> dict:
    """The exit-criteria timings for merged PRs: one definition shared with the coach's reports (#689).

    - ready: the latest of, on the merged head, the fleet's REVIEW_STATUS, ci-ok passing and, for a PR
      changing android/ (from its diff, its labels or QA's own status), the fleet's QA_STATUS. An
      Android PR waiting on QA isn't waiting on the lead; one merged without that status (QA by label,
      before #820) isn't counted.
    - lead wait: from ready to the first merge-queue entry after it; p90 target < 5 min. A PR whose own
      "Depends on #N" names a PR merged after its ready time is left out: it was waiting on N.
    - cleared to merged: from REVIEW_STATUS to the merge; p90 target <= 30 min (it includes the queue).
    The window is the last EXIT_HOURS, never before EXIT_FLOOR. A PR the fleet didn't clear isn't
    counted; website PRs have no queue, so they count only for cleared to merged.
    """
    since = max(now - timedelta(hours=EXIT_HOURS), EXIT_FLOOR)
    prs: list[dict] = []
    merged_at_of: dict[int, datetime] = {}
    # Counts only, for the build log: which step found nothing, if the result is empty.
    seen = {"prs": 0, "cleared_fleet": 0, "green": 0, "android": 0, "qa_passed": 0, "queued": 0, "depends": 0}
    after = None
    for _ in range(10):
        data = query(LEAD_WAIT_QUERY, {"q": f"repo:{REPOSITORY} is:pr is:merged merged:>={iso(since)}", "after": after})
        search = data.get("search") if isinstance(data, dict) else None
        if not isinstance(search, dict) or not isinstance(search.get("nodes"), list):
            raise RuntimeError("lead wait: unexpected search answer")
        for pr in search["nodes"]:
            if not isinstance(pr, dict) or not isinstance(pr.get("number"), int):
                continue
            merged_at = parse_time(pr.get("mergedAt"))
            if merged_at is None:
                continue
            seen["prs"] += 1
            merged_at_of[pr["number"]] = merged_at
            commits = (pr.get("commits") or {}).get("nodes") or [{}]
            commit = (commits[-1] or {}).get("commit") or {}
            contexts = ((commit.get("status") or {}).get("contexts")) or []
            checks = (((commit.get("statusCheckRollup") or {}).get("contexts") or {}).get("nodes")) or []
            labels = {n.get("name") for n in ((pr.get("labels") or {}).get("nodes") or []) if isinstance(n, dict)}
            body = pr.get("body") if isinstance(pr.get("body"), str) else ""
            prs.append({
                "number": pr["number"],
                "merged_at": merged_at,
                "cleared": fleet_status_times(contexts, REVIEW_STATUS, fleet),
                "qa": fleet_status_times(contexts, QA_STATUS, fleet),
                # QA is required for an android/ change. Decided from the diff, the label or QA's own
                # status: PRs opened before CI's labeller (#620) have no needs-qa label (#789).
                "android": bool(labels & {"needs-qa", "area:android"})
                or any(
                    isinstance(f, dict) and str(f.get("path", "")).startswith("android/")
                    for f in ((pr.get("files") or {}).get("nodes") or [])
                ),
                "green": [
                    t for t in (
                        parse_time(c.get("completedAt"))
                        for c in checks
                        if isinstance(c, dict) and c.get("name") == "ci-ok" and c.get("conclusion") == "SUCCESS"
                    ) if t
                ],
                "queued": sorted(
                    t for t in (
                        parse_time(e.get("createdAt"))
                        for e in ((pr.get("timelineItems") or {}).get("nodes") or [])
                        if isinstance(e, dict)
                    ) if t
                ),
                "depends": {int(n) for n in DEPENDS_ON.findall(body)} - {pr["number"]},
            })
        page = search.get("pageInfo") or {}
        if not page.get("hasNextPage"):
            break
        after = page.get("endCursor")

    waits: list[tuple[float, int]] = []
    to_merge: list[float] = []
    for pr in prs:
        if not pr["cleared"]:
            continue
        seen["cleared_fleet"] += 1
        cleared_at = max(pr["cleared"])
        if pr["merged_at"] >= cleared_at:
            to_merge.append((pr["merged_at"] - cleared_at).total_seconds() / 60)
        if not pr["green"]:
            continue
        seen["green"] += 1
        ready = max(cleared_at, max(pr["green"]))
        if pr["android"] or pr["qa"]:
            seen["android"] += 1
            if not pr["qa"]:
                continue  # merged without QA's status: not something the lead waited on
            seen["qa_passed"] += 1
            ready = max(ready, max(pr["qa"]))
        queued = [t for t in pr["queued"] if t >= ready]
        if not queued:
            continue
        seen["queued"] += 1
        if any(merged_at_of.get(n, ready) > ready for n in pr["depends"]):
            seen["depends"] += 1
            continue
        waits.append(((queued[0] - ready).total_seconds() / 60, pr["number"]))

    print("admin-data: exit inputs " + ", ".join(f"{k} {v}" for k, v in seen.items()), file=sys.stderr)
    minutes = [w for w, _ in waits]
    worst = sorted(waits, key=lambda item: (-item[0], item[1]))[:LEAD_WAIT_WORST]
    return {
        "hours": EXIT_HOURS,
        "since": iso(since),
        "lead_wait_median": round(median(minutes), 1) if minutes else None,
        "lead_wait_p90": percentile(minutes, 0.9),
        "lead_wait_count": len(minutes),
        "lead_wait_worst": [{"number": n, "minutes": round(w, 1)} for w, n in worst],
        "cleared_to_merged_p90": percentile(to_merge, 0.9),
        "cleared_to_merged_count": len(to_merge),
    }


# ---------- The whole file ----------


def input_hash(data: dict) -> str:
    """A hash of everything but the build's own fields, for the skip check (#845)."""
    content = {k: v for k, v in data.items() if k not in ("generated_at", "website_sha", "main_inputs", "input_hash")}
    return hashlib.sha256(json.dumps(content, sort_keys=True, ensure_ascii=False).encode()).hexdigest()


def build(
    get: Get,
    now: datetime,
    fleet: str,
    website_sha: str | None,
    main_inputs: str | None = None,
    every_report: list | None = None,
    query: Query | None = None,
    board: Query | None = None,
) -> dict:
    """The admin data. A section that fails is null and named in `errors`; the rest still builds.

    Every report found is also appended to `every_report`, when given, for admin-reports.json.
    """
    dropped = Dropped()
    errors: list[str] = []
    data: dict = {"schema": SCHEMA_VERSION}

    def section(name: str, make: Callable[[], object]) -> None:
        try:
            data[name] = make()
        except (HTTPError, URLError, RuntimeError, ValueError, TypeError, KeyError, OSError) as error:
            data[name] = None
            errors.append(f"{name}: {type(error).__name__}")

    section("needs_human", lambda: needs(get, HUMAN_LABELS, dropped))
    section("needs_lead", lambda: needs(get, LEAD_LABELS, dropped))
    section("merged", lambda: merged(get, now))
    section("ci", lambda: ci(get, now))
    section("alpha", lambda: alpha(get))
    sweep_file = os.environ.get(SWEEP_FILE_ENV)
    if sweep_file and Path(sweep_file).is_file():
        section("pipeline", lambda: pipeline(Path(sweep_file), now, dropped))
    else:
        data["pipeline"] = None  # no pr-sweep output in this build (a local build, or before website.yml runs it)
    if board is not None:
        section("seats", lambda: seats(board, dropped))
    else:
        data["seats"] = None  # no roadmap token: the card says the board data is unavailable
    if fleet and query is not None:
        section("exit", lambda: lead_wait(query, fleet, now))
    else:
        data["exit"] = None
    if fleet:
        section("rules", lambda: rules(get, fleet, dropped))
        found: list[dict] = []
        section("reports", lambda: found.extend(reports(get, fleet, dropped)) or found[:REPORTS_MAX])
        if every_report is not None:
            every_report.extend(found)
    else:
        data["rules"] = data["reports"] = None
        errors.append("FLEET_ACCOUNT isn't set, so no reports or rules can be trusted")
    data["dropped"] = dropped.count
    data["errors"] = errors
    data["generated_at"] = iso(now)
    data["website_sha"] = website_sha if website_sha and re.fullmatch(r"[0-9a-f]{40}", website_sha) else None
    data["main_inputs"] = main_inputs if main_inputs and re.fullmatch(r"[0-9a-f]{64}", main_inputs) else None
    data["input_hash"] = input_hash(data)
    return data


# ---------- Schema check (the allow-list) ----------


def check(value: object, spec: dict, where: str = "$", defs: dict | None = None) -> list[str]:
    """Problems with `value` against a spec from admin-schema.json; empty when it fits."""
    if defs is None:
        defs = spec.get("defs", {})
    if "$ref" in spec:
        spec = {**defs[spec["$ref"]], **{k: v for k, v in spec.items() if k != "$ref"}}
    if value is None:
        return [] if spec.get("nullable") else [f"{where}: null"]
    kind = spec.get("type")
    if kind == "object":
        if not isinstance(value, dict):
            return [f"{where}: not an object"]
        fields = spec.get("fields", {})
        problems = [f"{where}.{key}: not in the schema" for key in value if key not in fields]
        for key, sub in fields.items():
            if key in value:
                problems += check(value[key], sub, f"{where}.{key}", defs)
            elif not sub.get("optional"):
                problems.append(f"{where}.{key}: missing")
        return problems
    if kind == "list":
        if not isinstance(value, list):
            return [f"{where}: not a list"]
        if len(value) > spec.get("max", 1000):
            return [f"{where}: more than {spec.get('max')} items"]
        problems = []
        for i, item in enumerate(value):
            problems += check(item, spec["items"], f"{where}[{i}]", defs)
        return problems
    if kind == "string":
        if not isinstance(value, str):
            return [f"{where}: not a string"]
        if len(value) > spec.get("max", 200):
            return [f"{where}: longer than {spec.get('max', 200)}"]
        if "enum" in spec and value not in spec["enum"]:
            return [f"{where}: {value!r} not allowed"]
        if "pattern" in spec and not re.fullmatch(spec["pattern"], value):
            return [f"{where}: doesn't match {spec['pattern']}"]
        if spec.get("text") and not is_safe_text(value):
            return [f"{where}: looks like private data"]
        return []
    if kind == "int":
        return [] if isinstance(value, int) and not isinstance(value, bool) else [f"{where}: not an int"]
    if kind == "number":
        ok = isinstance(value, (int, float)) and not isinstance(value, bool)
        return [] if ok else [f"{where}: not a number"]
    if kind == "bool":
        return [] if isinstance(value, bool) else [f"{where}: not a bool"]
    return [f"{where}: unknown schema type {kind!r}"]


def load_schema(path: Path = SCHEMA_FILE) -> dict:
    return json.loads(path.read_text(encoding="utf-8"))


# ---------- GitHub ----------


def github_get(path: str) -> object:
    headers = {
        "Accept": "application/vnd.github+json",
        "User-Agent": "Mailcrane-admin-data",
        "X-GitHub-Api-Version": "2022-11-28",
    }
    token = os.environ.get("GITHUB_TOKEN")
    if token:
        headers["Authorization"] = f"Bearer {token}"
    with urlopen(Request(API + path, headers=headers), timeout=30) as response:
        return json.load(response)


def should_skip(fresh: object, deployed: object) -> bool:
    """True only when the deployed site was built from the same website commit, the same main
    commit and the same /admin inputs.

    The website commit matters because GitHub replaces a pending run in a concurrency group with a
    newer one, so a data_only run can stand in for a dropped push deploy (#845). main's inputs matter
    because a push to main that changes only the screenshot goldens or the privacy policy reaches the
    site only through a data_only run (#865 review). They're the object ids of those paths, not main's
    commit, which changes on every merge and would make every such run deploy (#868 review).
    """
    if not isinstance(fresh, dict) or not isinstance(deployed, dict):
        return False
    keys = ("website_sha", "main_inputs", "input_hash")
    return all(fresh.get(key) for key in keys) and all(deployed.get(key) == fresh[key] for key in keys)


def skip_check(url: str, output: Path = OUTPUT) -> bool:
    """Compare the fresh file with the deployed one; any doubt (unreadable, unreachable) means deploy."""
    try:
        fresh = json.loads(output.read_text(encoding="utf-8"))
        with urlopen(Request(url, headers={"User-Agent": "Mailcrane-admin-data"}), timeout=20) as response:
            deployed = json.load(response)
    except (HTTPError, URLError, OSError, ValueError) as error:
        print(f"admin-data: deploying (couldn't compare: {type(error).__name__})")
        return False
    skip = should_skip(fresh, deployed)
    print("admin-data: " + ("same commit and data as deployed, skipping the deploy" if skip else "deploying"))
    return skip


def main_inputs(folder: Path = MAIN_CHECKOUT) -> str | None:
    """A hash of the git object ids of MAIN_PATHS in the build's checkout of main.

    It changes only when the privacy policy or a screenshot golden changes. None when there is no
    checkout (a local build) or a path is missing, so the run never skips.
    """
    try:
        done = subprocess.run(
            ["git", "-C", str(folder), "rev-parse", *(f"HEAD:{path}" for path in MAIN_PATHS)],
            capture_output=True,
            text=True,
            timeout=20,
            check=False,
        )
    except (OSError, subprocess.SubprocessError):
        return None
    ids = done.stdout.split()
    if done.returncode != 0 or len(ids) != len(MAIN_PATHS):
        return None
    if not all(re.fullmatch(r"[0-9a-f]{40,64}", object_id) for object_id in ids):
        return None
    return hashlib.sha256(" ".join(ids).encode()).hexdigest()


def reports_file(every_report: list, now: datetime) -> dict:
    """admin-reports.json: every report, for the page's "Load older" (#660)."""
    return {"schema": SCHEMA_VERSION, "generated_at": iso(now), "reports": every_report}


def board_query(query: str, variables: dict) -> object:
    """A GraphQL query with the roadmap app's token (ROADMAP_TOKEN), which can read the organisation's
    boards; returns the answer's data."""
    headers = {"User-Agent": "Mailcrane-admin-data", "Content-Type": "application/json",
               "Authorization": f"Bearer {os.environ['ROADMAP_TOKEN']}"}
    body = json.dumps({"query": query, "variables": variables}).encode()
    with urlopen(Request(API + "/graphql", data=body, headers=headers), timeout=30) as response:
        answer = json.load(response)
    if not isinstance(answer, dict) or answer.get("errors"):
        raise RuntimeError("graphql: errors in the answer")
    return answer.get("data")


def github_query(query: str, variables: dict) -> object:
    """A GraphQL query with the build's token; returns the answer's data."""
    headers = {"User-Agent": "Mailcrane-admin-data", "Content-Type": "application/json"}
    token = os.environ.get("GITHUB_TOKEN")
    if token:
        headers["Authorization"] = f"Bearer {token}"
    body = json.dumps({"query": query, "variables": variables}).encode()
    with urlopen(Request(API + "/graphql", data=body, headers=headers), timeout=30) as response:
        answer = json.load(response)
    if not isinstance(answer, dict) or answer.get("errors"):
        raise RuntimeError("graphql: errors in the answer")
    return answer.get("data")


def main(output: Path = OUTPUT, reports_output: Path = REPORTS_OUTPUT) -> int:
    now = datetime.now(timezone.utc)
    fleet = os.environ.get("FLEET_ACCOUNT", "").strip()
    every_report: list = []
    # The Seats card reads the boards only with the roadmap app's token (website.yml mints it, never on a PR).
    board = board_query if os.environ.get("ROADMAP_TOKEN") else None
    data = build(github_get, now, fleet, os.environ.get("GITHUB_SHA"), main_inputs(), every_report, github_query, board)
    schema = load_schema()
    problems = check(data, schema)
    if problems:
        # Never publish a field outside the allow-list: write only the error.
        print("admin-data: schema check failed:\n  " + "\n  ".join(problems[:20]), file=sys.stderr)
        data = {"schema": SCHEMA_VERSION, "errors": ["the data failed its schema check"], "generated_at": iso(now)}
    archive = reports_file(every_report, now)
    archive_problems = check(archive, schema["defs"]["reports_file"], defs=schema["defs"])
    if archive_problems:
        print("admin-data: reports file failed its schema check:\n  " + "\n  ".join(archive_problems[:20]), file=sys.stderr)
        archive = reports_file([], now)
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(data, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    reports_output.write_text(json.dumps(archive, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    print(f"admin-data: {len(data.get('errors', []))} error(s), {data.get('dropped', 0)} dropped -> {output}")
    return 0


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--skip-check":
        skipped = skip_check(sys.argv[2])
        if os.environ.get("GITHUB_OUTPUT"):
            with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as out:
                out.write(f"skip={'true' if skipped else 'false'}\n")
        sys.exit(0)
    if len(sys.argv) != 1:
        print("usage: update_admin.py [--skip-check <deployed admin-data.json URL>]", file=sys.stderr)
        sys.exit(2)
    sys.exit(main())
