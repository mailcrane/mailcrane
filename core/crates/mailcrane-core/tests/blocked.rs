//! Blocked senders (#3017) on each account type without a server-side
//! script: the device's block list bins new mail on the next sync, before
//! any notification. The ManageSieve path is in `rules::server`'s tests.

#![allow(clippy::expect_used)] // test helpers may panic

use mailcrane_core::actions::replay;
use mailcrane_core::blocked::{block, BlockKind};
use mailcrane_core::events::NoListener;
use mailcrane_core::rules::apply_new;
use mailcrane_core::sync::{FolderSyncer, JmapSyncer, SyncConfig};
use mailcrane_imap::{save_folders, ImapConfig, ImapSecurity, Secret, Session};
use mailcrane_jmap::{Auth, ClientConfig};
use mailcrane_store::{AccountId, FolderId, NewAccount, Security, Store};
use mailcrane_testkit::{FakeEmail, FakeImap, FakeJmap};
use std::time::Duration;

const USER: &str = "alice@example.org";
const PASSWORD: &str = "s3cret-value";
const NOW: i64 = 1_795_550_400;
const HANG_GUARD: Duration = Duration::from_secs(60);

/// The senders each test delivers, and whether a block of the address
/// `ann@example.org` and the domain `example.net` bins them.
const MAIL: &[(&str, bool)] = &[
    ("Ann <Ann@Example.org>", true),
    ("Joann <joann@example.org>", false),
    ("ann+news@example.org", false),
    // A display name holding the blocked address never counts.
    ("\"ann@example.org\" <eve@evil.example>", false),
    ("a@example.net", true),
    ("B <b@MAIL.example.net>", true),
    ("a@notexample.net", false),
];

fn raw(from: &str, n: usize) -> Vec<u8> {
    format!(
        "From: {from}\r\nTo: alice@example.org\r\nSubject: Mail {n}\r\nMessage-ID: <n{n}@x>\r\n\
         Date: Sat, 19 Dec 2026 10:00:00 +0000\r\n\r\nHi\r\n"
    )
    .into_bytes()
}

/// Reply-To alone never counts.
fn reply_to_only() -> Vec<u8> {
    b"From: eve@evil.example\r\nReply-To: ann@example.org\r\nTo: alice@example.org\r\n\
      Subject: Reply-To\r\nMessage-ID: <r@x>\r\n\r\nHi\r\n"
        .to_vec()
}

fn kept_subjects() -> Vec<String> {
    let mut kept: Vec<String> = MAIL
        .iter()
        .enumerate()
        .filter(|(_, (_, binned))| !binned)
        .map(|(n, _)| format!("Mail {n}"))
        .collect();
    kept.push("Reply-To".into());
    kept.sort();
    kept
}

fn block_both(store: &Store, account: AccountId) {
    for (kind, value) in [
        (BlockKind::Address, "ann@example.org"),
        (BlockKind::Domain, "example.net"),
    ] {
        block(store, account, kind, value, &[], NOW, NOW, &NoListener).expect("block");
    }
}

fn subjects(store: &Store, folder: FolderId) -> Vec<String> {
    let mut v: Vec<String> = store
        .list_messages(folder, 100, 0)
        .expect("list")
        .into_iter()
        .map(|m| m.details.subject)
        .collect();
    v.sort();
    v
}

fn notified(store: &Store, account: AccountId, inbox: FolderId) -> Vec<String> {
    let mut v: Vec<String> = store
        .take_new_mail(account, inbox, USER, 0, NOW, 50)
        .expect("take")
        .into_iter()
        .map(|m| m.subject)
        .collect();
    v.sort();
    v
}

fn role(store: &Store, account: AccountId, role: mailcrane_store::FolderRole) -> FolderId {
    store
        .list_folders(account)
        .expect("folders")
        .into_iter()
        .find(|f| f.details.role == Some(role))
        .map(|f| f.id)
        .expect("folder")
}

async fn imap_session(imap: &FakeImap) -> Session {
    let mut config = ImapConfig::new("localhost", imap.addr().port(), ImapSecurity::ImplicitTls)
        .with_extra_root_cert(imap.root_cert_der().to_vec());
    config.command_timeout = Duration::from_millis(500);
    Session::connect(&config, USER, &Secret::new(PASSWORD))
        .await
        .expect("connects")
}

