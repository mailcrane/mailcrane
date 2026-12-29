//! The colour-flag oracle (#1112; spec's addendum on #1023): random sequences of local sets and
//! clears, Undo, replay and sync on named connections that open, close and drop, remote changes,
//! restarts and an upgrade from schema 37, against the real store, sync and replay and the fake
//! IMAP server. The fake server's own state is the ground truth, so the invariants don't depend on
//! a re-implementation of sync:
//!
//! - **I1** a colour the user set is shown until the user clears it, an Undo or refusal takes it
//!   back, or another client changes it;
//! - **I2** a copy kept on this device disappears in a sync only on proof: the server holds the
//!   label for good on every row of that copy whose folder doesn't hide it (P1, P4, #1156), the
//!   connection that kept it has ended (P2), and nothing is queued or owed for those rows (P3);
//! - **I3** an upgrade keeps every copy (I2 then covers every later drop);
//! - **I4** liveness: after two later full syncs, a copy the server holds for good on every row is
//!   gone, and a remote clear then shows;
//! - **I5** Undo or a refusal of a clear restores exactly where the label was (#1053), row by
//!   row, shared copies included (#1156): the row it was on shows it again as it did, and no
//!   other row changes;
//! - **I7** a colour the user restored with an Undo stays shown on that row until the user
//!   changes it there, or another client changes it (#1156): a sibling's clear, queued or
//!   replayed, doesn't take it away. A colour shown only by a stale mirror (another client
//!   changed it, not synced yet) isn't the user's, so a sync may take it away (#1309).
//!
//! 32 cases under nextest's `ci` profile and 96 elsewhere, the nightly included ([`cases_for`],
//! #3178); `PROPTEST_CASES` overrides both, for a long soak. On a debug build on Windows, 96
//! cases took about 100 s locally (185 s before each case copied a migrated store, #3178) and
//! 394 to 444 s on Windows CI before that change; Linux CI took 103 to 180 s. Each run draws new
//! cases, so its time varies by tens of seconds.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use mailcrane_core::actions::{apply_action, replay, Action};
use mailcrane_core::events::{CoreEvent, EventListener};
use mailcrane_core::flags::{header_has, ColourLabel};
use mailcrane_core::sync::{FolderSyncer, SyncConfig};
use mailcrane_imap::{save_folders, ImapConfig, ImapSecurity, Secret, Session};
use mailcrane_store::{AccountId, FolderId, MessageId, NewAccount, Security, Store};
use mailcrane_testkit::{FakeImap, Fault, Quirk};
use proptest::prelude::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

const USER: &str = "alice@example.org";
const PASSWORD: &str = "s3cret-value";
const LABELS: [ColourLabel; 2] = [ColourLabel::Important, ColourLabel::Work];
const FOLDERS: [&str; 2] = ["INBOX", "Archive"];
/// Row → (folder index, UID). Rows 0 and 1 share a Message-ID; row 2 has none in its header, so
/// the fake server's ENVELOPE gives it its own (`<INBOX.2@example.org>`).
const ROWS: [(usize, u32); 3] = [(0, 1), (1, 1), (0, 2)];
const NOW: i64 = 1_800_000_000;

struct Quiet;
impl EventListener for Quiet {
    fn on_event(&self, _event: CoreEvent) {}
}

fn raw(message_id: Option<&str>, subject: &str) -> Vec<u8> {
    let id = message_id
        .map(|m| format!("Message-ID: <{m}>\r\n"))
        .unwrap_or_default();
    format!("From: Bob <bob@example.net>\r\nTo: {USER}\r\n{id}Subject: {subject}\r\n\r\nbody\r\n")
        .into_bytes()
}

/// The rows of `row`'s copy kept on this device: both copies of the shared message, or itself.
fn group(row: usize) -> Vec<usize> {
    if row < 2 {
        vec![0, 1]
    } else {
        vec![2]
    }
}

#[derive(Debug, Clone)]
enum Step {
    LocalSet(usize, usize),
    LocalClear(usize, usize),
    Undo(usize),
    Replay(usize, bool),
    Open(usize),
    Close(usize),
    Drop(usize),
    Sync(usize, usize),
    RemoteSet(usize, usize),
    RemoteClear(usize, usize),
    Restart,
    /// 31 minutes pass: the server's autologout ends every half-open session (#1129).
    AdvanceTime,
}

impl Step {
    fn kind(&self) -> &'static str {
        match self {
            Step::LocalSet(..) => "LocalSet",
            Step::LocalClear(..) => "LocalClear",
            Step::Undo(..) => "Undo",
            Step::Replay(..) => "Replay",
            Step::Open(..) => "Open",
            Step::Close(..) => "Close",
            Step::Drop(..) => "Drop",
            Step::Sync(..) => "Sync",
            Step::RemoteSet(..) => "RemoteSet",
            Step::RemoteClear(..) => "RemoteClear",
            Step::Restart => "Restart",
            Step::AdvanceTime => "AdvanceTime",
        }
    }
}

/// One step, or a short run biased towards what a copy shared by Message-ID gets wrong
/// (#1156): "clear A, clear B, Undo A", "clear A, Undo A, clear B" and "clear A, set B", with
/// A and B the two rows of the shared message in either order.
fn chunk() -> impl Strategy<Value = Vec<Step>> {
    let pair = (any::<bool>(), 0..LABELS.len()).prop_map(|(swap, l)| {
        let (a, b) = if swap { (1, 0) } else { (0, 1) };
        (a, b, l)
    });
    prop_oneof![
        12 => step().prop_map(|s| vec![s]),
        1 => pair.clone().prop_map(|(a, b, l)| vec![
            Step::LocalSet(a, l),
            Step::LocalClear(a, l),
            Step::LocalClear(b, l),
            Step::Undo(a),
        ]),
        1 => pair.clone().prop_map(|(a, b, l)| vec![
            Step::LocalSet(a, l),
            Step::LocalClear(a, l),
            Step::Undo(a),
            Step::LocalClear(b, l),
        ]),
        1 => pair.prop_map(|(a, b, l)| vec![
            Step::LocalSet(a, l),
            Step::LocalClear(a, l),
            Step::LocalSet(b, l),
        ]),
    ]
}

