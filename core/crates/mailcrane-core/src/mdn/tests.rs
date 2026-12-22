use super::*;
use mailcrane_store::{
    Flags, NewAccount, NewFolder, NewMessageHeader, OpKind, OutboxState, Security, SentCopy,
};

const NOW: i64 = 1_796_300_000;

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/mime/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(path).expect("fixture")
}

/// The fixture `mdn-request.eml` with `from` replaced by `to`.
fn changed(from: &str, to: &str) -> Vec<u8> {
    let raw = String::from_utf8(fixture("mdn-request.eml")).expect("utf-8");
    assert!(raw.contains(from), "{from} in the fixture");
    raw.replacen(from, to, 1).into_bytes()
}

struct Setup {
    store: Store,
    account: AccountId,
    folder: FolderId,
}

impl Setup {
    fn new(role: Option<FolderRole>) -> Self {
        let store = Store::open_in_memory().expect("store");
        let account = store
            .insert_account(&NewAccount {
                display_name: "Bob".into(),
                email: "bob@example.com".into(),
                imap_host: "localhost".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "localhost".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: "bob@example.com".into(),
            })
            .expect("account");
        let folder = store
            .upsert_folder(&NewFolder {
                account_id: account,
                remote_name: "INBOX".into(),
                display_name: "INBOX".into(),
                delimiter: Some("/".into()),
                role,
                uidvalidity: Some(1),
                uidnext: Some(2),
                highestmodseq: None,
                is_subscribed: true,
                selectable: true,
                virtual_role: None,
            })
            .expect("folder");
        Self {
            store,
            account,
            folder,
        }
    }

    fn deliver_with(&self, raw: &[u8], keywords_json: &str) -> MessageId {
        let id = self
            .store
            .upsert_message_header(&NewMessageHeader {
                folder_id: self.folder,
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
                date: NOW,
                internal_date: NOW,
                size: raw.len() as i64,
                flags: Flags::default(),
                keywords_json: keywords_json.into(),
                has_attachments: false,
                snippet: String::new(),
                attachment_names: None,
            })
            .expect("message");
        assert!(self.store.store_body(id, raw, NOW).expect("body"));
        id
    }

    fn deliver(&self, raw: &[u8]) -> MessageId {
        self.deliver_with(raw, "[]")
    }

    fn offer(&self, id: MessageId) -> Option<ReceiptRequest> {
        receipt_request(&self.store, id).expect("store")
    }

    fn mdn_ops(&self) -> usize {
        self.store
            .pending_ops(self.account)
            .expect("ops")
            .iter()
            .filter(|o| o.kind == OpKind::MarkMdnSent)
            .count()
    }
}

#[test]
fn a_request_that_meets_every_rule_is_offered() {
    let s = Setup::new(None);
    let m = s.deliver(&fixture("mdn-request.eml"));
    let offer = s.offer(m).expect("offered");
    assert_eq!(offer.send_to, "Ann@example.org");
}

#[test]
fn a_rule_that_fails_means_no_offer() {
    // RFC 8098 §2.1: more than one address, or more than one field.
    for name in [
        "mdn-request-two-addresses.eml",
        "mdn-request-two-fields.eml",
    ] {
        let s = Setup::new(None);
        let m = s.deliver(&fixture(name));
        assert_eq!(s.offer(m), None, "{name}");
    }
    let cases: [(&str, Vec<u8>); 4] = [
        // §2.1: the local part of the Return-Path must match exactly.
        (
            "local part case",
            changed("Return-Path: <Ann@", "Return-Path: <ann@"),
        ),
        (
            "no Return-Path",
            changed("Return-Path: <Ann@Example.ORG>\r\n", ""),
        ),
        // A Bcc: the account isn't in To or Cc.
        (
            "not in To",
            changed("To: Bob <bob@example.com>", "To: carol@example.net"),
        ),
        (
            "no request",
            changed("Disposition-Notification-To:", "X-Other:"),
        ),
    ];
    for (why, raw) in cases {
        let s = Setup::new(None);
        let m = s.deliver(&raw);
        assert_eq!(s.offer(m), None, "{why}");
    }
}

