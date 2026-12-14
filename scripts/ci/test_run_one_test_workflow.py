#!/usr/bin/env python3
"""Shape tests for .github/workflows/run-one-test.yml (#2262), text-based."""
import os
import re
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


def read(*parts) -> str:
    with open(os.path.join(ROOT, *parts), encoding='utf-8') as f:
        return f.read()


WF = read('.github', 'workflows', 'run-one-test.yml')


def run_blocks(text: str) -> list:
    """The text of every `run:` step: the one-line value, or the indented block after `run: |`."""
    blocks = []
    lines = text.split('\n')
    for i, line in enumerate(lines):
        m = re.match(r'^(\s*)(?:- )?run:\s*(.*)$', line)
        if not m:
            continue
        indent = len(m.group(1))
        if m.group(2) and not m.group(2).startswith('|'):
            blocks.append(m.group(2))
            continue
        body = []
        for nxt in lines[i + 1:]:
            if nxt.strip() and len(nxt) - len(nxt.lstrip()) <= indent:
                break
            body.append(nxt)
        blocks.append('\n'.join(body))
    return blocks


class Shape(unittest.TestCase):
    def test_no_inputs_or_job_outputs_inside_run(self):
        blocks = run_blocks(WF)
        self.assertGreaterEqual(len(blocks), 4)
        for b in blocks:
            self.assertNotIn('${{', b, b)

    def test_job_ids(self):
        jobs = re.findall(r'^  ([a-z-]+):$', WF.split('\njobs:\n', 1)[1], re.M)
        self.assertEqual(jobs, ['check', 'android-test', 'test', 'summary'])

    def test_no_cache_saves(self):
        self.assertIn('save-if: false', WF)
        self.assertNotIn("github.ref == 'refs/heads/main'", WF)
        self.assertIn('cache-key: android-test', WF)
        self.assertIn('key: test', WF)

    def test_refuses_main_and_non_branches(self):
        self.assertIn('refs/heads/main) refuse', WF)
        self.assertIn('refs/heads/*) ;;', WF)
        self.assertIn('*) refuse "this runs on a branch only', WF)

    def test_permissions_and_credentials(self):
        self.assertRegex(WF, r'(?m)^permissions: \{\}$')
        self.assertNotIn('secrets.', WF)
        self.assertEqual(WF.count('persist-credentials: false'), 3)
        self.assertNotIn('write', re.sub(r'#.*', '', WF).replace('permissions: {}', ''))

    def test_same_toolchain_and_env_as_ci(self):
        ci = read('.github', 'workflows', 'ci.yml')
        for pin in ['dtolnay/rust-toolchain@e3de266d830a87de7ef0d2a8fd0427848d6e58f1', 'Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0',
                    'toolchain: "1.100.0"', 'CARGO_TERM_COLOR: always', 'NDK_VERSION: "30.0.16248370"']:
            self.assertIn(pin, WF)
            self.assertIn(pin, ci)

    def test_concurrency_and_name(self):
        self.assertIn('group: one-test-${{ github.ref }}-${{ inputs.kind }}', WF)
        self.assertIn('cancel-in-progress: true', WF)
        m = re.search(r'^run-name: (.*)$', WF, re.M)
        self.assertNotIn('inputs.filter', m.group(1))

    def test_zero_test_check_counts_cargo_totals(self):
        self.assertIn('test result:', WF)
        self.assertIn('matched no test', WF)


if __name__ == '__main__':
    unittest.main()