fn step() -> impl Strategy<Value = Step> {
    let row = 0..ROWS.len();
    let label = 0..LABELS.len();
    let conn = 0usize..2;
    prop_oneof![
        3 => (row.clone(), label.clone()).prop_map(|(r, l)| Step::LocalSet(r, l)),
        2 => (row.clone(), label.clone()).prop_map(|(r, l)| Step::LocalClear(r, l)),
        1 => row.clone().prop_map(Step::Undo),
        3 => (conn.clone(), prop::bool::weighted(0.15)).prop_map(|(c, refuse)| Step::Replay(c, refuse)),
        2 => conn.clone().prop_map(Step::Open),
        1 => conn.clone().prop_map(Step::Close),
        1 => conn.clone().prop_map(Step::Drop),
        3 => (conn, 0usize..FOLDERS.len()).prop_map(|(c, f)| Step::Sync(c, f)),
        1 => (row.clone(), label.clone()).prop_map(|(r, l)| Step::RemoteSet(r, l)),
        1 => (row, label).prop_map(|(r, l)| Step::RemoteClear(r, l)),
        1 => Just(Step::Restart),
        1 => Just(Step::AdvanceTime),
    ]
}

#[derive(Debug, Clone)]
struct Case {
    /// Per folder: new keywords kept for the session only (no `\*`).
    session_only: [bool; 2],
    /// Forgetting a session's keywords bumps MODSEQ.
    bump: bool,
    /// 0 QRESYNC, 1 CONDSTORE, 2 full compare.
    mode: u8,
    /// Start from schema 37 after this many steps.
    upgrade_at: Option<usize>,
    /// The server refuses a flags read in Archive (#1129 item 1): a reconcile of INBOX that
    /// switched there for a shared copy gets an error after the switch.
    refuse_archive_reads: bool,
    steps: Vec<Step>,
}

fn case() -> impl Strategy<Value = Case> {
    (
        any::<[bool; 2]>(),
        any::<bool>(),
        0u8..3,
        prop::option::weighted(0.25, 0usize..10),
        prop::bool::weighted(0.25),
        prop::collection::vec(chunk(), 1..30).prop_map(|chunks| {
            let mut steps: Vec<Step> = chunks.into_iter().flatten().collect();
            steps.truncate(40);
            steps
        }),
    )
        .prop_map(
            |(session_only, bump, mode, upgrade_at, refuse_archive_reads, steps)| Case {
                session_only,
                bump,
                mode,
                upgrade_at,
                refuse_archive_reads,
                steps,
            },
        )
}

/// One pending op, as the store holds it.
#[derive(Debug, Clone, PartialEq)]
struct Op {
    id: i64,
    kind: String,
    keyword: Option<String>,
    message: i64,
    in_mirror: bool,
    kept_here: bool,
}

/// What a clear found before it ran, for I5.
#[derive(Debug, Clone, Copy)]
struct Before {
    mirror: bool,
    /// The row's own view of the copy kept on this device (#1156).
    kept: bool,
    /// What the row showed.
    shown: bool,
}

struct Harness {
    imap: FakeImap,
    dir: tempfile::TempDir,
    store: Option<Store>,
    account: AccountId,
    folders: [FolderId; 2],
    ids: [MessageId; 3],
    conns: [Option<Session>; 2],
    /// One read connection to the database, kept open (WAL lets it read beside the store).
    db: Option<rusqlite::Connection>,
    /// How far the model's clock is ahead of the real one (#1129).
    ahead: Duration,
    /// Connections whose session the server ended: a clean logout, or a drop before the
    /// upgrade's restart (#1230).
    logged_out: BTreeSet<i64>,
    /// Connections dropped without LOGOUT, with the model's clock at the drop: half-open on the
    /// server until its autologout, at least 30 minutes later (RFC 9051 §5.4).
    dropped_at: BTreeMap<i64, Duration>,
}

/// What [`Step::AdvanceTime`] moves the clock by: past the server's autologout.
const ADVANCE: Duration = Duration::from_secs(31 * 60);

fn db_path(dir: &Path) -> PathBuf {
    dir.join("m.db")
}

/// A database file already migrated to the newest schema, made once per test process (#3178).
/// Each case starts from a copy of it: running every migration for each case took about half
/// the run (0.9 s of a 1.9 s case on Windows). The store is closed before the file is read, so
/// its WAL is checkpointed and gone. [`Harness::upgrade_from_37`] still migrates for real.
fn migrated_db() -> &'static [u8] {
    static TEMPLATE: OnceLock<Vec<u8>> = OnceLock::new();
    TEMPLATE.get_or_init(|| {
        let dir = tempfile::tempdir().expect("tempdir");
        drop(Store::open(db_path(dir.path())).expect("store"));
        assert!(
            !dir.path().join("m.db-wal").exists(),
            "the template store left a WAL behind"
        );
        std::fs::read(db_path(dir.path())).expect("template")
    })
}

/// The client's wait for each IMAP command (#3174). The fake server is local, so a command
/// answers in milliseconds; 2 s was tripped on a loaded Windows runner, the case failed, and
/// every shrink step tripped it again until nextest's 600 s limit. 15 s leaves load no room to
/// fail a case, while a real hang still fails in 15 s. It is a client-side wait only:
/// [`Step::AdvanceTime`] moves the model's clock and calls the server's autologout directly.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);

/// The most time proptest spends shrinking a failing case, in ms (#3174): past it, the smallest
/// case found so far is reported with its seed, well inside nextest's 600 s limit.
/// `PROPTEST_MAX_SHRINK_TIME` overrides it, and nightly's seed hunt (`NEXTEST_PROFILE=nightly`)
/// keeps shrinking unbounded (0), as core/.config/nextest.toml's nightly profile intends.
fn max_shrink_time() -> u32 {
    if let Some(ms) = std::env::var("PROPTEST_MAX_SHRINK_TIME")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return ms;
    }
    if std::env::var("NEXTEST_PROFILE").is_ok_and(|p| p == "nightly") {
        return 0;
    }
    120_000
}

async fn connect(imap: &FakeImap) -> Session {
    let mut config = ImapConfig::new("localhost", imap.addr().port(), ImapSecurity::ImplicitTls)
        .with_extra_root_cert(imap.root_cert_der().to_vec());
    config.command_timeout = COMMAND_TIMEOUT;
    Session::connect(&config, USER, &Secret::new(PASSWORD))
        .await
        .expect("connects")
}

