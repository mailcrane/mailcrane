#!/usr/bin/env python3
"""Mechanical pull request checks for CI (#606).

    pr_checks.py labels FILES [--entries ENTRIES] [--contents DIR] [--labels LABELS] [--reason OUT]
                                       the labels a PR's changed files call for, one per line. An
                                       android/ change is qa-light only for tests, and needs-qa with
                                       qa-light-ok for logic with its own JVM test (#1080): ENTRIES are `status<TAB>path` lines, DIR holds
                                       the head contents qa-candidates named, `force-qa` in LABELS keeps
                                       it needs-qa, and OUT gets the `label: reason` line
    pr_checks.py qa-candidates ENTRIES the main-source Kotlin files whose head contents `labels` needs
    pr_checks.py fragment FILES LABELS fails if code changed with no changelog fragment
    pr_checks.py qa-gate LABELS [PASSED]
                                       fails while the PR waits for QA; PASSED (true/false) is whether
                                       QA's mailbot-qa/passed status is on the head
    pr_checks.py qa-passed STATUSES FLEET
                                       prints true when the newest mailbot-qa/passed status is success
                                       and was set by FLEET
    pr_checks.py queue-gate NUMBER PR STATUSES FLEET
                                       fails when a queued fleet PR's head lacks review's clearance, or
                                       QA's pass for an android/ diff, set by FLEET (#1111): ci-ok on
                                       merge_group
    pr_checks.py qa-stale PR_FILES PUSHED_FILES
                                       prints `stale` when a push changed the PR's own app code, so QA's
                                       labels no longer hold; `fresh` otherwise
    pr_checks.py [--warn] path-table STATUS BODY SPEC_PATHS DIFF LABELS AUTHOR
                                       fails when fleet rule 123 needs a 'Path coverage' table (an added
                                       store migration; a closed issue whose spec lists paths; a new pub
                                       field or variant in store, core or ffi, waived by no-new-field)
                                       and the body has none naming a test (#1077)
    pr_checks.py [--warn] fixture STATUS LABELS BODY
                                       fails if mailcrane-mime's code (not the sanitiser) changed with no
                                       fixture added or changed under tests/fixtures/, unless labelled
                                       no-fixture with a 'No fixture: <reason>' line (#1077)
    pr_checks.py self-review BODY DRAFT LABELS FILES AUTHOR  fails a ready fleet PR without the self-review line;
                                       LABELS is a file holding a JSON list of label names (#1200)
    pr_checks.py closes BODY           the issues the body closes, one per line (at most 4)
    pr_checks.py spec-paths COMMENTS FLEET
                                       prints true when spec's comment (by FLEET) on a closed issue
                                       carries the '**Paths (rule 123)**' marker
    pr_checks.py migration-clash PR STATUS MAIN_MIGRATIONS OPEN_PRS
                                       fails if an older open PR adds a migration number this PR adds
                                       (#1077, rule 126); warns when the open-PR list was cut short

--warn prints the problem as a warning annotation and passes (a new check's first day).
STATUS is `git diff --name-status --no-renames` output. DIFF is `git diff --unified=100000` output
(whole files, so a field's struct is known). BODY is a file with the PR's description; it's only
matched, never run or printed. COMMENTS is a JSON array of issue comments. MAIN_MIGRATIONS lists
main's migration files, one per line. OPEN_PRS is {"complete": bool, "prs": [{number, added}]}.

FILES is a file listing the changed paths, one per line. LABELS is a JSON array of the PR's current
label names. CI calls these from .github/workflows/ci.yml and qa-gate.yml; the rules live here so they're tested
(scripts/test_pr_checks.py, run by `cargo xtask ci`'s design step), not written in YAML.

Fragment names and types are checked separately by `release_notes.py check`.
"""

import fnmatch
import json
import os
import re
import sys

# Labels a run may add. A PR's other labels (fleet, bug, ...) are never touched.
NEEDS_QA = "needs-qa"
QA_LIGHT = "qa-light"
# CI's classifier (#1080): a logic-only change, beside needs-qa, for which QA's light pass with no device
# is enough. Never qa-light itself: that is QA's own record of a light pass, read by qa-gate and board-sync.
QA_LIGHT_OK = "qa-light-ok"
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


def _segment_glob(pattern):
    """A glob where `*` stays inside one path segment, `**/` is any number of whole segments and a
    trailing `/**` is anything below (#1080 review: `**/res/**` mustn't match `features/`)."""
    out, i = "", 0
    while i < len(pattern):
        if pattern.startswith("**/", i):
            out, i = out + "(?:[^/]+/)*", i + 3
        elif pattern.startswith("/**", i) and i + 3 == len(pattern):
            out, i = out + "/.*", i + 3
        elif pattern[i] == "*":
            out, i = out + "[^/]*", i + 1
        elif pattern[i] == "?":
            out, i = out + "[^/]", i + 1
        else:
            out, i = out + re.escape(pattern[i]), i + 1
    return re.compile(out + r"\Z")


def _match_segments(path, pattern):
    return _segment_glob(pattern).match(path) is not None


