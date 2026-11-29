#!/usr/bin/env python3
"""Mechanical pull request checks for CI (#606).

    pr_checks.py labels FILES          the labels a PR's changed files call for, one per line
    pr_checks.py fragment FILES LABELS fails if code changed with no changelog fragment
    pr_checks.py qa-gate LABELS [PASSED]
                                       fails while the PR waits for QA; PASSED (true/false) is whether
                                       QA's mailbot-qa/passed status is on the head
    pr_checks.py qa-passed STATUSES FLEET
                                       prints true when the newest mailbot-qa/passed status is success
                                       and was set by FLEET
    pr_checks.py qa-stale PR_FILES PUSHED_FILES
                                       prints `stale` when a push changed the PR's own app code, so QA's
                                       labels no longer hold; `fresh` otherwise
    pr_checks.py [--warn] rule123 DIFF BODY LABELS
                                       fails if the diff adds a `pub` field or `pub enum` variant in
                                       store, core or ffi and the body has no `## Paths (rule 123)` table
                                       (#1077, fleet rule 123), unless labelled no-new-field
    pr_checks.py [--warn] fixture FILES BODY LABELS
                                       fails if mailcrane-mime's MIME code changed with no fixture under
                                       tests/fixtures/mime/, unless labelled no-fixture with a
                                       `No fixture: <reason>` line in the body (#1077)
    pr_checks.py migration-clash PR FILES MAIN_MIGRATIONS OPEN_PRS
                                       fails if another open PR, opened earlier (a lower number), adds a
                                       migration with a number this PR adds too (#1077, rule 126)

--warn prints the problem as a warning annotation and passes (a new check's first day).
DIFF is `git diff --unified=100000` output (whole files, so a field's struct is known). BODY is a
file with the PR's description. MAIN_MIGRATIONS lists main's migration files, one per line.
OPEN_PRS is `gh pr list --json number,files` output.

FILES is a file listing the changed paths, one per line. LABELS is a JSON array of the PR's current
label names. CI calls these from .github/workflows/ci.yml and qa-gate.yml; the rules live here so they're tested
(scripts/test_pr_checks.py, run by `cargo xtask ci`'s design step), not written in YAML.

Fragment names and types are checked separately by `release_notes.py check`.
"""

import fnmatch
import json
import re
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


NO_NEW_FIELD = "no-new-field"
NO_FIXTURE = "no-fixture"
RULE_123_HEADING = "## Paths (rule 123)"

# Where a new field must be carried through every path (fleet rule 123).
RULE_123_DIRS = (
    "core/crates/mailcrane-store/src/",
    "core/crates/mailcrane-core/src/",
    "core/crates/mailcrane-ffi/src/",
)
MIGRATIONS_DIR = "core/crates/mailcrane-store/migrations/"


def _is_rust_test(path):
    return "/tests/" in path or path.endswith(("/tests.rs", "_tests.rs"))


def _code_part(line):
    """A Rust line without its `//` comment and string contents, for counting braces."""
    out, in_str, k = [], False, 0
    while k < len(line):
        c = line[k]
        if in_str:
            if c == "\\":
                k += 1
            elif c == '"':
                in_str = False
        elif c == '"':
            in_str = True
        elif line.startswith("//", k):
            break
        else:
            out.append(c)
        k += 1
    return "".join(out)


_PUB_ITEM = re.compile(r"^\s*pub\s+(struct|enum)\s+\w+")
_FIELD = re.compile(r"^\s*pub\s+[a-z_][a-z0-9_]*\s*:")
_VARIANT = re.compile(r"^\s*[A-Z][A-Za-z0-9]*\s*(,|\{|\(|=|$)")


def new_fields(diff):
    """The `pub` fields and `pub enum` variants a whole-file diff adds in RULE_123_DIRS, as
    (path, line) pairs. Reads each file's lines (context and added) to know which `pub struct` or
    `pub enum` body a line sits in, one level deep; test files are skipped. A whole new struct or
    enum (its header added too) is a new type, not a new field on a model, so it doesn't count."""
    found = []
    path = None
    kind, depth, new_item = None, 0, False
    for raw in diff.splitlines():
        if raw.startswith("+++ "):
            name = raw[4:].strip()
            name = name[2:] if name.startswith("b/") else name
            path = name if name.startswith(RULE_123_DIRS) and not _is_rust_test(name) else None
            kind, depth = None, 0
            continue
        if path is None or raw.startswith(("---", "@@", "diff ", "index ", "\\")):
            continue
        if raw.startswith("-"):
            continue
        added = raw.startswith("+")
        line = raw[1:]
        code = _code_part(line)
        if kind is None:
            m = _PUB_ITEM.match(code)
            if m and "{" in code:
                kind, depth = m.group(1), code.count("{") - code.count("}")
                new_item = added
                if depth <= 0:
                    kind = None
            continue
        if added and depth == 1 and not new_item:
            if (kind == "struct" and _FIELD.match(code)) or (kind == "enum" and _VARIANT.match(code)):
                found.append((path, line.strip()))
        depth += code.count("{") - code.count("}")
        if depth <= 0:
            kind, depth = None, 0
    return found


def _has_paths_table(body):
    """The body has the rule-123 heading with a Markdown table of at least one row under it."""
    lines = (body or "").splitlines()
    try:
        start = next(i for i, l in enumerate(lines) if l.strip().lower() == RULE_123_HEADING.lower())
    except StopIteration:
        return False
    rows, past_rule = 0, False
    for line in lines[start + 1:]:
        t = line.strip()
        if t.startswith("#"):
            break
        if not t.startswith("|"):
            continue
        if re.fullmatch(r"\|?(\s*:?-+:?\s*\|)+\s*:?-*:?\s*\|?", t):
            past_rule = True
        elif past_rule:
            rows += 1
    return rows > 0


