import json
import tempfile
import unittest
from pathlib import Path

from scripts import export_screens
from scripts.export_screens import ExportError, export, load_manifest


def write_manifest(folder: Path, entries: list) -> Path:
    path = folder / "golden-screens.json"
    path.write_text(json.dumps(entries), encoding="utf-8")
    return path


ENTRY = {"file": "rules-light.png", "golden": "rules_light.png", "theme": "light", "caption": "Rules", "alt": "The Rules screen"}


class ManifestTest(unittest.TestCase):
    def test_the_real_manifest_is_valid(self):
        entries = load_manifest()
        self.assertTrue(entries)
        for e in entries:
            self.assertTrue(e["alt"].strip(), e["file"])

    def test_every_listed_screen_has_a_committed_copy(self):
        for e in load_manifest():
            self.assertTrue((export_screens.OUT / e["file"]).is_file(), e["file"])

    def test_a_path_in_a_name_is_refused(self):
        with tempfile.TemporaryDirectory() as d:
            for bad in ("../site.css", "sub/rules.png", "Rules.PNG", "rules.svg"):
                path = write_manifest(Path(d), [dict(ENTRY, golden=bad)])
                with self.assertRaises(ExportError, msg=bad):
                    load_manifest(path)

    def test_missing_alt_text_is_refused(self):
        with tempfile.TemporaryDirectory() as d:
            path = write_manifest(Path(d), [dict(ENTRY, alt="  ")])
            with self.assertRaises(ExportError):
                load_manifest(path)

    def test_a_file_listed_twice_is_refused(self):
        with tempfile.TemporaryDirectory() as d:
            path = write_manifest(Path(d), [ENTRY, dict(ENTRY, golden="rules_dark.png")])
            with self.assertRaises(ExportError):
                load_manifest(path)


class ExportTest(unittest.TestCase):
    def test_copies_listed_goldens_and_reports_missing_ones(self):
        with tempfile.TemporaryDirectory() as d:
            goldens, out = Path(d) / "goldens", Path(d) / "out"
            goldens.mkdir()
            (goldens / "rules_light.png").write_bytes(b"png")
            (goldens / "not_listed.png").write_bytes(b"png")
            entries = [ENTRY, dict(ENTRY, file="gone.png", golden="gone_light.png")]
            copied, missing = export(goldens, entries, out)
            self.assertEqual(copied, ["rules-light.png"])
            self.assertEqual(missing, ["gone_light.png"])
            self.assertEqual((out / "rules-light.png").read_bytes(), b"png")
            self.assertFalse((out / "not_listed.png").exists())

    def test_no_goldens_directory_keeps_the_committed_copies(self):
        with tempfile.TemporaryDirectory() as d:
            self.assertEqual(export_screens.main(["export_screens.py", str(Path(d) / "absent")]), 0)


if __name__ == "__main__":
    unittest.main()