def _light_problem(text):
    """Why a main-source Kotlin file's head text needs a device check, or None when it is logic only: no
    UI code, every import on LIGHT_IMPORTS, no Android API by its full name. Only matched, never run
    or printed (the reason names no import, so nothing from the PR reaches the comment)."""
    if UI_CODE.search(text):
        return "has UI code (Compose, a resource, an intent or a notification)"
    # Imports are read from the text as it is and with comments stripped (`import /* c */ java.io.File`);
    # the rest is matched on the raw text, so a `//` inside a string can't hide code after it.
    code = _COMMENT.sub(" ", text)
    for match in [*_IMPORT.finditer(text), *_IMPORT.finditer(code)]:
        name = match.group(1).replace("`", "")
        if not any(name.startswith(p) if p.endswith(".") else name == p for p in LIGHT_IMPORTS) or name.startswith(
            NOT_LIGHT_IMPORTS
        ):
            return "imports something outside the logic-only list"
        if _APP_DEVICE_PACKAGE.match(name):
            return "imports the app's background work, notification, navigation or security code"
    body = _PACKAGE_LINE.sub("", _IMPORT.sub("", text))
    # Any word `import` left (an odd spelling the pattern above didn't read) isn't trusted either.
    if re.search(r"(?<![\w.])import\b", body):
        return "imports something outside the logic-only list"
    if _DEVICE_NAME.search(text):
        return "names a worker, service, notifier, credential, lock, navigation or another device-bound class"
    if _QUALIFIED.search(body):
        return "uses a package by its full name"
    return None


def _is_android_test(path):
    return path.startswith("android/") and ("/src/test/" in path or "/src/androidTest/" in path)


def _is_docs(path):
    return (
        (path.startswith("docs/") and path != "docs/dev-mail.md")
        or path.startswith("website/")
        or ("/" not in path and path.endswith(".md"))
    )


FORCE_QA = "force-qa"

# QA-1 (#1080): an Android change is qa-light-ok only when it's logic covered by a JVM test. The rule
# fails closed (#1080 review): a file is light only when it passes the path rules below AND every import
# is on LIGHT_IMPORTS AND nothing in UI_CODE matches; anything unknown, unread or unexpected is needs-qa.
#
# Always needs-qa by path, before any content is read: resources, the manifest, navigation,
# notifications, widgets, app entry points and background work, security code, and the two
# security-sensitive viewers. Matched by whole path segments (`_match_segments`).
ALWAYS_QA_PATTERNS = [
    "android/**/res/**",
    "android/**/AndroidManifest.xml",
    "android/**/navigation/**",
    "android/**/notification*/**",
    "android/**/notify/**",
    "android/**/widget*/**",
    "android/**/work/**",
    "android/**/security/**",
    "android/**/auth/**",
    "android/**/oauth/**",
    "android/**/crypto/**",
    "android/**/tls/**",
    "android/**/pgp/**",
    # The same things outside those packages, by file name.
    "android/**/*Notification*.kt",
    "android/**/*Notifier*.kt",
    "android/**/*Widget*.kt",
    "android/**/*Receiver*.kt",
    "android/**/*Service*.kt",
    "android/**/*Activity*.kt",
    "android/**/*Application*.kt",
    "android/**/*Worker*.kt",
    "android/**/*Keystore*.kt",
    "android/**/*KeyStore*.kt",
    "android/**/*Secret*.kt",
    "android/**/*Credential*.kt",
    "android/**/*Auth*.kt",
    "android/**/*Crypto*.kt",
    "android/**/*Cert*.kt",
    "android/**/*Tls*.kt",
    "android/**/*Dns*.kt",
    "android/**/*Pgp*.kt",
    "android/**/*Navigation*.kt",
    "android/**/*NavHost*.kt",
    "android/**/*Route*.kt",
    "android/**/*Lock*.kt",
]
# The class-name parts of those file-name patterns: a light file that names one (an import, a
# same-package call, a full name) is needs-qa too (#1080 self-review), and so are SafeWebView and
# MessageScreen, the two sensitive viewers.
_DEVICE_NAME = re.compile(
    r"\b[A-Za-z0-9_]*(?:"
    + "|".join(
        re.escape(p[len("android/**/*") : -len("*.kt")])
        for p in ALWAYS_QA_PATTERNS
        if p.startswith("android/**/*") and p.endswith("*.kt")
    )
    + r"|SafeWebView|MessageScreen)[A-Za-z0-9_]*\b"
)
# The only imports a light file may have (#1080 review: a list of what's light, not of what isn't). An
# entry ending in "." is a prefix; any other is one exact name. Nothing from the Android framework but
# logging and the clock, no WorkManager, activity, Compose, crypto, network or file APIs.
LIGHT_IMPORTS = (
    "kotlin.",
    "kotlinx.coroutines.",
    "kotlinx.serialization.",
    "java.time.",
    "java.util.",
    "java.text.",
    "java.math.",
    "javax.inject.",
    "dagger.assisted.",
    "dagger.hilt.android.lifecycle.HiltViewModel",
    "androidx.lifecycle.ViewModel",
    "androidx.lifecycle.viewModelScope",
    "androidx.lifecycle.SavedStateHandle",
    "androidx.annotation.",
    "android.util.Log",
    "android.os.SystemClock",
    # The app's own code and the core's bindings; `app.mailcrane.R` is caught by UI_CODE.
    "app.mailcrane.",
    "uniffi.",
)
# Prefixes inside LIGHT_IMPORTS that still aren't light: Kotlin's file, process and reflection APIs.
NOT_LIGHT_IMPORTS = ("kotlin.io.", "kotlin.system.", "kotlin.reflect.", "kotlinx.coroutines.android.", "kotlinx.io.")
# Every import, also after `;` on one line (read with and without comments, `_COMMENT`).
_IMPORT = re.compile(r"(?:^|;)[ \t]*import[ \t]+([\w.*`]+)", re.MULTILINE)
_PACKAGE_LINE = re.compile(r"^[ \t]*package[ \t]+[\w.`]+", re.MULTILINE)
_COMMENT = re.compile(r"/\*.*?\*/|//[^\n]*", re.DOTALL)
# A package used by its full name in the code, needing no import (#1080 self-review): anything from
# Java, Android or a library, Kotlin's file and process APIs, and the app's own code by full name.
_QUALIFIED = re.compile(
    r"(?<![\w.])(?:java|javax|android|androidx|dalvik|okhttp3|okio|org|com|io|net|sun|dagger|"
    r"kotlin\.io|kotlin\.system|kotlin\.reflect|kotlinx\.io|app\.mailcrane)\.[A-Za-z_]"
)
# The app's own packages that ALWAYS_QA_PATTERNS puts on a device: importing one is needs-qa too.
_APP_DEVICE_PACKAGE = re.compile(
    r"^app\.mailcrane\.(?:\w+\.)*?(?:work|notify|notification\w*|widget\w*|navigation|security|auth|oauth|crypto|tls|pgp)\."
)
# The files that hold SafeWebView and MessageScreen. A test checks each still exists, so a move can't
# silently drop it from this list.
SENSITIVE_ANDROID_FILES = [
    "android/app/src/main/java/app/mailcrane/ui/message/MessageScreen.kt",
    "android/app/src/main/java/app/mailcrane/ui/message/SafeWebView.kt",
]
# A main-source Kotlin file is UI when its head contents match this (only matched, never run or printed).
UI_CODE = re.compile(
    r"@Composable|import\s+androidx\.(?:compose|glance|activity|work)\.|import\s+android\.(?:widget|view|app|webkit)\."
    r"|stringResource\(|painterResource\(|\bR\.\w+\.|import\s+[\w.]*\.R\b"
    r"|\bToast\b|\bNotification\w*(?:Compat|Manager|Channel)\w*\b|\bPendingIntent\b|\bstartActivity\("
    r"|\bIntent\b|\bWorkManager\b|\bContext\b"
)
# The only main-source files that can be light, by where they are and what they're called (#1080 review:
# an allow-list of logic-only paths, not a deny-list of UI ones): the app module's own package, a class
# name ending in one of these. A screen, section, row, theme or anything new is needs-qa.
LIGHT_SOURCE_ROOT = re.compile(r"^android/app/src/main/(?:java|kotlin)/app/mailcrane/(?:[a-z0-9_]+/)*[A-Za-z0-9]+\.kt\Z")
LIGHT_FILE_SUFFIXES = (
    "ViewModel",
    "State",
    "Model",
    "Store",
    "Repository",
    "Parser",
    "Formatter",
    "Validator",
    "Mapper",
    "Checker",
    "Rules",
    "Policy",
    "Reducer",
)
# More main-source Kotlin files than this: needs-qa without reading them (fail safe, and few API calls).
MAX_CLASSIFIED_FILES = 30