def rule123_problem(diff, body, labels):
    """Why this PR fails the rule-123 check, or None."""
    if NO_NEW_FIELD in labels:
        return None
    fields = new_fields(diff)
    if not fields or _has_paths_table(body):
        return None
    path, line = fields[0]
    more = f" (and {len(fields) - 1} more)" if len(fields) > 1 else ""
    return (
        f"This PR adds a new field or variant ({path}: `{line}`{more}). Fleet rule 123: list every "
        f"path that must carry it, and the test covering each, under a '{RULE_123_HEADING}' heading "
        f"as a table with at least one row, or label the PR '{NO_NEW_FIELD}' if nothing new is carried."
    )


def _is_mime_code(path):
    return (
        path.startswith("core/crates/mailcrane-mime/src/")
        and path.endswith(".rs")
        and not _is_rust_test(path)
        and not path.startswith(("core/crates/mailcrane-mime/src/sanitize/",))
        and path != "core/crates/mailcrane-mime/src/sanitize.rs"
    )


def fixture_problem(files, body, labels):
    """Why this PR fails the MIME fixture check, or None (#1077). The sanitiser (HTML and CSS) is
    not MIME, so it's left out."""
    files = [f for f in files if f]
    code = [f for f in files if _is_mime_code(f)]
    if not code or any(f.startswith("tests/fixtures/mime/") for f in files):
        return None
    reason = any(
        l.strip().lower().startswith("no fixture:") and l.strip()[len("no fixture:"):].strip()
        for l in (body or "").splitlines()
    )
    if NO_FIXTURE in labels and reason:
        return None
    if NO_FIXTURE in labels:
        return f"The PR is labelled '{NO_FIXTURE}' but its description has no 'No fixture: <reason>' line."
    return (
        f"This PR changes MIME code ({code[0]}{' and more' if len(code) > 1 else ''}) with no fixture "
        f"under tests/fixtures/mime/ (AGENTS.md: a fixture for every MIME change). Add one, or label "
        f"the PR '{NO_FIXTURE}' and add a line 'No fixture: <reason>' to its description."
    )


_MIGRATION = re.compile(r"^" + re.escape(MIGRATIONS_DIR) + r"(\d{4})_[^/]*\.sql$")


def _migration_numbers(paths, main):
    """The numbers of the migrations in `paths` that aren't on main."""
    out = set()
    for p in paths:
        m = _MIGRATION.match(p or "")
        if m and p not in main:
            out.add(int(m.group(1)))
    return out


def migration_clash(pr, files, main_migrations, open_prs):
    """Why this PR fails the migration-clash check, or None (#1077). Only the later PR (the higher
    number, which took the number second) fails; the earlier one keeps it (fleet rule 126)."""
    main = {p for p in main_migrations if p}
    mine = _migration_numbers(files, main)
    if not mine:
        return None
    taken = {int(m.group(1)) for m in map(_MIGRATION.match, main) if m}
    clashes = []
    for other in open_prs:
        number = other.get("number")
        paths = [f.get("path", "") for f in other.get("files") or []]
        theirs = _migration_numbers(paths, main)
        taken |= theirs
        if number is not None and number != pr and number < pr:
            clashes += [(n, number) for n in sorted(mine & theirs)]
    if not clashes:
        return None
    free = max(taken | mine) + 1
    n, other = clashes[0]
    return (
        f"Migration {n:04d} is also added by #{other}, opened earlier, which keeps the number "
        f"(fleet rule 126). Renumber this PR's migration to {free:04d}, the next free number."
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


def _read_text(path):
    with open(path, encoding="utf-8") as f:
        return f.read()


def _read_files(path):
    with open(path, encoding="utf-8") as f:
        return [line.strip() for line in f]


def main(argv=None):
    argv = sys.argv[1:] if argv is None else argv
    if not argv:
        print(__doc__, file=sys.stderr)
        return 2
    warn = argv[0] == "--warn"
    if warn:
        argv = argv[1:]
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
    elif command == "rule123" and len(rest) == 3:
        problem = rule123_problem(_read_text(rest[0]), _read_text(rest[1]), set(json.loads(rest[2])))
    elif command == "fixture" and len(rest) == 3:
        problem = fixture_problem(_read_files(rest[0]), _read_text(rest[1]), set(json.loads(rest[2])))
    elif command == "migration-clash" and len(rest) == 4:
        with open(rest[3], encoding="utf-8") as f:
            open_prs = json.load(f)
        problem = migration_clash(int(rest[0]), _read_files(rest[1]), _read_files(rest[2]), open_prs)
    elif command == "qa-passed" and len(rest) == 2:
        # qa-passed STATUSES_JSON FLEET_ACCOUNT: prints true or false.
        with open(rest[0], encoding="utf-8") as f:
            statuses = json.load(f)
        print("true" if qa_passed(statuses, rest[1]) else "false")
        return 0
    elif command == "qa-gate" and len(rest) in (1, 2):
        passed = None if len(rest) == 1 else rest[1] == "true"
        problem = qa_gate_problem(set(json.loads(rest[0])), passed)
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
    if problem and warn:
        # A new check's first day (#1077): shown on the PR's checks, not failing them.
        print(f"::warning::{problem}")
        return 0
    if problem:
        # A GitHub Actions error annotation, shown on the PR's checks.
        print(f"::error::{problem}")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
