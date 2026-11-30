#!/usr/bin/env python3
"""Check that a release tag's commit may reach the release signing key.

Usage:
    python scripts/release_tag_check.py <commit> [--main origin/main]
                                        [--branches refs/remotes/origin/release/]

A release is a tag on a tested `main` commit (#1018). A hotfix to a shipped
release is tagged on a short `release/*` branch (docs/releasing.md, #1072),
and that branch may hold nothing `main` hasn't reviewed:

- the commit is on `main`: accepted; or
- it is on a `release/*` branch, there are no merge commits between `main`
  and it, and every commit that isn't on `main` is either a cherry-pick of
  a commit on `main` or the version bump. A cherry-pick is the same patch
  (`git cherry`), or, when the pick needed adjusting (other context lines, a
  resolved conflict), a commit with the `(cherry picked from commit <sha>)`
  line that `git cherry-pick -x` writes, naming a commit on `main`, where
  every line the pick adds or removes, file by file, is one that commit adds
  or removes. The version bump is a commit that changes only the
  `versionCode` and `versionName` lines of android/app/build.gradle.kts,
  plus what `release_notes.py --apply --fastlane` writes: CHANGELOG.md and
  the fastlane changelog, and deleting the used docs/changelog.d fragments
  (never adding or editing one). The notes are text, not code, and the
  maintainer reads them in the draft release before publishing it.

Anything else is refused with a GitHub `::error::` line and exit status 1.
Standard library only; run from the repository root, after fetching `main`
and `release/*`.
"""

import re
import subprocess
import sys
from collections import Counter

GRADLE = "android/app/build.gradle.kts"
# Files the version bump may change besides the Gradle file (release_notes.py's output).
NOTES = re.compile(r"^(CHANGELOG\.md|fastlane/metadata/android/[^/]+/changelogs/[0-9]+\.txt)$")
# Fragments the bump may only delete (release_notes.py removes the ones it used), never add or edit.
FRAGMENT = re.compile(r"^docs/changelog\.d/[^/]+$")
VERSION_LINE = re.compile(r"^\s*version(Code|Name)\s*=")


def git(*args: str) -> subprocess.CompletedProcess:
    return subprocess.run(["git", *args], capture_output=True, text=True, check=False)


def git_out(*args: str) -> str:
    out = git(*args)
    if out.returncode != 0:
        raise RuntimeError(f"git {' '.join(args)} failed: {out.stderr.strip()}")
    return out.stdout


def is_ancestor(commit: str, ref: str) -> bool:
    return git("merge-base", "--is-ancestor", commit, ref).returncode == 0


PICKED = re.compile(r"^\(cherry picked from commit ([0-9a-f]{7,40})\)$", re.MULTILINE)


def file_statuses(commit: str) -> dict[str, str]:
    """Each file `commit` changes, with its status letter (A, M, D, ...)."""
    out = git_out("diff-tree", "--no-commit-id", "--name-status", "--no-renames", "-r", "--root", commit)
    statuses = {}
    for line in out.splitlines():
        status, _, path = line.partition("\t")
        if path:
            statuses[path] = status[:1]
    return statuses


def changed_lines(commit: str) -> dict[str, Counter] | None:
    """The lines `commit` adds (`+…`) and removes (`-…`), counted per file; None for a binary change."""
    diff = git_out("diff-tree", "-p", "-U0", "--no-renames", "--no-commit-id", "-r", "--root", commit)
    lines: dict[str, Counter] = {}
    path = None
    in_hunk = False
    for line in diff.splitlines():
        if line.startswith("diff --git "):
            path, in_hunk = None, False
        elif line.startswith("Binary files ") and not in_hunk:
            return None
        elif not in_hunk and line.startswith("--- "):
            # The headers name the file: `--- a/x` (or /dev/null when added), then `+++ b/x` (or
            # /dev/null when deleted). Inside hunks such lines are content.
            path = line[6:] if line.startswith("--- a/") else None
        elif not in_hunk and line.startswith("+++ "):
            path = line[6:] if line.startswith("+++ b/") else path
        elif line.startswith("@@"):
            in_hunk = True
        elif in_hunk and path is not None and line.startswith(("+", "-")):
            lines.setdefault(path, Counter())[line] += 1
    return lines


