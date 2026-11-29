"""The /features/ cards' screenshots are all there and described (#994, the build check spec'd on #710).

Every shot a card names exists in data/qa-screens.json; each of its files exists under static/screens/;
each has real alt text and a caption; a card that isn't in the app yet ("soon" or a "tag") shows no
screenshot; file names are plain lower-case WebP names under qa/. Cards that still list the older golden
screenshots by file name point at entries that exist.
"""

import json
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DATA = ROOT / "data"
SCREENS = ROOT / "static" / "screens"
QA_NAME = re.compile(r"^qa/[a-z0-9-]+-(light|dark)\.webp$")


def load(name):
    return json.loads((DATA / name).read_text(encoding="utf-8"))


class FeatureScreensTest(unittest.TestCase):
    def setUp(self):
        self.features = load("features.json")
        self.qa = load("qa-screens.json")
        self.cards = [item for group in self.features["groups"] for item in group["items"]]

    def test_qa_entries_are_complete(self):
        ids = [e.get("id") for e in self.qa]
        self.assertEqual(len(ids), len(set(ids)), "an id is listed twice in qa-screens.json")
        for e in self.qa:
            with self.subTest(id=e.get("id")):
                self.assertRegex(e.get("id", ""), r"^[a-z0-9-]+$")
                for key in ("caption", "alt", "source"):
                    self.assertTrue(str(e.get(key, "")).strip(), f"{e.get('id')} has no {key}")
                self.assertGreater(len(e["alt"].split()), 3, f"{e['id']}'s alt text is too short to describe anything")
                self.assertIsInstance(e.get("width"), int)
                self.assertIsInstance(e.get("height"), int)
                self.assertTrue(e.get("light") or e.get("dark"), f"{e['id']} has no file")
                if e.get("alt_dark") is not None:
                    self.assertGreater(len(e["alt_dark"].split()), 3, f"{e['id']}'s dark alt text is too short")
                for theme in ("light", "dark"):
                    if not e.get(theme):
                        continue
                    name = e.get(theme, "")
                    self.assertRegex(name, QA_NAME, f"{e['id']}'s {theme} file name")
                    self.assertTrue(name.endswith(f"-{theme}.webp"), f"{name} isn't its {theme} file")
                    self.assertTrue((SCREENS / name).is_file(), f"static/screens/{name} is missing")

    def test_cards_name_existing_shots(self):
        ids = {e["id"] for e in self.qa}
        for card in self.cards:
            for shot in card.get("shots", []):
                with self.subTest(card=card["title"], shot=shot):
                    self.assertIn(shot, ids, f"{card['title']} names {shot}, which qa-screens.json doesn't have")

    def test_cards_not_in_the_app_have_no_screenshot(self):
        for card in self.cards:
            if card.get("soon") or card.get("tag"):
                with self.subTest(card=card["title"]):
                    self.assertFalse(card.get("shots") or card.get("screens"), f"{card['title']} isn't in the app yet but has a screenshot")

    def test_older_screen_files_exist(self):
        listed = {e["file"] for e in load("screens.json") + load("golden-screens.json")}
        for card in self.cards:
            for name in card.get("screens", []):
                with self.subTest(card=card["title"], file=name):
                    self.assertIn(name, listed)
                    self.assertTrue((SCREENS / name).is_file(), f"static/screens/{name} is missing")

    def test_every_qa_file_is_used(self):
        used = {s for card in self.cards for s in card.get("shots", [])}
        for e in self.qa:
            with self.subTest(id=e["id"]):
                self.assertIn(e["id"], used, f"{e['id']} is in qa-screens.json but no card shows it")


if __name__ == "__main__":
    unittest.main()
