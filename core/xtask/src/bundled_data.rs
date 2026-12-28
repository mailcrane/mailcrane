//! Third-party data compiled into the core outside any crate (#1655).
//!
//! cargo-about lists crates, so a dataset vendored into a crate's `data/`
//! folder and compiled in with `include_str!` or `include_bytes!` (Mozilla's
//! ISPDB, the Public Suffix List) never reaches the in-app licences list on its
//! own. `android/app/licences/bundled-data.toml` names each one, and Gradle
//! adds it to `assets/licences.json`. This check keeps that file honest: every
//! file non-test code includes (bar Rust source and the `tests/` fixtures) is
//! covered by an entry or listed as our own, and so is every build script (it
//! can read any file, so a person says what it reads); every listed path
//! exists, each version matches the vendored file and each licence is allowed.

use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::licences::{normalise, toml_list};
use crate::Error;

/// The committed list, relative to the repository root.
pub const FILE: &str = "android/app/licences/bundled-data.toml";

/// One `[[data]]` entry.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Dataset {
    pub name: String,
    pub licence: String,
    pub version: String,
    pub source: String,
    pub version_file: String,
    pub version_prefix: String,
    /// Repository paths it covers; one ending in `/` covers a folder.
    pub paths: Vec<String>,
}

/// The whole file.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct BundledData {
    /// Data files that are our own work, not listed in the app.
    pub own: Vec<String>,
    pub data: Vec<Dataset>,
}

fn quoted(value: &str, line: usize) -> Result<String, Error> {
    let inner = value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .filter(|v| !v.contains('"') && !v.contains('\\'))
        .ok_or_else(|| format!("{FILE}:{line}: expected a \"quoted\" value without escapes"))?;
    Ok(inner.to_string())
}

/// Parses the small TOML subset the file uses (see its header).
pub fn parse(text: &str) -> Result<BundledData, Error> {
    let text = normalise(text);
    let mut out = BundledData::default();
    let mut list: Option<(String, Vec<String>)> = None;
    for (i, raw) in text.lines().enumerate() {
        let n = i + 1;
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, mut items)) = list.take() {
            if line == "]" {
                set_list(&mut out, &key, items, n)?;
            } else {
                items.push(quoted(line.strip_suffix(',').unwrap_or(line), n)?);
                list = Some((key, items));
            }
            continue;
        }
        if line == "[[data]]" {
            out.data.push(Dataset::default());
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .map(|(k, v)| (k.trim(), v.trim()))
            .ok_or_else(|| format!("{FILE}:{n}: expected `key = value`"))?;
        if value == "[" {
            list = Some((key.to_string(), Vec::new()));
            continue;
        }
        let value = quoted(value, n)?;
        let entry = out
            .data
            .last_mut()
            .ok_or_else(|| format!("{FILE}:{n}: `{key}` outside a [[data]] entry"))?;
        let field = match key {
            "name" => &mut entry.name,
            "licence" => &mut entry.licence,
            "version" => &mut entry.version,
            "source" => &mut entry.source,
            "version_file" => &mut entry.version_file,
            "version_prefix" => &mut entry.version_prefix,
            _ => return Err(format!("{FILE}:{n}: unknown key `{key}`")),
        };
        *field = value;
    }
    if let Some((key, _)) = list {
        return Err(format!("{FILE}: the `{key}` list isn't closed"));
    }
    Ok(out)
}

fn set_list(out: &mut BundledData, key: &str, items: Vec<String>, n: usize) -> Result<(), Error> {
    match (key, out.data.last_mut()) {
        ("own", None) => out.own = items,
        ("paths", Some(entry)) => entry.paths = items,
        _ => return Err(format!("{FILE}:{n}: unexpected list `{key}`")),
    }
    Ok(())
}