impl Harness {
    async fn new(case: &Case) -> Harness {
        let mut builder = FakeImap::builder()
            .user(USER, PASSWORD)
            .folder(
                "INBOX",
                vec![
                    raw(Some("shared@example.org"), "Shared"),
                    raw(None, "Alone"),
                ],
            )
            .folder("Archive", vec![raw(Some("shared@example.org"), "Shared")]);
        if case.refuse_archive_reads {
            builder = builder.fault(Fault::RefuseCommand {
                folder: Some("Archive".into()),
                text: "FETCH 1 (UID FLAGS)".into(),
            });
        }
        builder = match case.mode {
            1 => builder.quirk(Quirk::NoQresync),
            2 => builder.quirk(Quirk::NoCondstore),
            _ => builder,
        };
        let imap = builder.start().await.expect("imap");
        // A drop without LOGOUT leaves the session half-open until AdvanceTime (#1129).
        imap.mailbox().set_half_open_on_drop(true).await;
        for (i, folder) in FOLDERS.iter().enumerate() {
            imap.mailbox()
                .set_session_only(folder, case.session_only[i])
                .await;
        }
        imap.mailbox()
            .set_bump_modseq_on_session_end(case.bump)
            .await;
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(db_path(dir.path()), migrated_db()).expect("copy the migrated store");
        let store = Store::open(db_path(dir.path())).expect("store");
        let account = store
            .insert_account(&NewAccount {
                display_name: "Alice".into(),
                email: USER.into(),
                imap_host: "localhost".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "localhost".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: USER.into(),
            })
            .expect("account");
        let mut session = connect(&imap).await;
        let listed = session.list_folders().await.expect("list");
        let saved = save_folders(&store, account, &listed).expect("save");
        let id_of = |name: &str| {
            listed
                .iter()
                .zip(&saved)
                .find(|(f, _)| f.raw_name == name)
                .map(|(_, id)| *id)
                .expect("folder")
        };
        let folders = [id_of("INBOX"), id_of("Archive")];
        for folder in folders {
            let mut syncer =
                FolderSyncer::new(&store, &mut session, &Quiet, account, SyncConfig::default());
            syncer.sync_folder(folder).await.expect("first sync");
        }
        session.logout().await;
        let id = |row: usize| {
            let (f, uid) = ROWS[row];
            store
                .list_messages(folders[f], 10, 0)
                .expect("list")
                .into_iter()
                .find(|m| m.details.uid == uid)
                .map(|m| m.id)
                .expect("row")
        };
        let ids = [id(0), id(1), id(2)];
        wait_closed(&imap, 0).await;
        Harness {
            db: Some(rusqlite::Connection::open(db_path(dir.path())).expect("db")),
            imap,
            dir,
            store: Some(store),
            account,
            folders,
            ids,
            conns: [None, None],
            ahead: Duration::ZERO,
            logged_out: BTreeSet::new(),
            dropped_at: BTreeMap::new(),
        }
    }

    fn store(&self) -> &Store {
        self.store.as_ref().expect("open store")
    }

    fn db(&self) -> &rusqlite::Connection {
        self.db.as_ref().expect("db")
    }

    fn ops(&self) -> Vec<Op> {
        let db = self.db();
        let mut stmt = db
            .prepare(
                "SELECT o.id, o.kind, o.keyword, pm.message_id, pm.in_mirror, pm.kept_here \
                 FROM pending_ops o JOIN pending_op_messages pm ON pm.op_id = o.id ORDER BY o.id",
            )
            .expect("ops");
        stmt.query_map([], |r| {
            Ok(Op {
                id: r.get(0)?,
                kind: r.get(1)?,
                keyword: r.get(2)?,
                message: r.get(3)?,
                in_mirror: r.get(4)?,
                kept_here: r.get(5)?,
            })
        })
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows")
    }

