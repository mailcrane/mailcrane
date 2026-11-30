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
        Path(path).write_text(text, encoding="utf-8")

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
        self.git("cherry-pick", self.fix)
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
