//! SQLite storage and migrations. Search (FTS5) arrives in a later migration.

#![forbid(unsafe_code)]

/// SQL that is true when folder `f` is its account's Snoozed folder, the same rule as
/// mailcrane-core's `folder_match::snoozed` (#653, #940); a test there compares the two. One
/// folder per account at most: `Snoozed` (any case) at the top if there is one; otherwise
/// `INBOX<d>Snoozed`, but only when every other folder of the account is under `INBOX<d>` (a
/// Courier-style personal namespace, as `folder_admin::derive_namespace` reads it; `<d>` is the
/// Inbox's first delimiter character). Ties go by name, as `list_folders` orders them. A macro, so
/// it can go into `concat!` with the rest of a statement.
macro_rules! snoozed_folder_sql {
    () => {
        "(f.id = COALESCE( \
            (SELECT t.id FROM folders t WHERE t.account_id = f.account_id \
             AND lower(t.remote_name) = 'snoozed' ORDER BY t.remote_name LIMIT 1), \
            (SELECT c.id FROM folders c JOIN folders i ON i.account_id = c.account_id \
             AND lower(i.remote_name) = 'inbox' AND i.delimiter IS NOT NULL AND i.delimiter <> '' \
             WHERE c.account_id = f.account_id \
             AND lower(c.remote_name) = lower(i.remote_name || substr(i.delimiter, 1, 1)) || 'snoozed' \
             AND NOT EXISTS (SELECT 1 FROM folders o WHERE o.account_id = i.account_id \
                 AND o.id <> i.id \
                 AND substr(o.remote_name, 1, length(i.remote_name) + 1) \
                     <> i.remote_name || substr(i.delimiter, 1, 1) \
                 AND ((o.role IS NOT NULL AND o.role <> 'inbox') \
                     OR NOT EXISTS (SELECT 1 FROM folders r WHERE r.account_id = i.account_id \
                         AND r.id <> i.id AND r.role IS NOT NULL AND r.role <> 'inbox'))) \
             ORDER BY c.remote_name LIMIT 1)))"
    };
}

/// SQL for the folder id a wake of snooze row `s` moves its message to: its original folder while it
/// still exists, else the account's Inbox by role, else the folder named `INBOX` in any case. The same
/// rule as mailcrane-core's `wake_destination` and `folder_match::inbox` (#610, #653); ties go
/// by name, as `list_folders` orders them.
macro_rules! wake_destination_sql {
    () => {
        "COALESCE((SELECT o.id FROM folders o WHERE o.id = s.original_folder_id), \
         (SELECT i.id FROM folders i WHERE i.account_id = s.account_id AND i.role = 'inbox' \
          ORDER BY i.remote_name LIMIT 1), \
         (SELECT i.id FROM folders i WHERE i.account_id = s.account_id \
          AND lower(i.remote_name) = 'inbox' ORDER BY i.remote_name LIMIT 1))"
    };
}

/// SQL that is true when account `$a` (an alias of `accounts`) has a snooze replay: an IMAP
/// account with a server, whose `sync_snoozes` moves snoozed messages to Snoozed and back
/// (#1918). A JMAP or local-only account has none: its snoozes are carried out on the device,
/// through the ordinary action queue (`Store::take_due_snoozes`). One fragment, shared with the
/// replay's own test for snooze work (`server_work!`, #1828), so the two never drift.
macro_rules! snooze_replay_sql {
    ($a:literal) => {
        concat!("(", $a, ".local_only = 0 AND ", $a, ".protocol = 'imap')")
    };
}

mod colour;
mod error;
mod fixups;
mod migrate;
mod model;
mod repo;

