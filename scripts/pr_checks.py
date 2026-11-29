#!/usr/bin/env python3
"""Mechanical pull request checks for CI (#606).

    pr_checks.py labels FILES          the labels a PR's changed files call for, one per line
    pr_checks.py fragment FILES LABELS fails if code changed with no changelog fragment
    pr_checks.py qa-gate LABELS        fails while the PR waits for QA
    pr_checks.py qa-stale PR_FILES PUSHED_FILES
                                       prints `stale` when a push changed the PR's own app code, so QA's
                                       labels no longer hold; `fresh` otherwise

FILES is a file listing the changed paths, one per line. LABELS is a JSON array of the PR's current
label names. CI calls these from .github/workflows/ci.yml; the rules live here so they're tested
(scripts/test_pr_checks.py, run by `cargo xtask ci`'s design step), not written in YAML.

Fragment names and types are checked separately by `release_notes.py check`.
"""

import fnmatch
import json
import os
import sys

# Labels a run may add. A PR's other labels (fleet, bug, ...) are never touched.
NEEDS_QA = "needs-qa"
QA_LIGHT = "qa-light"
QA_VERIFIED = "qa-verified"
NO_CHANGELOG = "no-changelog"

# Paths whose changes touch credentials or secure transport: the security label (review looks closer).
SECURITY_PATTERNS = [
    "core/crates/*/src/**/auth*",
    "core/crates/*/src/**/secret*",
    "core/crates/*/src/**/crypto*",
    "core/crates/*/src/**/tls*",
    "core/crates/*/src/**/credentials*",
    "core/crates/*/src/**/oauth/*",
]


def _match(path, pattern):
    # fnmatch's `*` crosses `/`, so `**` and `*` both match any depth here.
    return fnmatch.fnmatchcase(path, pattern.replace("**/", "*"))


def _is_android_test(path):
    return path.startswith("android/") and ("/src/test/" in path or "/src/androidTest/" in path)


def _is_docs(path):
    return (
        (path.startswith("docs/") and path != "docs/dev-mail.md")
        or path.startswith("website/")
        or ("/" not in path and path.endswith(".md"))
    )


def labels_for(files):
    """The labels these changed files call for.

    `needs-qa` when anything under android/ outside its tests changed; `qa-light` when only android
    tests did (never both, so qa-light can't let a UI change through the gate); an `area:` label per
    part of the tree; `security` for credential and TLS code.
    """
    files = [f for f in files if f]
    labels = set()
    android = [f for f in files if f.startswith("android/")]
    if android:
        labels.add("area:android")
        if any(not _is_android_test(f) for f in android):
            labels.add(NEEDS_QA)
        else:
            labels.add(QA_LIGHT)
    if any(f.startswith("core/") for f in files):
        labels.add("area:core")
    if any(_is_docs(f) for f in files):
        labels.add("area:docs")
    if any(f.startswith((".github/", "scripts/", "core/xtask/")) for f in files):
        labels.add("area:ci")
    if any(_match(f, p) for f in files for p in SECURITY_PATTERNS):
        labels.add("security")
    return labels


def fragment_problem(files, labels):
    """Why this PR fails the fragment check, or None.

    Code under core/ or android/app/src/main/ needs a changelog fragment in docs/changelog.d/ unless the
    PR is labelled no-changelog.
    """
    files = [f for f in files if f]
    code = [f for f in files if f.startswith(("core/", "android/app/src/main/"))]
    if not code or NO_CHANGELOG in labels:
        return None
    fragment = any(f.startswith("docs/changelog.d/") and f.endswith(".md") for f in files)
    if fragment:
        return None
    return (
        f"This PR changes code ({code[0]}{' and more' if len(code) > 1 else ''}) but adds no changelog "
        "fragment. Add docs/changelog.d/<issue>.<type>.md (see CONTRIBUTING.md), or label the PR "
        f"'{NO_CHANGELOG}' if the change needs no entry."
    )


QA_STATUS_CONTEXT = "mailbot-qa/passed"


def qa_passed(statuses, fleet_account):
    """Whether QA passed a commit (#762): its newest mailbot-qa/passed status is success and was set by
    the fleet's account. `statuses` is `GET /commits/<sha>/statuses` (newest first). Fails closed: with
    no fleet account to check the creator against, nothing counts, because a same-repository PR's own
    workflow could post the status as github-actions[bot] (#762 review, rule 93).
    """
    if not fleet_account:
        return False
    for status in statuses:
        if status.get("context") != QA_STATUS_CONTEXT:
            continue
        return status.get("state") == "success" and (status.get("creator") or {}).get("login") == fleet_account
    return False


