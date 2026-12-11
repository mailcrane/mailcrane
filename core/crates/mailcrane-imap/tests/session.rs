//! Connecting, logging in and listing folders against the testkit's fake
//! IMAP server. Never a real mailbox.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use mailcrane_imap::{
    save_folders, ImapAuth, ImapConfig, ImapError, ImapSecurity, SearchKey, Secret, Session,
    SEARCH_WINDOW,
};
use mailcrane_store::{FolderRole, NewAccount, NewFolder, Security, Store};
use mailcrane_testkit::{FakeImap, Fault, Quirk};
use std::time::Duration;

const USER: &str = "alice@example.org";
const PASSWORD: &str = "s3cret-value";
const BOTH: [ImapSecurity; 2] = [ImapSecurity::ImplicitTls, ImapSecurity::StartTls];
/// Each connect's and command's limit, only a hang guard: a busy machine (a
/// Gradle build, disk or memory pressure) can stall the fake server for
/// seconds, and a short limit would fail the test for that alone (#409).
/// The tests that check a timeout fires set their own short one.
const HANG_GUARD: Duration = Duration::from_secs(60);

/// The fake server's port for `security`: implicit TLS and STARTTLS are
/// separate ports, as on a real server.
fn port(imap: &FakeImap, security: ImapSecurity) -> u16 {
    match security {
        ImapSecurity::ImplicitTls => imap.addr().port(),
        ImapSecurity::StartTls => imap.starttls_addr().port(),
    }
}

fn config(imap: &FakeImap, security: ImapSecurity) -> ImapConfig {
    let mut config = ImapConfig::new("localhost", port(imap, security), security)
        .with_extra_root_cert(imap.root_cert_der().to_vec());
    config.command_timeout = HANG_GUARD;
    config.connect_timeout = HANG_GUARD;
    config
}

async fn fake(faults: &[Fault], quirks: &[Quirk]) -> FakeImap {
    let mut builder = FakeImap::builder().user(USER, PASSWORD);
    for fault in faults {
        builder = builder.fault(fault.clone());
    }
    for quirk in quirks {
        builder = builder.quirk(*quirk);
    }
    builder.start().await.expect("fake imap starts")
}

async fn connect(config: &ImapConfig, password: &str) -> Result<Session, ImapError> {
    // Any hang is a failure: the client's own timeouts must fire first.
    tokio::time::timeout(
        2 * HANG_GUARD,
        Session::connect(config, USER, &Secret::new(password)),
    )
    .await
    .expect("connect must not hang")
}

fn credentials_sent(commands: &[String]) -> bool {
    commands.iter().any(|c| c == "LOGIN" || c == "AUTHENTICATE")
}

#[tokio::test]
async fn logs_in_over_implicit_tls_and_starttls() {
    for security in BOTH {
        let imap = fake(&[], &[]).await;
        let mut session = connect(&config(&imap, security), PASSWORD)
            .await
            .expect("logged in");
        assert!(session.capabilities().iter().any(|c| c == "AUTH=PLAIN"));
        // After STARTTLS the pre-TLS capabilities are gone.
        assert!(!session
            .capabilities()
            .iter()
            .any(|c| c == "STARTTLS" || c == "LOGINDISABLED"));
        let folders = session.list_folders().await.expect("list");
        assert!(folders.iter().any(|f| f.role == Some(FolderRole::Inbox)));
        session.logout().await;

        let commands = imap.received_commands().await;
        if security == ImapSecurity::StartTls {
            // Only CAPABILITY and STARTTLS before TLS; AUTHENTICATE after.
            let starttls = commands.iter().position(|c| c == "STARTTLS");
            let auth = commands.iter().position(|c| c == "AUTHENTICATE");
            assert!(
                matches!((starttls, auth), (Some(s), Some(a)) if s < a),
                "{commands:?}"
            );
            assert_eq!(commands.first().map(String::as_str), Some("CAPABILITY"));
        }
    }
}