pub use colour::{colour_bit, colour_mask, MAX_KEYWORDS, MAX_KEYWORD_LEN};
pub use error::StoreError;
pub use model::*;
pub use repo::FolderResets;
pub use repo::PushSubscriptionRow;
pub use repo::{is_valid_authserv_id, MAX_AUTHSERV_ID_LEN};
pub use repo::{
    schedule_recheck_gap, CancelReport, ColourLabel, Correspondent, Draft, DraftAttachment,
    DraftFields, DraftId, DraftOrigin, DraftSecurity, DraftUploadFloor, DraftUploadLeftover,
    DroppedOp, HalfDoneMessage, HalfDoneOp, KeptCandidate, KeptRow, NewOp, NewOutboxMessage,
    NewRule, OpId, OpKind, OpMessage, OpTarget, OutboxBccCopy, OutboxId, OutboxMessage,
    OutboxState, PendingOp, QueuedOps, ReadReceiptPolicy, Rule, RuleAction, RuleCondition, RuleId,
    RuleValueStat, SaveSentCopy, ScheduleMode, SearchFilter, SecurityScheme, SentCopy, ServerCopy,
    SignatureSetting, ThreadSummary, UnthreadedMessage, ACCOUNT_COLOR_COUNT, COPY_WAKE_ATTEMPTS,
    DRAFT_PARKED, MAX_DRAFT_ATTACHMENT_BYTES, MAX_SIGNATURE_BYTES, MDN_SENT, ORPHAN_HIDE_MAX_AGE,
    SCHEDULE_RECHECK_MAX_SECS,
};
pub use repo::{
    AutocryptPeer, AutocryptPeerKey, AutocryptSeen, PeerKeySource, PeerUpdate,
    MAX_AUTOCRYPT_KEY_BYTES, MAX_PEER_KEYS_PAGE,
};
pub use repo::{BlockInsert, BlockKind, BlockedSender, MAX_BLOCKED_SENDERS};
pub use repo::{
    DueSnooze, KeywordedMessage, NewSnooze, Snooze, SnoozeId, SnoozeNotice, SnoozeSeen,
    SnoozeState, Snoozing, SNOOZE_RECHECK_SECS,
};
pub use repo::OwedHeader;
pub use repo::{IdentityAddress, IdentityChange, StoredIdentity};
pub use repo::{InviteAnswer, InviteKey, InviteReply, InviteReplyState};
pub use repo::{JmapMailboxesApplied, JmapPaging, JmapRow, JmapUpserted, Protocol};
pub use repo::{NewMail, MAX_NOTICE_DELIVERIES};
pub use repo::{PgpKeyRow, WrappedPrivate};
pub use repo::{RecipientChecksRow, MAX_OWN_DOMAINS_BYTES, MAX_REPLY_ALL_THRESHOLD};
pub use repo::{ServerRules, ServerRulesState};
pub use repo::{SignInEpoch, SignInMethod, SignInNeeded, SignInScope};
pub use repo::{
    SmimeCertRow, SmimeCertSource, MAX_SMIME_CAPABILITIES_BYTES, MAX_SMIME_CERT_ADDRESSES,
    MAX_SMIME_CERT_DER_BYTES, MAX_SMIME_PEER_CERTS,
};
pub use repo::{StoredTemplate, TemplateFields, TemplateId};
pub use repo::{TrustKind, TrustedImageSender};

use rusqlite::Connection;
use std::path::Path;

/// The app's database.
#[derive(Debug)]
pub struct Store {
    pub(crate) conn: Connection,
    /// The path this store was opened with, which names it for
    /// [`urgent_writes`]; `None` in memory.
    urgent_key: Option<String>,
    /// Names this database for caches kept outside it (#434): its path, or
    /// a name of its own for each in-memory store.
    scope: String,
}

