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


NOW = '2026-12-25T02:00:00Z'


def entry(key, created, mb=10, read=None):
    _n[0] += 1
    return {'id': _n[0], 'key': key, 'created_at': created, 'last_accessed_at': read or created,
            'size_in_bytes': mb * MB}


def run(entries, now=NOW):
    """The keys the script deletes, in its output order."""
    with tempfile.TemporaryDirectory() as d:
        path = os.path.join(d, 'caches.json')
        with open(path, 'w', encoding='utf-8') as f:
            json.dump([{'actions_caches': entries[:2]}, {'actions_caches': entries[2:]}], f)
        out = subprocess.run([sys.executable, '-I', SCRIPT, path, now], check=True, capture_output=True, text=True).stdout
    return [line.split('\t')[2] for line in out.splitlines()]


def home(job, created, sha='b'):
    return entry('gradle-home-v2|%s[android-setup]-%s' % (job, sha * 40), created)


GB = 1024  # MB


class Budget(unittest.TestCase):
    """#3198: over 8 GiB, older build-cache entries go first; the dependencies entry and homes stay."""
    NOW = '2026-12-28T09:00:00Z'

    def pointer(self):
        """A zero-size home from 05:00, so the anchor is 04:00 and today's rules keep every build cache below."""
        h = home('android-apk', '2026-12-28T05:00:00Z')
        h['size_in_bytes'] = 0
        return h

    def listing(self, c_mb=3482):
        # Every build cache was read after the anchor (the home, 07:28 minus an hour), so only the budget acts.
        return [
            home('android-test', '2026-12-28T07:28:00Z'),
            entry('gradle-dependencies-v2-d', '2026-12-28T07:28:00Z', 700, '2026-12-28T07:30:00Z'),
            entry('gradle-build-cache-v2-a', '2026-12-28T05:00:00Z', 3174, '2026-12-28T07:40:00Z'),
            entry('gradle-build-cache-v2-b', '2026-12-28T06:00:00Z', 3379, '2026-12-28T07:41:00Z'),
            entry('gradle-build-cache-v2-c', '2026-12-28T07:00:00Z', c_mb, '2026-12-28T07:42:00Z'),
            entry('v0-rust-lint-x64-1-aaaaaaaa', '2026-12-28T04:00:00Z', 500),
        ]

    def test_deletes_the_oldest_build_caches_until_under_the_budget(self):
        # 10 + 700 + 3174 + 3379 + 3482 + 500 = 11245 MB; without a: 8071 <= 8192, so only a goes.
        self.assertEqual(run(self.listing(), self.NOW), ['gradle-build-cache-v2-a'])

    def test_goes_on_to_the_next_while_still_over(self):
        # c of 4000 MB: 11763 - 3174 = 8589 > 8192, so b goes too (5210 left); c stays as the newest.
        self.assertEqual(run(self.listing(4000), self.NOW), ['gradle-build-cache-v2-a', 'gradle-build-cache-v2-b'])

    def test_a_total_exactly_at_the_budget_deletes_nothing(self):
        entries = [
            entry('gradle-build-cache-v2-a', '2026-12-28T05:00:00Z', 4 * GB, '2026-12-28T07:40:00Z'),
            entry('gradle-build-cache-v2-b', '2026-12-28T06:00:00Z', 4 * GB, '2026-12-28T07:41:00Z'),
        ]
        self.assertEqual(run([self.pointer()] + entries, self.NOW), [])

    def test_one_byte_over_the_budget_deletes_the_older_one(self):
        entries = [
            entry('gradle-build-cache-v2-a', '2026-12-28T05:00:00Z', 4 * GB, '2026-12-28T07:40:00Z'),
            entry('gradle-build-cache-v2-b', '2026-12-28T06:00:00Z', 4 * GB, '2026-12-28T07:41:00Z'),
        ]
        entries[0]['size_in_bytes'] += 1
        self.assertEqual(run([self.pointer()] + entries, self.NOW), ['gradle-build-cache-v2-a'])

    def test_an_entry_in_grace_stays_even_over_budget(self):
        entries = [
            entry('gradle-build-cache-v2-a', '2026-12-28T05:00:00Z', 5 * GB, '2026-12-28T08:30:00Z'),
            entry('gradle-build-cache-v2-b', '2026-12-28T06:00:00Z', 5 * GB, '2026-12-28T07:41:00Z'),
            entry('gradle-build-cache-v2-c', '2026-12-28T07:00:00Z', 5 * GB, '2026-12-28T07:42:00Z'),
        ]
        self.assertEqual(run([self.pointer()] + entries, self.NOW), ['gradle-build-cache-v2-b'])

    def test_still_over_with_nothing_allowed_left_exits_zero_and_keeps_the_rest(self):
        entries = [
            entry('gradle-dependencies-v2-d', '2026-12-28T07:00:00Z', 9 * GB, '2026-12-28T07:01:00Z'),
            home('android-apk', '2026-12-28T07:00:00Z'),
            entry('gradle-build-cache-v2-a', '2026-12-28T05:00:00Z', 1 * GB, '2026-12-28T07:40:00Z'),
            entry('gradle-build-cache-v2-b', '2026-12-28T06:00:00Z', 1 * GB, '2026-12-28T07:41:00Z'),
        ]
        self.assertEqual(run(entries, self.NOW), ['gradle-build-cache-v2-a'])

    def test_rust_entries_count_in_the_total_but_are_never_chosen(self):
        entries = [
            entry('v0-rust-lint-x64-1-aaaaaaaa', '2026-12-28T04:00:00Z', 7 * GB),
            entry('gradle-build-cache-v2-a', '2026-12-28T05:00:00Z', 1 * GB, '2026-12-28T07:40:00Z'),
            entry('gradle-build-cache-v2-b', '2026-12-28T06:00:00Z', 1 * GB, '2026-12-28T07:41:00Z'),
        ]
        self.assertEqual(run([self.pointer()] + entries, self.NOW), ['gradle-build-cache-v2-a'])

    def test_missing_null_and_zero_sizes_and_missing_read_times(self):
        a = entry('gradle-build-cache-v2-a', '2026-12-28T05:00:00Z', 0)
        b = entry('gradle-build-cache-v2-b', '2026-12-28T06:00:00Z', 0)
        del b['size_in_bytes']
        c = entry('gradle-build-cache-v2-c', '2026-12-28T07:00:00Z', 0)
        c['size_in_bytes'] = None
        del c['last_accessed_at']
        h = home('android-apk', '2026-12-28T06:00:00Z')  # anchor 05:00: all three were read after it
        self.assertEqual(run([h, a, b, c], self.NOW), [])
        self.assertEqual(run([], self.NOW), [])
        self.assertEqual(run([a], self.NOW), [])

    def test_equal_creation_times_break_on_id(self):
        a = entry('gradle-build-cache-v2-a', '2026-12-28T05:00:00Z', 5 * GB, '2026-12-28T07:40:00Z')
        b = entry('gradle-build-cache-v2-b', '2026-12-28T05:00:00Z', 5 * GB, '2026-12-28T07:41:00Z')
        self.assertEqual(run([self.pointer(), b, a], self.NOW), ['gradle-build-cache-v2-a'])