#[tokio::test]
async fn no_starttls_is_an_error_and_no_credentials_are_sent() {
    let imap = fake(&[Fault::NoStartTls], &[]).await;
    let result = connect(&config(&imap, ImapSecurity::StartTls), PASSWORD).await;
    assert!(
        matches!(result, Err(ImapError::StartTlsNotOffered)),
        "{result:?}"
    );
    let commands = imap.received_commands().await;
    assert!(!credentials_sent(&commands), "{commands:?}");
    assert_eq!(commands, ["CAPABILITY"]);
}

#[tokio::test]
async fn untrusted_certificate_is_a_tls_failure() {
    for security in BOTH {
        let imap = fake(&[], &[]).await;
        // The same server, without trusting the testkit's root.
        let mut config = ImapConfig::new("localhost", port(&imap, security), security);
        config.command_timeout = HANG_GUARD;
        let result = connect(&config, PASSWORD).await;
        assert!(matches!(result, Err(ImapError::TlsFailure)), "{result:?}");
        assert!(!credentials_sent(&imap.received_commands().await));
    }
}

#[tokio::test]
async fn wrong_password_is_auth_failed() {
    for security in BOTH {
        let imap = fake(&[], &[]).await;
        let result = connect(&config(&imap, security), "wrong-password").await;
        assert!(matches!(result, Err(ImapError::AuthFailed)), "{result:?}");

        // A bare NO, no response code: proves nothing alone (#766).
        let imap = fake(&[Fault::RejectLogin], &[]).await;
        let result = connect(&config(&imap, security), PASSWORD).await;
        assert!(matches!(result, Err(ImapError::AuthRejected)), "{result:?}");

        // RFC 5530 §3 codes.
        for (code, want) in [
            ("EXPIRED", "AuthFailed"),
            ("UNAVAILABLE", "LoginUnavailable"),
            ("AUTHORIZATIONFAILED", "AccountRefused"),
            ("CONTACTADMIN", "AccountRefused"),
        ] {
            let imap = fake(&[Fault::RejectLoginWith(code.into())], &[]).await;
            let result = connect(&config(&imap, security), PASSWORD).await;
            assert_eq!(result.err().map(|e| e.name()), Some(want), "{code}");
        }
    }
}

#[tokio::test]
async fn invalid_credentials_are_refused_before_connecting() {
    let imap = fake(&[], &[]).await;
    for password in ["", "a\r\nA1 LOGOUT", "nul\0byte"] {
        let result = connect(&config(&imap, ImapSecurity::ImplicitTls), password).await;
        assert!(matches!(result, Err(ImapError::InvalidInput)), "{result:?}");
    }
    assert!(imap.received_commands().await.is_empty());
}

#[tokio::test]
async fn hostile_servers_give_errors_not_panics_or_hangs() {
    for security in BOTH {
        let imap = fake(&[Fault::DropMidResponse], &[]).await;
        let result = connect(&config(&imap, security), PASSWORD).await;
        assert!(
            matches!(result, Err(ImapError::ConnectionClosed)),
            "{security:?}: {result:?}"
        );

        let imap = fake(&[Fault::MalformedResponse], &[]).await;
        let result = connect(&config(&imap, security), PASSWORD).await;
        assert!(
            matches!(result, Err(ImapError::Protocol)),
            "{security:?}: {result:?}"
        );

        // The server stalls for the whole hang guard; the client's own
        // short command limit must end the wait long before that.
        let imap = fake(&[Fault::Delay(HANG_GUARD)], &[]).await;
        let mut short = config(&imap, security);
        short.command_timeout = Duration::from_millis(500);
        let started = std::time::Instant::now();
        let result = connect(&short, PASSWORD).await;
        assert!(
            matches!(result, Err(ImapError::Timeout)),
            "{security:?}: {result:?}"
        );
        assert!(started.elapsed() < HANG_GUARD);
    }
}

