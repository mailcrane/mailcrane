#!/usr/bin/env python3
"""Generate the roadmap snapshot from Mailcrane's app board (#1065, spec #1062 part 2).

The page "What's coming" is plain HTML from Zola, built from data/roadmap.json, which this writes. It reads
the organisation's **app board** (project 1, never the fleet board) through GraphQL with the roadmap app's
token (ROADMAP_TOKEN, organisation projects: read). GITHUB_TOKEN can't read organisation projects.

Four public columns:
    Backlog, Ready      -> Planned       "On the list. Not started yet."
    In progress         -> Being built   "Someone is working on this now."
    In review, QA       -> Testing       "Built, and being checked before it ships."
    Done (closed in the last 30 days) -> Done "Finished recently. It arrives in the next test release."

Never shown: pull requests, the fleet board's items (only the app board is read), bugs, open issues labelled security (an unfixed vulnerability's
title is a disclosure; it shows in Done once closed), needs-human items, and anything that mentions
mailbot. Titles lose their [Mx-yy] prefix. Within a column, items group by the board's Phase.

Without a token, or when GitHub can't be read, the saved snapshot stays and the build goes on: the page
says when it was last updated.
"""

from __future__ import annotations

import json
import os
import re
import sys
from datetime import datetime, timedelta, timezone
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

REPOSITORY = "mailcrane/mailcrane"
ORGANISATION = "mailcrane"
APP_BOARD = 1
GRAPHQL_URL = "https://api.github.com/graphql"
DONE_DAYS = 30
# [M3-12] and (feat) prefixes.
PREFIX = re.compile(r"^\s*((\[[^\]]*\]|\((feat|fix|docs|chore)\))\s*)+", re.IGNORECASE)
# Not "fleet": that label marks who filed an issue (most app issues), not fleet work, which lives on the
# fleet board and never reaches this one.
# The lead's decision (#1137): needs-human issues show (the headline release work), and so do security
# features; only an unfixed vulnerability (open, labelled security and bug) is hidden, by the bug label.
HIDDEN_LABELS = {"bug"}
# Internal work that can sit on the app board: the fleet's own process (#474) and debug-build tools for QA.
INTERNAL_TITLE = re.compile(r"^\s*(fleet|debug|tooling|qa(-\d+)?)\b", re.IGNORECASE)

# "tag" is the site's existing pill style (site.css: .stage-now, -next, -later, -done).
COLUMNS = [
    {"id": "planned", "title": "Planned", "tag": "stage-later", "line": "On the list. Not started yet.", "statuses": {"Backlog", "Ready"}},
    {"id": "building", "title": "Being built", "tag": "stage-now", "line": "Someone is working on this now.", "statuses": {"In progress"}},
    {"id": "testing", "title": "Testing", "tag": "stage-next", "line": "Built, and being checked before it ships.", "statuses": {"In review", "QA"}},
    {"id": "done", "title": "Done", "tag": "stage-done", "line": "Finished recently. It arrives in the next test release.", "statuses": {"Done"}},
]
PHASES = ["Foundations", "Read mail", "Send mail", "Providers & sign-in", "Everyday features", "Privacy & security",
          "Release", "After 1.0"]
# Never public (decision 0005: no iOS app before 1.0; launch checks are the maintainer's).
HIDDEN_PHASES = {"M7", "P"}
HIDDEN_PREFIX = re.compile(r"^\s*\[(M7|P)-\d+\]|^\s*\[(M0-16|M1-11|M6-06)\]", re.IGNORECASE)
# The board's phase codes as the page words them (the old roadmap's milestone names); M8 is after 1.0.
PHASE_TITLES = {"M0": "Foundations", "M1": "Read mail", "M2": "Send mail", "M3": "Providers & sign-in",
                "M4": "Everyday features", "M5": "Privacy & security", "M6": "Release", "M8": "After 1.0"}
UNPHASED = "Not scheduled yet"
# The board's option names, as the page words them.
PHASE_NAMES = {"post-1.0": "After 1.0", "post 1.0": "After 1.0", "after 1.0": "After 1.0"}

QUERY = """
query($org: String!, $number: Int!, $after: String) {
  organization(login: $org) {
    projectV2(number: $number) {
      items(first: 100, after: $after) {
        pageInfo { hasNextPage endCursor }
        nodes {
          content {
            __typename
            ... on Issue {
              number title url state stateReason closedAt
              repository { nameWithOwner }
              labels(first: 30) { nodes { name } }
            }
          }
          fieldValues(first: 20) {
            nodes {
              ... on ProjectV2ItemFieldSingleSelectValue { name field { ... on ProjectV2FieldCommon { name } } }
            }
          }
        }
      }
    }
  }
}
"""


def field_value(item: dict, name: str) -> str | None:
    for value in (item.get("fieldValues") or {}).get("nodes") or []:
        if value and (value.get("field") or {}).get("name") == name:
            return value.get("name")
    return None


def plain_title(title: str) -> str:
    return PREFIX.sub("", title).strip()


def parse_time(value: str | None) -> datetime | None:
    if not value:
        return None
    try:
        return datetime.fromisoformat(value.replace("Z", "+00:00"))
    except ValueError:
        return None


def is_public(content: dict) -> bool:
    """An issue of this repository that the page may show."""
    if (content or {}).get("__typename") != "Issue":
        return False
    if ((content.get("repository") or {}).get("nameWithOwner") or "").lower() != REPOSITORY:
        return False
    labels = {(label or {}).get("name", "") for label in (content.get("labels") or {}).get("nodes") or []}
    if labels & HIDDEN_LABELS:
        return False
    if "mailbot" in (content.get("title") or "").lower():
        return False
    # iOS (decision 0005) and the pre-launch checks, by their title prefix: the board's Phase is often unset.
    if HIDDEN_PREFIX.match(content.get("title") or ""):
        return False
    if INTERNAL_TITLE.match(plain_title(content.get("title") or "")):
        return False
    return isinstance(content.get("number"), int) and isinstance(content.get("title"), str)