def _is_android_main_kotlin(path):
    return path.startswith("android/") and "/src/main/" in path and path.endswith(".kt")


_SOURCE_ROOT = re.compile(r"/src/(?:main|test)/(?:java|kotlin)/")


def _jvm_test_path(main_path):
    """`main_path`'s own JVM test, `<Stem>Test.kt` in the same module and package under src/test/, with
    the source root (java/ or kotlin/) normalised; None when the path has no such root."""
    if not _SOURCE_ROOT.search(main_path):
        return None
    return _SOURCE_ROOT.sub("/src/@/", main_path, count=1)[: -len(".kt")] + "Test.kt"


def _is_jvm_test_for(test_path, main_path):
    """Whether `test_path` is `main_path`'s own JVM unit test: exactly `<Stem>Test.kt`, same module and
    package, under src/test/ (#1080 review: a prefix like `SettingsViewModelTest.kt` doesn't cover
    `Settings.kt`). An instrumented test under src/androidTest/ isn't one."""
    want = _jvm_test_path(main_path)
    if want is None or "/src/test/" not in test_path or not _SOURCE_ROOT.search(test_path):
        return False
    return _SOURCE_ROOT.sub("/src/@/", test_path, count=1) == want


def qa_candidates(entries):
    """The main-source Kotlin files whose head contents the classifier needs, or [] when the path rules
    already decide (`entries` are (status, path) pairs from the PR's files: added, modified, removed,
    renamed...). CI fetches only these."""
    android = [(s, p) for s, p in entries if p.startswith("android/")]
    if not android or all(_is_android_test(p) for _, p in android):
        return []
    if _path_verdict(android) is not None:
        return []
    return sorted({p for _, p in android if _is_android_main_kotlin(p)})


def _path_verdict(android):
    """needs-qa's reason when the paths alone decide it, else None."""
    for status, path in android:
        if _is_android_test(path):
            continue
        if path in SENSITIVE_ANDROID_FILES:
            return f"`{_shown(path)}` is a security-sensitive viewer"
        if any(_match_segments(path, p) for p in ALWAYS_QA_PATTERNS):
            return (
                f"`{_shown(path)}` is a resource, the manifest, navigation, a notification, a widget, "
                "an app component, background work or security code"
            )
        if not _is_android_main_kotlin(path):
            return f"`{_shown(path)}` isn't main-source Kotlin"
        stem = path.rsplit("/", 1)[-1][: -len(".kt")]
        if not LIGHT_SOURCE_ROOT.match(path) or not stem.endswith(LIGHT_FILE_SUFFIXES):
            return f"`{_shown(path)}` isn't on the logic-only list (a view model, state, store, parser and so on in the app module)"
        if status in ("removed", "renamed"):
            return f"`{_shown(path)}` was {status}"
    main = {p for _, p in android if _is_android_main_kotlin(p)}
    if len(main) > MAX_CLASSIFIED_FILES:
        return f"{len(main)} main-source Kotlin files changed (more than {MAX_CLASSIFIED_FILES})"
    return None