#[tokio::test]
async fn connection_refused_is_cannot_connect() {
    let imap = fake(&[], &[]).await;
    let port = imap.addr().port();
    imap.shutdown().await;
    drop(imap);
    // Give the listener a moment to close.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let config = ImapConfig::new("localhost", port, ImapSecurity::ImplicitTls);
    let result = connect(&config, PASSWORD).await;
    assert!(result.is_err(), "{result:?}");
}

fn account() -> NewAccount {
    NewAccount {
        display_name: "Alice".into(),
        email: USER.into(),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: USER.into(),
    }
}

/// A server with a nested folder, a non-ASCII (modified UTF-7) name, and
/// folders whose SPECIAL-USE attributes disagree with their names.
async fn folder_server(quirks: &[Quirk]) -> FakeImap {
    let mut builder = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", Vec::new())
        .folder("Projects", Vec::new())
        .folder("Projects/Crane", Vec::new())
        // "Reçus"
        .folder("Re&AOc-us", Vec::new())
        // "Entwürfe" (German for drafts)
        .folder("Entw&APw-rfe", Vec::new())
        .folder("Sent Items", Vec::new())
        .folder("Trash", Vec::new())
        .folder("Junk", Vec::new())
        .folder("Old Spam", Vec::new())
        .special_use("Entw&APw-rfe", "\\Drafts")
        .special_use("Sent Items", "\\Sent")
        .special_use("Trash", "\\Trash")
        .special_use("Old Spam", "\\Junk");
    for quirk in quirks {
        builder = builder.quirk(*quirk);
    }
    builder.start().await.expect("fake imap starts")
}

async fn listed_and_saved(
    quirks: &[Quirk],
    security: ImapSecurity,
) -> Vec<(String, String, Option<FolderRole>)> {
    let imap = folder_server(quirks).await;
    let mut session = connect(&config(&imap, security), PASSWORD)
        .await
        .expect("logged in");
    let folders = session.list_folders().await.expect("list");
    session.logout().await;

    let store = Store::open_in_memory().expect("store");
    let account = store.insert_account(&account()).expect("account");
    let ids = save_folders(&store, account, &folders).expect("saved");
    assert_eq!(ids.len(), folders.len());
    let saved = store.list_folders(account).expect("list saved");
    assert!(saved
        .iter()
        .all(|f| f.details.delimiter.as_deref() == Some("/")));
    saved
        .into_iter()
        .map(|f| {
            (
                f.details.remote_name,
                f.details.display_name,
                f.details.role,
            )
        })
        .collect()
}

#[tokio::test]
async fn folders_with_special_use_reach_the_store() {
    for security in BOTH {
        let saved = listed_and_saved(&[], security).await;
        let expected = vec![
            ("Entw&APw-rfe", "Entw\u{fc}rfe", Some(FolderRole::Drafts)),
            ("INBOX", "INBOX", Some(FolderRole::Inbox)),
            ("Junk", "Junk", None),
            ("Old Spam", "Old Spam", Some(FolderRole::Spam)),
            ("Projects", "Projects", None),
            ("Projects/Crane", "Projects/Crane", None),
            ("Re&AOc-us", "Re\u{e7}us", None),
            ("Sent Items", "Sent Items", Some(FolderRole::Sent)),
            ("Trash", "Trash", Some(FolderRole::Trash)),
        ];
        let expected: Vec<(String, String, Option<FolderRole>)> = expected
            .into_iter()
            .map(|(r, d, role)| (r.to_string(), d.to_string(), role))
            .collect();
        assert_eq!(saved, expected, "{security:?}");
    }
}

#[tokio::test]
async fn folders_without_special_use_fall_back_to_names() {
    let saved = listed_and_saved(&[Quirk::NoSpecialUse], ImapSecurity::ImplicitTls).await;
    let expected = vec![
        // No attribute and not an English name: no role.
        ("Entw&APw-rfe", "Entw\u{fc}rfe", None),
        ("INBOX", "INBOX", Some(FolderRole::Inbox)),
        ("Junk", "Junk", Some(FolderRole::Spam)),
        ("Old Spam", "Old Spam", None),
        ("Projects", "Projects", None),
        ("Projects/Crane", "Projects/Crane", None),
        ("Re&AOc-us", "Re\u{e7}us", None),
        ("Sent Items", "Sent Items", Some(FolderRole::Sent)),
        ("Trash", "Trash", Some(FolderRole::Trash)),
    ];
    let expected: Vec<(String, String, Option<FolderRole>)> = expected
        .into_iter()
        .map(|(r, d, role)| (r.to_string(), d.to_string(), role))
        .collect();
    assert_eq!(saved, expected);
}

