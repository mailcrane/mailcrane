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

    def adjusted_pick(self, trailer_of: str) -> str:
        """The fix by hand, with other context than main's, and a -x line naming `trailer_of`."""
        self.write("core/a.rs", "one fixed\n// hotfix context\n")
        self.git("add", "-A")
        self.git("commit", "-q", "-m", f"the fix\n\n(cherry picked from commit {trailer_of})")
        return self.git("rev-parse", "HEAD")

    def test_an_adjusted_cherry_pick_of_a_main_commit_is_accepted(self) -> None:
        self.adjusted_pick(self.fix)
        tag = self.bump()
        self.assertEqual(self.problems(tag), [])

    def test_a_pick_line_naming_a_commit_off_main_is_refused(self) -> None:
        self.git("switch", "-q", "-c", "elsewhere", self.shipped)
        self.write("core/a.rs", "unreviewed\n")
        other = self.commit("never on main")
        self.git("switch", "-q", "release/1.0.0-alpha.4")
        tag = self.adjusted_pick(other)
        self.assertIn("neither a cherry-pick", self.problems(tag)[0])

    def test_an_adjusted_pick_touching_other_files_is_refused(self) -> None:
        self.write("core/e.rs", "extra\n")
        tag = self.adjusted_pick(self.fix)
        self.assertIn("neither a cherry-pick", self.problems(tag)[0])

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