def _shown(path):
    # A path goes into a PR comment inside backticks: no backtick, newline or angle bracket from it.
    return re.sub(r"[`<>\r\n]", "", path)


def qa_verdict(entries, contents=None, force_qa=False):
    """(label, reason) for the Android part of a PR, or (None, None) without one.

    `entries` are (status, path) pairs; `contents` maps a main-source Kotlin path to its head text, or to
    None when the fetch failed. `qa-light` when every changed file is a test; `qa-light-ok` when every
    changed non-test file is on the logic-only path list (LIGHT_SOURCE_ROOT, LIGHT_FILE_SUFFIXES, none
    of ALWAYS_QA_PATTERNS), was read, imports only LIGHT_IMPORTS, has no UI code, and has its own JVM
    test (`<Stem>Test.kt`, same package) added or changed in the PR. Anything else, anything unread, or
    `force-qa`, is `needs-qa` (fail closed, #1080 review).
    """
    contents = contents or {}
    entries = [(s or "modified", p) for s, p in entries if p]
    android = [(s, p) for s, p in entries if p.startswith("android/")]
    if not android:
        return None, None
    # force-qa first: it overrules every light answer, the tests-only one too (#1080 review).
    if force_qa:
        return NEEDS_QA, f"the `{FORCE_QA}` label is on"
    if all(_is_android_test(p) for _, p in android):
        return QA_LIGHT, "only Android tests changed"
    reason = _path_verdict(android)
    if reason:
        return NEEDS_QA, reason
    tests = [p for s, p in android if s != "removed" and _is_android_test(p)]
    covered = []
    for path in sorted({p for _, p in android if _is_android_main_kotlin(p)}):
        text = contents.get(path)
        if text is None:
            return NEEDS_QA, f"`{_shown(path)}` couldn't be read"
        problem = _light_problem(text)
        if problem:
            return NEEDS_QA, f"`{_shown(path)}` {problem}"
        stem = path.rsplit("/", 1)[-1][: -len(".kt")]
        if not any(_is_jvm_test_for(t, path) for t in tests):
            return NEEDS_QA, f"`{_shown(path)}` has no `{_shown(stem)}Test.kt` changed in its package under src/test/"
        covered.append(f"`{_shown(stem)}.kt` covered by `{_shown(stem)}Test.kt`")
    return QA_LIGHT_OK, "logic only; " + ", ".join(covered)


def labels_for(files, entries=None, contents=None, force_qa=False):
    """The labels these changed files call for.

    For an android/ change, from `qa_verdict`: `qa-light` for tests only; `needs-qa` beside `qa-light-ok`
    for logic with its own test (QA still passes the head, lightly); else `needs-qa`. Never qa-light
    beside needs-qa, which would let the change past the gate; an `area:` label per part of the tree; `security` for credential and
    TLS code. Without `entries` every file counts as modified, and without `contents` no main-source
    Kotlin file can be read, so only a tests-only change is light.
    """
    files = [f for f in files if f]
    labels = set()
    android = [f for f in files if f.startswith("android/")]
    if android:
        labels.add("area:android")
        qa, _ = qa_verdict(entries if entries is not None else [("modified", f) for f in files], contents, force_qa)
        labels.update((NEEDS_QA, QA_LIGHT_OK) if qa == QA_LIGHT_OK else (qa,))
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
SPEC_PATHS_MARKER = "**Paths (rule 123)**"
RERUN_HINT = "A body edit starts no CI run: edit the description, then `gh run rerun <run id> --failed`."

# Where a new field must be carried through every path (fleet rule 123).
RULE_123_DIRS = (
    "core/crates/mailcrane-store/src/",
    "core/crates/mailcrane-core/src/",
    "core/crates/mailcrane-ffi/src/",
)
MIGRATIONS_DIR = "core/crates/mailcrane-store/migrations/"
# auto-ready's docs-only paths (ci.yml), so the two exemptions agree.
_DOCS_ONLY = re.compile(r"^(docs/|website/|\.claude/agents/|[^/]+\.md$)")
_NOT_A_TEST = {"", "-", "todo", "n/a", "?"}


def _is_rust_test(path):
    return "/tests/" in path or path.endswith(("/tests.rs", "_tests.rs"))


def _strip_comments(body):
    """The body without HTML comments (the template's), as auto-ready reads it, and without a leading
    byte order mark (#2365), as the fleet's PowerShell checks read it."""
    return re.sub(r"<!--.*?-->", "", (body or "").lstrip("\ufeff"), flags=re.S)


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


_PUB_ITEM = re.compile(r"^\s*pub\s+(struct|enum)\s+(\w+)")
_ATTRS = re.compile(r"^\s*(#\[[^\]]*\]\s*)+")
_FIELD = re.compile(r"^\s*pub\s+([a-z_][a-z0-9_]*)\s*:")
_VARIANT = re.compile(r"^\s*([A-Z][A-Za-z0-9]*)\s*(,|\{|\(|=|$)")


def _member(kind, code):
    """The field or variant name a line of a `pub struct`/`pub enum` body declares, or None."""
    code = _ATTRS.sub("", code)
    m = (_FIELD if kind == "struct" else _VARIANT).match(code)
    return m.group(1) if m else None