#[tokio::test]
async fn saving_again_keeps_sync_state() {
    let imap = folder_server(&[]).await;
    let mut session = connect(&config(&imap, ImapSecurity::ImplicitTls), PASSWORD)
        .await
        .expect("logged in");
    let folders = session.list_folders().await.expect("list");
    session.logout().await;

    let store = Store::open_in_memory().expect("store");
    let account = store.insert_account(&account()).expect("account");
    store
        .upsert_folder(&NewFolder {
            account_id: account,
            remote_name: "INBOX".into(),
            display_name: "INBOX".into(),
            delimiter: Some("/".into()),
            role: None,
            uidvalidity: Some(42),
            uidnext: Some(7),
            highestmodseq: Some(99),
            is_subscribed: false,
            selectable: true,
            virtual_role: None,
        })
        .expect("seed");
    save_folders(&store, account, &folders).expect("saved");
    save_folders(&store, account, &folders).expect("saved twice");
    let saved = store.list_folders(account).expect("list saved");
    assert_eq!(saved.len(), folders.len());
    let inbox = saved
        .iter()
        .find(|f| f.details.remote_name == "INBOX")
        .expect("inbox");
    assert_eq!(inbox.details.role, Some(FolderRole::Inbox));
    assert_eq!(inbox.details.uidvalidity, Some(42));
    assert_eq!(inbox.details.uidnext, Some(7));
    assert_eq!(inbox.details.highestmodseq, Some(99));
    assert!(!inbox.details.is_subscribed);
}

fn raw_messages(count: usize) -> Vec<Vec<u8>> {
    (1..=count)
        .map(|n| format!("Subject: Message {n}\r\n\r\nBody {n}\r\n").into_bytes())
        .collect()
}

async fn fake_with_messages(count: usize, faults: &[Fault]) -> FakeImap {
    let mut builder = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", raw_messages(count));
    for fault in faults {
        builder = builder.fault(fault.clone());
    }
    builder.start().await.expect("fake imap starts")
}

#[tokio::test]
async fn fetch_select_reports_uidvalidity_and_uidnext() {
    let imap = fake_with_messages(3, &[]).await;
    let mut session = connect(&config(&imap, ImapSecurity::ImplicitTls), PASSWORD)
        .await
        .expect("logged in");
    let info = session.select("INBOX").await.expect("selects");
    assert_eq!((info.exists, info.uidvalidity, info.uidnext), (3, 1, 4));
    // A folder that does not exist is an error, not a panic.
    assert!(matches!(
        session.select("Nope").await,
        Err(ImapError::CommandFailed)
    ));
}

#[tokio::test]
async fn fetch_search_range_and_headers() {
    let imap = fake_with_messages(5, &[]).await;
    let mut session = connect(&config(&imap, ImapSecurity::ImplicitTls), PASSWORD)
        .await
        .expect("logged in");
    let info = session.select("INBOX").await.expect("selects");
    assert_eq!(
        session
            .uid_search_newest_scan(info.exists, 2, 4, &[], usize::MAX)
            .await
            .expect("search")
            .uids,
        [4, 3, 2]
    );
    assert_eq!(
        session
            .uid_search_newest_scan(info.exists, 1, 5, &[], 2)
            .await
            .expect("newest two")
            .uids,
        [5, 4]
    );
    assert!(session
        .uid_search_newest_scan(info.exists, 9, 5, &[], usize::MAX)
        .await
        .expect("empty")
        .uids
        .is_empty());

    let fetched = session.uid_fetch_headers(&[1, 5]).await.expect("fetch");
    assert!(fetched.skipped.is_empty());
    let uids: Vec<_> = fetched.messages.iter().filter_map(|m| m.uid).collect();
    assert_eq!(uids, [1, 5]);
    let first = fetched.messages.first().expect("one");
    assert!(first.envelope.is_some());
    assert_eq!(first.has_attachment, Some(false));
    assert!(first.body.is_none());
}

