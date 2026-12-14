#!/usr/bin/env python3
"""Builds result.md for run-one-test.yml (#2262) from the raw test output.

The log and the JUnit XML come from the code under test, so they are data: this script never uses them for a
decision (the verdict comes from the jobs' results and the build step's status file, plus the "matched no
test" lines), strips ANSI colour, prefixes every log line that could be read as a workflow command
(`::error::`, `::stop-commands::`, `##[`) with `[wf-cmd] `, writes the log inside a code fence longer than any
backtick run in it, and caps the result at 60 KiB.
"""
import argparse
import glob
import os
import re
import sys
import xml.etree.ElementTree as ET

MAX_BYTES = 60 * 1024
MAX_FAILURES = 30
FAILURE_LINES = 40
TAIL_LINES = 50
ANSI = re.compile(r'\x1b\[[0-9;?]*[ -/]*[@-~]')
CMD = re.compile(r'^\s*(::|##\[)')
GOLDEN = re.compile(r'screenshot|golden', re.IGNORECASE)


def clean_line(line: str) -> str:
    """One log line made safe to print: no ANSI, no workflow command."""
    line = ANSI.sub('', line).replace('\r', '')
    return '[wf-cmd] ' + line if CMD.match(line) else line


def one_line(text: str) -> str:
    return clean_line(' '.join(text.split()))[:200]


def fence(text: str) -> str:
    """text in a code fence longer than any backtick run in it."""
    longest = max((len(m) for m in re.findall(r'`+', text)), default=0)
    ticks = '`' * max(3, longest + 1)
    return f'{ticks}text\n{text}\n{ticks}'


def read_log(raw: str) -> list:
    path = os.path.join(raw, 'one-test.log')
    try:
        # Read at most the last 8 MB: a 5 MB log is read whole, a runaway one only by its end.
        with open(path, 'rb') as f:
            f.seek(0, os.SEEK_END)
            size = f.tell()
            f.seek(max(0, size - 8 * 1024 * 1024))
            data = f.read()
    except OSError:
        return []
    return [clean_line(line) for line in data.decode('utf-8', 'replace').split('\n')]


def junit(raw: str) -> dict:
    """Counts and failures from the JUnit XML files under raw/junit."""
    total = {'tests': 0, 'failures': 0, 'skipped': 0, 'failed': []}
    for path in sorted(glob.glob(os.path.join(raw, 'junit', '*.xml'))):
        try:
            # The XML is the code under test's: no DOCTYPE or ENTITY (entity bombs), and a size cap.
            if os.path.getsize(path) > 20 * 1024 * 1024:
                continue
            with open(path, 'rb') as fh:
                data = fh.read()
            if b'<!DOCTYPE' in data or b'<!ENTITY' in data:
                continue
            root = ET.fromstring(data)
        except (ET.ParseError, OSError):
            continue
        for case in root.iter('testcase'):
            total['tests'] += 1
            bad = case.find('failure')
            if bad is None:
                bad = case.find('error')
            if bad is not None:
                total['failures'] += 1
                text = (bad.get('message') or '') + '\n' + (bad.text or '')
                lines = [clean_line(x) for x in text.strip().split('\n')]
                total['failed'].append((one_line(case.get('classname') or '?'), one_line(case.get('name') or '?'), lines))
            elif case.find('skipped') is not None:
                total['skipped'] += 1
    return total


def rust_counts(lines: list) -> dict:
    passed = failed = 0
    for line in lines:
        m = re.match(r'test result: \w+\. (\d+) passed; (\d+) failed;', line)
        if m:
            passed += int(m.group(1))
            failed += int(m.group(2))
    return {'passed': passed, 'failed': failed}


def rust_failures(lines: list) -> list:
    """(name, first lines) for each `---- name stdout ----` block."""
    out = []
    i = 0
    while i < len(lines):
        m = re.match(r'---- (.+) stdout ----$', lines[i])
        if m:
            j = i + 1
            while j < len(lines) and not re.match(r'---- .+ stdout ----$|failures:$', lines[j]):
                j += 1
            out.append((m.group(1), [x for x in lines[i + 1:j]][:FAILURE_LINES]))
            i = j
        else:
            i += 1
    return out