class Selection(unittest.TestCase):
    def test_old_unread_build_cache_entries_go_and_the_newest_stays(self):
        keys = run([
            entry('gradle-build-cache-v2-old1', '2026-12-20T10:00:00Z', 4100),
            entry('gradle-build-cache-v2-new', '2026-12-22T10:00:00Z', 4100),
            entry('gradle-build-cache-v2-old2', '2026-12-21T10:00:00Z', 4100),
        ])
        self.assertEqual(keys, ['gradle-build-cache-v2-old1', 'gradle-build-cache-v2-old2'])

    def test_the_real_main_list_of_24_dec_keeps_all_five_build_caches(self):
        # Created / last read, from main's list at 01:20 UTC on 25 Dec (review of #2900); the homes are the kept ones.
        keys = run([
            home('android-apk', '2026-12-24T22:00:00Z'),
            entry('gradle-build-cache-v2-a', '2026-12-25T00:02:00Z', 9, '2026-12-25T01:14:00Z'),
            entry('gradle-build-cache-v2-b', '2026-12-24T23:50:00Z', 22, '2026-12-25T01:05:00Z'),
            entry('gradle-build-cache-v2-c', '2026-12-25T00:58:00Z', 1031, '2026-12-25T01:03:00Z'),
            entry('gradle-build-cache-v2-d', '2026-12-25T00:07:00Z', 941, '2026-12-25T00:42:00Z'),
            entry('gradle-build-cache-v2-e', '2026-12-24T22:43:00Z', 845, '2026-12-25T00:03:00Z'),
        ], now='2026-12-25T01:20:00Z')
        self.assertEqual(keys, [])

    def test_an_entry_read_before_the_oldest_kept_home_goes(self):
        keys = run([
            home('android-apk', '2026-12-24T22:00:00Z'),
            entry('gradle-build-cache-v2-stale', '2026-12-24T10:00:00Z', 900, '2026-12-24T20:59:00Z'),
            entry('gradle-build-cache-v2-used', '2026-12-24T10:30:00Z', 900, '2026-12-24T22:01:00Z'),
            entry('gradle-build-cache-v2-new', '2026-12-24T23:00:00Z', 900),
        ])
        self.assertEqual(keys, ['gradle-build-cache-v2-stale'])

    def test_entries_saved_or_read_shortly_before_their_homes_stay(self):
        # setup-gradle saves the home last: entries saved 8 s before it, and ones restored 40 min before it, never read since.
        keys = run([
            home('android-test', '2026-12-24T23:50:50Z'),
            entry('gradle-build-cache-v2-saved-8s-before', '2026-12-24T23:50:42Z', 900),
            entry('gradle-dependencies-v2-saved-3s-before', '2026-12-24T23:50:45Z', 600),
            entry('gradle-build-cache-v2-restored-40min-before', '2026-12-24T10:00:00Z', 900, '2026-12-24T23:10:50Z'),
            entry('gradle-build-cache-v2-newer', '2026-12-25T00:10:00Z', 900),
            entry('gradle-build-cache-v2-read-over-an-hour-before', '2026-12-24T10:00:00Z', 900, '2026-12-24T22:50:00Z'),
        ])
        self.assertEqual(keys, ['gradle-build-cache-v2-read-over-an-hour-before'])

    def test_dependencies_are_kept_by_last_read_not_by_creation(self):
        # The oldest by creation is the most recently read (24 Dec 12:57 / 25 Dec 01:14 on main).
        keys = run([
            home('android-apk', '2026-12-24T22:00:00Z'),
            entry('gradle-dependencies-v2-oldest-but-read', '2026-12-24T12:57:00Z', 600, '2026-12-25T01:14:00Z'),
            entry('gradle-dependencies-v2-b', '2026-12-24T13:00:00Z', 600, '2026-12-24T14:00:00Z'),
            entry('gradle-dependencies-v2-c', '2026-12-24T14:00:00Z', 600, '2026-12-24T15:00:00Z'),
            entry('gradle-dependencies-v2-newest', '2026-12-24T15:00:00Z', 600, '2026-12-24T16:00:00Z'),
        ])
        self.assertEqual(keys, ['gradle-dependencies-v2-b', 'gradle-dependencies-v2-c'])

    def test_more_than_four_dependencies_stay_while_jobs_read_them(self):
        deps = [entry('gradle-dependencies-v2-h%d' % i, '2026-12-24T1%d:00:00Z' % i, 600, '2026-12-25T01:00:00Z') for i in range(6)]
        self.assertEqual(run([home('android-apk', '2026-12-24T09:00:00Z')] + deps), [])

    def test_nothing_created_or_read_within_the_hour_goes(self):
        keys = run([
            home('android-apk', '2026-12-25T01:30:00Z'),
            entry('gradle-dependencies-v2-new', '2026-12-25T01:40:00Z'),
            entry('gradle-dependencies-v2-read-now', '2026-12-20T10:00:00Z', 600, '2026-12-25T01:30:00Z'),
            entry('gradle-dependencies-v2-old', '2026-12-20T10:00:00Z', 600, '2026-12-21T10:00:00Z'),
        ])
        self.assertEqual(keys, ['gradle-dependencies-v2-old'])

    def test_without_a_home_only_the_newest_and_the_recent_stay(self):
        keys = run([
            entry('gradle-build-cache-v2-old', '2026-12-20T10:00:00Z', 4100),
            entry('gradle-build-cache-v2-new', '2026-12-22T10:00:00Z', 4100),
        ])
        self.assertEqual(keys, ['gradle-build-cache-v2-old'])

    def test_timestamps_with_fractions_and_offsets_compare_by_time(self):
        keys = run([
            entry('gradle-build-cache-v2-new', '2026-12-22T10:00:00.5Z'),
            entry('gradle-build-cache-v2-old', '2026-12-22T10:00:00Z'),
            entry('gradle-build-cache-v2-older', '2026-12-22T11:00:00+02:00'),
        ])
        self.assertEqual(keys, ['gradle-build-cache-v2-older', 'gradle-build-cache-v2-old'])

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

    def test_prune_runs_after_any_finished_push_run_of_this_repository(self):
        prune = self.jobs()['prune'].split('steps:')[0]
        flat = ' '.join(prune.split())
        self.assertIn("github.event.workflow_run.event == 'push'", flat)
        self.assertIn('github.event.workflow_run.head_repository.full_name == github.repository', flat)
        self.assertIn("github.event.workflow_run.conclusion != 'cancelled'", flat)
        self.assertIn("github.event.workflow_run.conclusion != 'skipped'", flat)
        self.assertNotIn("conclusion == 'success'", self.text)

    def test_every_event_prunes_in_one_group_that_never_cancels(self):
        prune = self.jobs()['prune'].split('steps:')[0]
        self.assertRegex(prune, r'(?m)^    concurrency:\n      group: cache-warm-prune\n      cancel-in-progress: false\n')
        # The workflow's own group must differ from the job's, or the job would wait on its own run.
        self.assertNotIn("'prune'", self.text.split('\njobs:\n', 1)[0])
        self.assertIn("group: cache-warm-${{ github.event_name == 'workflow_run' && 'after-ci' || 'warm' }}", self.text)

    def test_the_zizmor_reason_names_what_the_gates_guarantee(self):
        line = next(l for l in self.text.splitlines() if 'zizmor: ignore[dangerous-triggers]' in l)
        self.assertIn('head branch name', line)
        self.assertIn('event == push', line)
        self.assertIn('head repository', line)
        self.assertNotIn('only a finished CI run of a push to main', line)

    def test_prune_runs_on_workflow_run_and_uses_the_script(self):
        prune = self.jobs()['prune']
        self.assertNotIn("github.event_name != 'workflow_run'\n", prune.split('steps:')[0])
        self.assertNotIn('\n    if: github.ref == \'refs/heads/main\' && github.event_name != \'workflow_run\'', prune)
        self.assertIn('python3 -I scripts/ci/prune_caches.py', prune)
        self.assertIn('sparse-checkout', prune)
        self.assertNotIn('jq -r', prune)


if __name__ == '__main__':
    unittest.main()