def build_snapshot(items: list[dict], now: datetime | None = None) -> dict:
    now = now or datetime.now(timezone.utc)
    cutoff = now - timedelta(days=DONE_DAYS)
    columns = {c["id"]: {} for c in COLUMNS}
    seen = set()
    for item in items:
        if not isinstance(item, dict):
            continue  # a null node, from a partial GraphQL answer
        content = item.get("content") or {}
        if not is_public(content) or content["number"] in seen:
            continue
        phase = field_value(item, "Phase") or UNPHASED
        if phase in HIDDEN_PHASES:
            continue
        phase = PHASE_NAMES.get(phase.lower(), PHASE_TITLES.get(phase, phase))
        # Closed as not planned or as a duplicate isn't finished: it never shows as Done.
        finished = content.get("state") == "CLOSED" and content.get("stateReason") in (None, "COMPLETED")
        status = field_value(item, "Status")
        column = next((c for c in COLUMNS if status in c["statuses"]), None)
        if column is None:
            if not finished:
                continue
            column = COLUMNS[-1]
        if column["id"] == "done":
            closed = parse_time(content.get("closedAt"))
            if not finished or closed is None or closed < cutoff:
                continue
        elif content.get("state") == "CLOSED":
            if not finished:
                continue
            # Closed but not yet moved to Done on the board: it's finished, so it belongs in Done or nowhere.
            closed = parse_time(content.get("closedAt"))
            if closed is None or closed < cutoff:
                continue
            column = COLUMNS[-1]
        seen.add(content["number"])
        columns[column["id"]].setdefault(phase, []).append(
            {"number": content["number"], "title": plain_title(content["title"]), "url": content.get("url")
             or f"https://github.com/{REPOSITORY}/issues/{content['number']}"}
        )

    def phase_key(name: str) -> tuple[int, str]:
        return (PHASES.index(name) if name in PHASES else len(PHASES), name)

    out_columns = []
    for c in COLUMNS:
        groups = [
            {"phase": name, "items": sorted(entries, key=lambda e: e["number"])}
            for name, entries in sorted(columns[c["id"]].items(), key=lambda kv: phase_key(kv[0]))
        ]
        out_columns.append({"id": c["id"], "title": c["title"], "tag": c["tag"], "line": c["line"],
                            "count": sum(len(g["items"]) for g in groups), "groups": groups})
    return {
        "repository": REPOSITORY,
        "source": "app board",
        "generated_at": now.astimezone(timezone.utc).isoformat(timespec="seconds").replace("+00:00", "Z"),
        "columns": out_columns,
    }


def fetch_items(token: str) -> list[dict]:
    items: list[dict] = []
    after = None
    for _ in range(50):
        body = json.dumps({"query": QUERY, "variables": {"org": ORGANISATION, "number": APP_BOARD, "after": after}})
        request = Request(GRAPHQL_URL, data=body.encode("utf-8"), headers={
            "Authorization": f"Bearer {token}", "Accept": "application/vnd.github+json",
            "User-Agent": "mailcrane-roadmap"})
        with urlopen(request, timeout=30) as response:  # noqa: S310 - a fixed https URL
            data = json.load(response)
        if data.get("errors"):
            # A partial answer (null content for items the token can't read) would thin the page: keep the saved one.
            raise RuntimeError(f"GitHub GraphQL answered with errors: {data['errors'][0].get('message')}")
        page = (((data.get("data") or {}).get("organization") or {}).get("projectV2") or {}).get("items")
        if page is None:
            raise RuntimeError("the app board couldn't be read (does the token have organisation projects: read?)")
        items.extend(page.get("nodes") or [])
        if not (page.get("pageInfo") or {}).get("hasNextPage"):
            if items and not any(isinstance(i, dict) and (i.get("content") or {}).get("__typename") for i in items):
                raise RuntimeError("the board has items but none could be read; the saved snapshot stays")
            return items
        after = page["pageInfo"]["endCursor"]
    # Never write a cut-short snapshot as if it were whole: the saved one stays.
    raise RuntimeError("the app board has more than 5,000 items; the roadmap reads at most 50 pages")


def main() -> int:
    output_path = Path(__file__).resolve().parents[1] / "data" / "roadmap.json"
    token = os.environ.get("ROADMAP_TOKEN")
    if not token:
        print("Roadmap: no ROADMAP_TOKEN (the roadmap app's token), so the saved snapshot stays.", file=sys.stderr)
    else:
        try:
            snapshot = build_snapshot(fetch_items(token))
            output_path.write_text(json.dumps(snapshot, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
            counts = ", ".join(f"{c['title']} {c['count']}" for c in snapshot["columns"])
            print(f"Wrote the roadmap from the app board ({counts}) to {output_path}")
        except Exception as error:  # noqa: BLE001 - any failure keeps the saved snapshot; the site still builds
            print(f"Roadmap: the app board couldn't be read ({error}); the saved snapshot stays.", file=sys.stderr)
    # The Download page's nightly test build (#425) comes with the same refresh. It never fails the roadmap.
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    try:
        import update_nightly  # noqa: E402

        update_nightly.refresh()
    except Exception as error:  # noqa: BLE001 - whatever goes wrong, the roadmap and the site still build
        print(f"nightly: skipped ({error})", file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
