"""Tests for release_tag_check.py (#1072): only main's commits reach the release key."""

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import release_tag_check  # noqa: E402

GRADLE = """android {
    defaultConfig {
        versionCode = 1000003
        versionName = "1.0.0-alpha.3"
    }
}
"""


class ReleaseTagCheck(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.old = os.getcwd()
        os.chdir(self.tmp.name)
        self.addCleanup(os.chdir, self.old)
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.email", "test@example.org")
        self.git("config", "user.name", "Test")
        self.git("config", "commit.gpgsign", "false")
        # Store the bytes as written: the CR tests need them, whatever the global setting.
        self.git("config", "core.autocrlf", "false")
        self.write("android/app/build.gradle.kts", GRADLE)
        self.write("core/a.rs", "one\n")
        self.shipped = self.commit("the shipped alpha")
        self.write("core/b.rs", "feature\n")
        self.commit("a feature on main")
        self.write("core/a.rs", "one fixed\n")
        self.fix = self.commit("the fix on main")
        self.git("switch", "-q", "-c", "release/1.0.0-alpha.4", self.shipped)

    def git(self, *args: str) -> str:
        return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout.strip()

    def write(self, path: str, text: str) -> None:
        Path(path).parent.mkdir(parents=True, exist_ok=True)
        Path(path).write_bytes(text.encode("utf-8"))  # LF as written, on Windows too

    def commit(self, message: str) -> str:
        self.git("add", "-A")
        self.git("commit", "-q", "-m", message)
        return self.git("rev-parse", "HEAD")

    def bump(self, extra: str = "") -> str:
        self.write(
            "android/app/build.gradle.kts",
            GRADLE.replace("1000003", "1000004").replace("alpha.3", "alpha.4") + extra,
        )
        self.write("CHANGELOG.md", "# 1.0.0-alpha.4\n")
        self.write("fastlane/metadata/android/en-US/changelogs/1000004.txt", "Fixes\n")
        return self.commit("chore(release): 1.0.0-alpha.4")

    def problems(self, commit: str) -> list:
        return release_tag_check.check(commit, "main", "refs/heads/release/")

    def test_a_commit_on_main_is_accepted(self) -> None:
        self.assertEqual(self.problems(self.fix), [])

    def test_cherry_picks_and_the_version_bump_are_accepted(self) -> None:
        self.git("cherry-pick", "-x", self.fix)
        tag = self.bump()
        self.assertEqual(self.problems(tag), [])

    def test_a_commit_main_never_had_is_refused(self) -> None:
        self.git("cherry-pick", "-x", self.fix)
        self.write("core/a.rs", "something unreviewed\n")
        tag = self.commit("not on main")
        problems = self.problems(tag)
        self.assertEqual(len(problems), 1)
        self.assertIn("neither a cherry-pick", problems[0])

    def test_a_bump_that_changes_the_build_is_refused(self) -> None:
        tag = self.bump('dependencies { implementation("x:y:1") }\n')
        self.assertIn("neither a cherry-pick", self.problems(tag)[0])

    def test_a_bump_that_touches_other_files_is_refused(self) -> None:
        self.write("core/c.rs", "sneaked in\n")
        tag = self.bump()
        self.assertIn("neither a cherry-pick", self.problems(tag)[0])

    def test_a_bump_that_adds_a_line_starting_with_plus_plus_is_refused(self) -> None:
        # In a -U0 diff it shows as `+++…`, like a file header (#1097 self-review).
        tag = self.bump("++counter\n")
        self.assertIn("neither a cherry-pick", self.problems(tag)[0])

    def two_file_fix(self, branch: str = "main") -> str:
        """A commit on `branch` that adds core/n.rs and core/m.rs."""
        self.git("switch", "-q", branch)
        self.write("core/n.rs", "n1\nn2\n")
        self.write("core/m.rs", "m1\n")
        sha = self.commit("a two-file fix")
        self.git("switch", "-q", "release/1.0.0-alpha.4")
        return sha

    def adjusted_pick(self, trailer_of: str, n_text: str = "n1\nn2\n") -> str:
        """Only core/n.rs of the two-file fix, so not the same patch, with a -x line naming `trailer_of`."""
        self.write("core/n.rs", n_text)
        self.git("add", "-A")
        self.git("commit", "-q", "-m", f"part of the fix\n\n(cherry picked from commit {trailer_of})")
        return self.git("rev-parse", "HEAD")

    def test_an_adjusted_cherry_pick_of_a_main_commit_is_accepted(self) -> None:
        self.adjusted_pick(self.two_file_fix())
        tag = self.bump()
        self.assertEqual(self.problems(tag), [])

    def test_an_adjusted_pick_with_a_line_its_source_never_had_is_refused(self) -> None:
        # #1097 review round 2: the -x line and the file names alone let anything through.
        tag = self.adjusted_pick(self.two_file_fix(), "n1\nunreviewed();\n")
        self.assertIn("neither a cherry-pick", self.problems(tag)[0])

    def test_an_adjusted_pick_removing_a_line_its_source_kept_is_refused(self) -> None:
        source = self.two_file_fix()
        self.write("core/n.rs", "n1\nn2\n")
        self.write("core/a.rs", "")  # removes "one", which the source never touched
        self.git("add", "-A")
        self.git("commit", "-q", "-m", f"the fix\n\n(cherry picked from commit {source})")
        self.assertIn("neither a cherry-pick", self.problems(self.git("rev-parse", "HEAD"))[0])

    def test_a_pick_line_naming_a_commit_off_main_is_refused(self) -> None:
        self.git("branch", "elsewhere", self.shipped)
        tag = self.adjusted_pick(self.two_file_fix("elsewhere"))
        self.assertIn("neither a cherry-pick", self.problems(tag)[0])

    def test_an_adjusted_pick_touching_other_files_is_refused(self) -> None:
        source = self.two_file_fix()
        self.write("core/e.rs", "extra\n")
        tag = self.adjusted_pick(source)
        self.assertIn("neither a cherry-pick", self.problems(tag)[0])

    def test_an_adjusted_pick_adding_a_file_with_a_quoted_name_is_refused(self) -> None:
        # #1097 review round 3: git quotes "\303\211vil.kt" in diff headers, which left its lines
        # unchecked; one real line of the source must not carry it through.
        source = self.two_file_fix()
        self.write("core/\u00c9vil.kt", "unreviewed()\n")
        tag = self.adjusted_pick(source)
        self.assertIn("neither a cherry-pick", self.problems(tag)[0])

    def test_an_adjusted_pick_of_a_file_with_a_quoted_name_is_accepted(self) -> None:
        self.git("switch", "-q", "main")
        self.write("core/\u00c9t\u00e9.rs", "e1\ne2\n")
        self.write("core/m.rs", "m1\n")
        source = self.commit("a two-file fix with a non-ASCII name")
        self.git("switch", "-q", "release/1.0.0-alpha.4")
        self.write("core/\u00c9t\u00e9.rs", "e1\ne2\n")
        self.git("add", "-A")
        self.git("commit", "-q", "-m", f"part of the fix\n\n(cherry picked from commit {source})")
        tag = self.bump()
        self.assertEqual(self.problems(tag), [])

    def test_an_adjusted_pick_with_a_mode_change_is_refused(self) -> None:
        source = self.two_file_fix()
        self.write("core/n.rs", "n1\nn2\n")
        self.git("add", "-A")
        self.git("update-index", "--chmod=+x", "core/a.rs")
        self.git("commit", "-q", "-m", f"part of the fix\n\n(cherry picked from commit {source})")
        self.assertIn("neither a cherry-pick", self.problems(self.git("rev-parse", "HEAD"))[0])

    def test_an_adjusted_pick_adding_an_empty_file_is_refused(self) -> None:
        source = self.two_file_fix()
        self.write("core/empty.rs", "")
        tag = self.adjusted_pick(source)
        self.assertIn("neither a cherry-pick", self.problems(tag)[0])

    def test_an_adjusted_pick_hiding_code_after_a_lone_cr_is_refused(self) -> None:
        # #1097 review round 4: text mode split "n2\revil()" into "n2" and "evil()"; git and
        # Kotlin don't.
        tag = self.adjusted_pick(self.two_file_fix(), "n1\nn2\revil()\n")
        self.assertIn("neither a cherry-pick", self.problems(tag)[0])

    def test_a_bump_hiding_code_after_a_lone_cr_is_refused(self) -> None:
        self.bump()
        self.git("reset", "-q", "--soft", "HEAD^")
        text = Path("android/app/build.gradle.kts").read_bytes().replace(
            b"versionCode = 1000004", b'versionCode = 1000004\r implementation("x:y:1")'
        )
        Path("android/app/build.gradle.kts").write_bytes(text)
        tag = self.commit("chore(release): 1.0.0-alpha.4")
        self.assertIn("neither a cherry-pick", self.problems(tag)[0])

    def test_a_bump_with_something_after_the_version_is_refused(self) -> None:
        tag = self.bump()
        self.git("reset", "-q", "--soft", "HEAD^")
        self.write(
            "android/app/build.gradle.kts",
            GRADLE.replace("1000003", "1000004; apply(from = \"x.gradle\")").replace("alpha.3", "alpha.4"),
        )
        tag = self.commit("chore(release): 1.0.0-alpha.4")
        self.assertIn("neither a cherry-pick", self.problems(tag)[0])

    # Hostile inputs (#1097 review round 4): each is something line-by-line text handling could
    # mistake for the source's lines.

    def source_with(self, path: str, data: bytes) -> str:
        """A commit on main that writes `data` to `path` and core/m.rs, so a pick of only `path`
        is not the same patch."""
        self.git("switch", "-q", "main")
        Path(path).parent.mkdir(parents=True, exist_ok=True)
        Path(path).write_bytes(data)
        self.write("core/m.rs", "m1\n")
        sha = self.commit("a fix on main")
        self.git("switch", "-q", "release/1.0.0-alpha.4")
        return sha

    def pick_writing(self, source: str, files: dict) -> str:
        for path, data in files.items():
            Path(path).parent.mkdir(parents=True, exist_ok=True)
            Path(path).write_bytes(data)
        self.git("add", "-A")
        self.git("commit", "-q", "-m", f"part of the fix\n\n(cherry picked from commit {source})")
        return self.git("rev-parse", "HEAD")

    def test_a_whitespace_change_git_cherry_calls_the_same_patch_is_refused(self) -> None:
        # git cherry's patch-ids ignore whitespace, so it took this for main's fix.
        self.git("switch", "-q", "main")
        self.write("core/s.rs", 'let s = "a b";\n')
        source = self.commit("a string on main")
        self.git("switch", "-q", "release/1.0.0-alpha.4")
        self.write("core/s.rs", 'let s = "a  b";\n')
        self.git("add", "-A")
        self.git("commit", "-q", "-m", f"the string\n\n(cherry picked from commit {source})")
        tag = self.bump()
        self.assertIn("neither a cherry-pick", self.problems(tag)[0])

    def test_a_pick_without_the_x_line_is_refused(self) -> None:
        self.git("cherry-pick", self.fix)
        self.assertIn("neither a cherry-pick", self.problems(self.bump())[0])

    def test_a_crlf_pick_of_a_crlf_source_is_accepted(self) -> None:
        source = self.source_with("core/w.rs", b"w1\r\nw2\r\n")
        self.pick_writing(source, {"core/w.rs": b"w1\r\nw2\r\n"})
        self.assertEqual(self.problems(self.bump()), [])

    def test_a_pick_turning_lf_into_crlf_is_refused(self) -> None:
        source = self.source_with("core/w.rs", b"w1\nw2\n")
        tag = self.pick_writing(source, {"core/w.rs": b"w1\r\nw2\r\n"})
        self.assertIn("neither a cherry-pick", self.problems(tag)[0])

    def test_a_pick_dropping_the_final_newline_is_refused(self) -> None:
        source = self.source_with("core/w.rs", b"w1\nw2\n")
        tag = self.pick_writing(source, {"core/w.rs": b"w1\nw2"})
        self.assertIn("neither a cherry-pick", self.problems(tag)[0])

    def test_a_pick_keeping_a_missing_final_newline_is_accepted(self) -> None:
        source = self.source_with("core/w.rs", b"w1\nw2")
        self.pick_writing(source, {"core/w.rs": b"w1\nw2"})
        self.assertEqual(self.problems(self.bump()), [])

    def test_a_pick_with_a_nul_byte_is_refused(self) -> None:
        source = self.source_with("core/w.rs", b"w1\n")
        tag = self.pick_writing(source, {"core/w.rs": b"w1\n", "core/x.bin": b"\x00evil\n"})
        self.assertIn("neither a cherry-pick", self.problems(tag)[0])

    def test_a_pick_of_a_binary_file_is_refused(self) -> None:
        # Even the source's own bytes: a binary change has no lines to compare.
        source = self.source_with("core/x.bin", b"\x00\x01\x02")
        tag = self.pick_writing(source, {"core/x.bin": b"\x00\x01\x02"})
        self.assertIn("neither a cherry-pick", self.problems(tag)[0])

    def test_a_pick_of_text_beside_a_source_binary_file_is_accepted(self) -> None:
        source = self.source_with("core/x.bin", b"\x00\x01\x02")
        self.pick_writing(source, {"core/m.rs": b"m1\n"})
        self.assertEqual(self.problems(self.bump()), [])

    def test_a_pick_moving_the_lines_to_another_file_is_refused(self) -> None:
        # Renames are read as a delete and an add, and an add under another name isn't the source's.
        source = self.source_with("core/w.rs", b"w1\n")
        tag = self.pick_writing(source, {"core/build.rs": b"w1\n"})
        self.assertIn("neither a cherry-pick", self.problems(tag)[0])

    def test_a_pick_renaming_a_file_is_refused(self) -> None:
        source = self.source_with("core/w.rs", b"w1\n")
        self.git("mv", "core/a.rs", "core/z.rs")
        tag = self.pick_writing(source, {"core/w.rs": b"w1\n"})
        self.assertIn("neither a cherry-pick", self.problems(tag)[0])

    def test_a_pick_moving_a_source_line_elsewhere_in_the_file_is_refused(self) -> None:
        # #1097 self-review: the source removes `check()` from a dead helper; the pick removes the
        # same text from the live path. Same line, another place.
        shipped = b"fn dead() {\n    check();\n}\n\nfn live() {\n    check();\n}\n"
        self.git("switch", "-q", "main")
        Path("core/v.rs").write_bytes(shipped)
        self.commit("v on main")
        Path("core/v.rs").write_bytes(b"fn dead() {\n}\n\nfn live() {\n    check();\n}\n")
        self.write("core/m.rs", "m1\n")
        source = self.commit("drop the dead check")
        self.git("switch", "-q", "release/1.0.0-alpha.4")
        Path("core/v.rs").write_bytes(shipped)
        self.commit("v on the branch")
        tag = self.pick_writing(source, {"core/v.rs": b"fn dead() {\n    check();\n}\n\nfn live() {\n}\n"})
        self.assertTrue(any("neither a cherry-pick" in p and tag[:9] in p for p in self.problems(tag)))

    def test_a_pick_of_a_merge_on_main_is_accepted(self) -> None:
        self.git("switch", "-q", "-c", "topic", "main")
        self.write("core/t.rs", "t1\n")
        self.commit("topic work")
        self.git("switch", "-q", "main")
        self.git("merge", "-q", "--no-ff", "-m", "Merge topic", "topic")
        merge = self.git("rev-parse", "HEAD")
        self.git("switch", "-q", "release/1.0.0-alpha.4")
        self.git("cherry-pick", "-x", "-m", "1", merge)
        self.assertEqual(self.problems(self.bump()), [])

    def test_a_bump_of_a_gradle_file_marked_binary_is_still_read(self) -> None:
        # With `-diff` in .gitattributes, porcelain `git diff` shows no lines; the check reads them anyway.
        Path(".gitattributes").write_bytes(b"*.kts -diff\n")
        tag = self.bump('dependencies { implementation("x:y:1") }\n')
        problems = self.problems(tag)
        self.assertTrue(any("neither a cherry-pick" in p and tag[:9] in p for p in problems))

    def test_a_bump_of_a_gradle_file_marked_binary_alone_is_accepted(self) -> None:
        Path(".gitattributes").write_bytes(b"*.kts -diff\n")
        self.commit("attributes on the branch")
        problems = self.problems(self.bump())
        self.assertEqual(len(problems), 1, problems)  # the attributes commit, not the bump
        self.assertNotIn(self.git("rev-parse", "HEAD")[:9], problems[0])

    def test_a_bump_that_adds_a_fragment_is_refused(self) -> None:
        self.write("docs/changelog.d/9.fixed.md", "Unreviewed note.\n")
        tag = self.bump()
        self.assertIn("neither a cherry-pick", self.problems(tag)[0])

    def test_a_bump_that_deletes_a_used_fragment_is_accepted(self) -> None:
        self.git("switch", "-q", "main")
        self.write("docs/changelog.d/7.fixed.md", "A fix.\n")
        fragment = self.commit("a fragment on main")
        self.git("switch", "-q", "release/1.0.0-alpha.4")
        self.git("cherry-pick", "-x", fragment)
        Path("docs/changelog.d/7.fixed.md").unlink()
        tag = self.bump()
        self.assertEqual(self.problems(tag), [])

    def test_merge_commits_are_refused(self) -> None:
        self.git("switch", "-q", "-c", "side", self.shipped)
        self.write("core/d.rs", "side\n")
        self.commit("side work")
        self.git("switch", "-q", "release/1.0.0-alpha.4")
        self.git("merge", "-q", "--no-ff", "-m", "merge side", "side")
        tag = self.git("rev-parse", "HEAD")
        self.assertTrue(any("merge commits" in p for p in self.problems(tag)))

    def test_a_commit_on_no_release_branch_is_refused(self) -> None:
        self.git("switch", "-q", "-c", "feature/x", self.shipped)
        self.git("cherry-pick", self.fix)
        tag = self.git("rev-parse", "HEAD")
        problems = self.problems(tag)
        self.assertEqual(len(problems), 1)
        self.assertIn("neither main nor a release/* branch", problems[0])

    def test_the_command_line_reports_and_exits(self) -> None:
        self.write("core/a.rs", "unreviewed\n")
        tag = self.commit("not on main")
        self.assertEqual(release_tag_check.main([tag, "--main", "main", "--branches", "refs/heads/release/"]), 1)
        self.assertEqual(release_tag_check.main([self.fix, "--main", "main"]), 0)
        self.assertEqual(release_tag_check.main(["--main"]), 2)


if __name__ == "__main__":
    unittest.main()
