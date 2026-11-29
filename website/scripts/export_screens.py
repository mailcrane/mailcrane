"""Copy the app's Roborazzi screenshot goldens that the website uses into static/screens/ (#710).

The goldens (android/app/src/test/screenshots/ on main, from #605/#619) are rendered on the JVM from
synthetic fixtures, so they hold no real data. data/golden-screens.json lists the ones the site shows:
the golden's name, the file it becomes under static/screens/, its theme, caption and alt text. The
website workflow runs this at build time with main's goldens, so the site's screenshots follow the app's
UI; the copies are also committed, so a local build without main's goldens still has them.

    python3 scripts/export_screens.py <goldens directory>

Only names from the manifest are read or written, both must be plain lower-case `.png` names, and
nothing outside static/screens/ is touched. A golden that's missing is reported, and the committed copy
is kept.
"""

import json
import re
import shutil
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MANIFEST = ROOT / "data" / "golden-screens.json"
OUT = ROOT / "static" / "screens"
NAME = re.compile(r"^[a-z0-9_-]+\.png$")


class ExportError(Exception):
    pass


def load_manifest(path: Path = MANIFEST) -> list:
    entries = json.loads(path.read_text(encoding="utf-8"))
    seen = set()
    for e in entries:
        for key in ("file", "golden", "theme", "caption", "alt"):
            if not isinstance(e.get(key), str) or not e[key].strip():
                raise ExportError(f"manifest entry {e!r} has no {key}")
        for key in ("file", "golden"):
            if not NAME.match(e[key]):
                raise ExportError(f"{key} {e[key]!r} must be a plain lower-case .png name")
        if e["theme"] not in ("light", "dark"):
            raise ExportError(f"theme {e['theme']!r} must be light or dark")
        if e["file"] in seen:
            raise ExportError(f"{e['file']} is listed twice")
        seen.add(e["file"])
    return entries


def export(goldens: Path, entries: list, out: Path = OUT) -> tuple:
    """Copy each listed golden to out/<file>. Returns (copied, missing) lists of file names."""
    copied, missing = [], []
    out.mkdir(parents=True, exist_ok=True)
    for e in entries:
        src = goldens / e["golden"]
        if not src.is_file():
            missing.append(e["golden"])
            continue
        shutil.copyfile(src, out / e["file"])
        copied.append(e["file"])
    return copied, missing


def main(argv: list) -> int:
    if len(argv) != 2:
        print("usage: export_screens.py <goldens directory>", file=sys.stderr)
        return 2
    goldens = Path(argv[1])
    try:
        entries = load_manifest()
    except (ExportError, ValueError) as err:
        print(f"export_screens: {err}", file=sys.stderr)
        return 1
    if not goldens.is_dir():
        print(f"export_screens: no goldens at {goldens}; keeping the committed copies")
        return 0
    copied, missing = export(goldens, entries)
    print(f"export_screens: copied {len(copied)} screenshot(s) from {goldens}")
    for name in missing:
        print(f"export_screens: {name} isn't among the goldens; keeping the committed copy")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
