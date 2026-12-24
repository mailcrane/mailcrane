#!/usr/bin/env python3
"""Tests for prune_caches.py and its use in cache-warm.yml (#2895)."""
import json
import os
import re
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
SCRIPT = os.path.join(HERE, 'prune_caches.py')
WORKFLOW = os.path.join(HERE, '..', '..', '.github', 'workflows', 'cache-warm.yml')
MB = 1048576
SHA = 'a' * 40
_n = [0]


def entry(key, created, mb=10):
    _n[0] += 1
    return {'id': _n[0], 'key': key, 'created_at': created, 'size_in_bytes': mb * MB}


def run(entries):
    """The keys the script deletes, in its output order."""
    with tempfile.TemporaryDirectory() as d:
        path = os.path.join(d, 'caches.json')
        with open(path, 'w', encoding='utf-8') as f:
            json.dump([{'actions_caches': entries[:2]}, {'actions_caches': entries[2:]}], f)
        out = subprocess.run([sys.executable, '-I', SCRIPT, path], check=True, capture_output=True, text=True).stdout
    return [line.split('\t')[2] for line in out.splitlines()]


def home(job, created, sha='b'):
    return entry('gradle-home-v2|%s[android-setup]-%s' % (job, sha * 40), created)


class Selection(unittest.TestCase):
    def test_old_build_cache_entries_go_and_the_newest_stays(self):
        keys = run([
            entry('gradle-build-cache-v2-old1', '2026-12-20T10:00:00Z', 4100),
            entry('gradle-build-cache-v2-new', '2026-12-22T10:00:00Z', 4100),
            entry('gradle-build-cache-v2-old2', '2026-12-21T10:00:00Z', 4100),
        ])
        self.assertEqual(keys, ['gradle-build-cache-v2-old1', 'gradle-build-cache-v2-old2'])

    def test_dependencies_keep_the_newest_four(self):
        deps = [entry('gradle-dependencies-v2-h%d' % i, '2026-12-2%dT10:00:00Z' % i, 600) for i in range(6)]
        self.assertEqual(run(deps), ['gradle-dependencies-v2-h0', 'gradle-dependencies-v2-h1'])

    def test_timestamps_with_fractions_and_offsets_compare_by_time(self):
        keys = run([
            entry('gradle-build-cache-v2-new', '2026-12-22T10:00:00.5Z'),
            entry('gradle-build-cache-v2-old', '2026-12-22T10:00:00Z'),
            entry('gradle-build-cache-v2-older', '2026-12-22T11:00:00+02:00'),
        ])
        self.assertEqual(keys, ['gradle-build-cache-v2-older', 'gradle-build-cache-v2-old'])

    def test_four_or_fewer_dependencies_stay(self):
        deps = [entry('gradle-dependencies-v2-h%d' % i, '2026-12-2%dT10:00:00Z' % i) for i in range(4)]
        self.assertEqual(run(deps), [])

    def test_other_gradle_entries_are_left_alone(self):
        keys = run([
            entry('gradle-transforms-v2-a', '2026-12-01T10:00:00Z'),
            entry('gradle-transforms-v2-b', '2026-12-02T10:00:00Z'),
            entry('gradle-kotlin-dsl-v2-a', '2026-12-01T10:00:00Z'),
            entry('gradle-kotlin-dsl-v2-b', '2026-12-02T10:00:00Z'),
            entry('some-other-key', '2026-12-01T10:00:00Z'),
        ])
        self.assertEqual(keys, [])

    def test_homes_and_rust_keep_their_rules(self):
        keys = run([
            home('android-apk', '2026-12-20T10:00:00Z', 'b'),
            home('android-apk', '2026-12-21T10:00:00Z', 'c'),
            home('android-lint', '2026-12-20T10:00:00Z', 'b'),
            home('codeql', '2026-12-22T10:00:00Z', 'b'),
            entry('v0-rust-test-Linux-x64-abcdef-12345678', '2026-12-20T10:00:00Z'),
            entry('v0-rust-test-Linux-x64-abcdef-87654321', '2026-12-21T10:00:00Z'),
            entry('v0-rust-lint-Linux-x64-abcdef-12345678', '2026-12-21T10:00:00Z'),
        ])
        self.assertEqual(keys, [
            'gradle-home-v2|android-apk[android-setup]-' + 'b' * 40,
            'v0-rust-test-Linux-x64-abcdef-12345678',
            'gradle-home-v2|codeql[android-setup]-' + 'b' * 40,
        ])

    def test_output_is_oldest_first_with_id_size_and_key(self):
        a = entry('gradle-build-cache-v2-a', '2026-12-20T10:00:00Z', 4100)
        b = entry('gradle-build-cache-v2-b', '2026-12-21T10:00:00Z', 4100)
        with tempfile.TemporaryDirectory() as d:
            path = os.path.join(d, 'c.json')
            with open(path, 'w', encoding='utf-8') as f:
                json.dump([{'actions_caches': [b, a]}], f)
            out = subprocess.run([sys.executable, '-I', SCRIPT, path], check=True, capture_output=True, text=True).stdout
        self.assertEqual(out, '%d\t4100\tgradle-build-cache-v2-a\n' % a['id'])

    def test_empty_list_is_fine(self):
        self.assertEqual(run([]), [])


class Workflow(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with open(WORKFLOW, encoding='utf-8') as f:
            cls.text = f.read()

    def jobs(self):
        body = self.text.split('\njobs:\n', 1)[1]
        parts = re.split(r'\n  ([a-z-]+):\n', '\n' + body)
        return {parts[i]: parts[i + 1] for i in range(1, len(parts) - 1, 2)}

    def test_runs_after_main_ci(self):
        head = self.text.split('\njobs:\n', 1)[0]
        self.assertRegex(head, r'(?m)^  workflow_run:\n    workflows: \["CI"\]\n    types: \[completed\]\n    branches: \[main\]')

    def test_warm_jobs_skip_the_workflow_run_event(self):
        jobs = self.jobs()
        for name in ('test', 'lint', 'windows', 'android-lint', 'android-test'):
            self.assertIn("github.event_name != 'workflow_run'", jobs[name].split('steps:')[0], name)

    def test_workflow_run_has_its_own_concurrency_group_and_prunes_only_after_success(self):
        self.assertIn("group: cache-warm-${{ github.event_name == 'workflow_run' && 'prune' || 'warm' }}", self.text)
        self.assertIn("github.event.workflow_run.conclusion == 'success'", self.jobs()['prune'])

    def test_prune_runs_on_workflow_run_and_uses_the_script(self):
        prune = self.jobs()['prune']
        self.assertNotIn("github.event_name != 'workflow_run'\n", prune.split('steps:')[0])
        self.assertNotIn('\n    if: github.ref == \'refs/heads/main\' && github.event_name != \'workflow_run\'', prune)
        self.assertIn('python3 -I scripts/ci/prune_caches.py', prune)
        self.assertIn('sparse-checkout', prune)
        self.assertNotIn('jq -r', prune)


if __name__ == '__main__':
    unittest.main()
