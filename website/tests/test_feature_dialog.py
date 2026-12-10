"""The /features/ dialog fits what it shows (#1862).

The site has no browser in CI, so this reads the rules themselves: a dialog with one phone is no wider
than the phone column, the gap, the padding and a readable text column need, and wider layouts are
only for several screens. site.js must pick the one-phone layout for a single screen, and a screen
with both themes must be one figure that shows the page's theme.
"""

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CSS = (ROOT / "static" / "css" / "site.css").read_text(encoding="utf-8")
JS = (ROOT / "static" / "js" / "site.js").read_text(encoding="utf-8")
TEMPLATE = (ROOT / "templates" / "features.html").read_text(encoding="utf-8")

PHONE = 240  # the phone column in the one-phone layout
PADDING = 44  # .feature-dialog-inner's left and right padding
BORDER = 2
TEXT_MAX = 420  # a text column wider than this beside one phone is wasted space


def rule(selector):
    """The declarations of the first top-level rule whose selector is exactly `selector`."""
    match = re.search(r"(?m)^" + re.escape(selector) + r"\s*\{([^}]*)\}", CSS)
    if not match:
        raise AssertionError(f"site.css has no rule for {selector}")
    return match.group(1)


def px(value, name):
    match = re.search(r"(\d+)px", value)
    if not match:
        raise AssertionError(f"{name} has no px width: {value!r}")
    return int(match.group(1))


class FeatureDialogTest(unittest.TestCase):
    def test_one_phone_dialog_is_no_wider_than_its_content(self):
        width = re.search(r"width:\s*([^;]+);", rule('.feature-dialog[data-layout="one"]')).group(1)
        grid = rule('.feature-dialog[data-layout="one"] .feature-dialog-columns')
        self.assertIn(f"{PHONE}px", grid, "the one-phone layout's phone column changed")
        gap = px(re.search(r"gap:\s*([^;]+);", grid).group(1), "the column gap")
        self.assertLessEqual(px(width, "the one-phone width"), PHONE + gap + PADDING + BORDER + TEXT_MAX)
        self.assertIn("100vw - 32px", width, "the one-phone dialog must still fit a phone's screen")

    def test_default_dialog_is_narrow(self):
        width = re.search(r"width:\s*([^;]+);", rule(".feature-dialog")).group(1)
        self.assertLessEqual(px(width, "the dialog's default width"), 600)

    def test_only_several_screens_widen_it(self):
        width = re.search(r"width:\s*([^;]+);", rule('.feature-dialog[data-layout="many"]')).group(1)
        self.assertIn("var(--shots", width, "the width for several screens follows their number")
        self.assertIn("920px", width)

    def test_site_js_picks_the_layout_from_the_screens(self):
        self.assertRegex(JS, r'count === 1 && !shots\.querySelector\("\.tablet-frame"\)\) layout = "one"')
        self.assertIn('featureDialog.dataset.layout = layout', JS)
        self.assertIn('asideSlot.append(shots)', JS)

    def test_a_pair_is_one_figure_in_the_page_theme(self):
        self.assertIn("{%- if s.light and s.dark and not item.both_themes %}", TEMPLATE)
        self.assertRegex(TEMPLATE, r'class="\{\{ frame \}\} shot-has-dark">\s*<img class="shot-light"[^>]*>\s*<img class="shot-dark"')
        self.assertRegex(CSS, r"\.phone-frame \.shot-dark \{\s*display: none;")

    def test_backdrop_dims_the_page(self):
        backdrop = rule(".feature-dialog::backdrop")
        alpha = re.search(r"/\s*(\d+)%\)", backdrop)
        self.assertIsNotNone(alpha, "the backdrop has no translucent colour")
        self.assertGreaterEqual(int(alpha.group(1)), 65, "the backdrop barely dims the page")


if __name__ == "__main__":
    unittest.main()
