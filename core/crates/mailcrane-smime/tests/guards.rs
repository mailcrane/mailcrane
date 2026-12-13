//! ADR 0015, decision 6: private keys live only in the platform keystore. These guards keep
//! the in-Rust key operations (`src/test_ops.rs`) test-only.
//!
//! (a) No manifest in the workspace turns `test-key-ops` on outside `[dev-dependencies]`.
//! (b) No source file but `src/test_ops.rs` names a private-key crypto type.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

const FEATURE: &str = "test-key-ops";
const PRIVATE_KEY_TYPES: &[&str] = &["RsaPrivateKey", "SigningKey", "SecretKey", "DecryptingKey"];

fn crates_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// The lines of `manifest` that name the feature outside a `[dev-dependencies]` table (or a
/// target-specific one), skipping comments and this crate's own definition of it.
fn feature_outside_dev_dependencies(manifest: &str, own: bool) -> Vec<String> {
    let mut table = String::new();
    let mut bad = Vec::new();
    for line in manifest.lines() {
        let code = line.split('#').next().unwrap_or("").trim();
        if code.starts_with('[') {
            table = code
                .trim_matches(|c| c == '[' || c == ']')
                .trim()
                .to_owned();
            continue;
        }
        if !code.contains(FEATURE) {
            continue;
        }
        let dev_table = table == "dev-dependencies"
            || table.starts_with("dev-dependencies.")
            || table.ends_with(".dev-dependencies")
            || table.contains(".dev-dependencies.");
        let definition = own && table == "features" && code.replace(' ', "") == "test-key-ops=[]";
        if !dev_table && !definition {
            bad.push(format!("[{table}] {code}"));
        }
    }
    bad
}

#[test]
fn guard_a_test_key_ops_is_only_ever_a_dev_dependency_feature() {
    let mut offenders = Vec::new();
    let mut manifests = vec![
        crates_dir().join("../Cargo.toml"),
        crates_dir().join("../fuzz/Cargo.toml"),
    ];
    for entry in std::fs::read_dir(crates_dir()).unwrap() {
        manifests.push(entry.unwrap().path().join("Cargo.toml"));
    }
    let mut checked = 0;
    for manifest in manifests.iter().filter(|m| m.exists()) {
        let own = manifest.parent().and_then(Path::file_name) == Some("mailcrane-smime".as_ref());
        let text = std::fs::read_to_string(manifest).unwrap();
        for line in feature_outside_dev_dependencies(&text, own) {
            offenders.push(format!("{}: {line}", manifest.display()));
        }
        checked += 1;
    }
    assert!(checked > 5, "only {checked} manifests found");
    assert!(
        offenders.is_empty(),
        "`{FEATURE}` compiles in-Rust private-key operations; enable it only from \
         [dev-dependencies] (ADR 0015):\n{}",
        offenders.join("\n")
    );
}

#[test]
fn guard_a_catches_a_normal_dependency() {
    let manifest = "[dependencies]\nmailcrane-smime = { path = \"../mailcrane-smime\", features = [\"test-key-ops\"] }\n";
    assert_eq!(feature_outside_dev_dependencies(manifest, false).len(), 1);
    let manifest = "[features]\ndefault = [\"mailcrane-smime/test-key-ops\"]\n";
    assert_eq!(feature_outside_dev_dependencies(manifest, false).len(), 1);
    let manifest =
        "[target.'cfg(unix)'.dependencies]\nx = { path = \".\", features = [\"test-key-ops\"] }\n";
    assert_eq!(feature_outside_dev_dependencies(manifest, false).len(), 1);
    let manifest =
        "[dev-dependencies]\nx = { path = \".\", features = [\"test-key-ops\"] }\n# test-key-ops\n";
    assert!(feature_outside_dev_dependencies(manifest, false).is_empty());
    assert_eq!(
        feature_outside_dev_dependencies("[features]\ntest-key-ops = []\n", false).len(),
        1
    );
    assert!(feature_outside_dev_dependencies("[features]\ntest-key-ops = []\n", true).is_empty());
}

/// Source files under `dir`, recursively.
fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

fn private_key_types_named(source: &str) -> Vec<&'static str> {
    PRIVATE_KEY_TYPES
        .iter()
        .copied()
        .filter(|ty| source.contains(ty))
        .collect()
}

#[test]
fn guard_b_only_test_ops_names_a_private_key_type() {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    assert!(files.len() > 5);
    let mut offenders = Vec::new();
    for file in files {
        if file.file_name() == Some("test_ops.rs".as_ref()) {
            continue;
        }
        let text = std::fs::read_to_string(&file).unwrap();
        for ty in private_key_types_named(&text) {
            offenders.push(format!("{}: {ty}", file.display()));
        }
    }
    assert!(
        offenders.is_empty(),
        "private-key operations belong in the platform keystore (ADR 0015); only \
         src/test_ops.rs may name these types:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn guard_b_catches_each_type() {
    for ty in PRIVATE_KEY_TYPES {
        assert_eq!(
            private_key_types_named(&format!("let k = {ty}::new();")),
            [*ty]
        );
    }
    assert!(private_key_types_named("RsaPublicKey VerifyingKey").is_empty());
}