def verdict(args, lines: list, status: str) -> str:
    jobs = {'android': args.android, 'rust': args.test}
    if args.check != 'success':
        return 'CANCELLED' if args.check == 'cancelled' else 'REFUSED'
    job = jobs.get(args.kind, '')
    if job == 'cancelled':
        return 'CANCELLED'
    if job == 'success':
        return 'PASSED'
    if job == 'failure':
        # Gradle's own refusal is the last lines of the log; the test's output can't fake the status file.
        nomatch = status == 'nomatch'
        return 'NO MATCH' if nomatch else 'FAILED'
    return 'FAILED'


def build(args) -> str:
    lines = read_log(args.raw)
    try:
        with open(os.path.join(args.raw, 'status')) as f:
            status = f.read().strip()
    except OSError:
        status = ''
    word = verdict(args, lines, status)
    what = f'{args.kind} `{args.filter}`' if args.kind and args.filter else 'refused input'
    if args.kind == 'rust' and args.crate:
        what = f'rust `{args.crate}` `{args.filter}`'
    out = [f'## One test: {what}: {word}', '']
    if word == 'REFUSED':
        out.append('The `check` job refused the inputs or the ref; nothing was built. Its log names the reason.')
    elif word == 'NO MATCH':
        out.append('The filter matched no test, so the run fails (a filter that selects nothing proves nothing).')
        if args.kind == 'rust':
            out.append('A test behind a Cargo feature is not built by this run (it enables no features); check the test for `#[cfg(feature = ...)]`.')
    elif word == 'CANCELLED':
        out.append('The run was cancelled (a newer dispatch for this branch and kind, the 20 minute limit, or a person). Last log lines:')
        out.append('')
        out.append(fence('\n'.join(lines[-TAIL_LINES:])))
    elif args.kind == 'android':
        counts = junit(args.raw)
        out.append(f"{counts['tests']} test(s) ran, {counts['failures']} failed, {counts['skipped']} skipped.")
        if GOLDEN.search(args.filter or ''):
            out.append('')
            out.append('Screenshot tests are compared only by `verifyRoborazziDebug`, as in full CI: this run does not compare goldens.')
        failed = counts['failed']
        for cls, name, text in failed[:MAX_FAILURES]:
            out += ['', f'### {cls}.{name}', fence('\n'.join(text[:FAILURE_LINES]))]
        if len(failed) > MAX_FAILURES:
            out += ['', f'{len(failed) - MAX_FAILURES} more failure(s) not shown.']
        if word == 'FAILED' and not failed:
            out += ['', 'No failing test case in the JUnit files (a build error?). Last log lines:', '', fence('\n'.join(lines[-TAIL_LINES:]))]
    else:
        counts = rust_counts(lines)
        out.append(f"{counts['passed']} test(s) passed, {counts['failed']} failed.")
        if args.crate == 'mailcrane-core' and (args.filter or '').startswith('fixtures'):
            out.append('')
            out.append('Run `cargo xtask ci --only test` for the feature-gated fixture tests: this run has no `--features`.')
        failed = rust_failures(lines)
        for name, text in failed[:MAX_FAILURES]:
            out += ['', f'### {name}', fence('\n'.join(text))]
        if len(failed) > MAX_FAILURES:
            out += ['', f'{len(failed) - MAX_FAILURES} more failure(s) not shown.']
        if word == 'FAILED' and not failed:
            out += ['', 'No failing test block in the log (a build error?). Last log lines:', '', fence('\n'.join(lines[-TAIL_LINES:]))]
    text = '\n'.join(out) + '\n'
    data = text.encode('utf-8')
    if len(data) > MAX_BYTES:
        text = data[:MAX_BYTES].decode('utf-8', 'ignore')
        # A cut can leave a fence open (an odd number of fence lines): close it before the note.
        opens = re.findall(r'(?m)^(`{3,})', text)
        if len(opens) % 2 == 1:
            text += '\n' + max(opens, key=len)
        text += '\n\n(result cut at 60 KiB; the run log has the rest)\n'
    return text


def main(argv: list) -> int:
    p = argparse.ArgumentParser()
    p.add_argument('--raw', required=True)
    p.add_argument('--kind', default='')
    p.add_argument('--crate', default='')
    p.add_argument('--filter', default='')
    p.add_argument('--check', default='')
    p.add_argument('--android', default='')
    p.add_argument('--test', default='')
    p.add_argument('--out', required=True)
    args = p.parse_args(argv[1:])
    text = build(args)
    with open(args.out, 'w', encoding='utf-8') as f:
        f.write(text)
    return 0


if __name__ == '__main__':
    sys.exit(main(sys.argv))
