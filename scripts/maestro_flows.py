#!/usr/bin/env python3
"""Print the Maestro flows a CI run executes, one per line (#736).

Always the top-level android/maestro/*.yaml (the smoke flows). On a pull
request, plus the android/maestro/pr/*.yaml files the PR added or modified; on
every other event (push, schedule, workflow_dispatch), plus every pr/*.yaml
(the regression set). A path is used only if it matches a fixed pattern and
the file exists, so no shell metacharacter or option-looking name ever
reaches the maestro command line.

With --set mail (#2252): instead, the android/maestro/mail/*.yaml flows, which
need a mail server (dev-mail) and run in maestro.yml's flows-mail job; all of
them on every event (they are few), under the same name rules. --set smoke, the
default, is the list above.

Usage: maestro_flows.py [--set smoke|mail] <event_name> [<base_sha>]
"""
import re
import subprocess
import sys
from pathlib import Path

MAESTRO = "android/maestro"
PR_DIR = f"{MAESTRO}/pr"
PATTERN = re.compile(r"android/maestro/pr/[A-Za-z0-9][A-Za-z0-9._-]*\.yaml")
MAIL_DIR = f"{MAESTRO}/mail"
MAIL_PATTERN = re.compile(r"android/maestro/mail/[A-Za-z0-9][A-Za-z0-9._-]*\.yaml")
# The first character is a letter or digit: no leading dash (an option) or dot.
SETS = ("smoke", "mail")
WARN_ABOVE = 20


def git_diff_added_modified(base):
    """Paths under pr/ added or modified between the merge base and HEAD."""
    out = subprocess.run(
        ["git", "diff", "--name-only", "-z", "--diff-filter=AM", "--no-renames", f"{base}...HEAD", "--", PR_DIR],
        check=True, capture_output=True, text=True,
    ).stdout
    return [p for p in out.split("\0") if p]


def smoke_flows(root):
    return sorted(p.relative_to(root).as_posix() for p in (root / MAESTRO).glob("*.yaml"))


def all_pr_flows(root):
    return sorted(p.relative_to(root).as_posix() for p in (root / PR_DIR).glob("*.yaml")) if (root / PR_DIR).is_dir() else []


def accept(paths, root, warn, pattern=PATTERN, folder=PR_DIR):
    kept = []
    for path in sorted(set(paths)):
        if not pattern.fullmatch(path):
            warn(f"skipping {path!r}: not a plain {folder}/<name>.yaml path")
        elif not (root / path).is_file():
            warn(f"skipping {path!r}: the file does not exist")
        else:
            kept.append(path)
    return kept


def flows(event, base, root=Path("."), diff=git_diff_added_modified, warn=None):
    warn = warn or (lambda m: print(f"::warning::{m}", file=sys.stderr))
    run = smoke_flows(root)
    if event == "pull_request":
        if not base:
            warn("no base sha: running the smoke flows only")
            candidates = []
        else:
            try:
                candidates = diff(base)
            except (subprocess.CalledProcessError, OSError):
                warn(f"could not diff against {base}: running the smoke flows only")
                candidates = []
    else:
        candidates = all_pr_flows(root)
    run += accept(candidates, root, warn)
    if len(run) > WARN_ABOVE:
        warn(f"{len(run)} flows to run; the job times out after 30 minutes")
    return run


def mail_flows(root=Path("."), warn=None):
    """Every android/maestro/mail/*.yaml that passes the name rules, for any event."""
    warn = warn or (lambda m: print(f"::warning::{m}", file=sys.stderr))
    folder = root / MAIL_DIR
    found = [p.relative_to(root).as_posix() for p in folder.glob("*.yaml")] if folder.is_dir() else []
    run = accept(found, root, warn, MAIL_PATTERN, MAIL_DIR)
    if not run:
        warn(f"no flows in {MAIL_DIR}")
    return run


def main(argv):
    args = argv[1:]
    which = "smoke"
    if args[:1] == ["--set"]:
        if len(args) < 2 or args[1] not in SETS:
            print(__doc__, file=sys.stderr)
            return 2
        which, args = args[1], args[2:]
    if not 1 <= len(args) <= 2:
        print(__doc__, file=sys.stderr)
        return 2
    if which == "mail":
        chosen = mail_flows()
    else:
        chosen = flows(args[0], args[1] if len(args) > 1 else "")
    for flow in chosen:
        print(flow)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
