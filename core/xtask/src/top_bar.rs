//! Every screen's top bar is `MailcraneTopBar` (#1084): Material's top app
//! bars (`TopAppBar`, `CenterAlignedTopAppBar`, `MediumTopAppBar`,
//! `LargeTopAppBar`) have fixed heights that cut the title off at large font
//! sizes, so the app calls them only inside the wrapper, which grows with the
//! text.

use std::fs;
use std::path::{Path, PathBuf};

/// The one file allowed to call Material's top bars, relative to the source
/// root it is checked under.
const WRAPPER: &str = "java/app/mailcrane/ui/components/MailcraneTopBar.kt";

/// Material's top bars, as called.
const BARS: [&str; 4] = [
    "TopAppBar",
    "CenterAlignedTopAppBar",
    "MediumTopAppBar",
    "LargeTopAppBar",
];

/// `source` with `//` and `/* */` comments blanked out (newlines kept, so
/// line numbers stay right). String literals aren't parsed: a bar's name
/// inside a string isn't a call anyway, as no `(` follows it there.
fn without_comments(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut chars = source.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, chars.peek()) {
            ('/', Some('/')) => {
                for next in chars.by_ref() {
                    if next == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            ('/', Some('*')) => {
                chars.next();
                let mut last = ' ';
                for next in chars.by_ref() {
                    if next == '\n' {
                        out.push('\n');
                    }
                    if last == '*' && next == '/' {
                        break;
                    }
                    last = next;
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// The 1-based lines of `source` that call one of Material's top bars
/// directly: its whole name (not part of a longer one), then optional
/// whitespace or newlines, then `(`. Comments don't count.
pub fn direct_calls(source: &str) -> Vec<usize> {
    let code = without_comments(source);
    let mut lines = Vec::new();
    let is_ident = |c: char| c.is_alphanumeric() || c == '_';
    for (at, _) in code.match_indices("TopAppBar") {
        let end = at + "TopAppBar".len();
        if code[end..].chars().next().is_some_and(is_ident) {
            continue;
        }
        let start = code[..at]
            .char_indices()
            .rev()
            .take_while(|(_, c)| is_ident(*c))
            .last()
            .map_or(at, |(i, _)| i);
        if !BARS.contains(&&code[start..end]) {
            continue;
        }
        if !code[end..].trim_start().starts_with('(') {
            continue;
        }
        let line = code[..start].matches('\n').count() + 1;
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
    lines
}

/// Every `.kt` file under `dir` but the wrapper, checked. Returns how many
/// files were checked, or the findings as `path:line` lines.
pub fn check_dir(dir: &Path) -> Result<usize, String> {
    let mut files = Vec::new();
    collect(dir, &mut files).map_err(|e| format!("{}: {e}", dir.display()))?;
    files.sort();
    let wrapper = dir.join(WRAPPER);
    let mut problems = Vec::new();
    let mut checked = 0;
    for file in &files {
        if *file == wrapper {
            continue;
        }
        checked += 1;
        let source = fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
        for line in direct_calls(&source) {
            problems.push(format!("{}:{line}", file.display()));
        }
    }
    if problems.is_empty() {
        Ok(checked)
    } else {
        Err(format!(
            "{} direct top bar call(s); use MailcraneTopBar, which grows with the font (#1084):\n{}",
            problems.len(),
            problems.join("\n")
        ))
    }
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "kt") {
            out.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::direct_calls;

    #[test]
    fn a_direct_call_counts_however_it_is_written() {
        let source = "TopAppBar(title = {})\n\
                      MailcraneTopBar(title = {})\n\
                      CenterAlignedTopAppBar(title = {})\n\
                      // TopAppBar( in a comment\n\
                      topBar = { TopAppBar (title = {}) }\n\
                      val x = TopAppBarDefaults.windowInsets\n\
                      /* TopAppBar( in a block\n\
                      comment */ MediumTopAppBar\n\
                      (title = {})\n\
                      val y = MyTopAppBar(title = {})\n";
        assert_eq!(direct_calls(source), [1, 3, 5, 8]);
    }

    #[test]
    fn the_app_calls_no_top_bar_directly() {
        // The real sources, as `cargo xtask lint` checks them.
        let main =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../android/app/src/main");
        assert!(
            super::check_dir(&main).is_ok_and(|n| n > 100),
            "{:?}",
            super::check_dir(&main)
        );
    }
}
