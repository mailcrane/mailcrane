//! "Load test mail" (#289): **debug builds only**. Compiled only with the
//! `debug-fixtures` feature, which the Android build turns on for the debug
//! variant alone; `cargo xtask ci` and the Gradle build check that release
//! builds never get it.
//!
//! The app reads the files from its debug assets (a copy of
//! `tests/fixtures`) and hands them over; the core imports them into the
//! Inbox of a local-only account that never syncs or connects.

use mailcrane_core::events;
use mailcrane_core::fixtures as core;
use mailcrane_store::Store;

use crate::sync::{failed, SyncFailure};

/// One fixture file: its path under `tests/fixtures` (with `/`) and bytes.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FixtureFile {
    /// Path such as `html/link-mismatch.html`.
    pub path: String,
    /// The file's bytes.
    pub bytes: Vec<u8>,
}

/// What "Load test mail" did.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TestMailReport {
    /// The local-only fixtures account (`fixtures@example.org`).
    pub account_id: i64,
    /// Its Inbox.
    pub inbox_folder_id: i64,
    /// Messages now in the Inbox.
    pub imported: u32,
    /// Files left out (not `.eml`/`.html`, or too large).
    pub skipped: u32,
}

/// Replaces the fixtures account's Inbox with `files`, creating the account
/// the first time. Running it again replaces rather than duplicates.
/// Blocking; call it off the main thread.
#[uniffi::export]
pub fn load_test_mail(
    db_path: String,
    files: Vec<FixtureFile>,
) -> Result<TestMailReport, SyncFailure> {
    let store = Store::open(&db_path).map_err(|_| failed(events::SyncErrorKind::Storage))?;
    let files: Vec<core::FixtureFile> = files
        .into_iter()
        .map(|f| core::FixtureFile {
            path: f.path,
            bytes: f.bytes,
        })
        .collect();
    let report = core::import_fixtures(&store, &files, crate::actions::now())
        .map_err(|_| failed(events::SyncErrorKind::Storage))?;
    // Counts only; never names or content.
    tracing::info!(
        imported = report.imported,
        skipped = report.skipped,
        "test mail loaded"
    );
    Ok(TestMailReport {
        account_id: report.account_id.0,
        inbox_folder_id: report.inbox.0,
        imported: u32::try_from(report.imported).unwrap_or(u32::MAX),
        skipped: u32::try_from(report.skipped).unwrap_or(u32::MAX),
    })
}

/// "Load test OpenPGP keys" (#1666), **debug builds only**: imports the test keys
/// (`mailcrane_core::fixtures::TEST_PGP_KEYS`: alice's secret key, bob's public key) from
/// `files`, which the app reads from its debug assets; any other file is ignored. The secret key
/// is wrapped by the key wrap the app installed, as a user's import is, and tied to no account.
/// Running it again adds nothing. Returns the fingerprints. Blocking; call it off the main thread.
#[uniffi::export]
pub fn load_test_pgp_keys(
    db_path: String,
    files: Vec<FixtureFile>,
) -> Result<Vec<String>, SyncFailure> {
    let kw = crate::key_wrap::key_wrap().ok();
    load_test_pgp_keys_with(kw.as_deref(), &db_path, files)
}

fn load_test_pgp_keys_with(
    kw: Option<&dyn mailcrane_core::secret_at_rest::KeyWrap>,
    db_path: &str,
    files: Vec<FixtureFile>,
) -> Result<Vec<String>, SyncFailure> {
    let storage = || failed(events::SyncErrorKind::Storage);
    // No key wrap installed yet: nothing can be stored safely.
    let kw = kw.ok_or_else(storage)?;
    let store = Store::open(db_path).map_err(|_| storage())?;
    let files: Vec<core::FixtureFile> = files
        .into_iter()
        .map(|f| core::FixtureFile {
            path: f.path,
            bytes: f.bytes,
        })
        .collect();
    let fingerprints = core::import_test_pgp_keys(
        &store,
        kw,
        &files,
        // Tied to no account, so no account's screen-lock setting applies.
        mailcrane_core::secret_at_rest::WrapPolicy::Plain,
        crate::actions::now(),
    )
    .map_err(|e| {
        // The kind of failure only; never key material.
        tracing::warn!(error = %e, "test keys not loaded");
        storage()
    })?;
    tracing::info!(keys = fingerprints.len(), "test keys loaded");
    Ok(fingerprints)
}