def is_adjusted_pick(commit: str, main: str) -> bool:
    """Whether `commit` is `git cherry-pick -x` of a commit on `main` and every line it adds or
    removes, file by file, is one that commit adds or removes: only the context may differ, or part
    of the fix be left out (#1097 review: naming a source isn't enough, the lines must be its)."""
    message = git_out("log", "-1", "--format=%B", commit)
    mine = changed_lines(commit)
    if not mine:
        return False
    for source in PICKED.findall(message):
        if not is_ancestor(source, main):
            continue
        theirs = changed_lines(source) or {}
        if all(path in theirs and not lines - theirs[path] for path, lines in mine.items()):
            return True
    return False


def is_version_bump(commit: str) -> bool:
    """Whether `commit` changes only the version lines and release notes."""
    statuses = file_statuses(commit)
    files = set(statuses)
    if not files:
        return False
    for f, status in statuses.items():
        if f == GRADLE or NOTES.match(f):
            continue
        if not (FRAGMENT.match(f) and status == "D"):
            return False
    if GRADLE in files:
        diff = git_out("diff", "-U0", f"{commit}^", commit, "--", GRADLE)
        in_hunk = False
        for line in diff.splitlines():
            # Only the file header comes before the first hunk; inside hunks, a line starting
            # `+++` or `---` is an added `++…` or removed `--…` line and is checked like any other.
            if line.startswith("@@"):
                in_hunk = True
                continue
            if not in_hunk or not line.startswith(("+", "-")):
                continue
            if not VERSION_LINE.match(line[1:]):
                return False
    return True


def check(commit: str, main: str = "origin/main", branches: str = "refs/remotes/origin/release/") -> list[str]:
    """Problems with `commit` as a release tag; empty when it may be signed."""
    if is_ancestor(commit, main):
        return []
    refs = git_out("for-each-ref", "--format=%(refname)", branches).split()
    on = next((r.removeprefix("refs/remotes/") for r in refs if is_ancestor(commit, r)), None)
    if on is None:
        return ["the tag points at a commit that is on neither main nor a release/* branch. "
                "Tag a commit on main (or on release/* for a hotfix, docs/releasing.md)."]
    problems = []
    merges = git_out("rev-list", "--merges", f"{main}..{commit}").split()
    if merges:
        problems.append(f"{on} has merge commits that aren't on main ({', '.join(m[:9] for m in merges)}). "
                        "A hotfix branch holds only cherry-picks from main and the version bump.")
    for line in git_out("cherry", main, commit).splitlines():
        sign, _, sha = line.partition(" ")
        if sign == "+" and not is_version_bump(sha) and not is_adjusted_pick(sha, main):
            problems.append(f"{sha[:9]} on {on} is neither a cherry-pick of a commit on main nor the "
                            "version bump (only versionCode/versionName and the release notes).")
    return problems


def main(argv: list[str]) -> int:
    args = list(argv)
    opts = {"--main": "origin/main", "--branches": "refs/remotes/origin/release/"}
    positional = []
    while args:
        a = args.pop(0)
        if a in opts:
            if not args:
                print(f"{a} needs a value", file=sys.stderr)
                return 2
            opts[a] = args.pop(0)
        else:
            positional.append(a)
    if len(positional) != 1:
        print(__doc__, file=sys.stderr)
        return 2
    try:
        problems = check(positional[0], opts["--main"], opts["--branches"])
    except RuntimeError as e:
        print(f"::error::{e}")
        return 1
    for p in problems:
        print(f"::error::{p}")
    if problems:
        return 1
    print(f"{positional[0][:9]} may be released.")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