def new_fields(diff):
    """The `pub` fields and `pub enum` variants a whole-file diff adds in RULE_123_DIRS, as
    (path, line) pairs. Compared by name, not by line (#1101 review): a field whose type changed, a
    reformatted variant or a reorder isn't new; only a name the item didn't have before is. An item
    is new when the old file had no item of that name (a header edited to add a generic still
    counts as the same item); a whole new type isn't a new field on a model. Test files are skipped;
    attributes before a variant (`#[default] Snoozed,`) are read past."""
    found = []
    files = []
    path, lines = None, []
    for raw in (diff or "").splitlines():
        if raw.startswith("+++ "):
            if path:
                files.append((path, lines))
            name = raw[4:].strip()
            name = name[2:] if name.startswith("b/") else name
            path = name if name.startswith(RULE_123_DIRS) and not _is_rust_test(name) else None
            lines = []
            continue
        if path is None or raw.startswith(("---", "@@", "diff ", "index ", "\\")):
            continue
        lines.append(raw)
    if path:
        files.append((path, lines))
    for path, lines in files:
        old_items = set()
        for raw in lines:
            if not raw.startswith("+"):
                m = _PUB_ITEM.match(_code_part(raw[1:]))
                if m:
                    old_items.add(m.group(2))
        kind, name, depth = None, None, 0
        old_members, added = set(), []

        def close():
            if kind and name in old_items:
                found.extend((path, line) for member, line in added if member not in old_members)

        for raw in lines:
            sign, line = raw[:1], raw[1:]
            code = _code_part(line)
            if kind is None:
                m = _PUB_ITEM.match(code)
                if m and "{" in code and sign != "-":
                    kind, name = m.group(1), m.group(2)
                    depth = code.count("{") - code.count("}")
                    old_members, added = set(), []
                    if depth <= 0:
                        kind = None
                continue
            if depth == 1:
                member = _member(kind, code)
                if member:
                    if sign == "+":
                        added.append((member, line.strip()))
                    else:
                        old_members.add(member)
            if sign != "-":
                depth += code.count("{") - code.count("}")
                if depth <= 0:
                    close()
                    kind, depth = None, 0
        close()
    return found


def _cells(row):
    cells = [c.strip() for c in row.strip().split("|")]
    if cells and cells[0] == "":
        cells = cells[1:]
    if cells and cells[-1] == "":
        cells = cells[:-1]
    return cells


def has_path_table(body):
    """The body (HTML comments dropped) has a `Path coverage` heading (any level; `Paths (rule 123)`
    too) and, under it, a Markdown table with a data row whose last cell names a test."""
    lines = _strip_comments(body).splitlines()
    heading = re.compile(r"^\s*#{1,6}\s+.*(path coverage|paths \(rule 123\))", re.I)
    start = next((i for i, l in enumerate(lines) if heading.match(l)), None)
    if start is None:
        return False
    past_rule = False
    for line in lines[start + 1:]:
        t = line.strip()
        if t.startswith("#"):
            break
        # GitHub tables may leave out the outer pipes (#1101 review): any line with a `|` counts.
        if "|" not in t:
            continue
        if re.fullmatch(r"\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?", t):
            past_rule = True
        elif past_rule:
            cells = _cells(t)
            if cells and cells[-1].strip("` ").lower() not in _NOT_A_TEST:
                return True
    return False


def _parse_status(lines):
    """`git diff --name-status` lines as (status letter, path) pairs."""
    out = []
    for line in lines:
        parts = line.split("\t")
        if len(parts) >= 2 and parts[0]:
            out.append((parts[0][0], parts[-1]))
    return out


def is_exempt(paths, author):
    """auto-ready's self-review exemption: Renovate's PRs, and docs-only PRs (gh lists at most 100
    files, so a list that long may be cut short and doesn't count as docs-only)."""
    paths = [p for p in paths if p]
    if author == "app/renovate":
        return True
    return 0 < len(paths) < 100 and all(_DOCS_ONLY.match(p) for p in paths)


SELF_REVIEW_PATTERN_FILE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "fleet", "self-review.pattern")


def self_review_pattern():
    """The self-review line (#981, rule 117), from the one file merge.ps1 and auto-ready read too
    (#1200). Written so ERE (grep -E), Python and .NET read it the same way: a literal tab character (ERE reads backslash-t in brackets as two characters), no backslash
    classes and no POSIX ones. Read when asked, so the other commands don't need the file checked out.
    Empty when the file is missing, unreadable or empty: the check then refuses (#1223). utf-8-sig drops
    a BOM, as merge.ps1's Get-Content does."""
    try:
        with open(SELF_REVIEW_PATTERN_FILE, encoding="utf-8-sig") as f:
            return f.read().strip()
    except (OSError, UnicodeDecodeError):
        return ""


SELF_REVIEW_FORM = "Self-review: done (<level>, <n> findings, <m> fixed)"


def self_review_problem(body, draft, labels, paths, author):
    """Why a ready fleet PR's body lacks the self-review line, or None. Drafts, PRs without the fleet
    label and auto-ready's exempt ones (docs-only, Renovate's) are never failed. HTML comments are
    dropped first, as merge.ps1 and auto-ready drop them."""
    if draft or "fleet" not in labels or is_exempt(paths, author):
        return None
    pattern = self_review_pattern()
    if not pattern:
        # An empty pattern matches any body: refuse, as auto-ready and merge.ps1 do (#1223).
        return "scripts/fleet/self-review.pattern is missing or empty, so the self-review line can't be checked (#1223)."
    if re.search(pattern, _strip_comments(body), flags=re.M):
        return None
    return (
        f"The body has no line of its own in the form '{SELF_REVIEW_FORM}', for example "
        "'Self-review: done (medium, 8 findings, 6 fixed)'. The level is the one /code-review ran at (low, medium, high, "
        "xhigh, max or ultra); the older form without a level is accepted too. Once the /code-review fixes are "
        "committed, fill the line in BEFORE you push them: a body edit starts no CI run. Anything else (kept "
        "findings, notes) goes on the next line, not inside the brackets: merge.ps1 refuses the PR without it "
        "(#981, #1200). Edit the description and this check runs again."
    )


