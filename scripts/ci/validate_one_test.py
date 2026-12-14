#!/usr/bin/env python3
"""The input patterns of run-one-test.yml (#2262), as the tested twin of the ones in the workflow.

The workflow's `check` job embeds these same patterns in its own `run:` step (a bash regex), so a PR can't
weaken the check it is run through; scripts/ci/test_validate_one_test.py asserts the workflow's text and
this file agree. scripts/fleet/run-one-test.ps1 uses the same patterns before any network call.

Usage: validate_one_test.py <android|rust> <crate> <filter>   exits 0, or 1 with one error line.
"""
import re
import sys

# Android: a class, a fully qualified name, Class.method, with * wildcards. Kotlin test names with backticks
# and spaces are not supported: use * for the spaces.
ANDROID_FILTER = r'^[A-Za-z0-9_$][A-Za-z0-9_.$*]{0,199}$'
# Rust: a cargo test name filter, module paths with ::.
RUST_FILTER = r'^[A-Za-z0-9_][A-Za-z0-9_:]{0,199}$'
CRATE = r'^[a-z0-9][a-z0-9_-]{0,59}$'


def errors(kind: str, crate: str, filt: str) -> list:
    """Every reason these inputs are refused (empty when they are fine)."""
    out = []
    if kind not in ('android', 'rust'):
        out.append('kind must be android or rust')
        return out
    if kind == 'android':
        if crate != '':
            out.append('crate is for kind=rust only')
        pattern = ANDROID_FILTER
    else:
        if not re.fullmatch(CRATE, crate):
            out.append('crate must match ' + CRATE)
        pattern = RUST_FILTER
    if filt == '':
        out.append('filter must not be empty')
    elif not re.fullmatch(pattern, filt):
        out.append('filter must match ' + pattern)
    elif '..' in filt:
        out.append('filter must not contain ..')
    return out


def main(argv: list) -> int:
    if len(argv) != 4:
        print('usage: validate_one_test.py <android|rust> <crate> <filter>', file=sys.stderr)
        return 1
    found = errors(argv[1], argv[2], argv[3])
    for e in found:
        print('error: ' + e, file=sys.stderr)
    return 1 if found else 0


if __name__ == '__main__':
    sys.exit(main(sys.argv))