#[tokio::test]
async fn fetch_malformed_envelope_is_reported_by_uid_and_others_are_kept() {
    let imap = fake_with_messages(3, &[]).await;
    imap.mailbox().corrupt_envelope("INBOX", 2).await;
    let mut session = connect(&config(&imap, ImapSecurity::ImplicitTls), PASSWORD)
        .await
        .expect("logged in");
    session.select("INBOX").await.expect("selects");
    let fetched = session.uid_fetch_headers(&[1, 2, 3]).await.expect("fetch");
    assert_eq!(fetched.skipped, [Some(2)]);
    let uids: Vec<_> = fetched.messages.iter().filter_map(|m| m.uid).collect();
    assert_eq!(uids, [1, 3]);
}

#[tokio::test]
async fn fetch_body_returns_the_raw_message_and_leaves_flags_alone() {
    let imap = fake_with_messages(2, &[]).await;
    let mut session = connect(&config(&imap, ImapSecurity::ImplicitTls), PASSWORD)
        .await
        .expect("logged in");
    session.select("INBOX").await.expect("selects");
    let body = session.uid_fetch_body(2).await.expect("fetch");
    assert_eq!(body, raw_messages(2).get(1).cloned());
    assert_eq!(session.uid_fetch_body(99).await.expect("none"), None);
    assert_eq!(imap.mailbox().flags("INBOX", 2).await, Some(Vec::new()));
}

#[tokio::test]
async fn fetch_on_a_dropped_connection_is_an_error_not_a_hang() {
    let imap = fake_with_messages(3, &[Fault::DropAfterCommands(5)]).await;
    let mut session = connect(&config(&imap, ImapSecurity::ImplicitTls), PASSWORD)
        .await
        .expect("logged in");
    session.select("INBOX").await.expect("selects");
    let result = tokio::time::timeout(2 * HANG_GUARD, session.uid_fetch_headers(&[1]))
        .await
        .expect("must not hang");
    assert!(result.is_err());
}

#[tokio::test]
async fn uid_search_newest_scan_works_in_windows_that_fit_the_line_limit() {
    // Two full windows and a bit: one `* SEARCH` line for all of them would
    // be longer than the 64 KiB line limit if UIDs were long; here it is
    // the window count that's checked.
    let count = usize::try_from(SEARCH_WINDOW).expect("fits") * 2 + 10;
    let imap = fake_with_messages(count, &[]).await;
    let mut session = connect(&config(&imap, ImapSecurity::ImplicitTls), PASSWORD)
        .await
        .expect("logged in");
    let info = session.select("INBOX").await.expect("selects");
    let top = u32::try_from(count).expect("fits");

    let all = session
        .uid_search_newest_scan(info.exists, 1, top, &[], usize::MAX)
        .await
        .expect("search all")
        .uids;
    assert_eq!(all.len(), count);
    assert_eq!(all.first(), Some(&top));
    assert_eq!(all.last(), Some(&1));
    assert!(
        all.windows(2).all(|w| w[0] > w[1]),
        "newest first, no repeats"
    );
    let searches = |cmds: &[String]| cmds.iter().filter(|c| *c == "UID SEARCH").count();
    assert_eq!(searches(&imap.received_commands().await), 3);

    // The newest 5: one window, one round trip.
    let before = searches(&imap.received_commands().await);
    let newest = session
        .uid_search_newest_scan(info.exists, 1, top, &[], 5)
        .await
        .expect("newest")
        .uids;
    assert_eq!(newest, (top - 4..=top).rev().collect::<Vec<_>>());
    assert_eq!(searches(&imap.received_commands().await), before + 1);

    // A range in the newest window: the scan stops below it.
    let before = searches(&imap.received_commands().await);
    let range = session
        .uid_search_newest_scan(info.exists, top - 20, top - 10, &[], usize::MAX)
        .await
        .expect("range")
        .uids;
    assert_eq!(range, (top - 20..=top - 10).rev().collect::<Vec<_>>());
    assert_eq!(searches(&imap.received_commands().await), before + 1);

    // With keys: CHARSET first, then the window, then the keys.
    let found = session
        .uid_search_newest_scan(
            info.exists,
            1,
            u32::MAX,
            &[SearchKey::Text(top.to_string())],
            usize::MAX,
        )
        .await
        .expect("keyed search")
        .uids;
    assert_eq!(found, [top]);
}