    fn owed(&self, row: usize) -> bool {
        self.db()
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM flags_owed WHERE message_id = ?1)",
                [self.ids[row].0],
                |r| r.get(0),
            )
            .unwrap_or(false)
    }

    /// The copy kept on this device for `row`'s group, and the connection that kept this label.
    fn kept(&self, row: usize, label: usize) -> (bool, Option<i64>) {
        let db = self.db();
        let keyword = LABELS[label].keyword();
        // The store keeps a copy by Message-ID when the row has one (the fake server gives a
        // message without one `<folder.uid@example.org>`, so row 2 has its own), and on the row
        // itself only without one (#1230).
        let header: Option<String> = db
            .query_row(
                "SELECT message_id_header FROM messages WHERE id = ?1",
                [self.ids[row].0],
                |r| r.get(0),
            )
            .ok()
            .flatten()
            .filter(|h: &String| !h.is_empty())
            .or_else(|| (row < 2).then(|| "shared@example.org".to_owned()));
        let (json, session): (String, Option<i64>) = match header {
            Some(header) => db
                .query_row(
                    "SELECT keywords_json, json_extract(kept_sessions_json, '$.\"' || lower(?1) || '\"')                      FROM local_colours WHERE message_id_header = ?2",
                    rusqlite::params![keyword, header],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap_or_else(|_| ("[]".into(), None)),
            None => db
                .query_row(
                    "SELECT local_keywords_json,                      json_extract(local_kept_sessions_json, '$.\"' || lower(?2) || '\"')                      FROM messages WHERE id = ?1",
                    rusqlite::params![self.ids[row].0, keyword],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap_or_else(|_| ("[]".into(), None)),
        };
        (
            json.to_ascii_lowercase()
                .contains(&keyword.to_ascii_lowercase()),
            session,
        )
    }

    fn mirror(&self, row: usize, label: usize) -> bool {
        let header = self
            .store()
            .get_message_header(self.ids[row])
            .expect("read")
            .expect("row");
        mailcrane_core::flags::has_colour_flag(&header.details.keywords_json, LABELS[label])
    }

    /// The row's own view of the copy kept on this device (#1156): the shared copy less what is
    /// hidden on this row.
    fn kept_on_row(&self, row: usize, label: usize) -> bool {
        let header = self
            .store()
            .get_message_header(self.ids[row])
            .expect("read")
            .expect("row");
        mailcrane_core::flags::has_colour_flag(&header.local_keywords_json, LABELS[label])
    }

    fn shown(&self, row: usize, label: usize) -> bool {
        let header = self
            .store()
            .get_message_header(self.ids[row])
            .expect("read")
            .expect("row");
        header_has(&header, LABELS[label])
    }

    async fn server_has(&self, row: usize, label: usize) -> bool {
        let (f, uid) = ROWS[row];
        self.imap
            .mailbox()
            .permanent_flags(FOLDERS[f], uid)
            .await
            .iter()
            .any(|k| k.eq_ignore_ascii_case(LABELS[label].keyword()))
    }

    /// Whether the server has surely ended the session that kept a copy (#1129's P2): `None`
    /// is a copy from before 0038, kept by an earlier run of the app.
    fn ended(&self, kept: Option<i64>) -> bool {
        let earlier = || mailcrane_imap::earlier_run_ended(std::time::Instant::now() + self.ahead);
        let Some(k) = kept else {
            return earlier();
        };
        if self.logged_out.contains(&k) {
            return true;
        }
        if let Some(at) = self.dropped_at.get(&k) {
            return self.ahead.saturating_sub(*at) >= mailcrane_imap::SERVER_AUTOLOGOUT;
        }
        let open = self
            .conns
            .iter()
            .flatten()
            .any(|s| i64::try_from(s.id()).ok() == Some(k));
        !open && earlier()
    }

    /// The model's clock moves past the server's autologout, which ends every half-open session.
    async fn advance_time(&mut self) {
        self.ahead += ADVANCE;
        for session in self.conns.iter_mut().flatten() {
            session.set_clock_ahead(self.ahead);
        }
        self.imap.mailbox().server_autologout().await;
    }

    async fn open(&mut self, c: usize) {
        if self.conns[c].is_none() {
            let mut session = connect(&self.imap).await;
            session.set_clock_ahead(self.ahead);
            self.conns[c] = Some(session);
        }
    }

    async fn close(&mut self, c: usize, drop_it: bool) {
        if let Some(session) = self.conns[c].take() {
            let id = i64::try_from(session.id()).unwrap_or(i64::MAX);
            if drop_it {
                self.dropped_at.insert(id, self.ahead);
            } else {
                self.logged_out.insert(id);
            }
            if drop_it {
                drop(session);
            } else {
                session.logout().await;
            }
            let open = self.conns.iter().flatten().count();
            wait_closed(&self.imap, open).await;
        }
    }

    async fn sync(&mut self, c: usize, f: usize) {
        self.open(c).await;
        let (store, account, folder) = (
            self.store.as_ref().expect("store"),
            self.account,
            self.folders[f],
        );
        let session = self.conns[c].as_mut().expect("open");
        let config = SyncConfig {
            session_clock_ahead: self.ahead,
            ..SyncConfig::default()
        };
        let mut syncer = FolderSyncer::new(store, session, &Quiet, account, config);
        // A sync can fail on a fault; the invariants still hold.
        let _ = syncer.sync_changes(folder).await;
    }

    /// Schema 37 as the code before 0038 left it: no recorded sessions, no clear origins. Then the
    /// newest code migrates it.
    async fn upgrade_from_37(&mut self) {
        for c in 0..2 {
            self.close(c, false).await;
        }
        // The upgrade is a restart: copies from before 0038 count as kept by an earlier run,
        // which the code takes as ended 30 minutes after this process's first connection
        // (`earlier_run_ended`). That clock is per process and isn't restarted here, so it can
        // already be past, and the earlier run's half-open sessions must be past the server's
        // autologout too; otherwise one of them still shows a session-only keyword to a new
        // connection, which proves nothing (#1230).
        self.imap.mailbox().server_autologout().await;
        let dropped = std::mem::take(&mut self.dropped_at);
        self.logged_out.extend(dropped.into_keys());
        self.store = None;
        self.db = None;
        {
            let db = rusqlite::Connection::open(db_path(self.dir.path())).expect("db");
            db.execute_batch(
                "DROP TABLE jmap_search_rows;
             DROP TABLE templates;
             DROP TABLE imap_search_rows;
             DROP TRIGGER gone_copies_remember;
             DROP TABLE gone_copies;
             ALTER TABLE accounts DROP COLUMN own_domains;
             ALTER TABLE accounts DROP COLUMN outside_note_enabled;
             ALTER TABLE accounts DROP COLUMN reply_all_threshold;
             ALTER TABLE pending_op_messages DROP COLUMN copied_uid;
             DROP TRIGGER copy_claims_release;
             DROP TABLE copy_claims;
             DROP TABLE headers_owed;
             DROP TRIGGER correspondents_received_placeholder;
             ALTER TABLE messages DROP COLUMN unreadable;
             DROP TABLE meta;
             DROP TABLE blocked_senders;
             DROP TABLE jmap_paging;
                 DROP TRIGGER drafts_upload_leftover;
                 DROP TABLE draft_upload_leftovers;
                 ALTER TABLE drafts DROP COLUMN upload_folder_id;
                 ALTER TABLE drafts DROP COLUMN upload_uidvalidity;
                 ALTER TABLE drafts DROP COLUMN upload_first_uidnext;
                 ALTER TABLE drafts DROP COLUMN upload_uidnext;
                 ALTER TABLE drafts DROP COLUMN upload_version;
                 ALTER TABLE drafts DROP COLUMN upload_hashes;
            DROP TABLE one_time_fixup_failures;
            DROP TABLE one_time_fixups;
            ALTER TABLE drafts DROP COLUMN upload_field_hashes;
            ALTER TABLE drafts DROP COLUMN keep_photo_details;
            ALTER TABLE outbox DROP COLUMN keep_photo_details;
            ALTER TABLE outbox_deleted DROP COLUMN keep_photo_details;
                 ALTER TABLE pending_ops DROP COLUMN target_uidnext;
                 ALTER TABLE pending_ops DROP COLUMN target_uidvalidity;
                 ALTER TABLE autocrypt_peers DROP COLUMN previous_fingerprint;
                 ALTER TABLE autocrypt_peers DROP COLUMN key_changed_at;
                 ALTER TABLE accounts DROP COLUMN pgp_require_screen_lock;
                 DROP INDEX idx_messages_text_state;
                 ALTER TABLE messages DROP COLUMN text_state;
                 ALTER TABLE accounts DROP COLUMN read_receipts;
                 ALTER TABLE drafts DROP COLUMN request_read_receipt;
                 ALTER TABLE outbox DROP COLUMN request_read_receipt;
                 ALTER TABLE outbox DROP COLUMN receipt;
                 ALTER TABLE accounts DROP COLUMN schedule_recheck_at;
                 ALTER TABLE accounts DROP COLUMN schedule_recheck_failures;
                 ALTER TABLE drafts DROP COLUMN forward_excluded;
                 ALTER TABLE accounts DROP COLUMN jmap_bearer;
                 DROP TABLE jmap_identities;
                 DROP TABLE jmap_identity_state;
                 ALTER TABLE drafts DROP COLUMN identity_id;
                 ALTER TABLE drafts DROP COLUMN identity_email;
                 ALTER TABLE outbox DROP COLUMN identity_id;
                 ALTER TABLE outbox DROP COLUMN identity_email;
                 ALTER TABLE outbox_deleted DROP COLUMN identity_id;
                 ALTER TABLE outbox_deleted DROP COLUMN identity_email;
                 ALTER TABLE drafts DROP COLUMN retired_by_op;
                 DROP TABLE moved_into_unsynced; DROP TABLE moved_bodies;
                 DROP TABLE snippet_repairs;
                 DROP TRIGGER outbox_bcc_copies_outbox_deleted;
                 DROP TRIGGER outbox_bcc_copies_held_deleted;
                 DROP TABLE outbox_bcc_copies;
                 ALTER TABLE outbox DROP COLUMN encrypted;
                 ALTER TABLE drafts DROP COLUMN pgp_sign;
                 ALTER TABLE drafts DROP COLUMN pgp_encrypt;
                 ALTER TABLE outbox DROP COLUMN pgp_sign;
                 ALTER TABLE outbox DROP COLUMN pgp_encrypt;
                 DROP TABLE autocrypt_peers;
                 ALTER TABLE accounts DROP COLUMN autocrypt_prefer_encrypt;
                 ALTER TABLE messages DROP COLUMN local_kept_sessions_json;
                 ALTER TABLE local_colours DROP COLUMN kept_sessions_json;
                 ALTER TABLE pending_op_messages DROP COLUMN in_mirror;
                 ALTER TABLE outbox DROP COLUMN draft_message_id;
                 ALTER TABLE outbox DROP COLUMN draft_server_folder_id;
                 ALTER TABLE outbox DROP COLUMN draft_server_uid;
                 DROP TRIGGER messages_hidden_orphaned;
                 DROP TRIGGER outbox_invite_reply_state;
                 DROP TRIGGER outbox_deleted_invite_reply_purged;
                 DROP TABLE outbox_deleted;
                 DROP TRIGGER outbox_invite_reply_deleted;
                 DROP TABLE invite_replies;
                 DROP TABLE snooze_notices;
                 ALTER TABLE snoozes DROP COLUMN subject;
                 ALTER TABLE snoozes DROP COLUMN sender;
                 DROP INDEX idx_notified_pending;
                 ALTER TABLE notified DROP COLUMN acked;
                 ALTER TABLE notified DROP COLUMN deliveries;
                 DROP INDEX idx_local_colour_hidden_folder;
                 ALTER TABLE folders DROP COLUMN first_sync_failures;
                 ALTER TABLE folders DROP COLUMN synced_at;
                 ALTER TABLE local_colour_hidden RENAME TO hidden_kept_aside;
                 ALTER TABLE drafts DROP COLUMN security_scheme;
                 ALTER TABLE drafts DROP COLUMN security_chosen;
                 ALTER TABLE outbox DROP COLUMN security_scheme;
                 ALTER TABLE outbox DROP COLUMN security_chosen;
                 ALTER TABLE outbox DROP COLUMN give_up_from;
                 DROP INDEX idx_messages_text_bytes;
                 ALTER TABLE messages DROP COLUMN text_dropped;
                 ALTER TABLE messages DROP COLUMN text_bytes;
                 DROP TABLE smime_cert_addresses; DROP TABLE smime_certs;
                 PRAGMA user_version = 37;",
            )
            .expect("back to v37");
        }
        self.store = Some(Store::open(db_path(self.dir.path())).expect("migrates"));
        let db = rusqlite::Connection::open(db_path(self.dir.path())).expect("db");
        // A real v37 database has no hidden copies (0041, #1156); the model's own come back as
        // they were, so the later steps' invariants still hold.
        db.execute_batch(
            "INSERT INTO local_colour_hidden SELECT * FROM hidden_kept_aside;
             DROP TABLE hidden_kept_aside;",
        )
        .expect("hidden copies back");
        self.db = Some(db);
    }
}

/// Waits until the fake server has seen all but `open` connections end.
async fn wait_closed(imap: &FakeImap, open: usize) {
    for _ in 0..200 {
        if imap.mailbox().live_connections().await <= open {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

static CASES: AtomicUsize = AtomicUsize::new(0);

async fn run_case(case: Case) -> Result<(), TestCaseError> {
    let refuse_archive_reads = case.refuse_archive_reads;
    let mut h = Harness::new(&case).await;
    // The user's last action per (row, label) still in force: Some(on), or None when an Undo,
    // a refusal, a sibling's change or another client made it uncertain.
    let mut intent: BTreeMap<(usize, usize), bool> = BTreeMap::new();
    // What each queued clear found, by op id.
    let mut clears: BTreeMap<i64, (usize, usize, Before)> = BTreeMap::new();
    let mut sets: BTreeMap<i64, (usize, usize)> = BTreeMap::new();
    // I7: (row, label) the user brought back with an Undo of a clear, and hasn't changed since.
    let mut restored: BTreeSet<(usize, usize)> = BTreeSet::new();
    let forget_group = |intent: &mut BTreeMap<(usize, usize), bool>, row: usize, label: usize| {
        for r in group(row) {
            if r != row {
                intent.remove(&(r, label));
            }
        }
    };
    for (i, step) in case.steps.iter().enumerate() {
        if case.upgrade_at == Some(i) {
            let before: Vec<_> = (0..3)
                .flat_map(|r| (0..2).map(move |l| (r, l)))
                .map(|(r, l)| h.kept(r, l).0)
                .collect();
            h.upgrade_from_37().await;
            // A clear queued before 0038 recorded nothing about the mirror, so 0038 keeps
            // what the app did for it: an Undo restores the mirror (in_mirror = 1). The model
            // expects that of every clear still queued at the upgrade, not the mirror it saw
            // (#1896, seed 0293619a: a clear of a colour that was never in the mirror).
            let queued: BTreeSet<i64> = h.ops().iter().map(|o| o.id).collect();
            clears.retain(|id, _| queued.contains(id));
            for (_, _, before) in clears.values_mut() {
                before.mirror = true;
            }
            let after: Vec<_> = (0..3)
                .flat_map(|r| (0..2).map(move |l| (r, l)))
                .map(|(r, l)| h.kept(r, l).0)
                .collect();
            prop_assert_eq!(
                &before,
                &after,
                "I3: the upgrade keeps every copy kept on this device"
            );
        }
        let kept_before: Vec<(usize, usize, bool, Option<i64>)> = (0..3)
            .flat_map(|r| (0..2).map(move |l| (r, l)))
            .map(|(r, l)| {
                let (k, s) = h.kept(r, l);
                (r, l, k, s)
            })
            .collect();
        // #1156: the rows whose folder hides a label of the shared copy (kept, not shown there):
        // the user cleared it there, so they aren't rows that must read it (P4).
        let hid_before: BTreeSet<(usize, usize)> = kept_before
            .iter()
            .filter(|(r, l, k, _)| *k && *r < 2 && !h.kept_on_row(*r, *l))
            .map(|(r, l, _, _)| (*r, *l))
            .collect();
        match step.clone() {
            Step::LocalSet(row, label) | Step::LocalClear(row, label) => {
                let on = matches!(step, Step::LocalSet(..));
                restored.remove(&(row, label));
                let before = Before {
                    mirror: h.mirror(row, label),
                    kept: h.kept_on_row(row, label),
                    shown: h.shown(row, label),
                };
                // A set on a row that already shows the colour states no new intent: the app
                // shows it as set, so the user could only clear it.
                let already = h.shown(row, label) == on;
                let ops_before: BTreeSet<i64> = h.ops().iter().map(|o| o.id).collect();
                let action = Action::ColourFlag {
                    label: LABELS[label],
                    on,
                };
                if apply_action(h.store(), &[h.ids[row]], action, NOW, &Quiet).is_ok() {
                    if already {
                        intent.remove(&(row, label));
                    } else {
                        intent.insert((row, label), on);
                    }
                    forget_group(&mut intent, row, label);
                    for op in h.ops().iter().filter(|o| !ops_before.contains(&o.id)) {
                        if on {
                            sets.insert(op.id, (row, label));
                        } else {
                            clears.insert(op.id, (row, label, before));
                        }
                    }
                }
            }
            Step::Undo(row) => {
                let newest = h
                    .ops()
                    .into_iter()
                    .filter(|o| o.message == h.ids[row].0)
                    .max_by_key(|o| o.id);
                let shown_before: Vec<[bool; 2]> =
                    (0..3).map(|r| [h.shown(r, 0), h.shown(r, 1)]).collect();
                if h.store().cancel_queued(h.ids[row]).ok().flatten().is_some() {
                    restored.retain(|&(r, _)| r != row);
                    if let Some(op) = newest {
                        if let Some((r, l, before)) = clears.remove(&op.id) {
                            intent.remove(&(r, l));
                            prop_assert_eq!(
                                h.mirror(r, l),
                                before.mirror,
                                "I5: Undo of a clear restores the mirror as it was"
                            );
                            // Un-narrowed (#1156): shared copies included.
                            prop_assert_eq!(
                                h.kept_on_row(r, l),
                                before.kept,
                                "I5: step {} Undo of row {}'s clear of label {} restores its kept copy as it was",
                                i, r, l
                            );
                            prop_assert_eq!(
                                h.shown(r, l),
                                before.shown,
                                "I5: step {} Undo of row {}'s clear of label {} shows it as before the clear",
                                i, r, l
                            );
                            for (g, was) in shown_before.iter().enumerate() {
                                if g != r {
                                    prop_assert_eq!(
                                        h.shown(g, l),
                                        was[l],
                                        "I5: step {} Undo of row {}'s clear of label {} changed row {}",
                                        i, r, l, g
                                    );
                                }
                            }
                            // Only a colour the user's own state backs: a copy kept on this
                            // row, a set of it still queued, or a label the server holds now.
                            // One shown only by a stale mirror (another client cleared it, not
                            // synced yet) is the other client's change, which a sync may show
                            // (#1309; the same reason as I1's `already` rule, seed 481655df).
                            let queued_set = h.ops().iter().any(|o| {
                                o.message == h.ids[r].0
                                    && o.kind == "keyword_add"
                                    && o.keyword.as_deref().is_some_and(|k| {
                                        k.eq_ignore_ascii_case(LABELS[l].keyword())
                                    })
                            });
                            if before.shown
                                && (before.kept || queued_set || h.server_has(r, l).await)
                            {
                                restored.insert((r, l));
                            }
                        }
                        if let Some((r, l)) = sets.remove(&op.id) {
                            intent.remove(&(r, l));
                        }
                    }
                }
            }
            Step::Replay(c, refuse) => {
                h.open(c).await;
                // The refusal hits the first `+FLAGS ($labelN)` replay sends: the oldest queued add.
                let oldest = h
                    .ops()
                    .into_iter()
                    .filter(|o| o.kind == "keyword_add")
                    .min_by_key(|o| o.id);
                if refuse {
                    h.imap.mailbox().refuse_next_keyword_store().await;
                }
                let (store, account) = (h.store.as_ref().expect("store"), h.account);
                let session = h.conns[c].as_mut().expect("open");
                let _ = replay(store, session, &Quiet, account, NOW + 3600).await;
                // Was the refusal used?
                let unused = refuse && h.imap.mailbox().take_keyword_refusal().await;
                if refuse && !unused {
                    if let Some(op) = oldest {
                        if op.kind == "keyword_add" {
                            if let Some((r, l)) = sets.remove(&op.id) {
                                intent.remove(&(r, l));
                                restored.remove(&(r, l));
                            }
                        }
                    }
                }
            }
            Step::Open(c) => h.open(c).await,
            Step::Close(c) => h.close(c, false).await,
            Step::Drop(c) => h.close(c, true).await,
            Step::Sync(c, f) => h.sync(c, f).await,
            Step::RemoteSet(row, label) | Step::RemoteClear(row, label) => {
                let on = matches!(step, Step::RemoteSet(..));
                let (f, uid) = ROWS[row];
                h.imap
                    .mailbox()
                    .store_flag(FOLDERS[f], |u| u == uid, LABELS[label].keyword(), on)
                    .await;
                for r in group(row) {
                    intent.remove(&(r, label));
                    restored.remove(&(r, label));
                }
            }
            Step::AdvanceTime => h.advance_time().await,
            Step::Restart => {
                for c in 0..2 {
                    h.close(c, true).await;
                }
                h.store = None;
                h.store = Some(Store::open(db_path(h.dir.path())).expect("reopen"));
            }
        }

        // I2: a copy that disappeared in a sync is gone only on proof.
        if let Step::Sync(..) = step {
            for (r, l, was, session) in &kept_before {
                if *was && !h.kept(*r, *l).0 {
                    for g in group(*r)
                        .into_iter()
                        .filter(|g| !hid_before.contains(&(*g, *l)))
                    {
                        prop_assert!(
                            h.server_has(g, *l).await,
                            "I2/P1+P4: step {i} {step:?} dropped label {l} of row {r}'s copy, but the server doesn't hold it for good on row {g}"
                        );
                        let queued = h.ops().iter().any(|o| {
                            o.message == h.ids[g].0
                                && o.keyword
                                    .as_deref()
                                    .is_some_and(|k| k.eq_ignore_ascii_case(LABELS[*l].keyword()))
                        });
                        prop_assert!(!queued, "I2/P3: step {i} {step:?} dropped label {l} of row {r}'s copy with an op queued on row {g}");
                    }
                    prop_assert!(
                        h.ended(*session),
                        "I2/P2: step {i} {step:?} dropped label {l} of row {r}'s copy before the server surely ended the session that kept it ({session:?}): open, or dropped under 30 minutes ago"
                    );
                }
            }
        }
        // I6 (#1129): no message is ever stored under another folder: every stored row is a
        // message of that folder on the server, with its own subject.
        for (f, folder) in FOLDERS.iter().enumerate() {
            let rows = h.store().list_messages(h.folders[f], 50, 0).expect("list");
            for row in rows {
                let want = ROWS
                    .iter()
                    .position(|(rf, uid)| *rf == f && *uid == row.details.uid)
                    .map(|i| if i == 2 { "Alone" } else { "Shared" });
                prop_assert_eq!(
                    Some(row.details.subject.as_str()),
                    want,
                    "I6: after step {} {:?}, {} holds UID {} ({:?}), not its own message",
                    i,
                    step,
                    folder,
                    row.details.uid,
                    row.details.subject
                );
            }
        }
        // I7: a colour the user restored with an Undo is shown.
        for &(r, l) in &restored {
            prop_assert!(
                h.shown(r, l),
                "I7: after step {i} {step:?}, row {r} lost label {l}, which an Undo restored"
            );
        }
        // I1: a colour the user set is shown.
        for (&(r, l), &on) in &intent {
            if on {
                prop_assert!(
                    h.shown(r, l),
                    "I1: after step {i} {step:?}, row {r} lost label {l}, which the user set"
                );
            }
        }
    }

    // I4: two later full syncs drop a copy the server holds for good on every row of it, with
    // nothing queued or owed; a remote clear then shows.
    for c in 0..2 {
        h.close(c, false).await;
    }
    // Past the autologout of every session dropped during the case (#1129).
    h.advance_time().await;
    for round in 0..2 {
        h.open(0).await;
        for f in 0..FOLDERS.len() {
            h.sync(0, f).await;
        }
        if round == 0 {
            h.close(0, false).await;
        }
    }
    for row in [0usize, 2] {
        for l in 0..LABELS.len() {
            if !h.kept(row, l).0 {
                continue;
            }
            // A copy with a row in Archive can't be read there when the server refuses it.
            if refuse_archive_reads && group(row).into_iter().any(|g| ROWS[g].0 == 1) {
                continue;
            }
            let mut proven = true;
            for g in group(row) {
                let queued = h.ops().iter().any(|o| o.message == h.ids[g].0);
                proven &= h.server_has(g, l).await && !queued && !h.owed(g);
            }
            prop_assert!(!proven, "I4: row {row}'s copy of label {l} is still kept after two later syncs, though the server holds it for good");
        }
    }
    for c in 0..2 {
        h.close(c, false).await;
    }
    CASES.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

/// How many cases the property runs (#3178): [`cases_for`] with this process's environment.
fn cases() -> u32 {
    cases_for(
        std::env::var("PROPTEST_CASES").ok().as_deref(),
        std::env::var("NEXTEST_PROFILE").ok().as_deref(),
    )
}

/// `PROPTEST_CASES` when it is a positive number (a long soak); else 32 under nextest's `ci`
/// profile (PR and merge-group runs, `release.yml`, and a local `cargo nextest run --profile
/// ci`); else 96 (the nightly with its new seed each night, and a local run). 96 cases took 394
/// to 444 s of nextest's 600 s on Windows CI (#3178), so a slow runner could fail a passing run
/// and eject an unrelated PR from the merge queue. CI pins the seed (`PROPTEST_RNG_SEED=1311`,
/// xtask), so PR and merge-group runs check the same first 32 of the 96 cases they checked before:
/// a break that only cases 33 to 96 would find now merges, and the nightly, with 96 cases and a
/// new seed each night, is what finds it. #3178 took that trade on purpose.
/// Takes the values rather than reading them, so its test doesn't touch the environment.
fn cases_for(proptest_cases: Option<&str>, nextest_profile: Option<&str>) -> u32 {
    if let Some(n) = proptest_cases
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|n| *n > 0)
    {
        return n;
    }
    if nextest_profile == Some("ci") {
        32
    } else {
        96
    }
}

/// The case count per environment (#3178), from the numbers in the spec, not from `cases_for`.
#[test]
fn the_case_count_follows_the_profile() {
    assert_eq!(cases_for(None, None), 96, "a local run");
    assert_eq!(cases_for(None, Some("nightly")), 96, "the nightly");
    assert_eq!(cases_for(None, Some("default")), 96, "nextest's default");
    assert_eq!(cases_for(None, Some("ci")), 32, "PR and merge-group runs");
    assert_eq!(cases_for(Some("500"), Some("ci")), 500, "a soak wins on CI");
    assert_eq!(cases_for(Some("7"), None), 7, "a soak wins locally");
    assert_eq!(cases_for(Some("0"), Some("ci")), 32, "zero falls through");
    assert_eq!(
        cases_for(Some("lots"), None),
        96,
        "not a number falls through"
    );
    assert_eq!(
        cases_for(Some(""), Some("nightly")),
        96,
        "empty falls through"
    );
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: cases(),
        max_shrink_iters: 4096,
        max_shrink_time: max_shrink_time(),
        ..ProptestConfig::default()
    })]
    #[test]
    fn colour_flags_hold_their_invariants(case in case()) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        runtime.block_on(run_case(case))?;
    }
}