impl Store {
    /// Opens (creating if needed) the database at `path` and migrates it to
    /// the newest schema. A file with a newer schema is left untouched and
    /// reported as [`StoreError::NewerSchema`].
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let urgent_key = Some(path.as_ref().to_string_lossy().into_owned());
        let mut conn = Connection::open(path.as_ref())?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        colour::register(&conn)?;
        colour::register_shown_name(&conn)?;
        repo::register_shows_nothing(&conn)?;
        // Check before any pragma that could write to the file.
        let found = migrate::check_version(&conn, migrate::MIGRATIONS)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        if found < i64::try_from(migrate::MIGRATIONS.len()).unwrap_or(i64::MAX) {
            // An upgrade: one store of this process migrates at a time, and
            // every open waits for it as long as a big rebuild takes, rather
            // than failing after the usual timeout while it holds the write
            // lock (#658 review). The others then find nothing left to do.
            let _one_at_a_time = MIGRATING
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            conn.busy_timeout(MIGRATION_BUSY_TIMEOUT)?;
            let migrated = migrate::run(&mut conn, migrate::MIGRATIONS);
            conn.busy_timeout(BUSY_TIMEOUT)?;
            migrated?;
        }
        // Once per database, whoever opens it first (#2577). Any failure (a
        // lock held past the timeout, a full disk, a read-only file) rolls
        // the step back whole and only puts it off, to the next open (the
        // rewrite: for some days, #2916): a database that opened before it
        // must still open (#2907 self-review).
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
        let _put_off = fixups::run(&mut conn, now);
        // The rewrite waits for no lock; whatever it returned, the store
        // waits as usual (#3118 self-review).
        conn.busy_timeout(BUSY_TIMEOUT)?;
        // After opening, so the file exists and its canonical path is known.
        let scope = if is_memory_path(path.as_ref()) {
            memory_scope()
        } else {
            Self::scope_of(&path)
        };
        Ok(Store {
            conn,
            urgent_key,
            scope,
        })
    }

    /// Opens a fresh in-memory database at the newest schema.
    pub fn open_in_memory() -> Result<Self, StoreError> {
        let mut conn = Connection::open_in_memory()?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        colour::register(&conn)?;
        colour::register_shown_name(&conn)?;
        repo::register_shows_nothing(&conn)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        migrate::run(&mut conn, migrate::MIGRATIONS)?;
        Ok(Store {
            conn,
            urgent_key: None,
            scope: memory_scope(),
        })
    }

    /// The name of the database at `path` for caches kept outside it, the
    /// same as [`Store::cache_scope`] of a store opened there (#434). The
    /// canonical path, so every spelling of one file (relative, `\` or `/`,
    /// another case on Windows, a symlink) gives one name: a token cached
    /// under one spelling is forgotten under another. A file that doesn't
    /// exist yet keeps the path as given; it has nothing cached.
    pub fn scope_of(path: impl AsRef<Path>) -> String {
        let path = path.as_ref();
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        format!("file:{}", canonical.to_string_lossy())
    }

    /// The path this store was opened with, to open it again on another
    /// thread (an OAuth refresh that outlives its caller, #1816). `None` for
    /// an in-memory store, which no other connection can open.
    pub fn path(&self) -> Option<&str> {
        self.urgent_key
            .as_deref()
            .filter(|path| !is_memory_path(Path::new(path)))
    }

    /// Names this database for caches kept outside it, such as the
    /// in-memory OAuth tokens (#434). Account IDs start at 1 in every
    /// database, so such a cache keys by this as well as the account.
    pub fn cache_scope(&self) -> &str {
        &self.scope
    }

    /// Names this database for the secrets kept outside it (#437): 128
    /// random bits as hex, made once by its migration. Unlike
    /// [`Store::cache_scope`] it is kept when the file is moved, copied or
    /// restored, so its secrets are still found there.
    pub fn database_id(&self) -> Result<String, StoreError> {
        Ok(self
            .conn
            .query_row("SELECT database_id FROM meta WHERE id = 1", [], |r| {
                r.get(0)
            })?)
    }

    /// Whether this database had accounts before secrets were stored under
    /// its [`Store::database_id`] (#437), so some may still be under the
    /// older keys, which name the account alone.
    pub fn holds_legacy_keys(&self) -> Result<bool, StoreError> {
        Ok(self
            .conn
            .query_row("SELECT legacy_keys FROM meta WHERE id = 1", [], |r| {
                r.get(0)
            })?)
    }

    /// Runs `f` with this thread's writes to this store's database marked
    /// urgent ([`urgent_writes`], #294), keyed by the path the store was
    /// opened with. Wrap only the writes the user is waiting for (#473). An
    /// in-memory store shares its database with no one, so `f` just runs.
    pub fn urgent<T>(&self, f: impl FnOnce() -> T) -> T {
        match &self.urgent_key {
            Some(key) => urgent_writes(key, f),
            None => f(),
        }
    }

    /// Whether this thread's writes to this store's database are marked
    /// urgent right now ([`Store::urgent`]). Always `false` in memory.
    pub fn urgent_here(&self) -> bool {
        self.urgent_key.as_deref().is_some_and(urgent_here)
    }

    /// How long a statement waits for another connection's write lock
    /// before failing with `SQLITE_BUSY` (5 s by default). For tests.
    pub fn set_busy_timeout(&self, timeout: std::time::Duration) -> Result<(), StoreError> {
        Ok(self.conn.busy_timeout(timeout)?)
    }

    /// Starts a write transaction with `BEGIN IMMEDIATE`: the write lock is
    /// taken up front, waiting under the busy timeout, never by upgrading a
    /// read part-way through (which fails at once in WAL mode). If another
    /// connection still holds the lock after the timeout (`SQLITE_BUSY`),
    /// tries again [`BUSY_RETRIES`] times after a short pause (issue #282).
    pub(crate) fn write_tx(&self) -> Result<rusqlite::Transaction<'_>, StoreError> {
        yield_to_urgent(self.urgent_key.as_deref());
        retry_busy(|| {
            rusqlite::Transaction::new_unchecked(
                &self.conn,
                rusqlite::TransactionBehavior::Immediate,
            )
        })
    }

    /// The schema version of the open database.
    pub fn schema_version(&self) -> Result<i64, StoreError> {
        Ok(self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?)
    }
}

