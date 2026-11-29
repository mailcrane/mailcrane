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
    for (i, line) in source.lines().enumerate() {
        let text = line.trim_start();
        if text.is_empty() || text.starts_with("//") || text.starts_with('*') {
            continue;
        }
        let indent = line.len() - text.len();
        // A line further out closes the classes of the inits deeper than it.
        while inits.last().is_some_and(|&n| indent < n) {
            inits.pop();
        }
        if inits.last() == Some(&indent) && is_initialized_property(text) {
            found.push((i + 1, text.to_owned()));
        }
        if (text.starts_with("init {") || text.starts_with("init{"))
            && inits.last() != Some(&indent)
        {
            inits.push(indent);
        }
    }
    found
}

/// A `val`/`var` declaration (after any modifiers) holding a value: with `=`
/// or a delegate (`by`). A custom getter (`get() =`) has no backing value to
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
        } else if let Some(after) = rest.strip_prefix('@') {
            // An annotation on the same line (`@Volatile`, `@JvmField`, `@Suppress("x")`).
            let end = after
                .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.' || c == ':'))
                .unwrap_or(after.len());
            let mut tail = &after[end..];
            if tail.starts_with('(') {
                let Some(close) = tail.find(')') else {
                    return false;
                };
                tail = &tail[close + 1..];
            }
            rest = tail.trim_start();
        } else {
            break;
        }
    }
    if !(rest.starts_with("val ") || rest.starts_with("var ")) {
        return false;
    }
    if rest.contains("get()") {
        return false;
    }
    rest.contains(" = ") || rest.ends_with(" =") || rest.contains(" by ")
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
        assert_eq!(want.len(), 6, "the fixture marks six");
        assert_eq!(lines, want);
    }

    #[test]
    fn properties_above_init_and_other_shapes_pass() {
        assert_eq!(check_source(CLEAN), []);
    }
}