#[tokio::test]
async fn select_reusing_skips_a_repeat_select_and_noop_works() {
    // Issue #294: a reused connection opening several messages in one folder
    // selects it once.
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![b"Subject: a\r\n\r\nA\r\n".to_vec()])
        .folder("Archive", Vec::new())
        .start()
        .await
        .expect("fake imap starts");
    let mut session = connect(&config(&imap, ImapSecurity::ImplicitTls), PASSWORD)
        .await
        .expect("connects");
    let first = session.select_reusing("INBOX").await.expect("select");
    let again = session.select_reusing("INBOX").await.expect("reuse");
    assert_eq!(first, again);
    assert_eq!(imap.selected_folders().await, ["INBOX"]);
    // Another folder is selected for real, and so is INBOX after it.
    session.select_reusing("Archive").await.expect("archive");
    session.select_reusing("INBOX").await.expect("inbox again");
    assert_eq!(imap.selected_folders().await, ["INBOX", "Archive", "INBOX"]);
    // A plain select always asks the server.
    session.select("INBOX").await.expect("select");
    assert_eq!(imap.selected_folders().await.len(), 4);
    session.noop().await.expect("noop");
    assert!(imap.received_commands().await.iter().any(|c| c == "NOOP"));
    session.logout().await;
}

#[tokio::test]
async fn a_refused_select_leaves_nothing_selected() {
    // #1107 review: after a refused SELECT no folder is selected (RFC 9051
    // §6.3.2), so a later select_reusing of the old folder must send SELECT
    // again rather than trust the cache.
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![b"Subject: a\r\n\r\nA\r\n".to_vec()])
        .folder("Archive", Vec::new())
        .fault(Fault::RefuseCommand {
            folder: None,
            text: "Archive".into(),
        })
        .start()
        .await
        .expect("fake imap starts");
    let mut session = connect(&config(&imap, ImapSecurity::ImplicitTls), PASSWORD)
        .await
        .expect("connects");
    session.select_reusing("INBOX").await.expect("select");
    assert!(session.select("Archive").await.is_err(), "refused");
    assert_eq!(session.selected_info(), None);
    session.select_reusing("INBOX").await.expect("inbox again");
    assert_eq!(imap.selected_folders().await, ["INBOX", "INBOX"]);
    session.logout().await;
}

#[tokio::test]
async fn xoauth2_logs_in_with_the_token_and_refuses_a_wrong_one() {
    // M3-02: Gmail's XOAUTH2. A refused token gets Google's `+` with an
    // error, answered with an empty line, then `NO`.
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .xoauth2_token("ya29.good-token")
        .start()
        .await
        .expect("fake imap");
    let config = config(&imap, ImapSecurity::ImplicitTls);
    let good = ImapAuth::XOAuth2(Secret::new("ya29.good-token"));
    let session = Session::connect_auth(&config, USER, &good)
        .await
        .expect("logged in");
    session.logout().await;

    let bad = ImapAuth::XOAuth2(Secret::new("ya29.expired"));
    let err = Session::connect_auth(&config, USER, &bad).await.err();
    assert!(matches!(err, Some(ImapError::AuthFailed)), "{err:?}");
}