/// How long a statement waits for another connection's lock.
const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(5000);

/// How long an open waits for the write lock while the schema is being
/// upgraded: a rebuild of a big mailbox can take far longer than
/// [`BUSY_TIMEOUT`] on a slow phone (#658 review).
const MIGRATION_BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

/// Held while a store of this process runs pending migrations.
static MIGRATING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// For each database (by the path it was opened with), how many threads
/// in this process are writing something the user waits for right now (see
/// [`urgent_writes`]).
static URGENT_WRITERS: std::sync::Mutex<Vec<(String, usize)>> = std::sync::Mutex::new(Vec::new());

thread_local! {
    /// The databases this thread is inside [`urgent_writes`] for.
    static URGENT_HERE: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The longest a write transaction waits for urgent writes to finish before
/// it starts anyway: short next to any caller's timeout, so a slow urgent
/// call can delay others' writes a little but never hold them up.
const URGENT_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

/// Whether `path` opens a private in-memory database rather than a file.
fn is_memory_path(path: &Path) -> bool {
    path.as_os_str().is_empty() || path.as_os_str() == ":memory:"
}

/// A cache scope of its own for each in-memory database (#434).
fn memory_scope() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("memory:{n}")
}

/// Runs `f` with this thread's writes to the database at `db_path` marked
/// urgent (issue #294). While it runs, write transactions of other threads
/// on that same database (opened with the same path) wait, for at most
/// [`URGENT_WAIT`], before they start; other databases are not affected.
/// SQLite's busy handler is not fair, so without this a short write the user
/// is waiting for, such as saving an opened message's body, can lose every
/// race against a sync writing batch after batch, and fail with
/// `SQLITE_BUSY`. A transaction already running finishes first; the urgent
/// write gets the next turn.
pub fn urgent_writes<T>(db_path: &str, f: impl FnOnce() -> T) -> T {
    struct Urgent(String);
    impl Drop for Urgent {
        fn drop(&mut self) {
            URGENT_HERE.with(|here| {
                let mut here = here.borrow_mut();
                if let Some(i) = here.iter().position(|k| *k == self.0) {
                    here.swap_remove(i);
                }
            });
            let mut writers = URGENT_WRITERS.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(i) = writers.iter().position(|(k, _)| *k == self.0) {
                let left = writers.get(i).map_or(0, |(_, n)| n.saturating_sub(1));
                if left == 0 {
                    writers.swap_remove(i);
                } else if let Some(entry) = writers.get_mut(i) {
                    entry.1 = left;
                }
            }
        }
    }
    let nested = URGENT_HERE.with(|here| here.borrow().iter().any(|k| k == db_path));
    if nested {
        return f();
    }
    URGENT_HERE.with(|here| here.borrow_mut().push(db_path.to_owned()));
    {
        let mut writers = URGENT_WRITERS.lock().unwrap_or_else(|p| p.into_inner());
        match writers.iter_mut().find(|(k, _)| k == db_path) {
            Some(entry) => entry.1 = entry.1.saturating_add(1),
            None => writers.push((db_path.to_owned(), 1)),
        }
    }
    let _urgent = Urgent(db_path.to_owned());
    f()
}

