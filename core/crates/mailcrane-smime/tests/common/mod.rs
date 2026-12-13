//! Shared by the integration tests: the fixtures in `tests/fixtures/smime/` at the repo root.

// Each test crate uses only some of these.
#![allow(dead_code, clippy::panic)]

use std::path::PathBuf;

pub const PASSWORD: &str = "fixture-password";

pub fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/smime")
}

pub fn fixture(name: &str) -> Vec<u8> {
    let path = dir().join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
}

pub fn fixture_text(name: &str) -> String {
    String::from_utf8(fixture(name)).unwrap_or_else(|e| panic!("{name} isn't UTF-8: {e}"))
}

/// Every fixture with `extension`, sorted.
pub fn fixtures_with(extension: &str) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir())
        .unwrap_or_else(|e| panic!("listing fixtures: {e}"))
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(extension))
        .collect();
    names.sort();
    assert!(!names.is_empty(), "no *{extension} fixtures");
    names
}
