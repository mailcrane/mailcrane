//! Kotlin properties are declared above `init` (rule 122, #970).
//!
//! Kotlin runs property initializers and `init` blocks in source order. A
//! property declared below an `init` that reads it, directly, through a
//! function it calls, or in a coroutine `Main.immediate` starts at once, is
//! still null or 0 at that moment (#781, #944). No ktlint or detekt rule
//! catches it, so this check flags any class-level `val` or `var` with an
//! initializer (`=` or `by`) declared below an `init {` at the same indent in
//! the same class. A deliberately small line reader, std only, like the rest
//! of xtask: the code is formatted by ktlint, so indentation is reliable.

use std::fs;
use std::path::Path;

/// One property declared below `init`: the line (1-based) and its text.
pub type Finding = (usize, String);

/// The properties in `source` declared below an `init` block of their class.
pub fn check_source(source: &str) -> Vec<Finding> {
    let mut found = Vec::new();
    // The indents of the `init {` blocks whose classes are still open, outermost first: a nested
    // class or object with its own `init` doesn't make the outer one's forgotten when it closes.
    let mut inits: Vec<usize> = Vec::new();
    // Every open `{` line: its indent, and whether it opens a class, object or interface body.
    let mut openers: Vec<(usize, bool)> = Vec::new();
    // The newest code line at each indent, to see what a `) ... {` line closes.
    let mut last_at: Vec<(usize, String)> = Vec::new();
    let mut in_block_comment = false;
    let mut in_raw_string = false;
    for (i, line) in source.lines().enumerate() {
        let text = line.trim_start();
        // Inside `/* ... */` or a `"""` string: not code, and its indent means nothing.
        if in_block_comment {
            in_block_comment = !text.contains("*/");
            continue;
        }
        if in_raw_string {
            in_raw_string = text.matches("\"\"\"").count() % 2 == 0;
            continue;
        }
        if text.starts_with("/*") {
            in_block_comment = !text.contains("*/");
            continue;
        }
        if text.is_empty() || text.starts_with("//") || text.starts_with('*') {
            continue;
        }
        in_raw_string = text.matches("\"\"\"").count() % 2 == 1;
        let indent = line.len() - text.len();
        // A line further out closes the classes of the inits deeper than it.
        while inits.last().is_some_and(|&n| indent < n) {
            inits.pop();
        }
        while openers.last().is_some_and(|&(n, _)| indent <= n) {
            openers.pop();
        }
        if inits.last() == Some(&indent) && is_initialized_property(text) {
            found.push((i + 1, text.to_owned()));
        }
        let in_class_body = openers.last().is_some_and(|&(_, class)| class);
        if (text.starts_with("init {") || text.starts_with("init{"))
            && in_class_body
            && inits.last() != Some(&indent)
        {
            inits.push(indent);
        }
        if text.ends_with('{') {
            // `) : ViewModel() {` closes a constructor's parameter list: what it opens is
            // decided by the line that list started on (`class X(`, or `constructor(`).
            let head = if text.starts_with(')') {
                last_at
                    .iter()
                    .rev()
                    .find(|(n, _)| *n == indent)
                    .map_or("", |(_, t)| t.as_str())
            } else {
                text
            };
            openers.push((indent, opens_type_body(head)));
        }
        last_at.retain(|(n, _)| *n < indent);
        last_at.push((indent, text.to_owned()));
    }
    found
}

/// Whether a line starts a class, object or interface (or a constructor, whose `{` opens its
/// class's body).
fn opens_type_body(head: &str) -> bool {
    let words: Vec<&str> = head
        .split(|c: char| c.is_whitespace() || c == '(' || c == '<' || c == ':')
        .collect();
    words
        .iter()
        .any(|w| matches!(*w, "class" | "object" | "interface" | "constructor"))
}

/// `text` after one leading annotation (`@Volatile`, `@Named(Keys.of(")"))`), or `None` if the
/// annotation's parentheses don't close on this line.
fn skip_annotation(text: &str) -> Option<&str> {
    let after = text.strip_prefix('@')?;
    let end = after
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.' || c == ':'))
        .unwrap_or(after.len());
    let tail = &after[end..];
    if !tail.starts_with('(') {
        return Some(tail.trim_start());
    }
    let (mut depth, mut in_string, mut escaped) = (0usize, false, false);
    for (i, c) in tail.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if in_string => escaped = true,
            '"' => in_string = !in_string,
            '(' if !in_string => depth += 1,
            ')' if !in_string => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(tail[i + 1..].trim_start());
                }
            }
            _ => {}
        }
    }
    None
}

/// A `val`/`var` declaration (after any modifiers and annotations) holding a value: with `=` or
/// a delegate (`by`). A custom getter (`val x: Int get() = …`) has no backing value to
/// initialise, and `lateinit` has no initializer.
fn is_initialized_property(text: &str) -> bool {
    const MODIFIERS: [&str; 7] = [
        "private ",
        "internal ",
        "protected ",
        "public ",
        "override ",
        "open ",
        "final ",
    ];
    let mut rest = text;
    loop {
        if let Some(m) = MODIFIERS.iter().find(|m| rest.starts_with(**m)) {
            rest = &rest[m.len()..];
        } else if rest.starts_with('@') {
            match skip_annotation(rest) {
                Some(tail) => rest = tail,
                None => return false,
            }
        } else {
            break;
        }
    }
    if !(rest.starts_with("val ") || rest.starts_with("var ")) {
        return false;
    }
    let first = |pattern: &str| rest.find(pattern).unwrap_or(usize::MAX);
    let value = first(" = ").min(first(" by "));
    let value = if rest.ends_with(" =") {
        value.min(rest.len() - 2)
    } else {
        value
    };
    // A getter comes before any `=`; `= provider.get()` is a value.
    value != usize::MAX && first("get()") > value
}

/// Every `.kt` file under `dir`, checked. Returns how many files were read,
/// or the findings as `path:line: text` lines.
pub fn check_dir(dir: &Path) -> Result<usize, String> {
    let mut files = Vec::new();
    collect(dir, &mut files).map_err(|e| format!("{}: {e}", dir.display()))?;
    files.sort();
    let mut problems = Vec::new();
    for file in &files {
        let source = fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
        for (line, text) in check_source(&source) {
            problems.push(format!(
                "{}:{line}: declared below `init`: {text}",
                file.display()
            ));
        }
    }
    if problems.is_empty() {
        Ok(files.len())
    } else {
        Err(format!(
            "{} propert{} declared below an `init` block; move above it (rule 122, #970):\n{}",
            problems.len(),
            if problems.len() == 1 { "y" } else { "ies" },
            problems.join("\n")
        ))
    }
}

fn collect(dir: &Path, out: &mut Vec<std::path::PathBuf>) -> std::io::Result<()> {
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
    use super::*;

    const FLAGGED: &str = include_str!("../fixtures/init_order/flagged.kt");
    const CLEAN: &str = include_str!("../fixtures/init_order/clean.kt");

    #[test]
    fn a_property_below_init_is_flagged() {
        let lines: Vec<usize> = check_source(FLAGGED).into_iter().map(|(l, _)| l).collect();
        let want: Vec<usize> = FLAGGED
            .lines()
            .enumerate()
            .filter(|(_, l)| l.contains("// flagged"))
            .map(|(i, _)| i + 1)
            .collect();
        assert_eq!(want.len(), 10, "the fixture marks ten");
        assert_eq!(lines, want);
    }

    #[test]
    fn properties_above_init_and_other_shapes_pass() {
        assert_eq!(check_source(CLEAN), []);
    }
}