def closing_issues(body):
    """The issues the body closes (`Closes|Fixes|Resolves #n`), at most 4, comments dropped."""
    found = []
    for n in re.findall(r"(?im)\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?)\s+#(\d+)", _strip_comments(body)):
        if n not in found:
            found.append(n)
    return found[:4]


def spec_lists_paths(comments, fleet):
    """Whether one of these issue comments is spec's (opening `**mailbot.spec`, or holding the
    `<!-- mailcrane:spec -->` marker), by the fleet account, with the `**Paths (rule 123)**` line. Anyone else's comment never counts: the repository is public."""
    if not fleet:
        return False
    for c in comments or []:
        login = ((c.get("user") or {}).get("login")) or ""
        body = c.get("body") or ""
        # A spec comment opens with spec's bold name, or holds the marker pr-sweep and label-ready read.
        is_spec = body.lstrip().startswith("**mailbot.spec") or "<!-- mailcrane:spec -->" in body
        if login != fleet or not is_spec:
            continue
        if any(l.lstrip().startswith(SPEC_PATHS_MARKER) for l in body.splitlines()):
            return True
    return False


def path_table_problem(status, body, spec_paths, diff="", labels=(), author=""):
    """Why this PR fails the rule-123 path-table check, or None (#1077). Required when the PR adds a
    store migration, closes an issue whose spec lists paths, or adds a `pub` field or `pub enum`
    variant to an existing item in store, core or ffi (unless labelled no-new-field: that trigger is
    a heuristic). Satisfied by a `Path coverage` table naming a test."""
    files = _parse_status(status)
    if is_exempt([p for _, p in files], author):
        return None
    triggers = []
    migrations = [p for st, p in files if st == "A" and p.startswith(MIGRATIONS_DIR)]
    if migrations:
        triggers.append(f"it adds a store migration ({migrations[0]})")
    if spec_paths:
        triggers.append("an issue it closes has spec's '**Paths (rule 123)**' list")
    if NO_NEW_FIELD not in labels:
        fields = new_fields(diff)
        if fields:
            path, line = fields[0]
            more = f" and {len(fields) - 1} more" if len(fields) > 1 else ""
            triggers.append(f"it adds a field or variant ({path}: `{line}`{more})")
    if not triggers or has_path_table(body):
        return None
    waiver = f" (for the field trigger only: label it '{NO_NEW_FIELD}' if nothing new is carried)" if all(
        t.startswith("it adds a field") for t in triggers
    ) else ""
    return (
        f"Fleet rule 123: {'; '.join(triggers)}, so the description needs a 'Path coverage' heading "
        "with a table of every path that must carry it, the last column naming the test that covers "
        f"it (not empty, -, TODO, n/a or ?){waiver}. {RERUN_HINT}"
    )


def _is_mime_code(path):
    return (
        path.startswith("core/crates/mailcrane-mime/src/")
        and not _is_rust_test(path)
        and not path.startswith("core/crates/mailcrane-mime/src/sanitize/")
        and path != "core/crates/mailcrane-mime/src/sanitize.rs"
    )


def fixture_problem(status, labels, body):
    """Why this PR fails the MIME fixture check, or None (#1077, AGENTS.md §7). The sanitiser (HTML
    and CSS) isn't MIME, so it's left out (the lead's call). A deleted fixture isn't a fixture."""
    files = _parse_status(status)
    code = [p for _, p in files if _is_mime_code(p)]
    if not code:
        return None
    if any(st in ("A", "M", "R", "C") and p.startswith("tests/fixtures/") for st, p in files):
        return None
    reason = any(
        l.strip().lower().startswith("no fixture:") and len(l.strip()[len("no fixture:"):].strip()) >= 10
        for l in _strip_comments(body).splitlines()
    )
    if NO_FIXTURE in labels and reason:
        return None
    if NO_FIXTURE in labels:
        return f"The PR is labelled '{NO_FIXTURE}' but its description has no 'No fixture: <reason>' line (at least 10 characters). {RERUN_HINT}"
    if reason:
        return f"The description gives a 'No fixture:' reason, but the PR isn't labelled '{NO_FIXTURE}': a label (a writer's act) waives the fixture, the body alone doesn't."
    return (
        f"This PR changes MIME code ({code[0]}{' and more' if len(code) > 1 else ''}) with no fixture "
        f"added or changed under tests/fixtures/ (AGENTS.md §7). Add one, or label the PR '{NO_FIXTURE}' "
        "and add a line 'No fixture: <reason>' to its description."
    )


_MIGRATION = re.compile(r"^" + re.escape(MIGRATIONS_DIR) + r"(\d{4})_[^/]*\.sql$")


def _numbers(paths):
    out = set()
    for p in paths:
        m = _MIGRATION.match(p or "")
        if m:
            out.add(int(m.group(1)))
    return out