/// "Forget downloaded bodies" (#1054), **debug builds only**, for QA: every
/// message (of `folder_id`, or of every folder when `None`) goes back to
/// "not downloaded" and its stored body is dropped, so the next open fetches
/// it again and can find it gone or moved (the #748 recipes). Local-only
/// accounts keep theirs. Returns how many were forgotten. Blocking.
#[uniffi::export]
pub fn forget_downloaded_bodies(
    db_path: String,
    folder_id: Option<i64>,
) -> Result<u32, SyncFailure> {
    let store = Store::open(&db_path).map_err(|_| failed(events::SyncErrorKind::Storage))?;
    let n = store
        .forget_downloaded_bodies(folder_id.map(mailcrane_store::FolderId))
        .map_err(|_| failed(events::SyncErrorKind::Storage))?;
    // A count only.
    tracing::info!(forgotten = n, "downloaded bodies forgotten");
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_twice_without_duplicates() {
        let dir =
            std::env::temp_dir().join(format!("mailcrane-ffi-fixtures-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("m.db");
        let _ = std::fs::remove_file(&path);
        let db = path.to_string_lossy().into_owned();
        let files = vec![
            FixtureFile {
                path: "html/link-mismatch.html".into(),
                bytes: b"<a href=\"https://example.net/login\">https://example.com/login</a>"
                    .to_vec(),
            },
            FixtureFile {
                path: "mime/plain.eml".into(),
                bytes: b"Subject: Hi\r\nFrom: ann@example.org\r\n\r\nHello\r\n".to_vec(),
            },
        ];
        let first = load_test_mail(db.clone(), files.clone()).expect("first");
        let second = load_test_mail(db.clone(), files).expect("second");
        assert_eq!(first, second);
        assert_eq!(second.imported, 2);
        let store = Store::open(&path).expect("store");
        assert!(store
            .is_local_account(mailcrane_store::AccountId(second.account_id))
            .expect("local"));
        assert_eq!(store.list_accounts().expect("accounts").len(), 1);
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn pgp_fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!(
            "{}/../../../tests/fixtures/pgp/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .expect("fixture")
    }

    #[test]
    fn test_pgp_keys_load_and_decrypt_the_encrypted_fixture() {
        let dir = tempfile::tempdir().expect("dir");
        let db = dir.path().join("m.db").to_string_lossy().into_owned();
        let kw = mailcrane_testkit::key_wrap::MemoryKeyWrap::new();
        let files: Vec<FixtureFile> = mailcrane_core::fixtures::TEST_PGP_KEYS
            .iter()
            .map(|p| FixtureFile {
                path: (*p).into(),
                bytes: pgp_fixture(p.trim_start_matches("pgp/")),
            })
            .collect();
        // No key wrap installed: refused, nothing stored.
        assert!(load_test_pgp_keys_with(None, &db, files.clone()).is_err());
        let first = load_test_pgp_keys_with(Some(&kw), &db, files.clone()).expect("load");
        let second = load_test_pgp_keys_with(Some(&kw), &db, files).expect("again");
        assert_eq!(first.len(), 2);
        assert_eq!(first, second);
        let store = Store::open(&db).expect("store");
        assert_eq!(store.pgp_keys().expect("keys").len(), 2);
        let opened = mailcrane_core::pgp::open_stored(
            &store,
            &kw,
            &pgp_fixture("encrypted.eml"),
            "alice@example.org",
        )
        .expect("open")
        .expect("protected");
        assert_eq!(
            opened.content.expect("content").bytes.as_slice(),
            pgp_fixture("encrypted.inner.eml").as_slice()
        );
    }
}
