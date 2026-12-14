#!/usr/bin/env python3
"""Tests for failed_step_tail.py (#2263)."""
import os
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
SCRIPT = os.path.join(HERE, 'failed_step_tail.py')
TS = '2026-12-14T09:00:00.0000000Z '


def run(log, job='android-test', step='Run the tests', via='stdin') -> str:
    data = log if isinstance(log, bytes) else log.encode()
    with tempfile.TemporaryDirectory() as d:
        out = os.path.join(d, 'tail.md')
        args = [sys.executable, '-I', SCRIPT, '--job', job, '--step', step, '--out', out]
        if via == 'file':
            path = os.path.join(d, 'job.log')
            with open(path, 'wb') as f:
                f.write(data)
            subprocess.run(args + ['--log', path], check=True)
        else:
            subprocess.run(args, input=data, check=True)
        with open(out, encoding='utf-8') as f:
            return f.read()


def stamped(*lines) -> str:
    return '\n'.join(TS + x for x in lines) + '\n'


class Tail(unittest.TestCase):
    def test_gradle_log(self):
        log = stamped(
            'Starting', 'warning: unused variable x', 'w: file:///a.kt:1 deprecated',
            'FooTest > bar FAILED', '    java.lang.AssertionError: expected 3',
            'FAILURE: Build failed with an exception.', '\x1b[31mBUILD FAILED\x1b[0m',
            '##[error]Process completed with exit code 1.', 'Post job cleanup.')
        for via in ('stdin', 'file'):
            out = run(log, via=via)
            self.assertIn('`android-test`', out)
            self.assertIn('`Run the tests`', out)
            self.assertNotIn('warning:', out)
            self.assertNotIn('2026-12-14T', out)
            self.assertNotIn('\x1b', out)
            self.assertNotIn('Post job cleanup', out)
            self.assertNotIn('Process completed', out)
            body = out.rstrip().split('\n')
            self.assertEqual(body[-1], '```')
            self.assertEqual(body[-2], 'BUILD FAILED')
            self.assertIn('FooTest > bar FAILED', out)

    def test_extra_matches_from_before_the_tail(self):
        log = stamped('error[E0432]: unresolved import') + stamped(*['noise %d' % i for i in range(100)])
        out = run(log)
        self.assertIn('error[E0432]: unresolved import', out)
        self.assertNotIn('noise 10\n', out)
        self.assertIn('noise 99', out)

    def test_cuts_at_the_failing_step_not_an_earlier_one(self):
        log = stamped('retry output', '##[error]Process completed with exit code 1.', 'retry passed',
                      *['build %d' % i for i in range(70)], 'real failure FAILED',
                      '##[error]Process completed with exit code 1.', 'cleanup')
        out = run(log)
        self.assertIn('real failure FAILED', out)
        self.assertNotIn('cleanup', out)

    def test_extras_are_the_last_matches(self):
        log = stamped(*['error: early %d' % i for i in range(30)], *['noise %d' % i for i in range(100)])
        out = run(log)
        self.assertIn('error: early 29', out)
        self.assertIn('error: early 10', out)
        self.assertNotIn('error: early 9\n', out)

    def test_cut_inside_an_escape_leaves_no_esc(self):
        out = run('a' * 398 + '\x1b[31;1mred\x1b[0m\n')
        self.assertNotIn('\x1b', out)

    def test_commands_and_fence(self):
        log = stamped('::error::x', '##[group]y', '``````', 'plain')
        out = run(log)
        self.assertIn('[wf-cmd] ::error::x', out)
        self.assertIn('[wf-cmd] ##[group]y', out)
        self.assertNotIn('\n::error::x', out)
        self.assertNotIn('\n##[group]', out)
        self.assertIn('\n```````text\n', out)
        self.assertEqual(out.rstrip().split('\n')[-1], '```````')

    def test_names_are_neutralised(self):
        out = run('x\n', job='a`b::error::c', step='##[x]')
        self.assertNotIn('\n::', out)
        self.assertIn('[wf-cmd] ##[x]', out)

    def test_no_step_end_line_gives_last_60(self):
        out = run(stamped(*['line %d' % i for i in range(200)]))
        self.assertIn('line 199', out)
        self.assertIn('line 140', out)
        self.assertNotIn('line 139\n', out)

    def test_big_log(self):
        out = run(('x' * 1000000 + '\n') * 3 + stamped('last error line'))
        data = out.encode()
        self.assertLessEqual(len(data), 20 * 1024)
        self.assertIn('last error line', out)
        self.assertEqual(out.count('```'), 2)

    def test_many_long_lines_keeps_the_end_and_closes_the_fence(self):
        out = run(''.join('%03d %s\n' % (i, 'y' * 395) for i in range(500)) + 'the end\n')
        self.assertLessEqual(len(out.encode()), 20 * 1024)
        self.assertIn('the end', out)
        self.assertIn('earlier lines cut', out)
        self.assertEqual(out.count('```'), 2)

    def test_empty_log(self):
        for log in ('', '\n\n'):
            out = run(log)
            self.assertIn('No log text', out)
            self.assertNotIn('```', out)

    def test_eight_mb_cap(self):
        out = run(b'first marker\n' + b'z\n' * (5 * 1024 * 1024) + b'end\n')
        self.assertNotIn('first marker', out)
        self.assertIn('end', out)


if __name__ == '__main__':
    unittest.main()