async fn imap_sync(imap: &FakeImap, store: &Store, account: AccountId, inbox: FolderId) {
    let mut session = imap_session(imap).await;
    {
        let mut syncer = FolderSyncer::new(
            store,
            &mut session,
            &NoListener,
            account,
            SyncConfig::default(),
        );
        syncer.sync_folder(inbox).await.expect("sync");
    }
    apply_new(store, account, NOW, &NoListener).expect("rules");
    replay(store, &mut session, &NoListener, account, NOW + 1)
        .await
        .expect("replay");
    session.logout().await;
}

#[tokio::test]
async fn imap_new_mail_from_a_blocked_sender_goes_to_the_trash() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![])
        .folder("Trash", Vec::new())
        .special_use("Trash", "\\Trash")
        .start()
        .await
        .expect("imap");
    let store = Store::open_in_memory().expect("store");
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
    let mut session = imap_session(&imap).await;
    let listed = session.list_folders().await.expect("list");
    save_folders(&store, account, &listed).expect("save");
    session.logout().await;
    let inbox = role(&store, account, mailcrane_store::FolderRole::Inbox);
    imap_sync(&imap, &store, account, inbox).await;
    assert!(notified(&store, account, inbox).is_empty(), "primed");

    block_both(&store, account);
    for (n, (from, _)) in MAIL.iter().enumerate() {
        imap.mailbox().deliver("INBOX", raw(from, n)).await;
    }
    imap.mailbox().deliver("INBOX", reply_to_only()).await;
    imap_sync(&imap, &store, account, inbox).await;

    assert_eq!(subjects(&store, inbox), kept_subjects());
    assert_eq!(notified(&store, account, inbox), kept_subjects());
    let trash = imap.mailbox().messages("Trash").await;
    assert_eq!(trash.len(), 3, "binned on the server");

    // The same Message-ID delivered again is looked at once only: it was
    // binned already and isn't binned or notified again.
    imap.mailbox().deliver("INBOX", raw(MAIL[0].0, 0)).await;
    imap_sync(&imap, &store, account, inbox).await;
    assert_eq!(imap.mailbox().messages("Trash").await.len(), 3);
}

/// The address in a From header value, as JMAP's `from` gives it.
fn bare(from: &str) -> &str {
    from.rsplit_once('<')
        .and_then(|(_, rest)| rest.strip_suffix('>'))
        .unwrap_or(from)
}

fn jmap_email(id: &str, from: &str, raw: Vec<u8>, subject: &str) -> FakeEmail {
    FakeEmail {
        id: id.into(),
        mailbox_id: "mb-inbox".into(),
        received_at: "2026-12-19T10:00:00Z".into(),
        subject: subject.into(),
        from: bare(from).into(),
        seen: false,
        raw: String::from_utf8(raw).expect("utf-8"),
    }
}

#[tokio::test]
async fn jmap_new_mail_from_a_blocked_sender_goes_to_the_trash() {
    let server = FakeJmap::builder().start().await.expect("server");
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_jmap_account(
            &NewAccount {
                display_name: "Alice".into(),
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
    let mut j = JmapSyncer::connect(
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
    let inbox = j
        .refresh_mailboxes()
        .await
        .expect("mailboxes")
        .expect("inbox");
    j.sync_folder(inbox).await.expect("sync");
    assert!(notified(&store, account, inbox).is_empty(), "primed");

    block_both(&store, account);
    for (n, (from, _)) in MAIL.iter().enumerate() {
        server.deliver(jmap_email(
            &format!("e{n}"),
            from,
            raw(from, n),
            &format!("Mail {n}"),
        ));
    }
    server.deliver(jmap_email(
        "r",
        "eve@evil.example",
        reply_to_only(),
        "Reply-To",
    ));
    j.sync_folder(inbox).await.expect("sync");
    apply_new(&store, account, NOW, &NoListener).expect("rules");
    j.replay_actions(NOW + 1).await.expect("replay");

    assert_eq!(subjects(&store, inbox), kept_subjects());
    assert_eq!(notified(&store, account, inbox), kept_subjects());
    for (n, (_, binned)) in MAIL.iter().enumerate() {
        let boxes = server
            .email_mailboxes(&format!("e{n}"))
            .expect("on the server");
        assert_eq!(boxes == ["mb-trash"], *binned, "e{n}: {boxes:?}");
    }
}