/// The generator produces every step kind and an upgrade from v37 (#1112 acceptance, #1129 review
/// nit 6): 256 cases drawn with a fixed seed, independent of the property's own run and its
/// order, must include each one, so a generator that stops producing one fails here.
#[test]
fn the_generator_produces_every_step_kind() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;
    let mut runner = TestRunner::deterministic();
    let mut kinds: BTreeSet<&'static str> = BTreeSet::new();
    for _ in 0..256 {
        let case = case().new_tree(&mut runner).expect("a case").current();
        if case.upgrade_at.is_some() {
            kinds.insert("UpgradeFrom37");
        }
        kinds.extend(case.steps.iter().map(Step::kind));
    }
    let all = [
        "LocalSet",
        "LocalClear",
        "Undo",
        "Replay",
        "Open",
        "Close",
        "Drop",
        "Sync",
        "RemoteSet",
        "RemoteClear",
        "Restart",
        "AdvanceTime",
        "UpgradeFrom37",
    ];
    for kind in all {
        assert!(
            kinds.contains(kind),
            "the generator never produced {kind}: {kinds:?}"
        );
    }
}

fn run_fixed(case: Case) -> Result<(), TestCaseError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(run_case(case))
}

/// Review 1 of #1112 (the upgrade): a copy kept before 0038 (no session) on a folder whose server
/// forgot the keyword at the session's end without a MODSEQ bump. The optimistic add left the
/// label in the mirror, so a later CONDSTORE/QRESYNC sync that reads nothing must not take the
/// mirror as proof.
#[test]
fn review_1_an_upgrade_keeps_a_copy_the_server_forgot() {
    let case = Case {
        session_only: [true, false],
        bump: false,
        mode: 0,
        upgrade_at: Some(4),
        refuse_archive_reads: false,
        // The keeping connection's own sync reads the session keyword and stores the MODSEQ; the
        // server then forgets it without a bump, so the later sync reads nothing new.
        steps: vec![
            Step::LocalSet(2, 0),
            Step::Replay(0, false),
            Step::Sync(0, 0),
            Step::Close(0),
            Step::Sync(1, 0),
        ],
    };
    if let Err(e) = run_fixed(case) {
        panic!("{e}");
    }
}