#[tokio::test]
async fn xoauth2_needs_the_server_to_offer_it() {
    let imap = fake(&[], &[]).await;
    let config = config(&imap, ImapSecurity::ImplicitTls);
    let token = ImapAuth::XOAuth2(Secret::new("ya29.token"));
    let err = Session::connect_auth(&config, USER, &token).await.err();
    // No usable mechanism isn't a rejection of the credentials (#802 review).
    assert!(matches!(err, Some(ImapError::AuthRejected)), "{err:?}");
}

#[tokio::test]
async fn a_refused_fetch_is_that_command_not_the_login() {
    // #814 (rule 72): a NO to one command after login is CommandFailed, never an
    // account-level auth state (#802 classifies RFC 5530 codes at login only).
    let imap = fake(
        &[Fault::RefuseCommand {
            folder: None,
            text: "FETCH".into(),
        }],
        &[],
    )
    .await;
    let mut session = connect(&config(&imap, ImapSecurity::ImplicitTls), PASSWORD)
        .await
        .expect("login works");
    session.select("INBOX").await.expect("select");
    let err = session
        .uid_fetch_flags(1, 10, None)
        .await
        .expect_err("refused");
    assert!(matches!(err, ImapError::CommandFailed), "{err:?}");
}

async fn two_folders(faults: &[Fault]) -> FakeImap {
    let mut builder = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![b"Subject: a\r\n\r\nA\r\n".to_vec()])
        .folder("Archive", vec![b"Subject: b\r\n\r\nB\r\n".to_vec()]);
    for fault in faults {
        builder = builder.fault(fault.clone());
    }
    builder.start().await.expect("fake imap starts")
}

/// #1129: `in_folder` selects the folder it left again on every exit: after work that errs, the
/// error is work's and INBOX is selected again, and nothing ran in Archive after it.
#[tokio::test]
async fn in_folder_comes_back_after_work_that_fails() {
    let imap = two_folders(&[]).await;
    let mut session = connect(&config(&imap, ImapSecurity::ImplicitTls), PASSWORD)
        .await
        .expect("connects");
    session.select("INBOX").await.expect("select");
    let result: Result<(), ImapError> = session
        .in_folder("Archive", async |s, info| {
            assert_eq!(s.selected_folder(), Some("Archive"));
            assert_eq!(info.exists, 1);
            Err(ImapError::CommandFailed)
        })
        .await;
    assert!(
        matches!(result, Err(ImapError::CommandFailed)),
        "work's error"
    );
    assert_eq!(session.selected_folder(), Some("INBOX"));
    assert_eq!(imap.selected_folders().await, ["INBOX", "Archive", "INBOX"]);
    session.logout().await;
}

/// #1129: when the folder it left can't be selected again, nothing counts as selected and
/// `in_folder` errs, so a caller can't go on as if it were still there. A failed SELECT leaves
/// no folder selected either (RFC 9051 §6.3.2).
#[tokio::test]
async fn in_folder_leaves_nothing_selected_when_it_cant_come_back() {
    // While Archive is selected, any command naming INBOX is refused.
    let imap = two_folders(&[Fault::RefuseCommand {
        folder: Some("Archive".into()),
        text: "INBOX".into(),
    }])
    .await;
    let mut session = connect(&config(&imap, ImapSecurity::ImplicitTls), PASSWORD)
        .await
        .expect("connects");
    session.select("INBOX").await.expect("select");
    let result: Result<u32, ImapError> = session
        .in_folder("Archive", async |_, info| Ok(info.exists))
        .await;
    assert!(result.is_err(), "the way back failed: {result:?}");
    assert_eq!(
        session.selected_folder(),
        None,
        "nothing counts as selected"
    );

    session.select("Archive").await.expect("archive");
    assert!(session.select("INBOX").await.is_err());
    assert_eq!(
        session.selected_folder(),
        None,
        "a failed SELECT leaves none"
    );
    session.logout().await;
}
