import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_migrations  # noqa: E402

M = check_migrations.MIGRATIONS
FILES = ["0001_init.sql", "0002_folders.sql", "0003_snooze.sql"]


class CheckMigrationsTest(unittest.TestCase):
    def test_adding_a_migration_passes(self):
        files = FILES + ["0004_pgp_keys.sql"]
        self.assertEqual(check_migrations.problems([("A", f"{M}/0004_pgp_keys.sql")], files), [])

    def test_no_change_passes(self):
        self.assertEqual(check_migrations.problems([], FILES), [])

    def test_editing_an_existing_migration_fails_naming_it(self):
        found = check_migrations.problems([("M", f"{M}/0002_folders.sql")], FILES)
        self.assertEqual(len(found), 1)
        self.assertIn("0002_folders.sql", found[0])
        self.assertIn("add a new migration instead", found[0])

    def test_deleting_an_existing_migration_fails(self):
        found = check_migrations.problems([("D", f"{M}/0003_snooze.sql")], ["0001_init.sql", "0002_folders.sql"])
        self.assertEqual(len(found), 1)
        self.assertIn("deleted", found[0])

    def test_a_duplicate_number_fails_naming_both(self):
        files = FILES + ["0003_pgp_keys.sql"]
        found = check_migrations.problems([("A", f"{M}/0003_pgp_keys.sql")], files)
        self.assertEqual(len(found), 1)
        self.assertIn("0003_pgp_keys.sql", found[0])
        self.assertIn("0003_snooze.sql", found[0])
        self.assertIn("rule 81", found[0])

    def test_a_badly_named_migration_fails(self):
        found = check_migrations.problems([("A", f"{M}/4_x.sql")], FILES + ["4_x.sql"])
        self.assertEqual(len(found), 1)

    def test_non_sql_files_are_ignored(self):
        self.assertEqual(check_migrations.problems([], FILES + ["README.md"]), [])


if __name__ == "__main__":
    unittest.main()


class DeliberateBreak(unittest.TestCase):
    def test_deliberate_746(self):
        self.fail("#746 acceptance: a deliberate failure, reverted next")
