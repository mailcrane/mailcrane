"""Runs the /admin DOM test (tests/admin-data.test.js, #689) under Node, if Node is installed.

The website build's test step only runs Python's unittest, so this wrapper lets the Node test run
there without a workflow change. GitHub's Ubuntu runners have Node; without it the test is skipped.
"""

from __future__ import annotations

import shutil
import subprocess
import unittest
from pathlib import Path

TEST = Path(__file__).resolve().parent / "admin-data.test.js"


class AdminPageTest(unittest.TestCase):
    @unittest.skipUnless(shutil.which("node"), "Node isn't installed")
    def test_dom(self) -> None:
        done = subprocess.run(
            ["node", "--test", str(TEST)], capture_output=True, text=True, timeout=120, check=False
        )
        self.assertEqual(done.returncode, 0, done.stdout[-4000:] + done.stderr[-2000:])


if __name__ == "__main__":
    unittest.main()
