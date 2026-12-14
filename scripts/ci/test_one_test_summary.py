#!/usr/bin/env python3
"""Tests for one_test_summary.py (#2262)."""
import os
import subprocess
import sys
import tempfile
import time
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
SCRIPT = os.path.join(HERE, 'one_test_summary.py')

JUNIT = """<?xml version="1.0" encoding="UTF-8"?>
<testsuite name="app.mailcrane.ui.message.ContentHeightTest" tests="2" failures="1">
  <testcase name="passes" classname="app.mailcrane.ui.message.ContentHeightTest" time="0.1"/>
  <testcase name="fails" classname="app.mailcrane.ui.message.ContentHeightTest" time="0.1">
    <failure message="expected:&lt;3&gt; but was:&lt;4&gt;" type="java.lang.AssertionError">java.lang.AssertionError: expected:&lt;3&gt; but was:&lt;4&gt;
	at app.mailcrane.ui.message.ContentHeightTest.fails(ContentHeightTest.kt:42)
```
::error::injected
</failure>
  </testcase>
</testsuite>
"""


def run(raw_files: dict, **kw) -> str:
    with tempfile.TemporaryDirectory() as d:
        raw = os.path.join(d, 'raw')
        for rel, data in raw_files.items():
            p = os.path.join(raw, rel)
            os.makedirs(os.path.dirname(p), exist_ok=True)
            with open(p, 'wb') as f:
                f.write(data if isinstance(data, bytes) else data.encode())
        os.makedirs(raw, exist_ok=True)
        out = os.path.join(d, 'result.md')
        args = [sys.executable, '-I', SCRIPT, '--raw', raw, '--out', out]
        for k, v in kw.items():
            args.append(f'--{k}={v}')
        subprocess.run(args, check=True)
        with open(out, encoding='utf-8') as f:
            return f.read()


class Summary(unittest.TestCase):
    def test_android_failure_has_counts_and_text(self):
        t = run({'junit/a.xml': JUNIT, 'one-test.log': 'BUILD FAILED\n', 'status': 'rc=1'},
                kind='android', filter='ContentHeightTest', check='success', android='failure', test='skipped')
        self.assertIn('android `ContentHeightTest`: FAILED', t)
        self.assertIn('2 test(s) ran, 1 failed', t)
        self.assertIn('### app.mailcrane.ui.message.ContentHeightTest.fails', t)
        self.assertIn('expected:<3> but was:<4>', t)
        # The fence is longer than the backtick run inside the failure text.
        self.assertIn('````text', t)
        self.assertIn('[wf-cmd] ::error::injected', t)
        self.assertNotIn('\n::error::', t)

    def test_android_pass(self):
        x = JUNIT.replace('<failure', '<skipped').replace('</failure>', '</skipped>')
        t = run({'junit/a.xml': x}, kind='android', filter='ContentHeightTest', check='success', android='success', test='skipped')
        self.assertIn(': PASSED', t)
        self.assertIn('2 test(s) ran, 0 failed', t)

    def test_golden_note(self):
        t = run({'junit/a.xml': JUNIT}, kind='android', filter='*ScreenshotTest', check='success', android='success', test='skipped')
        self.assertIn('verifyRoborazziDebug', t)

    def test_android_no_match(self):
        t = run({'one-test.log': 'No tests found for given includes: [x]\n', 'status': 'nomatch'},
                kind='android', filter='Nope', check='success', android='failure', test='skipped')
        self.assertIn(': NO MATCH', t)
        self.assertNotIn('Cargo feature', t)

    def test_rust_no_match_and_failure(self):
        t = run({'status': 'nomatch', 'one-test.log': 'test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out\n'},
                kind='rust', crate='mailcrane-core', filter='nope', check='success', android='skipped', test='failure')
        self.assertIn(': NO MATCH', t)
        self.assertIn('Cargo feature', t)
        log = ('\x1b[32mtest\x1b[0m a ... FAILED\n---- fixtures::tests::long stdout ----\nthread panicked\n::stop-commands::x\n\n'
               'failures:\n    a\ntest result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n')
        t = run({'status': 'rc=101', 'one-test.log': log}, kind='rust', crate='mailcrane-core', filter='fixtures::tests::long',
                check='success', android='skipped', test='failure')
        self.assertIn(': FAILED', t)
        self.assertIn('1 test(s) passed, 1 failed', t)
        self.assertIn('### fixtures::tests::long', t)
        self.assertIn('[wf-cmd] ::stop-commands::x', t)
        self.assertNotIn('Cargo feature', t)
        self.assertIn('cargo xtask ci --only test', t)
        self.assertNotIn('\x1b', t)

    def test_refused_and_cancelled(self):
        t = run({}, kind='', filter='', check='failure', android='skipped', test='skipped')
        self.assertIn('REFUSED', t)
        t = run({'one-test.log': '\n'.join(f'line {i}' for i in range(200))}, kind='android', filter='X', check='success', android='cancelled', test='skipped')
        self.assertIn('CANCELLED', t)
        self.assertIn('line 199', t)
        self.assertNotIn('line 100\n', t)

    def test_many_failures_are_capped(self):
        cases = ''.join(f'<testcase name="t{i}" classname="C"><failure message="m{i}">x</failure></testcase>' for i in range(45))
        t = run({'junit/a.xml': f'<testsuite>{cases}</testsuite>'}, kind='android', filter='C', check='success', android='failure', test='skipped')
        self.assertIn('### C.t29', t)
        self.assertNotIn('### C.t30', t)
        self.assertIn('15 more failure(s)', t)

    def test_huge_log_is_fast_and_capped(self):
        big = ('x' * 99 + '\n') * 50000  # 5 MB
        start = time.time()
        t = run({'one-test.log': big, 'status': 'rc=1'}, kind='rust', crate='c', filter='x', check='success', android='skipped', test='failure')
        self.assertLess(time.time() - start, 10)
        self.assertLessEqual(len(t.encode()), 61 * 1024)


if __name__ == '__main__':
    unittest.main()