/// The version a vendored file states: the rest of its first line starting
/// with `prefix`, backticks dropped and a full commit hash cut to 12 digits.
pub fn vendored_version(text: &str, prefix: &str) -> Option<String> {
    let rest = normalise(text)
        .lines()
        .find_map(|l| l.trim().strip_prefix(prefix).map(str::to_string))?;
    let words: Vec<String> = rest
        .replace('`', "")
        .split_whitespace()
        .map(|w| {
            if w.len() == 40 && w.chars().all(|c| c.is_ascii_hexdigit()) {
                w.get(..12).unwrap_or(w).to_string()
            } else {
                w.to_string()
            }
        })
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

/// `dir/rel` with `.` and `..` resolved, as a `/`-separated path.
fn join(dir: &str, rel: &str) -> String {
    let mut parts: Vec<&str> = dir.split('/').filter(|p| !p.is_empty()).collect();
    for part in rel.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    parts.join("/")
}

/// The macros that compile a file in.
const MACROS: [&str; 3] = ["include_str!(", "include_bytes!(", "include!("];

/// The files that `file` (a repository path) includes with `include_str!`,
/// `include_bytes!` or `include!` outside `#[cfg(test)]` modules: `Ok` with
/// the repository path, or `Err` with the line number when the argument isn't
/// a plain string literal (a `concat!`), so the check can't tell what it
/// includes. A build script's output (`concat!(env!("OUT_DIR"), …)`) isn't
/// returned: [`problems`] asks for the build script itself to be listed.
///
/// A line scan of rustfmt'd code: a `mod name {` after `#[cfg(test)]` (and any
/// further attributes or doc comments) is skipped to the `}` at its own
/// indentation, a trailing comment allowed; with no such `}` nothing is
/// skipped. `//` comment lines are skipped too. Other `#[cfg(test)]` items
/// aren't: the scan never misses an include, at worst it asks for one too
/// many.
pub fn includes(file: &str, text: &str) -> Vec<Result<String, usize>> {
    let dir = file.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let text = normalise(text);
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(line) = lines.get(i) {
        if line.trim() == "#[cfg(test)]" {
            let mut j = i + 1;
            while lines
                .get(j)
                .is_some_and(|l| l.trim().starts_with("#[") || l.trim().starts_with("//"))
            {
                j += 1;
            }
            if let Some(item) = lines.get(j).filter(|l| is_mod_block(l)) {
                let indent = item
                    .get(..item.len() - item.trim_start().len())
                    .unwrap_or("");
                let close = format!("{indent}}}");
                let end = lines
                    .iter()
                    .enumerate()
                    .skip(j + 1)
                    .find(|(_, l)| closes(l, &close))
                    .map(|(k, _)| k);
                if let Some(end) = end {
                    i = end + 1;
                    continue;
                }
            }
        }
        if line.trim_start().starts_with("//") {
            i += 1;
            continue;
        }
        for mac in MACROS {
            for (at, _) in line.match_indices(mac) {
                // `my_include_str!(` is another macro.
                let before = line.get(..at).and_then(|b| b.chars().next_back());
                if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                // The argument, with the next lines joined on: rustfmt may
                // wrap it (`include_str!(` or `concat!(` ending a line).
                let mut rest = line
                    .get(at + mac.len()..)
                    .unwrap_or("")
                    .trim_start()
                    .to_string();
                for next in lines.iter().skip(i + 1).take(3) {
                    rest.push_str(next.trim());
                }
                if build_output(&rest) {
                    continue;
                }
                match literal(&rest) {
                    Some(path) => out.push(Ok(join(dir, path))),
                    None => out.push(Err(i + 1)),
                }
            }
        }
        i += 1;
    }
    out
}

/// Whether `line` is `close` (a `}` at an indentation), with or without a
/// trailing `//` comment.
fn closes(line: &str, close: &str) -> bool {
    line.strip_prefix(close)
        .is_some_and(|rest| rest.trim().is_empty() || rest.trim_start().starts_with("//"))
}

/// Whether a macro argument names a build script's output.
fn build_output(arg: &str) -> bool {
    let arg: String = arg.chars().filter(|c| !c.is_whitespace()).collect();
    arg.starts_with("concat!(env!(\"OUT_DIR\")")
}

/// Whether a line opens a module block: `mod x {`, `pub(crate) mod x {`.
fn is_mod_block(line: &str) -> bool {
    let l = line.trim();
    let l = l
        .strip_prefix("pub ")
        .or_else(|| {
            l.split_once(") ")
                .filter(|(v, _)| v.starts_with("pub("))
                .map(|(_, r)| r)
        })
        .unwrap_or(l);
    l.starts_with("mod ") && l.ends_with('{')
}

/// The string literal at the start of a macro argument: `"…"` or `r"…"` /
/// `r#"…"#`.
fn literal(arg: &str) -> Option<&str> {
    let raw = arg.strip_prefix('r').map(|r| r.trim_start_matches('#'));
    raw.unwrap_or(arg)
        .strip_prefix('"')
        .and_then(|r| r.split_once('"'))
        .map(|(p, _)| p)
}

/// Whether an included file needs no entry: Rust source under a crate's
/// `src/` (scanned itself), and test fixtures in the repository's `tests/` or
/// a crate's own `core/crates/<crate>/tests/`. A `.rs` file elsewhere, such as
/// a generated table, isn't scanned, so it needs an entry like any data.
fn exempt(path: &str) -> bool {
    let in_crate = |dir: &str| {
        path.strip_prefix("core/crates/")
            .and_then(|p| p.split_once('/'))
            .is_some_and(|(_, rest)| rest.starts_with(dir))
    };
    path.starts_with("tests/") || in_crate("tests/") || (in_crate("src/") && path.ends_with(".rs"))
}

/// A crate's build script, from its `Cargo.toml` (`build = "…"`, or none with
/// `build = false`), else `build.rs` when the crate has one.
fn build_script(manifest: &str, has_build_rs: bool) -> Option<String> {
    let mut in_package = false;
    for line in normalise(manifest).lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if !in_package {
            continue;
        }
        let Some(value) = line
            .strip_prefix("build")
            .map(str::trim_start)
            .and_then(|v| v.strip_prefix('='))
            .map(str::trim)
        else {
            continue;
        };
        if value == "false" {
            return None;
        }
        if let Some(path) = literal(value) {
            return Some(path.to_string());
        }
    }
    has_build_rs.then(|| "build.rs".to_string())
}

