use super::*;
use crate::messages::get_message;
use mailcrane_store::{Flags, FolderId, NewAccount, NewFolder, NewMessageHeader, Security};

const DATE: i64 = 1_796_300_000;

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/mime/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(path).expect("fixture")
}

/// A database with one account (bob@example.com) and its inbox.
fn setup() -> (tempfile::TempDir, String, i64, FolderId) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("m.db").to_string_lossy().into_owned();
    let store = Store::open(&path).expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Bob".into(),
            email: "bob@example.com".into(),
            imap_host: "imap.example.com".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.com".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: "bob@example.com".into(),
        })
        .expect("account");
    let folder = store
        .upsert_folder(&NewFolder {
            account_id: account,
            remote_name: "INBOX".into(),
            display_name: "Inbox".into(),
            delimiter: Some("/".into()),
            role: None,
            uidvalidity: None,
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("folder");
    (dir, path, account.0, folder)
}

fn deliver(path: &str, folder: FolderId, raw: &[u8]) -> i64 {
    let store = Store::open(path).expect("store");
    let id = store
        .upsert_message_header(&NewMessageHeader {
            folder_id: folder,
            uid: 1,
            message_id_header: Some("mdn-request@example.org".into()),
            in_reply_to: None,
            references_json: "[]".into(),
            thread_id: None,
            subject: "Please confirm".into(),
            from_name: None,
            from_addr: Some("ann@example.org".into()),
            to_json: "[]".into(),
            cc_json: "[]".into(),
            date: DATE,
            internal_date: DATE,
            size: raw.len() as i64,
            flags: Flags::default(),
            keywords_json: "[]".into(),
            has_attachments: false,
            snippet: String::new(),
            attachment_names: None,
        })
        .expect("header");
    assert!(store.store_body(id, raw, DATE).expect("body"));
    id.0
}

fn offer(path: &str, message: i64) -> Option<ReceiptRequest> {
    get_message(path.to_owned(), message, false)
        .expect("message")
        .receipt_request
}

#[test]
fn the_reader_offers_a_receipt_until_it_is_sent() {
    let (_dir, path, account, folder) = setup();
    let m = deliver(&path, folder, &fixture("mdn-request.eml"));
    assert_eq!(
        offer(&path, m),
        Some(ReceiptRequest {
            send_to: "Ann@example.org".into()
        })
    );
    // Opening it sent nothing.
    let store = Store::open(&path).expect("store");
    assert!(store
        .list_outbox(AccountId(account))
        .expect("outbox")
        .is_empty());

    send_read_receipt(path.clone(), m).expect("sent");
    assert_eq!(offer(&path, m), None);
    assert_eq!(
        send_read_receipt(path.clone(), m),
        Err(ReceiptFailure::NotAsked)
    );
    assert_eq!(
        store.list_outbox(AccountId(account)).expect("outbox").len(),
        1
    );
}

/// #2561: no receipt is offered to an address holding a control or other
/// hidden character, so the row never shows one: the core reads
/// `Disposition-Notification-To` and `Return-Path` through
/// `parse_address_list`, which refuses it. `send_to` still goes through
/// `address_line`, so a later change there can't show a clean look-alike.
#[test]
fn no_receipt_is_offered_to_an_address_with_a_hidden_character() {
    for hidden in ["\u{1b}", "\u{200b}", "\u{202e}"] {
        let (_dir, path, _account, folder) = setup();
        let forged = format!("<ann@compa{hidden}ny.example.org>");
        let raw = String::from_utf8(fixture("mdn-request.eml"))
            .expect("utf-8")
            .replace("<Ann@Example.ORG>", &forged)
            .replace("<Ann@example.org>", &forged);
        let m = deliver(&path, folder, raw.as_bytes());
        assert_eq!(offer(&path, m), None, "{hidden:?}");
    }
    assert_eq!(
        address_line("ann@compa\u{1b}ny.example.org"),
        "ann@compa\u{FFFD}ny.example.org"
    );
}

#[test]
fn dont_send_sends_nothing_and_stops_asking() {
    let (_dir, path, account, folder) = setup();
    let m = deliver(&path, folder, &fixture("mdn-request.eml"));
    decline_read_receipt(path.clone(), m).expect("declined");
    assert_eq!(offer(&path, m), None);
    let store = Store::open(&path).expect("store");
    assert!(store
        .list_outbox(AccountId(account))
        .expect("outbox")
        .is_empty());
    assert_eq!(
        decline_read_receipt(path.clone(), m),
        Err(ReceiptFailure::NotAsked)
    );
    assert_eq!(send_read_receipt(path, 999), Err(ReceiptFailure::NotFound));
}

#[test]
fn never_hides_the_offer() {
    let (_dir, path, account, folder) = setup();
    let m = deliver(&path, folder, &fixture("mdn-request.eml"));
    assert_eq!(
        get_read_receipt_policy(path.clone(), account),
        Ok(ReceiptPolicy::Ask)
    );
    set_read_receipt_policy(path.clone(), account, ReceiptPolicy::Never).expect("set");
    assert_eq!(
        get_read_receipt_policy(path.clone(), account),
        Ok(ReceiptPolicy::Never)
    );
    assert_eq!(offer(&path, m), None);
    assert_eq!(
        get_read_receipt_policy(path.clone(), 999),
        Err(SettingsFailure::NotFound)
    );
    assert_eq!(
        set_read_receipt_policy(path, 999, ReceiptPolicy::Ask),
        Err(SettingsFailure::NotFound)
    );
}
