//! Every screen's top bar is `MailcraneTopBar` (#1084): Material's `TopAppBar`
//! has a fixed 64 dp height that cuts the title off at large font sizes, so
//! the app calls it only inside the wrapper, which grows with the text.

use std::fs;
use std::path::{Path, PathBuf};

/// The one file allowed to call `TopAppBar(`.
const WRAPPER: &str = "MailcraneTopBar.kt";

/// The 1-based lines of `source` that call Material's `TopAppBar(` directly
/// (not `MailcraneTopBar(`, `CenterAlignedTopAppBar(` or other names ending
/// in it). Comment lines don't count.
pub fn direct_calls(source: &str) -> Vec<usize> {
    source
        .lines()
        .enumerate()
        .filter(|(_, line)| {
            let code = line.trim_start();
            if code.starts_with("//") || code.starts_with('*') {
                return false;
            }
            line.match_indices("TopAppBar(").any(|(at, _)| {
                at == 0
                    || !line[..at]
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_alphanumeric() || c == '_')
            })
        })
        .map(|(i, _)| i + 1)
        .collect()
}

/// Every `.kt` file under `dir` but the wrapper, checked. Returns how many
/// files were read, or the findings as `path:line` lines.
pub fn check_dir(dir: &Path) -> Result<usize, String> {
    let mut files = Vec::new();
    collect(dir, &mut files).map_err(|e| format!("{}: {e}", dir.display()))?;
    files.sort();
    let mut problems = Vec::new();
    for file in &files {
        if file.file_name().is_some_and(|n| n == WRAPPER) {
            continue;
        }
        let source = fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
        for line in direct_calls(&source) {
            problems.push(format!("{}:{line}", file.display()));
        }
    }
    if problems.is_empty() {
        Ok(files.len())
    } else {
        Err(format!(
            "{} direct TopAppBar( call(s); use MailcraneTopBar, which grows with the font (#1084):\n{}",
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
    fn only_a_direct_call_counts() {
        let source = "TopAppBar(title = {})\n\
                      MailcraneTopBar(title = {})\n\
                      CenterAlignedTopAppBar(title = {})\n\
                      // TopAppBar( in a comment\n\
                      topBar = { TopAppBar(title = {}) }\n\
                      val x = TopAppBarDefaults.windowInsets\n";
        assert_eq!(direct_calls(source), [1, 5]);
    }
}