def _migration_plan(main_migrations, adds):
    """pr-sweep's MIGRATION CLASH plan (Get-MigrationClashes), so the two never disagree: the
    unbroken run of numbers after main's highest stays (for a number added more than once, the
    oldest PR's first file keeps it); every other new file takes the next free number after that
    run, in PR order. `adds` is [(pr, number, file)]. Returns {(pr, file): number to renumber to},
    or None when main's migrations are unknown."""
    on_main = _numbers(main_migrations)
    if not on_main:
        return None
    highest = max(on_main)
    adds = sorted(set(adds), key=lambda a: (a[1], a[0], a[2]))
    keeper = {}
    nxt = highest + 1
    while True:
        first = next((a for a in adds if a[1] == nxt), None)
        if first is None:
            break
        keeper[nxt] = first
        nxt += 1
    plan = {}
    for a in sorted(adds, key=lambda a: (a[0], a[1], a[2])):
        if keeper.get(a[1]) == a:
            continue
        plan[(a[0], a[2])] = nxt
        nxt += 1
    return plan


def migration_clash_problem(pr, added, others, main_migrations=()):
    """Why this PR fails the migration-clash check, or None (#1077, rule 126): an older open PR
    (a lower number) adds a migration number this PR adds too. The number it's told to take is
    pr-sweep's plan, so two younger PRs are never told the same one. `added` is this PR's added
    migration paths; `others` is [{number, added}] for every other open PR, drafts included. A clash
    with main isn't checked here: check_migrations.py (#685) fails it."""
    def entries(number, paths):
        out = []
        for p in paths or []:
            m = _MIGRATION.match(p or "")
            if m:
                out.append((number, int(m.group(1)), p[len(MIGRATIONS_DIR):]))
        return out

    mine = entries(pr, added)
    if not mine:
        return None
    adds = list(mine)
    clashes = []
    for other in others or []:
        number = other.get("number")
        if not isinstance(number, int) or number == pr:
            continue
        theirs = entries(number, other.get("added"))
        adds += theirs
        if number < pr:
            clashes += [(n, number, f) for _, n, f in theirs if n in {m[1] for m in mine}]
    if not clashes:
        return None
    n, older, _ = min(clashes)
    plan = _migration_plan(main_migrations, adds)
    my_file = next(f for _, num, f in mine if num == n)
    take = (plan or {}).get((pr, my_file))
    where = f"Renumber {my_file} to {take:04d}" if take else "Take the number pr-sweep's MIGRATION CLASH row gives"
    return (
        f"#{older} already uses {n:04d} (it's the older PR, so it keeps the number; fleet rule 126). "
        f"{where}, the same plan as pr-sweep's MIGRATION CLASH row. A push to the older PR doesn't "
        "re-run this one, so pr-sweep's row stays the live view."
    )


QA_STATUS_CONTEXT = "mailbot-qa/passed"


REVIEW_STATUS_CONTEXT = "mailbot-review/cleared"


def _status_success(statuses, context, fleet_account):
    """Whether the newest `context` status in `statuses` (`GET /commits/<sha>/statuses`, newest first) is
    success and was set by the fleet's account. Fails closed without an account to check against."""
    if not fleet_account:
        return False
    for status in statuses:
        if status.get("context") != context:
            continue
        return status.get("state") == "success" and (status.get("creator") or {}).get("login") == fleet_account
    return False


def qa_passed(statuses, fleet_account):
    """Whether QA passed a commit (#762): its newest mailbot-qa/passed status is success and was set by
    the fleet's account. `statuses` is `GET /commits/<sha>/statuses` (newest first). Fails closed: with
    no fleet account to check the creator against, nothing counts, because a same-repository PR's own
    workflow could post the status as github-actions[bot] (#762 review, rule 93).
    """
    return _status_success(statuses, QA_STATUS_CONTEXT, fleet_account)




def queue_gate_problem(number, pr, statuses, fleet_account):
    """Why a PR in the merge queue mustn't merge, or None (#1111, rule 100). `pr` is `gh pr view --json
    author,labels,files,changedFiles,headRefOid`, plus `previous_files` from ci.yml's full read; `statuses` are its head's (`GET /commits/<head>/statuses`, newest first).

    `merge.ps1` checks review's clearance and QA's pass on the head it queues, but a later head (a merge
    of main) keeps auto-merge armed, and nothing checked it again before it merged (#1088, #1056 on 30
    Nov). ci-ok runs this on the merge group, the one place GitHub can't skip. A fleet PR needs review's
    `mailbot-review/cleared` on its current head, set by the fleet's account, and with any `android/`
    file QA's `mailbot-qa/passed` too. A file list that is cut short (`changedFiles` above the files listed;
    gh lists at most 100, so ci.yml's step reads the full list from the REST API first and puts it in `files`,
    #2435) counts as touching android/, as merge.ps1 and auto-queue count one they can't read in full (#1116
    review). Without `changedFiles`, a list of 100 or more counts as cut short too.
    Fleet PRs are those with the `fleet` label or by the fleet's account or Renovate, as merge.ps1 takes
    them by author, so taking the label off doesn't skip the gate (#1115 review). The maintainer's own
    unlabelled PRs are theirs. Fails closed with no fleet account.
    """
    labels = {label.get("name") for label in pr.get("labels") or []}
    author = ((pr.get("author") or {}).get("login") or "").strip()
    by_fleet = bool(fleet_account) and author == fleet_account
    if "fleet" not in labels and not by_fleet and author != "app/renovate":
        return None
    if not fleet_account:
        return (
            f"#{number}: the queue gate can't check review and QA because the FLEET_ACCOUNT repository "
            "variable is empty, so it fails closed (#1111)."
        )
    head = str(pr.get("headRefOid") or "")
    files = [f.get("path", "") for f in pr.get("files") or []]
    changed = pr.get("changedFiles")
    cut_short = len(files) >= 100 if changed is None else int(changed or 0) > len(files)
    # The old paths of renamed files (`previous_files`, from ci.yml's full read): a move out of android/ touches it.
    previous = [f.get("path", "") for f in pr.get("previous_files") or []]
    android = cut_short or any(p.startswith("android/") for p in files + previous)
    missing = []
    if not _status_success(statuses, REVIEW_STATUS_CONTEXT, fleet_account):
        missing.append("review clearance")
    if android and not qa_passed(statuses, fleet_account):
        missing.append("QA pass")
    if not missing:
        return None
    return (
        f"#{number}: the queued head {head[:7]} has no {' / '.join(missing)} on that commit (rule 100). "
        "Taken out of the queue by CI; auto-queue queues it again once review clears this head again "
        "(and QA passes it, for android/) (#1111)."
    )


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


