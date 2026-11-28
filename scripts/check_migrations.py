"""Checks that store migrations stay append-only (#685, AGENTS.md §9).

A migration that may already have run on someone's phone can never change:
the database it built would no longer match the code. So, against a base
commit:

- an existing migration file must not be modified or deleted (adding new
  ones is fine);
- no two migration files may share a number (fleet rule 81: the PR that
  merges second takes the next free number).

Usage: python3 scripts/check_migrations.py <base-commit>
Prints what's wrong and exits 1, or exits 0. Runs in CI's `changes` job.
"""

import re
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

MIGRATIONS = "core/crates/mailcrane-store/migrations"
NAME = re.compile(r"^(\d{4})_[a-z0-9_]+\.sql$")


def problems(changes, files):
    """What breaks the rules.

    `changes` is a list of (status, path) pairs from `git diff --name-status
    --no-renames <base> HEAD -- MIGRATIONS`; `files` is the migration
    folder's file names at HEAD.
    """
    found = []
    for status, path in changes:
        kind = status[:1]
        if kind == "M":
            found.append(
                f"{path} is an existing migration and was modified. Migrations are "
                "append-only: put it back as it was and add a new migration instead."
            )
        elif kind == "D":
            found.append(
                f"{path} is an existing migration and was deleted. Migrations are "
                "append-only: put it back and add a new migration instead."
            )
        elif kind not in ("A",):
            found.append(f"{path}: unexpected change '{status}' to a migration.")
    by_number = defaultdict(list)
    for name in sorted(files):
        match = NAME.match(name)
        if match:
            by_number[match.group(1)].append(name)
        elif name.endswith(".sql"):
            found.append(f"{MIGRATIONS}/{name} isn't named NNNN_lower_snake_case.sql.")
    for number, names in sorted(by_number.items()):
        if len(names) > 1:
            found.append(
                f"migration number {number} is used by {', '.join(names)}. Take the next "
                "free number when you rebase (fleet rule 81)."
            )
    return found


def main(argv):
    if len(argv) != 2:
        print(__doc__.strip().splitlines()[-3], file=sys.stderr)
        return 2
    base = argv[1]
    out = subprocess.run(
        ["git", "diff", "--name-status", "--no-renames", base, "HEAD", "--", MIGRATIONS],
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    changes = [tuple(line.split("\t", 1)) for line in out.splitlines() if "\t" in line]
    files = [p.name for p in Path(MIGRATIONS).iterdir() if p.is_file()]
    found = problems(changes, files)
    for line in found:
        print(f"::error title=Migrations are append-only::{line}")
    if not found:
        print("migrations: append-only, numbers unique")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