/// Review 3 of #1112 (the shared copy): the Inbox copy's label is on the server for good (another
/// client set it), the Archive copy's never was. A sync of the Inbox must not drop the copy both
/// rows share.
#[test]
fn review_3_one_rows_proof_doesnt_drop_the_shared_copy() {
    let case = Case {
        session_only: [false, true],
        bump: false,
        mode: 0,
        upgrade_at: None,
        refuse_archive_reads: false,
        steps: vec![
            Step::LocalSet(1, 0),
            Step::Replay(0, false),
            Step::Close(0),
            Step::RemoteSet(0, 0),
            Step::Sync(1, 0),
        ],
    };
    if let Err(e) = run_fixed(case) {
        panic!("{e}");
    }
}

/// The soak's find (#1112, the lead's decision): another client clears a colour the user set; the
/// app doesn't know yet, and the user clears it then sets it again. The set used to cancel the
/// queued clear, so nothing was sent and the sync then showed the remote clear. Both are sent now,
/// in order, so the colour the user set last stays.
#[test]
fn a_set_after_a_clear_is_sent_so_the_users_last_action_wins() {
    let case = Case {
        session_only: [false, false],
        bump: false,
        mode: 0,
        upgrade_at: None,
        refuse_archive_reads: false,
        steps: vec![
            Step::LocalSet(1, 1),
            Step::Replay(0, false),
            Step::RemoteClear(1, 1),
            Step::LocalClear(1, 1),
            Step::LocalSet(1, 1),
            Step::Replay(0, false),
            Step::Sync(0, 1),
        ],
    };
    if let Err(e) = run_fixed(case) {
        panic!("{e}");
    }
}

