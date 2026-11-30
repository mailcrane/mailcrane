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
  line that `git cherry-pick -x` writes, naming a commit on `main`, and
  changing no file that commit didn't change. The version bump is a
  commit that changes only the `versionCode` and `versionName` lines of
  android/app/build.gradle.kts, plus the release notes that
  `release_notes.py --apply --fastlane` writes (CHANGELOG.md, the used
  docs/changelog.d fragments, fastlane changelogs).

Anything else is refused with a GitHub `::error::` line and exit status 1.
Standard library only; run from the repository root, after fetching `main`
and `release/*`.
"""

import re
import subprocess
import sys

GRADLE = "android/app/build.gradle.kts"
# Files the version bump may change besides the Gradle file (release_notes.py's output).
NOTES = re.compile(
    r"^(CHANGELOG\.md"
    r"|docs/changelog\.d/[^/]+"
    r"|fastlane/metadata/android/[^/]+/changelogs/[0-9]+\.txt)$"
)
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


def changed_files(commit: str) -> set[str]:
    out = git_out("diff-tree", "--no-commit-id", "--name-only", "-r", "--root", commit)
    return {f for f in out.splitlines() if f}


PICKED = re.compile(r"^\(cherry picked from commit ([0-9a-f]{7,40})\)$", re.MULTILINE)


def is_adjusted_pick(commit: str, main: str) -> bool:
    """Whether `commit` is `git cherry-pick -x` of a commit on `main`, touching only that commit's files."""
    message = git_out("log", "-1", "--format=%B", commit)
    files = changed_files(commit)
    for source in PICKED.findall(message):
        if is_ancestor(source, main) and files and files <= changed_files(source):
            return True
    return False


def is_version_bump(commit: str) -> bool:
    """Whether `commit` changes only the version lines and release notes."""
    files = changed_files(commit)
    if not files:
        return False
    for f in files:
        if f == GRADLE:
            continue
        if not NOTES.match(f):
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