/// #2672 self-review: a receipt address that shows another organisation's
/// by itself (through a second `@`, or with no organisation) is never
/// offered, so the offer can't name the bank's address as where the receipt
/// goes: the strict address parser refuses it in both fields.
#[test]
fn an_address_claiming_another_organisation_is_not_offered() {
    for claim in [
        "\"security@yourbank.example\"@example.org",
        "security@yourbank.example@example.org",
        "security@yourbank.example@",
        "yourbank.example",
    ] {
        let raw = String::from_utf8(fixture("mdn-request.eml"))
            .expect("utf-8")
            .replacen("<Ann@Example.ORG>", &format!("<{claim}>"), 1)
            .replacen("<Ann@example.org>", &format!("<{claim}>"), 1);
        let s = Setup::new(None);
        let m = s.deliver(raw.as_bytes());
        assert_eq!(s.offer(m), None, "{claim}");
    }
}

#[test]
fn a_cc_and_a_domain_in_another_case_are_offered() {
    let s = Setup::new(None);
    let m = s.deliver(&changed(
        "To: Bob <bob@example.com>",
        "To: carol@example.net\r\nCc: BOB@example.com",
    ));
    assert!(s.offer(m).is_some());
}

#[test]
fn an_answered_message_is_not_offered_again() {
    // RFC 3503 §2; JMAP writes the keyword in lower case.
    for keywords in [r#"["$MDNSent"]"#, r#"["$mdnsent"]"#] {
        let s = Setup::new(None);
        let m = s.deliver_with(&fixture("mdn-request.eml"), keywords);
        assert_eq!(s.offer(m), None, "{keywords}");
    }
}

#[test]
fn spam_trash_and_never_are_not_offered() {
    for role in [FolderRole::Spam, FolderRole::Trash] {
        let s = Setup::new(Some(role));
        let m = s.deliver(&fixture("mdn-request.eml"));
        assert_eq!(s.offer(m), None, "{role:?}");
    }
    let s = Setup::new(None);
    assert_eq!(
        s.store.read_receipt_policy(s.account).expect("policy"),
        Some(ReadReceiptPolicy::Ask),
        "Ask by default"
    );
    assert!(s
        .store
        .set_read_receipt_policy(s.account, ReadReceiptPolicy::Never)
        .expect("set"));
    let m = s.deliver(&fixture("mdn-request.eml"));
    assert_eq!(s.offer(m), None);
    assert!(matches!(
        send_read_receipt(&s.store, m, NOW),
        Err(ReceiptError::NotAsked)
    ));
}

#[test]
fn send_queues_one_receipt_and_marks_the_message() {
    let s = Setup::new(None);
    let m = s.deliver(&fixture("mdn-request.eml"));
    send_read_receipt(&s.store, m, NOW).expect("sent");

    let outbox = s.store.list_outbox(s.account).expect("outbox");
    let [receipt] = outbox.as_slice() else {
        panic!("one receipt queued: {outbox:?}");
    };
    assert!(receipt.receipt);
    assert_eq!(receipt.state, OutboxState::Queued);
    assert_eq!(receipt.not_before, NOW, "no Undo window");
    assert_eq!(receipt.envelope_to, ["Ann@example.org"]);
    let raw = String::from_utf8(receipt.raw.clone()).expect("ascii");
    assert!(raw.contains("report-type=disposition-notification"));
    assert!(raw.contains("Original-Message-ID: <mdn-request@example.org>"));
    assert!(raw.contains("Subject: Read: Please confirm"));
    assert!(raw.contains("In-Reply-To: <mdn-request@example.org>"));
    assert!(
        !raw.contains("Disposition-Notification-To"),
        "a receipt never asks for one (RFC 8098 §2.1)"
    );
    assert_eq!(s.mdn_ops(), 1);
    assert_eq!(s.offer(m), None, "answered");

    // A second tap, or Don't send after it, does nothing.
    assert!(matches!(
        send_read_receipt(&s.store, m, NOW),
        Err(ReceiptError::NotAsked)
    ));
    assert!(matches!(
        decline_read_receipt(&s.store, m, NOW),
        Err(ReceiptError::NotAsked)
    ));
    assert_eq!(s.store.list_outbox(s.account).expect("outbox").len(), 1);
    assert_eq!(s.mdn_ops(), 1);

    // No Undo, no Edit.
    assert!(matches!(
        crate::outbox::undo_send(&s.store, receipt.id, NOW),
        Err(crate::outbox::OutboxError::NotFound)
    ));
    assert!(matches!(
        crate::outbox::edit(&s.store, receipt.id, NOW),
        Err(crate::outbox::OutboxError::NotFound)
    ));
    assert_eq!(s.store.list_outbox(s.account).expect("outbox").len(), 1);
}

