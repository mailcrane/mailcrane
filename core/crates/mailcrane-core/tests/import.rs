//! Importing mbox and `.eml` files into a folder (#3026), against the
//! testkit's fake IMAP and JMAP servers. Never a real mailbox. The oracle is
//! `tests/fixtures/import/expected.tsv`, written by hand.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use std::cell::Cell;
use std::io::Read;
use std::time::Duration;

use mailcrane_core::events::NoListener;
use mailcrane_core::import::{
    import_imap, import_jmap, Batch, ImportError, ImportReport, ImportRun, ImportSource,
    ImportStopped, ImportWatch,
};
use mailcrane_core::sync::{FolderSyncer, JmapSyncer, SyncConfig};
use mailcrane_imap::{save_folders, ImapConfig, ImapSecurity};
use mailcrane_jmap::{Auth, ClientConfig};
use mailcrane_store::{AccountId, Flags, FolderId, NewAccount, Security, Store};
use mailcrane_testkit::{FakeImap, FakeJmap, Fault, Quirk};

const HANG_GUARD: Duration = Duration::from_secs(60);
const USER: &str = "ann@example.org";
const PASSWORD: &str = "s3cret-value";

const THREE: &[u8] = include_bytes!("../../../../tests/fixtures/import/three.mbox");
const MBOXO: &[u8] = include_bytes!("../../../../tests/fixtures/import/mboxo-crlf.mbox");
const UW_IMAP: &[u8] = include_bytes!("../../../../tests/fixtures/import/uw-imap.mbox");
const EXPECTED: &str = include_str!("../../../../tests/fixtures/import/expected.tsv");
const EML: [&[u8]; 5] = [
    include_bytes!("../../../../tests/fixtures/import/eml-1.eml"),
    include_bytes!("../../../../tests/fixtures/import/eml-2.eml"),
    include_bytes!("../../../../tests/fixtures/import/eml-3.eml"),
    include_bytes!("../../../../tests/fixtures/import/eml-4.eml"),
    include_bytes!("../../../../tests/fixtures/pgp/encrypted.eml"),
];
const JPEG: &[u8] = b"\xff\xd8\xff\xe0\x00\x10JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00\xff\xdb";

/// One line of the oracle.
struct Expected {
    message_id: Option<String>,
    flags: Vec<String>,
    date: Option<u64>,
}

fn expected(file: &str) -> Vec<Expected> {
    EXPECTED
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .map(|l| l.split('\t').collect::<Vec<_>>())
        .filter(|f| f[0] == file || (file == "eml" && f[0].ends_with(".eml")))
        .map(|f| Expected {
            message_id: (f[1] != "-").then(|| f[1].to_string()),
            flags: if f[2] == "-" {
                vec![]
            } else {
                f[2].split(' ').map(String::from).collect()
            },
            date: (f[3] != "-").then(|| f[3].parse().expect("date")),
        })
        .collect()
}

/// Counts and cancels.
#[derive(Default)]
struct Watch {
    /// Cancel once this many messages were read.
    cancel_after: Option<u32>,
    asked: Cell<u32>,
    progress: Cell<u32>,
    last: Cell<ImportReport>,
}

impl ImportWatch for Watch {
    fn progress(&self, report: &ImportReport, _bytes_read: u64) {
        self.progress.set(self.progress.get() + 1);
        self.last.set(*report);
    }
    fn cancelled(&self) -> bool {
        let asked = self.asked.get();
        self.asked.set(asked + 1);
        self.cancel_after.is_some_and(|n| asked >= n)
    }
}