fn covers(listed: &str, path: &str) -> bool {
    if listed.ends_with('/') {
        path.starts_with(listed)
    } else {
        path == listed
    }
}

/// Every problem with the list against the repository, given what the
/// source files include (`(source file, include)`, see [`includes`]), the
/// crates' build scripts, whether
/// a listed path exists (a folder when it ends in `/`, else a file), a file
/// reader, and `deny.toml`'s allowed licences. Empty when all is well.
pub fn problems(
    list: &BundledData,
    included: &[(String, Result<String, usize>)],
    build_scripts: &[String],
    exists: &dyn Fn(&str) -> bool,
    read: &dyn Fn(&str) -> Option<String>,
    allowed: &[String],
) -> Vec<String> {
    let mut out = Vec::new();
    let listed = |path: &str| {
        list.own.iter().any(|o| covers(o, path))
            || list
                .data
                .iter()
                .any(|d| d.paths.iter().any(|p| covers(p, path)))
    };
    // Uncovered files, one line per source file and folder: the first file and
    // how many more (an index can include hundreds).
    let mut uncovered: Vec<(&str, &str, &str, usize)> = Vec::new();
    for (file, found) in included {
        let path = match found {
            Ok(path) => path,
            Err(line) => {
                out.push(format!(
                    "{file}:{line}: can't tell which file this include reads; give it a plain string literal path so {FILE} can be checked"
                ));
                continue;
            }
        };
        if exempt(path) || listed(path) {
            continue;
        }
        let dir = path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        match uncovered
            .iter_mut()
            .find(|(f, d, _, _)| *f == file && *d == dir)
        {
            Some(group) => group.3 += 1,
            None => uncovered.push((file, dir, path, 0)),
        }
    }
    for (file, dir, path, more) in uncovered {
        let more = if more == 0 {
            String::new()
        } else {
            format!(" (and {more} more in {dir}/)")
        };
        out.push(format!(
            "{file} includes {path}{more}, which no entry in {FILE} covers: add a [[data]] entry for third-party data, or list it under `own` if we wrote it"
        ));
    }
    for script in build_scripts {
        if !listed(script) {
            out.push(format!(
                "{script} is a build script, which can compile in any file: list it under `own` in {FILE} if it only reads our files, or in the paths of the [[data]] entry for what it reads"
            ));
        }
    }
    for own in &list.own {
        if !exists(own) {
            out.push(format!("{FILE}: `own` path {own} doesn't exist"));
        }
    }
    for d in &list.data {
        let name = if d.name.is_empty() {
            "an entry"
        } else {
            d.name.as_str()
        };
        for (key, value) in [
            ("name", &d.name),
            ("licence", &d.licence),
            ("version", &d.version),
            ("source", &d.source),
            ("version_file", &d.version_file),
            ("version_prefix", &d.version_prefix),
        ] {
            if value.is_empty() {
                out.push(format!("{FILE}: {name} has no `{key}`"));
            }
        }
        if d.paths.is_empty() {
            out.push(format!("{FILE}: {name} has no `paths`"));
        }
        for p in &d.paths {
            if !exists(p) {
                out.push(format!("{FILE}: {name} lists {p}, which doesn't exist"));
            }
        }
        if !d.licence.is_empty() && !allowed.contains(&d.licence) {
            out.push(format!(
                "{FILE}: {name}'s licence {} isn't in core/deny.toml's `allow` list (AGENTS.md §5)",
                d.licence
            ));
        }
        if d.version_file.is_empty() || d.version_prefix.is_empty() {
            continue;
        }
        match read(&d.version_file).map(|t| vendored_version(&t, &d.version_prefix)) {
            None => out.push(format!(
                "{FILE}: {name}'s version_file {} can't be read",
                d.version_file
            )),
            Some(None) => out.push(format!(
                "{}: no line starting with `{}`, so {name}'s version can't be checked; fix version_prefix in {FILE}",
                d.version_file, d.version_prefix
            )),
            Some(Some(v)) if v != d.version => out.push(format!(
                "{FILE}: {name} says version \"{}\" but {} says \"{v}\": update the entry",
                d.version, d.version_file
            )),
            Some(Some(_)) => {}
        }
    }
    out
}

