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
  a commit on `main` or the version bump. A cherry-pick is a commit with the
  `(cherry picked from commit <sha>)` line that `git cherry-pick -x` writes,
  naming a commit on `main` (a merge: its first parent, `-x -m 1`), where
  every hunk the pick makes, file by file, is byte for byte one that commit
  makes, its three lines of context included: part of the fix may be left
  out, but nothing added, changed or moved, so a pick that needed adjusting
  doesn't count. (`git cherry`'s patch-ids ignore whitespace, so they aren't
  enough.) A binary, mode-only, symlink or empty-file change has no lines to
  compare, so it never counts. release.yml runs this script as it is on
  `main`, so a release branch can't change the check. The version bump is a commit that changes only the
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
# The whole line: a number or a quoted name, nothing after it (a lone CR is a line break to Kotlin).
VERSION_LINE = re.compile(r'^[ \t]*(versionCode[ \t]*=[ \t]*[0-9]+|versionName[ \t]*=[ \t]*"[^"\\\r]*")[ \t]*$')


def git(*args: str) -> subprocess.CompletedProcess:
    # Bytes, decoded by hand: text mode would turn a lone CR into a line break (#1097 review 4).
    # git writes paths as UTF-8 whatever the locale; surrogateescape keeps any other byte.
    out = subprocess.run(["git", *args], capture_output=True, check=False)
    out.stdout = out.stdout.decode("utf-8", "surrogateescape")
    out.stderr = out.stderr.decode("utf-8", "surrogateescape")
    return out


def lines_of(text: str) -> list[str]:
    """Lines as git's diff splits them: at LF only, so a CR stays inside the line it is in."""
    return text.split("\n")


def git_out(*args: str) -> str:
    out = git(*args)
    if out.returncode != 0:
        raise RuntimeError(f"git {' '.join(args)} failed: {out.stderr.strip()}")
    return out.stdout


def is_ancestor(commit: str, ref: str) -> bool:
    return git("merge-base", "--is-ancestor", commit, ref).returncode == 0


PICKED = re.compile(r"^\(cherry picked from commit ([0-9a-f]{7,40})\)$", re.MULTILINE)


def raw_changes(commit: str) -> list[tuple[str, str, str, str]]:
    """Each file `commit` changes, as (old mode, new mode, status letter, path). Read with `-z`, so
    a path git would quote (non-ASCII, a tab, a quote) comes through as it is (#1097 review 3)."""
    # A merge on main is read against its first parent, which is what `cherry-pick -x -m 1` takes.
    out = git_out(
        "diff-tree", "-z", "-r", "--raw", "--no-renames", "--no-commit-id", "--root",
        "--diff-merges=first-parent", commit,
    )
    fields = out.split("\0")
    changes = []
    for meta, path in zip(fields[0::2], fields[1::2]):
        old_mode, new_mode, _, _, status = meta.lstrip(":").split(" ")
        changes.append((old_mode, new_mode, status[:1], path))
    return changes


def file_statuses(commit: str) -> dict[str, str]:
    """Each file `commit` changes, with its status letter (A, M, D, ...)."""
    return {path: status for _, _, status, path in raw_changes(commit)}


def file_hunks(commit: str, path: str) -> Counter | None:
    """The hunks `commit` makes in `path`, each as its exact text: the lines it removes and adds
    with three lines of context around them, so a line counts only where its source put it
    (#1097 self-review: the same text elsewhere in the file is another change). Split at LF only,
    a CR or any other byte kept, and git's "no newline at end of file" mark kept. None when there
    are no lines to compare (binary, or an empty file)."""
    # One file per diff, named by a literal pathspec, so no header has to be parsed for it; no
    # external diff or textconv, so the lines are the file's own bytes.
    diff = git_out(
        "diff-tree", "-p", "-U3", "--no-ext-diff", "--no-textconv", "--no-renames", "--no-commit-id",
        "-r", "--root", "--diff-merges=first-parent", commit, "--", f":(literal){path}",
    )
    hunks: Counter = Counter()
    current: list[str] | None = None
    for line in lines_of(diff):
        if line.startswith("@@"):
            # The header's line numbers are left out: the shipped file may be longer or shorter.
            if current is not None:
                hunks["\n".join(current)] += 1
            current = []
        elif current is None:
            if line.startswith("Binary files "):
                return None
        elif line.startswith((" ", "+", "-", "\\")):
            # Inside hunks a `+++`/`---` line is content, not a header.
            current.append(line)
    if current is not None:
        hunks["\n".join(current)] += 1
    return hunks or None


def changed_hunks(commit: str, strict: bool = True) -> dict[str, Counter] | None:
    """Each file `commit` changes, with its hunks there ([`file_hunks`]). A file whose change
    can't be compared line by line (binary, a mode change, a symlink or submodule, an empty file)
    makes it None when `strict`, and is left out otherwise, so a source commit's binary file never
    stands in for anything."""
    hunks: dict[str, Counter] = {}
    for old_mode, new_mode, _, path in raw_changes(commit):
        modes = {old_mode, new_mode} - {"000000"}
        counted = file_hunks(commit, path) if len(modes) == 1 and modes <= {"100644", "100755"} else None
        if counted is None:
            if strict:
                return None
            continue
        hunks[path] = counted
    return hunks


def is_adjusted_pick(commit: str, main: str) -> bool:
    """Whether `commit` is `git cherry-pick -x` of a commit on `main` and every hunk it makes,
    file by file, is byte for byte one that commit makes, context included: part of the fix may
    be left out, nothing may be added or moved (#1097 review: naming a source isn't enough)."""
    message = git_out("log", "-1", "--format=%B", commit)
    mine = changed_hunks(commit)
    if not mine:
        return False
    for source in PICKED.findall(message):
        if not is_ancestor(source, main):
            continue
        theirs = changed_hunks(source, strict=False) or {}
        if all(path in theirs and not hunks - theirs[path] for path, hunks in mine.items()):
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
        # Plumbing with --text: no .gitattributes, external diff or textconv can hide the lines.
        diff = git_out(
            "diff-tree", "-p", "-U0", "--text", "--no-ext-diff", "--no-textconv", "--no-renames",
            "--no-commit-id", "-r", commit, "--", f":(literal){GRADLE}",
        )
        if "\n@@" not in "\n" + diff:
            return False
        in_hunk = False
        for line in lines_of(diff):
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
    # Every commit, not only those `git cherry` calls new: its patch-ids ignore whitespace, so a
    # changed string literal or indentation would pass as "the same patch" (#1097 review 4).
    for sha in git_out("rev-list", "--no-merges", f"{main}..{commit}").split():
        if not is_version_bump(sha) and not is_adjusted_pick(sha, main):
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
