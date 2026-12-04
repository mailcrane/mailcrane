#!/usr/bin/env python3
"""Tick or untick the task boxes in ROADMAP.md to match the GitHub issues.

Usage:
    python3 scripts/sync_roadmap.py           # update ROADMAP.md in place
    python3 scripts/sync_roadmap.py --check   # change nothing; exit 1 if out of date

Needs the GitHub CLI (`gh`), logged in with read access to the repo's issues.

Each roadmap task is matched to the issue whose title starts with "[ID]"
(the titles that scripts/roadmap_to_issues.py creates):

- issue closed as completed  -> "- [x]"
- issue open                 -> "- [ ]"
- issue closed as not planned, or no issue at all -> left as it is

Only issues opened by someone with write access to the repository count
(#1378): anyone can open an issue on a public repository and close it
themselves, and the sync PR merges with no review, so an outsider's
"[M1-04] ..." issue must not tick or untick M1-04.

Every issue is read, page by page, however many the repository has (#1384).

Only the box on task lines changes; every other byte of the file is kept.
"""

import json
import re
import subprocess
import sys
from pathlib import Path

ROADMAP = Path(__file__).resolve().parent.parent / "ROADMAP.md"

TASK = re.compile(r"^- \[(?P<box>[ x])\] \*\*(?P<id>[A-Z]\d*-\d+)\*\* ")
ISSUE_ID = re.compile(r"^\[(?P<id>[A-Z]\d*-\d+)\]")
# A GitHub user name: anything else (a bot shown as "app/...") is untrusted
# and never reaches an API path.
LOGIN = re.compile(r"[A-Za-z0-9][A-Za-z0-9-]{0,38}")
# What `collaborators/{login}/permission` reports for write access or more
# ("maintain" is reported as "write").
WRITE = {"admin", "write"}


def gh_permission(login: str) -> str:
    """The user's permission on this repository; "none" for an unknown user.

    Any other failure (rate limit, network, a token without push access,
    which the endpoint needs) stops the run: treating it as "none" would
    ignore every issue, so the sync would close a pending PR and
    roadmap_to_issues.py would create every issue again."""
    result = subprocess.run(
        ["gh", "api", f"repos/{{owner}}/{{repo}}/collaborators/{login}/permission",
         "--jq", ".permission"],
        text=True, capture_output=True,
    )
    if result.returncode == 0:
        return result.stdout.strip()
    if "HTTP 404" in result.stderr:
        return "none"
    raise RuntimeError(f"can't read {login}'s permission on the repository: {result.stderr.strip()}")


def writers(permission=gh_permission):
    """A function login -> bool: whether that user can write to the repo.

    Asks once per user. Not org membership or author_association: a private
    org member can show as an outsider to the workflow's token."""
    cache = {}

    def can_write(login) -> bool:
        if not isinstance(login, str) or not LOGIN.fullmatch(login):
            return False
        if login not in cache:
            cache[login] = permission(login) in WRITE
        return cache[login]

    return can_write


def author_login(issue) -> str:
    author = issue.get("author") or {}
    return author.get("login") or ""


def split_roadmap_issues(issues, can_write):
    """The issues with an "[ID]" title as two lists of (task ID, issue),
    oldest first: those opened by someone who can write, and the ignored
    rest, each reported on stderr. roadmap_to_issues.py holds a task that
    has an open ignored issue rather than open a second one (#1384)."""
    trusted, ignored = [], []
    for issue in sorted(issues, key=lambda i: i["number"]):
        m = ISSUE_ID.match(issue["title"])
        if not m:
            continue
        if not can_write(author_login(issue)):
            print(f"ignored #{issue['number']}: its author can't write to the repository",
                  file=sys.stderr)
            ignored.append((m["id"], issue))
            continue
        trusted.append((m["id"], issue))
    return trusted, ignored