def _read_entries(path):
    """`status<TAB>path` lines (the pulls/<n>/files API's status and filename) as pairs."""
    entries = []
    for line in _read_files(path):
        if "\t" in line:
            status, name = line.split("\t", 1)
            entries.append((status.strip(), name.strip()))
        elif line:
            entries.append(("modified", line))
    return entries


def _read_contents(directory):
    """Head contents fetched by CI: `manifest` lists `<n><TAB>path`, and `<n>` holds that file's text.
    A listed path with no `<n>` file failed to fetch (None: needs-qa)."""
    contents = {}
    manifest = os.path.join(directory, "manifest")
    if not os.path.exists(manifest):
        return contents
    for n, path in _read_entries(manifest):
        body = os.path.join(directory, n) if n.isdigit() else None
        if body and os.path.exists(body):
            with open(body, encoding="utf-8", errors="replace") as f:
                contents[path] = f.read()
        else:
            contents[path] = None
    return contents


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
    if command == "labels" and rest and len(rest) % 2 == 1:
        options = dict(zip(rest[1::2], rest[2::2]))
        if set(options) - {"--entries", "--contents", "--labels", "--reason"}:
            print(__doc__, file=sys.stderr)
            return 2
        files = _read_files(rest[0])
        entries = _read_entries(options["--entries"]) if "--entries" in options else None
        contents = _read_contents(options["--contents"]) if "--contents" in options else None
        current = set(json.loads(options.get("--labels", "[]")))
        force = FORCE_QA in current
        for label in sorted(labels_for(files, entries, contents, force)):
            print(label)
        if "--reason" in options:
            label, reason = qa_verdict(entries if entries is not None else [("modified", f) for f in files], contents, force)
            with open(options["--reason"], "w", encoding="utf-8") as f:
                f.write(f"{label}: {reason}\n" if label else "")
        return 0
    if command == "qa-candidates" and len(rest) == 1:
        for path in qa_candidates(_read_entries(rest[0])):
            print(path)
        return 0
    if command == "fragment" and len(rest) == 2:
        problem = fragment_problem(_read_files(rest[0]), set(json.loads(rest[1])))
    elif command == "path-table" and len(rest) == 6:
        problem = path_table_problem(
            _read_files(rest[0]),
            _read_text(rest[1]),
            rest[2] == "true",
            _read_text(rest[3]),
            set(json.loads(rest[4])),
            rest[5],
        )
    elif command == "fixture" and len(rest) == 3:
        problem = fixture_problem(_read_files(rest[0]), set(json.loads(rest[1])), _read_text(rest[2]))
    elif command == "self-review" and len(rest) == 5:
        # self-review BODY_FILE DRAFT LABELS_FILE FILES_FILE AUTHOR (#1200); the labels are a JSON list in a file
        problem = self_review_problem(
            _read_text(rest[0]), rest[1] == "true", set(json.loads(_read_text(rest[2]) or "[]")), _read_files(rest[3]), rest[4]
        )
    elif command == "closes" and len(rest) == 1:
        for n in closing_issues(_read_text(rest[0])):
            print(n)
        return 0
    elif command == "spec-paths" and len(rest) == 2:
        with open(rest[0], encoding="utf-8") as f:
            comments = json.load(f)
        print("true" if spec_lists_paths(comments, rest[1]) else "false")
        return 0
    elif command == "migration-clash" and len(rest) == 4:
        with open(rest[3], encoding="utf-8") as f:
            listing = json.load(f)
        added = [p for st, p in _parse_status(_read_files(rest[1])) if st == "A"]
        problem = migration_clash_problem(int(rest[0]), added, listing.get("prs") or [], _read_files(rest[2]))
        if not problem and not listing.get("complete", True):
            print("::warning::The open-PR list was cut short (over 100 PRs or 100 files), so a clash with an older PR may be missed; pr-sweep's MIGRATION CLASH row is the live view.")
    elif command == "qa-passed" and len(rest) == 2:
        # qa-passed STATUSES_JSON FLEET_ACCOUNT: prints true or false.
        with open(rest[0], encoding="utf-8") as f:
            statuses = json.load(f)
        print("true" if qa_passed(statuses, rest[1]) else "false")
        return 0
    elif command == "queue-gate" and len(rest) == 4:
        # queue-gate NUMBER PR_JSON STATUSES_JSON FLEET_ACCOUNT (#1111)
        with open(rest[1], encoding="utf-8") as f:
            pr = json.load(f)
        with open(rest[2], encoding="utf-8") as f:
            statuses = json.load(f)
        problem = queue_gate_problem(int(rest[0]), pr, statuses, rest[3])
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