fn mbox(bytes: &'static [u8]) -> ImportSource<'static> {
    ImportSource::Mbox(Box::new(bytes))
}

fn emls(files: &[&'static [u8]]) -> ImportSource<'static> {
    ImportSource::Eml(
        files
            .iter()
            .map(|f| Box::new(*f) as Box<dyn Read + Send>)
            .collect(),
    )
}

// --- IMAP ---------------------------------------------------------------

struct Imap {
    imap: FakeImap,
    store: Store,
    account: AccountId,
}

impl Imap {
    async fn start(builder: mailcrane_testkit::FakeImapBuilder) -> Self {
        let imap = builder.start().await.expect("imap");
        let store = Store::open_in_memory().expect("store");
        let account = store
            .insert_account(&NewAccount {
                display_name: "Ann".into(),
                email: USER.into(),
                imap_host: "localhost".into(),
                imap_port: imap.addr().port(),
                imap_security: Security::Tls,
                smtp_host: "localhost".into(),
                smtp_port: 1,
                smtp_security: Security::Tls,
                username: USER.into(),
            })
            .expect("account");
        let s = Self {
            imap,
            store,
            account,
        };
        let mut session = s.connect().await;
        let listed = session.list_folders().await.expect("list");
        save_folders(&s.store, s.account, &listed).expect("save");
        session.logout().await;
        s
    }

    async fn connect(&self) -> mailcrane_imap::Session {
        let mut config = ImapConfig::new(
            "localhost",
            self.imap.addr().port(),
            ImapSecurity::ImplicitTls,
        )
        .with_extra_root_cert(self.imap.root_cert_der().to_vec());
        config.command_timeout = HANG_GUARD;
        mailcrane_imap::Session::connect(&config, USER, &mailcrane_imap::Secret::new(PASSWORD))
            .await
            .expect("connects")
    }

    fn folder(&self, name: &str) -> FolderId {
        self.store
            .list_folders(self.account)
            .expect("folders")
            .into_iter()
            .find(|f| f.details.remote_name == name)
            .expect("folder")
            .id
    }

    async fn import(
        &self,
        folder: &str,
        source: ImportSource<'_>,
        watch: &Watch,
    ) -> Result<ImportReport, ImportStopped> {
        let mut session = self.connect().await;
        let r = import_imap(
            &self.store,
            &mut session,
            self.account,
            self.folder(folder),
            source,
            watch,
        )
        .await;
        session.logout().await;
        r
    }

    async fn sync(&self, folder: &str) {
        let mut session = self.connect().await;
        FolderSyncer::new(
            &self.store,
            &mut session,
            &NoListener,
            self.account,
            SyncConfig::default(),
        )
        .sync_folder(self.folder(folder))
        .await
        .expect("sync");
        session.logout().await;
    }

    async fn appends(&self) -> Vec<String> {
        self.imap
            .received_commands()
            .await
            .into_iter()
            .filter(|c| c.to_ascii_uppercase().contains("APPEND"))
            .collect()
    }
}

fn builder() -> mailcrane_testkit::FakeImapBuilder {
    FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![])
        .folder("Archive", vec![])
        .folder("Trash", vec![])
        .special_use("Trash", "\\Trash")
        .folder("Drafts", vec![])
        .special_use("Drafts", "\\Drafts")
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

/// The folder holds exactly the oracle's messages, in order, with their
/// flags and dates.
async fn check_against_oracle(s: &Imap, folder: &str, file: &str, started: u64) {
    let stored = s.imap.mailbox().messages(folder).await;
    let want = expected(file);
    assert_eq!(stored.len(), want.len(), "{file}");
    for (got, want) in stored.iter().zip(&want) {
        let text = String::from_utf8_lossy(&got.raw);
        match &want.message_id {
            Some(id) => assert!(text.contains(&format!("<{id}>")), "{file}: {id}"),
            None => assert!(!text.contains("Message-ID: <"), "{file}"),
        }
        assert_eq!(
            sorted(got.flags.clone()),
            sorted(want.flags.clone()),
            "{file}"
        );
        match want.date {
            Some(date) => assert_eq!(got.internal_date, date, "{file}"),
            // No date sent: the server's own time.
            None => assert!(got.internal_date >= started, "{file}"),
        }
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs()
}

#[tokio::test]
async fn an_mbox_of_three_appends_three_and_a_second_run_none() {
    let s = Imap::start(builder()).await;
    let watch = Watch::default();
    let report = s
        .import("Archive", mbox(THREE), &watch)
        .await
        .expect("import");
    assert_eq!(
        report,
        ImportReport {
            imported: 3,
            ..ImportReport::default()
        }
    );
    assert_eq!(watch.last.get(), report);
    assert_eq!(s.appends().await.len(), 3);
    check_against_oracle(&s, "Archive", "three.mbox", 0).await;
    // Read as mboxo: quoted lines kept; line ends made CRLF.
    let first = &s.imap.mailbox().messages("Archive").await[0].raw;
    assert!(first.ends_with(b"\r\n\r\nHello\r\n>From the start\r\n>>From quoted twice\r\n"));
    let second = &s.imap.mailbox().messages("Archive").await[1].raw;
    assert!(second.ends_with(b"\r\n\r\nFrom me to you, a body line and no separator\r\n"));

    // No sync in between: the server is asked (UID SEARCH HEADER).
    let report = s
        .import("Archive", mbox(THREE), &Watch::default())
        .await
        .expect("import again");
    assert_eq!(
        report,
        ImportReport {
            skipped_duplicate: 3,
            ..ImportReport::default()
        }
    );
    assert_eq!(s.appends().await.len(), 3, "nothing sent the second time");
}

/// A batch reads at most its size of messages and says whether the file
/// goes on (#3131 review); the next batch, on a new connection as the app
/// makes for each, goes on where the last one stopped, and the duplicate
/// guard carries over.
#[tokio::test]
async fn batches_go_on_where_the_last_one_stopped() {
    let s = Imap::start(builder()).await;
    let watch = Watch::default();
    let folder = s.folder("Archive");
    let mut run = ImportRun::with_batch(mbox(THREE), 2);
    let mut batches = Vec::new();
    loop {
        let mut session = s.connect().await;
        let batch = run
            .imap_batch(&s.store, &mut session, s.account, folder, &watch)
            .await
            .expect("batch");
        session.logout().await;
        batches.push((batch, run.report().imported));
        if batch != Batch::More {
            break;
        }
    }
    let done = ImportReport {
        imported: 3,
        ..ImportReport::default()
    };
    assert_eq!(
        batches,
        vec![(Batch::More, 2), (Batch::Done(done), 3)],
        "two messages, then the last one and the end"
    );
    assert_eq!(s.appends().await.len(), 3);
    check_against_oracle(&s, "Archive", "three.mbox", 0).await;
}

/// A folder deleted by the sync between two batches stops the run as
/// `FolderGone`, with what the earlier batches did (#3131 review).
#[tokio::test]
async fn a_folder_gone_between_batches_keeps_the_count() {
    let s = Imap::start(builder()).await;
    let folder = s.folder("Archive");
    let mut run = ImportRun::with_batch(mbox(THREE), 2);
    let mut session = s.connect().await;
    let batch = run
        .imap_batch(&s.store, &mut session, s.account, folder, &Watch::default())
        .await
        .expect("batch");
    assert_eq!(batch, Batch::More);
    assert!(s.store.delete_folder(folder).expect("delete"));
    let Err(stopped) = run
        .imap_batch(&s.store, &mut session, s.account, folder, &Watch::default())
        .await
    else {
        panic!("went on");
    };
    session.logout().await;
    assert!(matches!(*stopped.error, ImportError::FolderGone));
    assert_eq!(stopped.report.imported, 2);
}

/// A Message-ID without angle brackets isn't what the server search looks
/// for (`<id>`): the store tells, so a second import after a sync sends
/// nothing (#3131 review).
#[tokio::test]
async fn a_bare_message_id_is_found_in_the_store() {
    const BARE: &[u8] = b"From ann@example.org Mon Jan  1 10:00:00 2024\n\
Message-ID: bare@example.org\n\
From: ann@example.org\n\
Subject: bare\n\
\n\
Hello\n";
    let s = Imap::start(builder()).await;
    let report = s
        .import("Archive", mbox(BARE), &Watch::default())
        .await
        .expect("import");
    assert_eq!(report.imported, 1);
    s.sync("Archive").await;
    let report = s
        .import("Archive", mbox(BARE), &Watch::default())
        .await
        .expect("import again");
    assert_eq!(
        report,
        ImportReport {
            skipped_duplicate: 1,
            ..ImportReport::default()
        }
    );
    assert_eq!(s.appends().await.len(), 1, "nothing sent the second time");
}

/// Without a server search, the store tells, and a row deleted there
/// doesn't count.
#[tokio::test]
async fn without_a_search_the_store_tells_and_deleted_rows_dont_count() {
    let s = Imap::start(builder().fault(Fault::RefuseCommand {
        folder: None,
        text: "HEADER MESSAGE-ID".into(),
    }))
    .await;
    s.import("Archive", mbox(THREE), &Watch::default())
        .await
        .expect("import");
    s.sync("Archive").await;
    let folder = s.folder("Archive");
    let one = s
        .store
        .find_message_by_header(folder, "one@example.org")
        .expect("find")
        .expect("synced");
    s.store
        .set_flags(
            one,
            Flags {
                deleted: true,
                ..Flags::default()
            },
        )
        .expect("flags");
    let report = s
        .import("Archive", mbox(THREE), &Watch::default())
        .await
        .expect("import again");
    assert_eq!(
        report,
        ImportReport {
            imported: 1,
            skipped_duplicate: 2,
            ..ImportReport::default()
        }
    );
}

/// A UW-IMAP folder: its folder-data pseudo-message isn't uploaded, and a
/// file starting `From MAILER-DAEMON` is mboxo, its `>From` line kept
/// (#3131 review).
#[tokio::test]
async fn a_uw_imap_folder_uploads_only_its_real_message() {
    let s = Imap::start(builder()).await;
    let report = s
        .import("Archive", mbox(UW_IMAP), &Watch::default())
        .await
        .expect("import");
    assert_eq!(
        report,
        ImportReport {
            imported: 1,
            ..ImportReport::default()
        }
    );
    let messages = s.imap.mailbox().messages("Archive").await;
    assert_eq!(messages.len(), 1);
    assert!(messages[0]
        .raw
        .ends_with(b"\r\n>From the original message\r\n"));
}

#[tokio::test]
async fn an_mboxo_file_with_crlf_and_odd_messages() {
    let started = now();
    let s = Imap::start(builder()).await;
    let report = s
        .import("INBOX", mbox(MBOXO), &Watch::default())
        .await
        .expect("import");
    assert_eq!(
        report,
        ImportReport {
            imported: 3,
            skipped_duplicate: 1,
            skipped_deleted: 1,
            without_message_id: 1,
            ..ImportReport::default()
        }
    );
    check_against_oracle(&s, "INBOX", "mboxo-crlf.mbox", started).await;
    let stored = s.imap.mailbox().messages("INBOX").await;
    // mboxo: the quoted line is kept; the last message, with no newline at
    // the end and a Latin-1 subject, arrives byte for byte.
    assert!(stored[0]
        .raw
        .ends_with(b"\r\n\r\n>From an mboxo body, kept as it is\r\n"));
    let latin1: &[u8] = b"Subject: Caf\xe9 in";
    assert!(stored[2].raw.windows(latin1.len()).any(|w| w == latin1));
    assert!(stored[2].raw.ends_with(b"sent without a date."));
}

#[tokio::test]
async fn five_eml_files_import_five_dated_by_received() {
    let s = Imap::start(builder()).await;
    let report = s
        .import("Archive", emls(&EML), &Watch::default())
        .await
        .expect("import");
    assert_eq!(
        report,
        ImportReport {
            imported: 5,
            ..ImportReport::default()
        }
    );
    check_against_oracle(&s, "Archive", "eml", 0).await;
    // Byte for byte, the encrypted one included: already CRLF, so nothing
    // changed.
    let stored = s.imap.mailbox().messages("Archive").await;
    for (got, file) in stored.iter().zip(EML) {
        assert_eq!(got.raw, file);
    }
}

#[tokio::test]
async fn gmail_appends_to_the_label_folder_and_creates_nothing() {
    let s = Imap::start(builder().gmail_layout().folder("Work", vec![])).await;
    let report = s
        .import("Work", mbox(THREE), &Watch::default())
        .await
        .expect("import");
    assert_eq!(report.imported, 3);
    assert_eq!(s.imap.mailbox().messages("Work").await.len(), 3);
    let commands = s.imap.received_commands().await;
    assert!(!commands
        .iter()
        .any(|c| c.to_ascii_uppercase().contains("CREATE")));
    assert_eq!(s.appends().await.len(), 3);
    assert!(s.imap.mailbox().messages("INBOX").await.is_empty());
}

#[tokio::test]
async fn cancel_after_two_leaves_two() {
    let s = Imap::start(builder()).await;
    let watch = Watch {
        cancel_after: Some(2),
        ..Watch::default()
    };
    let report = s
        .import("Archive", mbox(THREE), &watch)
        .await
        .expect("import");
    assert_eq!(
        report,
        ImportReport {
            imported: 2,
            cancelled: true,
            ..ImportReport::default()
        }
    );
    assert_eq!(s.imap.mailbox().messages("Archive").await.len(), 2);
}

#[tokio::test]
async fn a_refused_message_is_counted_and_the_rest_go_on() {
    // The second message's date picks out its APPEND.
    let s = Imap::start(builder().fault(Fault::RefuseCommand {
        folder: None,
        text: "02-Jan-2024".into(),
    }))
    .await;
    let report = s
        .import("Archive", mbox(THREE), &Watch::default())
        .await
        .expect("import");
    assert_eq!(
        report,
        ImportReport {
            imported: 2,
            failed: 1,
            ..ImportReport::default()
        }
    );
    assert_eq!(s.imap.mailbox().messages("Archive").await.len(), 2);
}

#[tokio::test]
async fn a_dropped_connection_stops_and_keeps_the_count() {
    let s = Imap::start(builder().fault(Fault::DropAfterCommandOnce("02-Jan-2024".into()))).await;
    let Err(stopped) = s.import("Archive", mbox(THREE), &Watch::default()).await else {
        panic!("went on after the connection dropped");
    };
    assert!(matches!(*stopped.error, ImportError::Imap(_)), "{stopped}");
    assert_eq!(stopped.report.imported, 1);
    // The third was never sent.
    assert_eq!(s.appends().await.len(), 2);
}

#[tokio::test]
async fn a_folder_gone_mid_run_stops() {
    let s = Imap::start(builder().fault(Fault::RefuseCommandWithCode {
        text: "APPEND".into(),
        code: "TRYCREATE".into(),
    }))
    .await;
    let Err(stopped) = s.import("Archive", mbox(THREE), &Watch::default()).await else {
        panic!("went on");
    };
    assert!(matches!(*stopped.error, ImportError::FolderGone));
    assert_eq!(s.appends().await.len(), 1);
}

#[tokio::test]
async fn over_quota_or_a_limit_stops_at_the_first_refusal() {
    for code in ["OVERQUOTA", "LIMIT"] {
        let s = Imap::start(builder().fault(Fault::RefuseCommandWithCode {
            text: "APPEND".into(),
            code: code.into(),
        }))
        .await;
        let Err(stopped) = s.import("Archive", mbox(THREE), &Watch::default()).await else {
            panic!("went on after {code}");
        };
        assert!(
            matches!(*stopped.error, ImportError::ServerRefused),
            "{code}"
        );
        assert_eq!(stopped.report, ImportReport::default(), "{code}");
        assert_eq!(s.appends().await.len(), 1, "{code}");
    }
}

#[tokio::test]
async fn too_large_for_the_server_is_skipped() {
    let s = Imap::start(builder().fault(Fault::RefuseCommandWithCode {
        text: "03-Jan-2024".into(),
        code: "TOOBIG".into(),
    }))
    .await;
    let report = s
        .import("Archive", mbox(THREE), &Watch::default())
        .await
        .expect("import");
    assert_eq!((report.imported, report.skipped_too_large), (2, 1));
}

#[tokio::test]
async fn not_mail_is_refused_before_any_upload() {
    let s = Imap::start(builder()).await;
    for source in [mbox(JPEG), mbox(b""), emls(&[JPEG]), emls(&[&b""[..]])] {
        let Err(stopped) = s.import("Archive", source, &Watch::default()).await else {
            panic!("imported not mail");
        };
        assert!(matches!(*stopped.error, ImportError::NotMail), "{stopped}");
    }
    assert!(s.appends().await.is_empty());
    // One `.eml` that isn't mail among real ones is counted, not fatal.
    let report = s
        .import("Archive", emls(&[EML[0], JPEG]), &Watch::default())
        .await
        .expect("import");
    assert_eq!((report.imported, report.failed), (1, 1));
}

#[tokio::test]
async fn trash_drafts_and_noselect_folders_are_refused() {
    let s = Imap::start(builder().noselect("Parent").folder("Parent/Child", vec![])).await;
    for folder in ["Trash", "Drafts", "Parent"] {
        let Err(stopped) = s.import(folder, mbox(THREE), &Watch::default()).await else {
            panic!("imported into {folder}");
        };
        assert!(matches!(*stopped.error, ImportError::BadTarget), "{folder}");
    }
    assert!(s.appends().await.is_empty());
}

#[tokio::test]
async fn without_uidplus_it_still_imports() {
    let s = Imap::start(builder().quirk(Quirk::NoUidplus)).await;
    let report = s
        .import("Archive", mbox(THREE), &Watch::default())
        .await
        .expect("import");
    assert_eq!(report.imported, 3);
}

// --- JMAP ---------------------------------------------------------------

#[tokio::test]
async fn jmap_imports_with_received_at_keywords_and_the_mailbox() {
    let server = FakeJmap::builder()
        .mailbox("mb-inbox", "Inbox", Some("inbox"), None)
        .mailbox("mb-trash", "Trash", Some("trash"), None)
        .mailbox("mb-archive", "Archive", None, None)
        .start()
        .await
        .expect("server");
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_jmap_account(
            &NewAccount {
                display_name: "Ann".into(),
                email: USER.into(),
                imap_host: String::new(),
                imap_port: 0,
                imap_security: Security::Tls,
                smtp_host: String::new(),
                smtp_port: 0,
                smtp_security: Security::Tls,
                username: USER.into(),
            },
            &server.base_url(),
        )
        .expect("account");
    let config = ClientConfig {
        timeout: HANG_GUARD,
        extra_roots: vec![server.root_cert_der().to_vec()],
    };
    let mut syncer = JmapSyncer::connect(
        &store,
        &NoListener,
        account,
        &server.base_url(),
        Auth::Bearer("token".into()),
        config,
        SyncConfig::default(),
    )
    .await
    .expect("connect");
    syncer.refresh_mailboxes().await.expect("mailboxes");
    let folder = |name: &str| {
        store
            .list_folders(account)
            .expect("folders")
            .into_iter()
            .find(|f| f.details.display_name == name)
            .expect("folder")
            .id
    };
    let report = import_jmap(
        &mut syncer,
        account,
        folder("Archive"),
        mbox(THREE),
        &Watch::default(),
    )
    .await
    .expect("import");
    assert_eq!(report.imported, 3);
    let calls = server.method_calls("Email/import");
    assert_eq!(calls.len(), 3);
    let ids = server.emails_in("mb-archive");
    assert_eq!(ids.len(), 3);
    let keywords: Vec<Vec<String>> = ids
        .iter()
        .map(|id| sorted(server.email_keywords(id).expect("keywords")))
        .collect();
    assert_eq!(
        keywords,
        vec![
            vec!["$answered".to_string(), "$seen".to_string()],
            vec!["$flagged".to_string()],
            vec![],
        ]
    );
    let dates: Vec<String> = ids
        .iter()
        .map(|id| server.email_received_at(id).expect("date"))
        .collect();
    assert_eq!(
        dates,
        [
            "2024-01-01T10:00:00Z",
            "2024-01-02T10:00:00Z",
            "2024-01-03T10:00:00Z"
        ]
    );
    // The blob is the message with CRLF line ends (RFC 5322 §2.1).
    let raw = server.email_raw(&ids[0]).expect("raw");
    assert!(raw.ends_with(b"\r\n\r\nHello\r\n>From the start\r\n>>From quoted twice\r\n"));

    // Trash is refused, before anything is uploaded.
    let Err(stopped) = import_jmap(
        &mut syncer,
        account,
        folder("Trash"),
        mbox(THREE),
        &Watch::default(),
    )
    .await
    else {
        panic!("imported into Trash");
    };
    assert!(matches!(*stopped.error, ImportError::BadTarget));
    assert_eq!(server.method_calls("Email/import").len(), 3);

    // Archive deleted by another client: the first import is refused for
    // its mailbox, and the run stops.
    assert!(server.remove_mailbox("mb-archive"));
    let Err(stopped) = import_jmap(
        &mut syncer,
        account,
        folder("Archive"),
        emls(&[EML[0]]),
        &Watch::default(),
    )
    .await
    else {
        panic!("imported into a deleted mailbox");
    };
    assert!(matches!(*stopped.error, ImportError::FolderGone));
    assert_eq!(server.method_calls("Email/import").len(), 4);
}