def qa_gate_problem(labels, qa_passed=None):
    """Why the PR is still waiting for QA, or None.

    `qa_passed` is whether QA's `mailbot-qa/passed` commit status is on the PR's current head (#762, rule
    100). When it's given, it alone says whether QA passed: a label belongs to the PR, not to the commit
    QA tested, so after an app change it could pass code QA never saw. None keeps the old label check,
    for callers that don't read the status yet.
    """
    if NEEDS_QA not in labels:
        return None
    if qa_passed is not None:
        if qa_passed:
            return None
        return (
            f"Waiting for QA: the PR has '{NEEDS_QA}' and QA hasn't passed this head yet (no "
            "mailbot-qa/passed status on it; qa-pass.ps1 sets it). The builds may well have passed."
        )
    if QA_VERIFIED not in labels and QA_LIGHT not in labels:
        return (
            f"Waiting for QA: the PR has '{NEEDS_QA}' and not yet '{QA_VERIFIED}'. The builds may well "
            "have passed; this check turns green once QA labels the PR."
        )
    return None


def qa_is_stale(pr_files, pushed_files):
    """Whether a push makes QA's verdict stale (#606 review): it changed a file that the PR itself
    changes under android/, outside the tests. A push that only merges main touches main's files, not
    the PR's, so QA's labels stay. `pushed_files` None means the push couldn't be compared (a force push
    whose old head is gone): stale if the PR has app code, to be safe.
    """
    app = [f for f in pr_files if f and f.startswith("android/") and not _is_android_test(f)]
    if pushed_files is None:
        return bool(app)
    pushed = {f for f in pushed_files if f}
    return any(f in pushed for f in app)


CI_WORKFLOW_PATH = ".github/workflows/ci.yml"


def ci_passed_jobs(runs, jobs_by_run):
    """The job names that passed in this repository's own CI workflow for one head (#606 review).

    `runs` is the `workflow_runs` list from `GET /actions/runs?head_sha=...&event=pull_request`;
    `jobs_by_run` maps a run id to that run's `jobs` list. Only runs of ci.yml count: a job another
    workflow names `test` or `lint` must never stand in for CI's own (rule 93).
    """
    passed = set()
    for run in runs:
        if run.get("path") != CI_WORKFLOW_PATH:
            continue
        for job in jobs_by_run.get(str(run.get("id")), []):
            if job.get("conclusion") == "success":
                passed.add(job.get("name"))
    return passed


def _read_files(path):
    with open(path, encoding="utf-8") as f:
        return [line.strip() for line in f]


def main(argv=None):
    argv = sys.argv[1:] if argv is None else argv
    if not argv:
        print(__doc__, file=sys.stderr)
        return 2
    command, rest = argv[0], argv[1:]
    if command == "labels" and len(rest) == 1:
        for label in sorted(labels_for(_read_files(rest[0]))):
            print(label)
        return 0
    if command == "fragment" and len(rest) == 2:
        problem = fragment_problem(_read_files(rest[0]), set(json.loads(rest[1])))
    elif command == "qa-passed" and len(rest) == 2:
        # qa-passed STATUSES_JSON FLEET_ACCOUNT: prints true or false.
        with open(rest[0], encoding="utf-8") as f:
            statuses = json.load(f)
        print("true" if qa_passed(statuses, rest[1]) else "false")
        return 0
    elif command == "qa-gate" and len(rest) in (1, 2):
        passed = None if len(rest) == 1 else rest[1] == "true"
        problem = qa_gate_problem(set(json.loads(rest[0])), passed)
    elif command == "ci-passed" and len(rest) == 2:
        # ci-passed RUNS_JSON JOBS_DIR: one name per line. JOBS_DIR holds <run id>.json, each a jobs list.
        with open(rest[0], encoding="utf-8") as f:
            runs = json.load(f)
        jobs = {}
        for run in runs:
            path = os.path.join(rest[1], f"{run.get('id')}.json")
            if os.path.exists(path):
                with open(path, encoding="utf-8") as f:
                    jobs[str(run.get("id"))] = json.load(f)
        for name in sorted(ci_passed_jobs(runs, jobs)):
            print(name)
        return 0
    elif command == "qa-stale" and len(rest) == 2:
        try:
            pushed = _read_files(rest[1])
        except FileNotFoundError:
            pushed = None
        print("stale" if qa_is_stale(_read_files(rest[0]), pushed) else "fresh")
        return 0
    else:
        print(__doc__, file=sys.stderr)
        return 2
    if problem:
        # A GitHub Actions error annotation, shown on the PR's checks.
        print(f"::error::{problem}")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