#[test]
fn a_sent_receipt_is_not_kept_in_sent() {
    let s = Setup::new(None);
    let m = s.deliver(&fixture("mdn-request.eml"));
    send_read_receipt(&s.store, m, NOW).expect("sent");
    let id = s.store.list_outbox(s.account).expect("outbox")[0].id;
    assert!(s.store.claim_due_outbox(id, NOW).expect("claim"));
    // Through the outbox run's own record (#2113), not `Store::outbox_sent`.
    let accepted = crate::outbox::AcceptedSend {
        id,
        rejected: vec![],
        filed_in_sent: false,
        at: NOW,
    };
    assert!(crate::outbox::record_sent(&s.store, &accepted).expect("recorded"));
    let sent = s.store.get_outbox(id).expect("read").expect("there");
    assert_eq!(sent.state, OutboxState::Sent);
    assert_eq!(sent.sent_copy, SentCopy::Skipped);
}

/// #2113: a receipt an older build recorded with its copy `pending` is
/// never uploaded to Sent, nor counted, nor wakes the copy run.
#[test]
fn a_receipt_left_pending_by_an_older_build_is_not_copied() {
    let s = Setup::new(None);
    let m = s.deliver(&fixture("mdn-request.eml"));
    send_read_receipt(&s.store, m, NOW).expect("sent");
    let id = s.store.list_outbox(s.account).expect("outbox")[0].id;
    assert!(s.store.claim_due_outbox(id, NOW).expect("claim"));
    assert!(s
        .store
        .outbox_sent_as(id, &[], NOW, SentCopy::Pending)
        .expect("recorded"));
    let later = NOW + 3600;
    assert!(s
        .store
        .pending_sent_copies(s.account, later)
        .expect("store")
        .is_empty());
    assert_eq!(
        s.store.count_pending_sent_copies(s.account).expect("store"),
        0
    );
    assert!(s.store.sent_copy_accounts(later).expect("store").is_empty());
    assert_eq!(
        s.store
            .next_sent_copy_at(s.account, NOW - 1)
            .expect("store"),
        None
    );
    assert_eq!(s.store.next_sent_copy_wake(NOW - 1).expect("store"), None);
}

#[test]
fn decline_sends_nothing_and_marks_the_message() {
    let s = Setup::new(None);
    let m = s.deliver(&fixture("mdn-request.eml"));
    decline_read_receipt(&s.store, m, NOW).expect("declined");
    assert!(s.store.list_outbox(s.account).expect("outbox").is_empty());
    assert_eq!(s.mdn_ops(), 1);
    assert_eq!(s.offer(m), None);
    assert!(matches!(
        send_read_receipt(&s.store, m, NOW),
        Err(ReceiptError::NotAsked)
    ));
}

#[test]
fn a_missing_message_is_not_found() {
    let s = Setup::new(None);
    assert!(matches!(
        send_read_receipt(&s.store, MessageId(999), NOW),
        Err(ReceiptError::NotFound)
    ));
    assert!(matches!(
        decline_read_receipt(&s.store, MessageId(999), NOW),
        Err(ReceiptError::NotFound)
    ));
}
