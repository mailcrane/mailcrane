#!/usr/bin/env python3
"""Markdown for ci-ok's summary (#2263): the cleaned tail of a failed job's raw log.

The log is written by the code under test, so it is data: this script never uses it for a decision. It strips
the leading timestamps, cuts at the failing step's own (the last) `##[error]Process completed with exit code` line, keeps
the last 60 lines before it plus the last 20 lines before those that look like an error, drops compiler warnings,
passes every line through one_test_summary.clean_line (ANSI stripped, `::` and `##[` neutralised) and writes
the result inside a fence longer than any backtick run in it, capped at 20 KiB.

ci-ok runs this from a checkout of the base ref, never from the PR's own tree.
"""
import argparse
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from one_test_summary import clean_line, fence  # noqa: E402

MAX_BYTES = 20 * 1024
MAX_LOG_BYTES = 8 * 1024 * 1024
MAX_LINE = 400
TAIL_LINES = 60
EXTRA_LINES = 20
TIMESTAMP = re.compile(r'^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z ')
STEP_END = '##[error]Process completed with exit code'
INTERESTING = re.compile(r'error\[E|error:|FAILED|panicked at|AssertionError|FAILURE:|e: file:')
ANSI = re.compile(r'\x1b\[[0-9;?]*[ -/]*[@-~]')


def read_lines(data: bytes) -> list:
    """The log's lines: only the last 8 MB read, timestamps gone, each line cut at 400 characters."""
    data = data[-MAX_LOG_BYTES:]
    lines = []
    for line in data.decode('utf-8', 'replace').lstrip('\ufeff').split('\n'):
        # ANSI first: a cut inside an escape sequence would leave a stray ESC that clean_line can't match.
        line = ANSI.sub('', TIMESTAMP.sub('', line.rstrip('\r')))
        lines.append(line[:MAX_LINE])
    if lines and lines[-1] == '':
        lines.pop()
    return lines


def is_warning(line: str) -> bool:
    return ANSI.sub('', line).lstrip().startswith('warning:')


def pick(lines: list) -> tuple:
    """(extra lines matched before it, the last lines before the failing step's end)."""
    # The last such line: an earlier step that failed and was allowed to go on (continue-on-error, a retry)
    # printed one too, and the job ends at the step that really failed.
    cut = len(lines)
    for i, line in enumerate(lines):
        if line.startswith(STEP_END):
            cut = i
    start = max(0, cut - TAIL_LINES)
    tail = [x for x in lines[start:cut] if not is_warning(x)]
    # The last matches before the tail (the nearest to the failure), in log order; what comes after the
    # failing step's end is cleanup.
    found = [x for x in lines[:start] if INTERESTING.search(x) and not is_warning(x)]
    return found[-EXTRA_LINES:], tail


def code_span(text: str) -> str:
    return '`' + re.sub(r'[`\r\n]+', ' ', clean_line(text))[:200] + '`'


def build(data: bytes, job: str, step: str) -> str:
    where = f'job {code_span(job or "?")}' + (f', step {code_span(step)}' if step else '')
    lines = read_lines(data)
    if not any(x.strip() for x in lines):
        return f'No log text was available for {where}.\n'
    extra, tail = pick(lines)
    body = [clean_line(x) for x in tail]
    if extra:
        body = [clean_line(x) for x in extra] + ['-- last lines before the step ended --'] + body
    head = f'Raw log of {where}, written by the code under test and shown as quoted text:\n\n'
    note = ''
    # Over the cap: drop the oldest lines, so the end (the error) stays and the fence is always closed.
    while body and len((head + fence('\n'.join(body)) + '\n').encode('utf-8')) > MAX_BYTES - 80:
        body.pop(0)
        note = '(earlier lines cut to keep this under 20 KiB; the job log has the rest)\n'
    return head + fence('\n'.join(body)) + '\n' + note


def main(argv: list) -> int:
    p = argparse.ArgumentParser()
    p.add_argument('--log', help='the raw job log; default: stdin')
    p.add_argument('--job', default='')
    p.add_argument('--step', default='')
    p.add_argument('--out', required=True)
    args = p.parse_args(argv[1:])
    if args.log:
        with open(args.log, 'rb') as f:
            f.seek(0, os.SEEK_END)
            f.seek(max(0, f.tell() - MAX_LOG_BYTES))
            data = f.read()
    else:
        data = sys.stdin.buffer.read()
    with open(args.out, 'w', encoding='utf-8') as f:
        f.write(build(data, args.job, args.step))
    return 0


if __name__ == '__main__':
    sys.exit(main(sys.argv))
