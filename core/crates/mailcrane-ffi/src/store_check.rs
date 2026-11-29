//! Opening the store once at app start, with the reason when it can't (#682).
//!
//! Every other FFI call opens the store itself and maps a failure to its own
//! generic error. Migrations run on the first open, so this one check, made
//! before anything else, can say why the app can't open its data: the phone
//! is out of space for the upgrade, or the data is from a newer version.

use mailcrane_store::{Store, StoreError};

/// Whether the store opens, and why not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum StoreCheck {
    Ok,
    /// Out of space while upgrading the database (#658): nothing changed,
    /// and the upgrade runs again once there is room.
    DiskFull,
    /// Saved by a newer version of the app, which knows schema `found`;
    /// this one knows up to `supported`.
    NewerSchema {
        found: i64,
        supported: i64,
    },
    /// A stored value the schema doesn't allow.
    Corrupt,
    /// Anything else, such as an unreadable file.
    Failed,
}

/// Opens the store at `db_path`, running any pending upgrade (one at a time
/// per process, so this may wait for another open's upgrade). Blocking: call
/// it off the main thread.
#[uniffi::export]
pub fn check_store(db_path: String) -> StoreCheck {
    check_of(Store::open(&db_path).map(drop))
}

/// The check for an open's result.
pub(crate) fn check_of(opened: Result<(), StoreError>) -> StoreCheck {
    match opened {
        Ok(()) => StoreCheck::Ok,
        // An upgrade out of space, or a full disk met before it: the WAL
        // header, a temp table, the -wal/-shm files (#877 review).
        Err(e) if e.is_disk_full() => StoreCheck::DiskFull,
        // A negative version was never written by any Mailcrane: damaged,
        // not newer, so no "install the newer version" (#877 review).
        Err(StoreError::NewerSchema { found, .. }) if found < 0 => StoreCheck::Corrupt,
        Err(StoreError::NewerSchema { found, supported }) => {
            StoreCheck::NewerSchema { found, supported }
        }
        Err(StoreError::Corrupt { .. }) => StoreCheck::Corrupt,
        Err(_) => StoreCheck::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_store_opens() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("m.db");
        assert_eq!(
            check_store(path.to_string_lossy().into_owned()),
            StoreCheck::Ok
        );
        // And again, once upgraded.
        assert_eq!(
            check_store(path.to_string_lossy().into_owned()),
            StoreCheck::Ok
        );
    }

    /// The case QA meets with `adb install -r` of an older build.
    #[test]
    fn data_from_a_newer_version_says_so() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("m.db");
        let supported = Store::open(&path)
            .and_then(|s| s.schema_version())
            .expect("newest");
        {
            let conn = rusqlite::Connection::open(&path).expect("open");
            conn.pragma_update(None, "user_version", supported + 5)
                .expect("newer");
        }
        assert_eq!(
            check_store(path.to_string_lossy().into_owned()),
            StoreCheck::NewerSchema {
                found: supported + 5,
                supported
            }
        );
    }

    /// Each store error keeps its reason across the FFI. A real `SQLITE_FULL`
    /// during an upgrade giving `DiskFull`, with the database left as it was,
    /// is #658's store test (`max_page_count` is per connection, so it can't
    /// be set from here on the connection `check_store` opens).
    #[test]
    fn each_open_failure_keeps_its_reason() {
        assert_eq!(check_of(Err(StoreError::DiskFull)), StoreCheck::DiskFull);
        assert_eq!(
            check_of(Err(StoreError::NewerSchema {
                found: 40,
                supported: 28
            })),
            StoreCheck::NewerSchema {
                found: 40,
                supported: 28
            }
        );
        assert_eq!(
            check_of(Err(StoreError::Corrupt { column: "role" })),
            StoreCheck::Corrupt
        );
        assert_eq!(check_of(Err(StoreError::Waking)), StoreCheck::Failed);
        // SQLITE_FULL before the upgrade is still out of space.
        let full = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_FULL),
            None,
        );
        assert_eq!(
            check_of(Err(StoreError::Sqlite(full))),
            StoreCheck::DiskFull
        );
        let busy = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
            None,
        );
        assert_eq!(check_of(Err(StoreError::Sqlite(busy))), StoreCheck::Failed);
        // A damaged header is corrupt, not newer.
        assert_eq!(
            check_of(Err(StoreError::NewerSchema {
                found: -3,
                supported: 28
            })),
            StoreCheck::Corrupt
        );
    }
}