/// `.rs` files under `dir`, recursively.
fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), Error> {
    let entries = fs::read_dir(dir).map_err(|e| format!("can't list {}: {e}", dir.display()))?;
    for entry in entries {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.is_dir() {
            rust_files(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
    Ok(())
}

/// A path under `root` as a `/`-separated repository path.
fn repo_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .filter_map(|c| match c {
            Component::Normal(p) => p.to_str(),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// Checks the committed list against the repository at `root`. On success,
/// returns the `own` files so the caller can show them to a reviewer.
pub fn check(root: &Path) -> Result<Vec<String>, Error> {
    let read_repo = |rel: &str| fs::read_to_string(root.join(rel)).ok();
    let text = read_repo(FILE).ok_or_else(|| format!("can't read {FILE}"))?;
    let list = parse(&text)?;
    let deny = read_repo("core/deny.toml").ok_or("can't read core/deny.toml")?;
    let allowed = toml_list(&deny, "allow").map_err(|e| format!("deny.toml: {e}"))?;

    let crates = root.join("core").join("crates");
    let mut files = Vec::new();
    let mut build_scripts = Vec::new();
    for entry in fs::read_dir(&crates).map_err(|e| format!("can't list crates: {e}"))? {
        let dir = entry.map_err(|e| e.to_string())?.path();
        let src = dir.join("src");
        if src.is_dir() {
            rust_files(&src, &mut files)?;
        }
        let manifest = fs::read_to_string(dir.join("Cargo.toml")).unwrap_or_default();
        if let Some(script) = build_script(&manifest, dir.join("build.rs").is_file()) {
            let build = dir.join(script);
            build_scripts.push(repo_path(root, &build));
            if build.is_file() {
                files.push(build);
            }
        }
    }
    files.sort();
    build_scripts.sort();
    let mut included = Vec::new();
    for file in &files {
        let rel = repo_path(root, file);
        let text = fs::read_to_string(file).map_err(|e| format!("can't read {rel}: {e}"))?;
        for found in includes(&rel, &text) {
            included.push((rel.clone(), found));
        }
    }

    let found = problems(
        &list,
        &included,
        &build_scripts,
        &|rel| {
            if rel.ends_with('/') {
                root.join(rel).is_dir()
            } else {
                root.join(rel).is_file()
            }
        },
        &read_repo,
        &allowed,
    );
    if found.is_empty() {
        Ok(list.own)
    } else {
        Err(found.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# comment\r\nown = [\r\n    \"core/crates/m/data/ours.toml\",\r\n]\r\n\r\n[[data]]\r\nname = \"Set\"\r\nlicence = \"MPL-2.0\"\r\nversion = \"v1\"\r\nsource = \"https://example.org/\"\r\nversion_file = \"core/crates/m/data/set/SOURCE.md\"\r\nversion_prefix = \"- Version:\"\r\npaths = [\r\n    \"core/crates/m/data/set/\",\r\n]\r\n\r\n[[data]]\r\nname = \"List\"\r\nlicence = \"MPL-2.0\"\r\nversion = \"2026-12-05\"\r\nsource = \"https://example.org/list\"\r\nversion_file = \"core/crates/m/data/list.dat\"\r\nversion_prefix = \"// VERSION:\"\r\npaths = [\r\n    \"core/crates/m/data/list.dat\",\r\n]\r\n";

    fn sample() -> BundledData {
        parse(SAMPLE).unwrap()
    }

    #[test]
    fn parses_the_file_with_crlf() {
        let l = sample();
        assert_eq!(l.own, vec!["core/crates/m/data/ours.toml"]);
        assert_eq!(l.data.len(), 2);
        assert_eq!(l.data[0].name, "Set");
        assert_eq!(l.data[0].paths, vec!["core/crates/m/data/set/"]);
        assert_eq!(l.data[1].version_prefix, "// VERSION:");
    }

    #[test]
    fn rejects_what_it_cannot_read() {
        assert!(parse("name = \"x\"\n").is_err(), "key outside an entry");
        assert!(parse("[[data]]\ncolour = \"x\"\n").is_err(), "unknown key");
        assert!(parse("[[data]]\nname = x\n").is_err(), "unquoted");
        assert!(parse("[[data]]\nname = \"a\\\"b\"\n").is_err(), "escape");
        assert!(
            parse("[[data]]\npaths = [\n\"a\",\n").is_err(),
            "unclosed list"
        );
        assert!(
            parse("own = [\n]\n[[data]]\nown = [\n]\n").is_err(),
            "own inside an entry"
        );
    }

    #[test]
    fn reads_vendored_versions() {
        let psl = "// License\r\n\r\n// VERSION: 2026-12-05_07-17-00_UTC\r\n// COMMIT: 6337af\r\n";
        assert_eq!(
            vendored_version(psl, "// VERSION:").as_deref(),
            Some("2026-12-05_07-17-00_UTC")
        );
        let ispdb = "- Commit: `89f9b17749334e32cfaeef605a5ed2b5930b639e` (2026-11-18)\n";
        assert_eq!(
            vendored_version(ispdb, "- Commit:").as_deref(),
            Some("89f9b1774933 (2026-11-18)")
        );
        assert_eq!(vendored_version("// VERSION 1\n", "// VERSION:"), None);
        assert_eq!(vendored_version("// VERSION:   \n", "// VERSION:"), None);
    }

    #[test]
    fn finds_includes_outside_test_items() {
        let src = "\
const LIST: &str = include_str!(\"../data/list.dat\");
static FILES: &[&[u8]] = &[
    include_bytes!(\"../../data/set/a.xml\"),
];
static TWO: [&[u8]; 2] = [include_bytes!(\"../data/one.dat\"), include_bytes!(r\"../data/two.dat\")];
fn f() {
    let raw = include_str!(
        \"../data/next-line.dat\"
    );
}
static GENERATED: &[u8] = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/x.dat\"));
static JOINED: &str = include_str!(concat!(\"../data/\", \"x.dat\"));
// include_str!(\"../data/commented.dat\") and /// docs aren't code.
/// See include_str!(\"../data/doc.dat\").
const OTHER: &str = my_include_str!(\"../data/other.dat\");
include!(\"generated.rs\");

#[cfg(test)]
mod tests {
    const X: &str = include_str!(\"../data/test-only.txt\");
    #[cfg(test)]
    fn nested() {
        include_str!(\"../data/nested.txt\");
    }
}

#[cfg(test)]
/// A doc comment.
#[allow(dead_code)]
pub(crate) mod more {
    const Z: &str = include_str!(\"../data/attr.txt\");
}

struct Pool {
    #[cfg(test)]
    opened: usize,
}

#[cfg(test)]
mod helpers {
    const H: &str = include_str!(\"../data/helper.txt\");
} // mod helpers
const AFTER_COMMENTED_CLOSE: &str = include_str!(\"../data/after-close.dat\");
const AFTER_FIELD: &str = include_str!(\"../data/after-field.dat\");

#[cfg(test)]
fn wrapped(
    x: usize,
) -> usize {
    include_str!(\"../data/in-test-fn.txt\").len() + x
}
";
        let ok = |p: &str| Ok(p.to_string());
        assert_eq!(
            includes("core/crates/m/src/x/lib.rs", src),
            vec![
                ok("core/crates/m/src/data/list.dat"),
                ok("core/crates/m/data/set/a.xml"),
                ok("core/crates/m/src/data/one.dat"),
                ok("core/crates/m/src/data/two.dat"),
                ok("core/crates/m/src/data/next-line.dat"),
                Err(12),
                ok("core/crates/m/src/x/generated.rs"),
                ok("core/crates/m/src/data/after-close.dat"),
                ok("core/crates/m/src/data/after-field.dat"),
                // Not a module: scanned, so at worst it asks for an entry.
                ok("core/crates/m/src/data/in-test-fn.txt"),
            ]
        );
        assert_eq!(
            includes(
                "core/crates/m/src/psl.rs",
                "const L: &str = include_str!(\"../data/list.dat\");"
            ),
            vec![ok("core/crates/m/data/list.dat")]
        );
        // Build output wrapped by rustfmt is still build output.
        let wrapped = "\
    include!(concat!(
        env!(\"OUT_DIR\"),
        \"/role_names.rs\"
    ));
";
        assert_eq!(includes("core/crates/m/src/lib.rs", wrapped), vec![]);
        // A test module that never closes at its indentation skips nothing:
        // the includes below it are still checked.
        let unclosed = "\
#[cfg(test)]
mod tests {
    const X: &str = include_str!(\"t.txt\");
  }
const SHIPPED: &str = include_str!(\"shipped.dat\");
";
        assert_eq!(
            includes("core/crates/m/src/lib.rs", unclosed),
            vec![
                ok("core/crates/m/src/t.txt"),
                ok("core/crates/m/src/shipped.dat")
            ]
        );
    }

    fn files() -> Vec<(&'static str, &'static str)> {
        vec![
            ("core/crates/m/data/ours.toml", ""),
            ("core/crates/m/data/set/", ""),
            ("core/crates/m/data/set/SOURCE.md", "- Version: `v1`\n"),
            ("core/crates/m/data/list.dat", "// VERSION: 2026-12-05\n"),
        ]
    }

    fn run(list: &BundledData, included: &[(&str, &str)], files: &[(&str, &str)]) -> Vec<String> {
        let included: Vec<(String, Result<String, usize>)> = included
            .iter()
            .map(|(a, b)| (a.to_string(), Ok(b.to_string())))
            .collect();
        let exists = |p: &str| files.iter().any(|(f, _)| *f == p);
        let read = |p: &str| {
            files
                .iter()
                .find(|(f, _)| *f == p)
                .map(|(_, t)| t.to_string())
        };
        problems(
            list,
            &included,
            &[],
            &exists,
            &read,
            &["MPL-2.0".to_string()],
        )
    }

    const SRC: &str = "core/crates/m/src/lib.rs";

    #[test]
    fn a_covered_repository_passes() {
        let included = [
            (SRC, "core/crates/m/data/set/a.xml"),
            (SRC, "core/crates/m/data/list.dat"),
            (SRC, "core/crates/m/data/ours.toml"),
            (SRC, "tests/fixtures/x.eml"),
            (SRC, "core/crates/m/tests/fixtures/y.xml"),
            (SRC, "core/crates/m/src/gen/table.rs"),
            (SRC, "core/crates/m/src/server.rs"),
        ];
        let list = sample();
        assert_eq!(run(&list, &included, &files()), Vec::<String>::new());
    }

    #[test]
    fn an_uncovered_data_file_fails() {
        let list = sample();
        let found = run(&list, &[(SRC, "core/crates/n/data/new.dat")], &files());
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("core/crates/n/data/new.dat"), "{found:?}");
        // A file path covers only itself, not its neighbours.
        let found = run(&list, &[(SRC, "core/crates/m/data/list.dat.bak")], &files());
        assert_eq!(found.len(), 1, "{found:?}");
        // A folder's files are one line, not one each.
        let found = run(
            &list,
            &[
                (SRC, "core/crates/n/data/db/a.xml"),
                (SRC, "core/crates/n/data/db/b.xml"),
                (SRC, "core/crates/n/data/db/c.xml"),
            ],
            &files(),
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].contains("db/a.xml (and 2 more in core/crates/n/data/db/)"),
            "{found:?}"
        );
        // A `tests` folder elsewhere isn't a test fixture.
        let found = run(
            &list,
            &[
                (SRC, "core/crates/m/data/tests/list.txt"),
                (SRC, "core/crates/m/src/tests/list.txt"),
            ],
            &files(),
        );
        assert_eq!(found.len(), 2, "{found:?}");
        // Rust source outside `src/` isn't scanned, so it is data to list.
        let found = run(&list, &[(SRC, "core/crates/m/data/table.rs")], &files());
        assert_eq!(found.len(), 1, "{found:?}");
        // Any folder, not only `data/`.
        let found = run(
            &list,
            &[(SRC, "core/crates/m/resources/list.txt")],
            &files(),
        );
        assert_eq!(found.len(), 1, "{found:?}");
        // An include the scan can't resolve is a problem, not a pass.
        let unreadable = [(SRC.to_string(), Err(12))];
        let found = problems(&list, &unreadable, &[], &|_| true, &|_| None, &[]);
        assert!(
            found[0].starts_with("core/crates/m/src/lib.rs:12:"),
            "{found:?}"
        );
    }

    #[test]
    fn finds_the_build_script() {
        let manifest = "[package]\nname = \"m\"\nbuild = \"build/main.rs\"\n";
        assert_eq!(build_script(manifest, false), Some("build/main.rs".into()));
        assert_eq!(build_script("[package]\nbuild = false\n", true), None);
        assert_eq!(
            build_script("[package]\nname = \"m\"\n", true),
            Some("build.rs".into())
        );
        assert_eq!(build_script("[package]\nname = \"m\"\n", false), None);
        // Only [package] says where the build script is.
        let other = "[package]\nname = \"m\"\n[dependencies]\nbuild = \"1\"\n";
        assert_eq!(build_script(other, false), None);
    }

    #[test]
    fn an_unlisted_build_script_fails() {
        let list = sample();
        let scripts = [
            "core/crates/m/build.rs".to_string(),
            "core/crates/n/build.rs".to_string(),
        ];
        let mut list_with_m = sample();
        list_with_m.own.push("core/crates/m/build.rs".to_string());
        let check = |l: &BundledData| {
            problems(
                l,
                &[],
                &scripts,
                &|_| true,
                &|_| Some("// VERSION: 2026-12-05\n- Version: `v1`\n".into()),
                &["MPL-2.0".to_string()],
            )
        };
        let found = check(&list);
        assert_eq!(found.len(), 2, "{found:?}");
        let found = check(&list_with_m);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].starts_with("core/crates/n/build.rs is a build script"),
            "{found:?}"
        );
    }

    #[test]
    fn a_stale_version_fails() {
        let list = sample();
        let mut f = files();
        f[3] = ("core/crates/m/data/list.dat", "// VERSION: 2027-01-01\n");
        let found = run(&list, &[], &f);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("2027-01-01"), "{found:?}");
        // A changed header format is named, not a panic.
        f[3] = ("core/crates/m/data/list.dat", "// Version 2027\n");
        let found = run(&list, &[], &f);
        assert!(found[0].contains("no line starting with"), "{found:?}");
    }

    #[test]
    fn a_missing_path_or_disallowed_licence_fails() {
        let mut list = sample();
        list.data[1]
            .paths
            .push("core/crates/m/data/gone.dat".into());
        list.data[1].licence = "CC-BY-4.0".into();
        list.own.push("core/crates/m/data/gone.toml".into());
        let found = run(&list, &[], &files());
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(found.iter().any(|p| p.contains("gone.dat")));
        assert!(found.iter().any(|p| p.contains("gone.toml")));
        assert!(found.iter().any(|p| p.contains("CC-BY-4.0")));
        // A file listed as a folder covers nothing, so it's reported.
        let mut list = sample();
        list.data[1].paths = vec!["core/crates/m/data/list.dat/".into()];
        let found = run(&list, &[], &files());
        assert!(
            found[0].contains("list.dat/, which doesn't exist"),
            "{found:?}"
        );
        let mut empty = BundledData::default();
        empty.data.push(Dataset::default());
        assert_eq!(run(&empty, &[], &files()).len(), 7);
    }

    /// The repository's own list covers everything the core compiles in, so
    /// the in-app licences name the ISPDB and the Public Suffix List.
    #[test]
    fn the_real_bundled_data_is_listed() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let own = check(&root).unwrap();
        assert_eq!(
            own,
            vec![
                "core/crates/mailcrane-mime/data/trackers.toml",
                "core/crates/mailcrane-store/migrations/",
                "core/crates/mailcrane-ffi/build.rs",
                "core/crates/mailcrane-core/src/compose/attachment_words/",
            ]
        );
        let list = parse(&fs::read_to_string(root.join(FILE)).unwrap()).unwrap();
        let names: Vec<&str> = list.data.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Mozilla ISPDB (Thunderbird autoconfig)",
                "Public Suffix List"
            ]
        );
    }
}