/// Whether this thread is inside [`urgent_writes`] for the database at
/// `db_path`, so its write transactions there never wait for other urgent
/// writers. The mark is per thread: work moved to another thread doesn't
/// carry it (#468). `db_path` must be spelled exactly as it was given to
/// [`urgent_writes`] (and [`Store::open`]): the same file under another
/// spelling isn't recognised.
pub fn urgent_here(db_path: &str) -> bool {
    URGENT_HERE.with(|here| here.borrow().iter().any(|k| k == db_path))
}

/// Whether any thread in this process is writing urgently to the database
/// at `db_path` right now ([`urgent_writes`]). For a writer that holds the
/// write lock outside [`Store`], such as a test standing in for another
/// account's long sync, to give way as [`Store`]'s own write transactions do
/// (#505). `db_path` is spelled as it was given to [`Store::open`].
pub fn urgent_writers_waiting(db_path: &str) -> bool {
    others_urgent(db_path)
}

/// Whether another thread is writing urgently to the database `key`.
fn others_urgent(key: &str) -> bool {
    URGENT_WRITERS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .any(|(k, n)| k == key && *n > 0)
}

/// Waits, for at most [`URGENT_WAIT`], while another thread writes urgently
/// to this store's database. Urgent writes themselves never wait here, and
/// in-memory stores never do.
fn yield_to_urgent(key: Option<&str>) {
    let Some(key) = key else {
        return;
    };
    if URGENT_HERE.with(|here| here.borrow().iter().any(|k| k == key)) {
        return;
    }
    let started = std::time::Instant::now();
    while others_urgent(key) && started.elapsed() < URGENT_WAIT {
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

/// How often a write is retried after `SQLITE_BUSY`, on top of the busy
/// timeout each attempt already waits.
pub(crate) const BUSY_RETRIES: u32 = 2;

/// Runs `f`, retrying [`BUSY_RETRIES`] times with a growing pause while it
/// fails with `SQLITE_BUSY` or `SQLITE_LOCKED`.
pub(crate) fn retry_busy<T>(
    mut f: impl FnMut() -> Result<T, rusqlite::Error>,
) -> Result<T, StoreError> {
    let mut attempt = 0u32;
    loop {
        match f() {
            Err(e) if is_busy(&e) && attempt < BUSY_RETRIES => {
                attempt = attempt.saturating_add(1);
                std::thread::sleep(std::time::Duration::from_millis(
                    100u64.saturating_mul(u64::from(attempt)),
                ));
            }
            other => return other.map_err(StoreError::from),
        }
    }
}

/// Whether another connection holds the lock (`SQLITE_BUSY`, `SQLITE_LOCKED`).
pub(crate) fn is_busy(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
    )
}

#[cfg(test)]
mod tests {
    use super::{others_urgent, urgent_writes};

    /// The property behind "urgent writes on one database never delay another" (#673), without a
    /// clock: a write yields exactly when [`others_urgent`] is true for its own database.
    #[test]
    fn an_urgent_write_marks_only_its_own_database() {
        let (inside_tx, inside) = std::sync::mpsc::channel();
        let (done_tx, done) = std::sync::mpsc::channel::<()>();
        let urgent = std::thread::spawn(move || {
            urgent_writes("/tmp/urgent-673-a.db", || {
                let _ = inside_tx.send(());
                let _ = done.recv_timeout(std::time::Duration::from_secs(10));
            });
        });
        let entered = inside.recv().is_ok();
        let own = others_urgent("/tmp/urgent-673-a.db");
        let other = others_urgent("/tmp/urgent-673-b.db");
        let _ = done_tx.send(());
        let joined = urgent.join().is_ok();
        assert!(entered && joined);
        assert!(own, "writes on the same database yield");
        assert!(!other, "writes on another database never yield");
        assert!(
            !others_urgent("/tmp/urgent-673-a.db"),
            "cleared once it's done"
        );
    }
}
