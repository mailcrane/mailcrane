#!/usr/bin/env python3
"""Tests for validate_one_test.py and the workflow's copy of its patterns (#2262)."""
import os
import re
import sys
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, HERE)
import validate_one_test as v  # noqa: E402


def workflow_text() -> str:
    with open(os.path.join(ROOT, '.github', 'workflows', 'run-one-test.yml'), encoding='utf-8') as f:
        return f.read()


class Patterns(unittest.TestCase):
    def ok(self, kind, crate, filt):
        self.assertEqual(v.errors(kind, crate, filt), [], (kind, crate, filt))

    def bad(self, kind, crate, filt):
        self.assertNotEqual(v.errors(kind, crate, filt), [], (kind, crate, filt))

    def test_android_accepted(self):
        for f in ['ContentHeightTest', 'app.mailcrane.ui.message.ContentHeightTest', 'ContentHeightTest.someMethod',
                  'app.mailcrane.ui.message.*', 'Content*Test', 'A$B', '_x', 'a' * 200]:
            self.ok('android', '', f)

    def test_rust_accepted(self):
        for f in ['fixtures::tests::long', 'long', '_x', 'a' * 200]:
            self.ok('rust', 'mailcrane-core', f)

    def test_hostile_filters_refused_on_both_kinds(self):
        hostile = ['', ' ', 'a b', 'a"b', "a'b", 'a`b', 'a;b', 'a|b', 'a&b', 'a$(id)', '$(id)', 'a\nb', 'a\n',
                   '\na', 'a..b', 'a/b', '-Dx', '--tests', '-p x', '-', '-a', 'a' * 201, 'a․b',
                   'аbc', 'a​b', 'a\tb', 'a\\b', 'a>b', 'a<b', 'a(b', 'a{b']
        for f in hostile:
            self.bad('android', '', f)
            self.bad('rust', 'mailcrane-core', f)

    def test_android_does_not_take_rust_syntax_and_back(self):
        self.bad('android', '', 'a::b')
        self.bad('android', '', '*Test')
        self.bad('rust', 'mailcrane-core', 'a.b')
        self.bad('rust', 'mailcrane-core', 'a*')

    def test_crate(self):
        for c in ['mailcrane-core', 'a', 'a_b-c', '0x', 'x' * 60]:
            self.ok('rust', c, 'x')
        for c in ['', '-p', 'A', 'a b', 'a;b', 'a/b', 'a.b', 'x' * 61, '-', '_a', 'a\n', '$(id)']:
            self.bad('rust', c, 'x')
        self.bad('android', 'mailcrane-core', 'x')

    def test_kind(self):
        self.bad('', '', 'x')
        self.bad('both', '', 'x')

    def test_workspace_members_are_valid_crates(self):
        crates = os.path.join(ROOT, 'core', 'crates')
        names = sorted(os.listdir(crates))
        self.assertIn('mailcrane-core', names)
        with open(os.path.join(ROOT, 'core', 'Cargo.toml'), encoding='utf-8') as f:
            self.assertIn('members = ["crates/*", "xtask"]', f.read())
        for n in names + ['xtask']:
            self.ok('rust', n, 'x')


class WorkflowCopy(unittest.TestCase):
    def test_patterns_are_the_workflows(self):
        text = workflow_text()
        for name, value in [('android_filter', v.ANDROID_FILTER), ('rust_filter', v.RUST_FILTER), ('crate_re', v.CRATE)]:
            self.assertIn(f"{name}='{value}'", text)

    def test_wrapper_patterns_are_the_same(self):
        with open(os.path.join(ROOT, 'scripts', 'fleet', 'run-one-test.ps1'), encoding='utf-8') as f:
            text = f.read()
        for name, value in [('AndroidFilterRe', v.ANDROID_FILTER), ('RustFilterRe', v.RUST_FILTER), ('CrateRe', v.CRATE)]:
            self.assertIn(f"${name} = '{value}'", text)

    def test_workflow_regexes_agree_with_python_on_samples(self):
        # The bash [[ =~ ]] uses POSIX ERE: the same classes, so checking with Python's re on the text
        # taken from the workflow proves the embedded text compiles and accepts and refuses the same.
        text = workflow_text()
        got = dict(re.findall(r"^\s+(android_filter|rust_filter|crate_re)='([^']*)'$", text, re.M))
        self.assertEqual(set(got), {'android_filter', 'rust_filter', 'crate_re'})
        self.assertTrue(re.fullmatch(got['android_filter'], 'a.b*'))
        self.assertFalse(re.fullmatch(got['android_filter'], '-x'))
        self.assertFalse(re.fullmatch(got['rust_filter'], 'a.b'))
        self.assertFalse(re.fullmatch(got['crate_re'], 'A'))


if __name__ == '__main__':
    unittest.main()