/// #1156, dev3's example: a colour kept on this device for the message both rows share; the user
/// clears it on Inbox's copy, then on Archive's, then undoes Inbox's clear. Inbox shows it again,
/// and Archive, where the user cleared it, doesn't.
#[test]
fn an_undo_on_one_copy_doesnt_show_the_colour_on_the_other() {
    let case = Case {
        session_only: [false, true],
        bump: false,
        mode: 0,
        upgrade_at: None,
        refuse_archive_reads: false,
        steps: vec![
            Step::LocalSet(1, 0),
            Step::Replay(0, false),
            Step::LocalClear(0, 0),
            Step::LocalClear(1, 0),
            Step::Undo(0),
            Step::Replay(0, false),
            Step::Sync(0, 0),
            Step::Sync(0, 1),
        ],
    };
    if let Err(e) = run_fixed(case) {
        panic!("{e}");
    }
}

/// #1309, seed 59118549: another client clears Work on row 0 before the app syncs, so row 0
/// still shows it from a stale mirror. The user sets it (nothing to queue), clears it, and
/// undoes the clear, so the stale colour shows again. A clear of Work on row 1 (a sibling copy)
/// is queued, and the next sync may then show the other client's clear on row 0: nothing the
/// user has kept or queued backs the colour, so I7 doesn't claim it.
#[test]
fn an_undo_of_a_clear_on_a_stale_mirror_doesnt_claim_the_colour() {
    let case = Case {
        session_only: [false, false],
        bump: false,
        mode: 0,
        upgrade_at: None,
        refuse_archive_reads: false,
        steps: vec![
            Step::RemoteSet(0, 1),
            Step::Sync(0, 0),
            Step::RemoteClear(0, 1),
            Step::LocalSet(0, 1),
            Step::LocalClear(0, 1),
            Step::Undo(0),
            Step::LocalClear(1, 1),
            Step::Sync(0, 0),
        ],
    };
    if let Err(e) = run_fixed(case) {
        panic!("{e}");
    }
}

