//! Every screen's top bar is `MailcraneTopBar` (#1084): Material's top app
//! bars (`TopAppBar`, `CenterAlignedTopAppBar`, `MediumTopAppBar`,
//! `LargeTopAppBar`) have fixed heights that cut the title off at large font
//! sizes, so the app calls them only inside the wrapper, which grows with the
//! text.

use std::fs;
use std::iter::Peekable;
use std::path::{Path, PathBuf};
use std::str::Chars;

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
/// line numbers stay right). String and char literals (`"..."` with escapes,
/// raw `"""..."""`, `'.'`) and backtick names (`` `doesn't wrap` ``) are
/// copied through unchanged, so a `/*` or `//` inside one (`"*/*"`,
/// `"https://..."`) doesn't hide the code after it, and the code of a string
/// template (`"${f("*/*")}"`) is read as code, its own literals included
/// (#1106 review).
fn without_comments(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    copy_code(&mut source.chars().peekable(), &mut out, false);
    out
}

/// Copies code with its comments blanked. In a string template
/// (`in_template`), stops after the `}` that closes the template.
fn copy_code(chars: &mut Peekable<Chars>, out: &mut String, in_template: bool) {
    let mut depth = 0usize;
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
            ('"', _) => {
                out.push(c);
                if chars.next_if_eq(&'"').is_some() {
                    out.push('"');
                    // `""` is an empty string; `"""` opens a raw one.
                    if chars.next_if_eq(&'"').is_some() {
                        out.push('"');
                        copy_raw(chars, out);
                    }
                } else {
                    copy_quoted(chars, out, '"');
                }
            }
            ('\'', _) => {
                out.push(c);
                copy_quoted(chars, out, '\'');
            }
            ('`', _) => {
                out.push(c);
                for next in chars.by_ref() {
                    out.push(next);
                    if next == '`' || next == '\n' {
                        break;
                    }
                }
            }
            ('{', _) => {
                out.push(c);
                depth += 1;
            }
            ('}', _) => {
                out.push(c);
                if in_template && depth == 0 {
                    return;
                }
                depth = depth.saturating_sub(1);
            }
            _ => out.push(c),
        }
    }
}

/// Copies a quoted literal's rest, up to and including its closing `quote`,
/// with escaped characters skipped and a `${...}` template's code copied as
/// code. Stops at a newline (an unclosed literal).
fn copy_quoted(chars: &mut Peekable<Chars>, out: &mut String, quote: char) {
    while let Some(next) = chars.next() {
        out.push(next);
        if next == '\\' {
            if let Some(escaped) = chars.next() {
                out.push(escaped);
            }
        } else if next == '$' && quote == '"' && chars.next_if_eq(&'{').is_some() {
            out.push('{');
            copy_code(chars, out, true);
        } else if next == quote || next == '\n' {
            break;
        }
    }
}

/// Copies a raw `"""` string's rest, up to and including its closing `"""`:
/// the last three of a run of quotes, as Kotlin reads it (`"""say "hi""""`),
/// with a `${...}` template's code copied as code.
fn copy_raw(chars: &mut Peekable<Chars>, out: &mut String) {
    let mut quotes = 0;
    while let Some(next) = chars.next() {
        out.push(next);
        if next == '$' && chars.next_if_eq(&'{').is_some() {
            out.push('{');
            copy_code(chars, out, true);
            quotes = 0;
            continue;
        }
        quotes = if next == '"' { quotes + 1 } else { 0 };
        if quotes == 3 {
            while let Some(more) = chars.next_if_eq(&'"') {
                out.push(more);
            }
            break;
        }
    }
}