def roadmap_issues(issues, can_write):
    """The issues with an "[ID]" title opened by someone who can write, as
    (task ID, issue), oldest first. Others are reported on stderr."""
    return split_roadmap_issues(issues, can_write)[0]


def issues_by_id(issues, can_write):
    """{task ID: (state, state_reason)} from trusted roadmap issues; if a
    task somehow has two, the newest wins."""
    return {
        task_id: (issue["state"], issue.get("stateReason") or "")
        for task_id, issue in roadmap_issues(issues, can_write)
    }


def from_rest(item):
    """A REST issue as the dict `gh issue list --json` gave: number, title,
    state and stateReason upper-cased ("" when null), author login."""
    return {
        "number": item["number"],
        "title": item.get("title") or "",
        "state": (item.get("state") or "").upper(),
        "stateReason": (item.get("state_reason") or "").upper(),
        "author": {"login": (item.get("user") or {}).get("login") or ""},
    }


def json_pages(text: str):
    """The JSON values in `text`, which `gh api --paginate` prints one page
    after another with nothing or whitespace between them."""
    decoder, at, values = json.JSONDecoder(), 0, []
    while True:
        while at < len(text) and text[at].isspace():
            at += 1
        if at == len(text):
            return values
        value, at = decoder.raw_decode(text, at)
        values.append(value)


def list_issues():
    """Every issue in the repository, open and closed, without pull
    requests: no fixed cap, so the oldest "[ID]" issues never drop out
    (#1384). A failure on any page (a rate limit, say) stops the run, as a
    partial list would untrack tasks and make roadmap_to_issues.py create
    their issues again.

    Pages are by offset, oldest first, so an issue opened during the read
    lands at the end and shifts nothing; one deleted or transferred during
    the read can still shift a later one past a page boundary, which is why
    roadmap_to_issues.py --apply reads twice. An issue seen twice is kept
    once."""
    out = subprocess.run(
        ["gh", "api", "--paginate",
         "repos/{owner}/{repo}/issues?state=all&sort=created&direction=asc&per_page=100"],
        check=True, text=True, encoding="utf-8", capture_output=True,
    ).stdout
    issues = {}
    for page in json_pages(out):
        if not isinstance(page, list):
            raise RuntimeError(f"unexpected answer from the issues API: {str(page)[:200]}")
        for item in page:
            if "pull_request" not in item:
                issues[item["number"]] = from_rest(item)
    return list(issues.values())


def fetch_issues():
    """Return {task ID: (state, state_reason)} from the repo's issues."""
    return issues_by_id(list_issues(), writers())


def wanted_box(current: str, issue) -> str:
    if issue is None:
        return current
    state, reason = issue
    if state == "OPEN":
        return " "
    if state == "CLOSED" and reason == "COMPLETED":
        return "x"
    return current  # closed as not planned, duplicate, or unknown


def sync(text: str, issues: dict):
    """Return (new_text, list of change descriptions)."""
    lines = text.splitlines(keepends=True)
    changes = []
    for n, line in enumerate(lines):
        m = TASK.match(line)
        if not m:
            continue
        box = wanted_box(m["box"], issues.get(m["id"]))
        if box != m["box"]:
            lines[n] = line[:3] + box + line[4:]
            changes.append(f"{m['id']}: {'ticked' if box == 'x' else 'unticked'}")
    return "".join(lines), changes


def main():
    check = "--check" in sys.argv
    # Read and write bytes-as-text without newline translation, so CRLF/LF
    # line endings are preserved exactly.
    with ROADMAP.open(encoding="utf-8", newline="") as f:
        text = f.read()
    new_text, changes = sync(text, fetch_issues())

    for c in changes:
        print(c)
    if not changes:
        print("ROADMAP.md already matches the issues.")
        return 0
    if check:
        print(f"\n{len(changes)} task(s) out of date.")
        return 1
    with ROADMAP.open("w", encoding="utf-8", newline="") as f:
        f.write(new_text)
    print(f"\nUpdated {len(changes)} task(s) in ROADMAP.md.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