/// #1309 review: a set still queued backs the colour an Undo of a later clear shows again, so
/// I7 keeps claiming it (the server doesn't have it yet and no copy is kept).
#[test]
fn an_undo_of_a_clear_after_a_queued_set_keeps_the_colour() {
    let case = Case {
        session_only: [false, false],
        bump: false,
        mode: 0,
        upgrade_at: None,
        refuse_archive_reads: false,
        steps: vec![
            Step::LocalSet(0, 1),
            Step::LocalClear(0, 1),
            Step::Undo(0),
            Step::Sync(0, 0),
        ],
    };
    if let Err(e) = run_fixed(case) {
        panic!("{e}");
    }
}

/// #1896, seed 0293619a: a clear queued before the upgrade from schema 37 recorded nothing
/// about the mirror, so 0038 restores the mirror on its Undo (in_mirror = 1), even for a
/// colour that was never in it. I5 expects that, not the mirror the clear saw.
#[test]
fn an_undo_after_the_upgrade_restores_the_mirror_as_0038_says() {
    let case = Case {
        session_only: [false, true],
        bump: false,
        mode: 0,
        upgrade_at: Some(9),
        refuse_archive_reads: false,
        steps: vec![
            Step::LocalSet(1, 0),
            Step::LocalClear(1, 0),
            Step::Undo(1),
            Step::LocalClear(0, 0),
            Step::Replay(0, false),
            Step::LocalSet(1, 0),
            Step::LocalClear(1, 0),
            Step::Undo(1),
            Step::LocalClear(0, 0),
            Step::Undo(0),
        ],
    };
    if let Err(e) = run_fixed(case) {
        panic!("{e}");
    }
}