/// The 1-based lines of `source` that call one of Material's top bars
/// directly: its whole name (not part of a longer one), then optional
/// whitespace or newlines, then `(`. Also any import of a Material
/// `*TopAppBar` (Material 3 or 2), aliased (`as AppBar`) or not, so a renamed
/// or newer bar (`*FlexibleTopAppBar`) is caught too, and a reference to one
/// (`::TopAppBar`) (#1106 review); `TopAppBarDefaults` and the like don't end
/// in `TopAppBar`. Comments don't count.
pub fn direct_calls(source: &str) -> Vec<usize> {
    let code = without_comments(source);
    let mut lines = Vec::new();
    for (index, line) in code.lines().enumerate() {
        let mut words = line.split_whitespace();
        if words.next() != Some("import") {
            continue;
        }
        let path = words.next().unwrap_or_default().trim_end_matches(';');
        let Some((package, name)) = path.rsplit_once('.') else {
            continue;
        };
        let material =
            package == "androidx.compose.material3" || package == "androidx.compose.material";
        if material && name.ends_with("TopAppBar") {
            lines.push(index + 1);
        }
    }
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
        // A call, or a reference passed on (`::TopAppBar`).
        if !code[end..].trim_start().starts_with('(') && !code[..start].ends_with("::") {
            continue;
        }
        let line = code[..start].matches('\n').count() + 1;
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
    lines.sort_unstable();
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
    fn a_comment_marker_inside_a_literal_hides_no_code() {
        // `"*/*"` once opened a block comment that ran to the next `*/`
        // (#1106 review).
        let source = "pickFiles.launch(arrayOf(\"*/*\"))\n\
                      TopAppBar(title = {})\n\
                      val url = \"https://example.org\"; TopAppBar(title = {})\n\
                      val q = '\"'; val e = \"a \\\" /* b\"\n\
                      TopAppBar(title = {})\n\
                      val raw = \"\"\"/* \"\"\"\n\
                      TopAppBar(title = {})\n\
                      val empty = \"\"; TopAppBar(title = {})\n";
        assert_eq!(direct_calls(source), [2, 3, 5, 7, 8]);
    }

    #[test]
    fn a_literal_inside_a_string_template_is_still_a_literal() {
        // #1106 review: the inner `"` once closed the outer string, so `*/*`
        // opened a comment and `//` hid the rest of the line.
        let source = "val t = \"${mime ?: \"*/*\"}\"\n\
                      TopAppBar(title = {})\n\
                      val u = \"${f(\"https://x\")}\"; TopAppBar(title = {})\n\
                      val n = \"${mapOf(1 to 2).map { \"//\" }}\"; TopAppBar(title = {})\n\
                      val r = \"\"\"${g(\"*/*\")} \"\"\"\n\
                      TopAppBar(title = {})\n\
                      /* still a comment: TopAppBar( */\n";
        assert_eq!(direct_calls(source), [2, 3, 4, 6]);
    }

    #[test]
    fn a_raw_string_closes_at_the_last_quotes_of_a_run() {
        // `"""a "b""""` ends after its fourth quote, not its third.
        let source = "val s = \"\"\"a \"b\"\"\"\"; val u = \"https://x\"; TopAppBar(title = {})\n";
        assert_eq!(direct_calls(source), [1]);
    }

    #[test]
    fn an_apostrophe_in_a_backtick_name_opens_no_literal() {
        let source = "fun `doesn't wrap`() { } /* old: TopAppBar(title = {})\n\
                      TopAppBar(title = {}) */\n\
                      fun `it's fine`() { TopAppBar(title = {}) }\n";
        assert_eq!(direct_calls(source), [3]);
    }

    #[test]
    fn an_import_of_a_material_top_bar_counts_aliased_or_not() {
        let source = "import androidx.compose.material3.TopAppBar as AppBar\n\
                      import androidx.compose.material3.TopAppBarDefaults\n\
                      import androidx.compose.material3.CenterAlignedFlexibleTopAppBar\n\
                      import androidx.compose.material3.TopAppBarScrollBehavior\n\
                      AppBar(title = {})\n\
                      import androidx.compose.material.TopAppBar as Bar\n\
                      import  androidx.compose.material3.TopAppBar  as  Bar;\n\
                      val bar = ::TopAppBar\n";
        assert_eq!(direct_calls(source), [1, 3, 6, 7, 8]);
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
