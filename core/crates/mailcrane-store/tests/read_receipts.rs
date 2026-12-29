//! Read receipts (#264, RFC 8098): the account setting, the compose flag,
//! the receipt in the outbox and `$MDNSent` (RFC 3503 §2).

use mailcrane_store::*;
use rusqlite::Connection;

type R = Result<(), Box<dyn std::error::Error>>;

const NOW: i64 = 1_796_300_000;

fn account(store: &Store) -> Result<AccountId, StoreError> {
    store.insert_account(&NewAccount {
        display_name: "Bob".into(),
        email: "bob@example.com".into(),
        imap_host: "imap.example.com".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.com".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: "bob".into(),
    })
}

fn folder(store: &Store, account_id: AccountId, name: &str) -> Result<FolderId, StoreError> {
    store.upsert_folder(&NewFolder {
        account_id,
        remote_name: name.into(),
        display_name: name.into(),
        delimiter: Some("/".into()),
        role: None,
        uidvalidity: Some(1),
        uidnext: Some(10),
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    })
}

fn header(
    folder_id: FolderId,
    uid: u32,
    message_id: Option<&str>,
    keywords: &str,
) -> NewMessageHeader {
    NewMessageHeader {
        folder_id,
        uid,
        message_id_header: message_id.map(Into::into),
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
        size: 10,
        flags: Flags::default(),
        keywords_json: keywords.into(),
        has_attachments: false,
        snippet: String::new(),
        attachment_names: None,
    }
}

struct Setup {
    store: Store,
    account: AccountId,
    inbox: FolderId,
}

fn setup() -> Result<Setup, StoreError> {
    let store = Store::open_in_memory()?;
    let account = account(&store)?;
    let inbox = folder(&store, account, "INBOX")?;
    Ok(Setup {
        store,
        account,
        inbox,
    })
}

impl Setup {
    fn deliver(&self, uid: u32, message_id: Option<&str>) -> Result<OpMessage, StoreError> {
        let id = self
            .store
            .upsert_message_header(&header(self.inbox, uid, message_id, "[]"))?;
        Ok(OpMessage {
            message_id: id,
            uid,
        })
    }

    /// Whether the message shows `$MDNSent`, from the server or kept here.
    fn marked(&self, m: OpMessage) -> Result<bool, StoreError> {
        let h = self
            .store
            .get_message_header(m.message_id)?
            .ok_or(StoreError::Corrupt { column: "message" })?;
        Ok([h.details.keywords_json, h.local_keywords_json]
            .iter()
            .any(|k| k.to_ascii_lowercase().contains("$mdnsent")))
    }

    fn receipt(&self) -> NewOutboxMessage {
        NewOutboxMessage {
            account_id: self.account,
            raw: b"Subject: Read: Please confirm\r\n\r\nDisplayed\r\n".to_vec(),
            envelope_from: "bob@example.com".into(),
            envelope_to: vec!["ann@example.org".into()],
            message_id_header: "r1@example.com".into(),
            fields: DraftFields::default(),
            not_before: NOW,
            scheduled: false,
            draft_message_id: None,
            draft_server_copy: None,
        }
    }

    fn answer(&self, m: OpMessage, send: bool) -> Result<bool, StoreError> {
        let receipt = self.receipt();
        self.store
            .answer_read_receipt(self.account, self.inbox, m, send.then_some(&receipt), NOW)
    }
}

#[test]
fn the_setting_is_ask_until_changed() -> R {
    let s = setup()?;
    assert_eq!(
        s.store.read_receipt_policy(s.account)?,
        Some(ReadReceiptPolicy::Ask)
    );
    assert!(s
        .store
        .set_read_receipt_policy(s.account, ReadReceiptPolicy::Never)?);
    assert_eq!(
        s.store.read_receipt_policy(s.account)?,
        Some(ReadReceiptPolicy::Never)
    );
    assert_eq!(s.store.read_receipt_policy(AccountId(999))?, None);
    assert!(!s
        .store
        .set_read_receipt_policy(AccountId(999), ReadReceiptPolicy::Ask)?);
    Ok(())
}

/// A database an older build wrote, before migration 0060: its accounts ask,
/// its drafts and outbox ask for no receipt, and none is a receipt.
#[test]
fn an_old_database_asks_and_requests_nothing() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let (a, draft) = {
        let store = Store::open(&path)?;
        let a = account(&store)?;
        let draft = store.create_draft(
            a,
            &DraftFields {
                subject: "Hi".into(),
                ..Default::default()
            },
            "d1@example.com",
            NOW,
        )?;
        (a, draft)
    };
    Connection::open(&path)?.execute_batch(
        "DROP TRIGGER drafts_upload_leftover;
         DROP TABLE jmap_search_rows;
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
         ALTER TABLE outbox_deleted DROP COLUMN request_read_receipt;
         ALTER TABLE outbox_deleted DROP COLUMN receipt;
         ALTER TABLE drafts DROP COLUMN security_scheme;
         ALTER TABLE drafts DROP COLUMN security_chosen;
         ALTER TABLE outbox DROP COLUMN security_scheme;
         ALTER TABLE outbox DROP COLUMN security_chosen;
         ALTER TABLE outbox_deleted DROP COLUMN security_scheme;
         ALTER TABLE outbox_deleted DROP COLUMN security_chosen;
         ALTER TABLE outbox DROP COLUMN give_up_from;
         ALTER TABLE outbox_deleted DROP COLUMN give_up_from;
         DROP INDEX idx_messages_text_bytes;
         ALTER TABLE messages DROP COLUMN text_dropped;
         ALTER TABLE messages DROP COLUMN text_bytes;
         DROP TABLE smime_cert_addresses; DROP TABLE smime_certs;
         PRAGMA user_version = 59;",
    )?;
    let store = Store::open(&path)?;
    assert_eq!(store.schema_version()?, 92);
    assert_eq!(store.read_receipt_policy(a)?, Some(ReadReceiptPolicy::Ask));
    let fields = store.get_draft(draft)?.ok_or("draft")?.fields;
    assert!(!fields.request_read_receipt);
    Ok(())
}

#[test]
fn a_draft_and_its_outbox_message_keep_the_request() -> R {
    let s = setup()?;
    let fields = DraftFields {
        subject: "Please confirm".into(),
        request_read_receipt: true,
        ..Default::default()
    };
    let draft = s
        .store
        .create_draft(s.account, &fields, "d1@example.com", NOW)?;
    assert!(
        s.store
            .get_draft(draft)?
            .ok_or("draft")?
            .fields
            .request_read_receipt
    );
    assert!(s.store.update_draft(
        draft,
        &DraftFields {
            request_read_receipt: false,
            ..fields.clone()
        },
        NOW,
    )?);
    assert!(
        !s.store
            .get_draft(draft)?
            .ok_or("draft")?
            .fields
            .request_read_receipt
    );

    let id = s.store.insert_outbox(
        &NewOutboxMessage {
            fields: fields.clone(),
            ..s.receipt()
        },
        NOW,
    )?;
    let queued = s.store.get_outbox(id)?.ok_or("outbox")?;
    assert!(queued.fields.request_read_receipt);
    assert!(!queued.receipt, "an ordinary message");
    assert!(!s.store.is_read_receipt(id)?);
    Ok(())
}

#[test]
fn an_answer_queues_the_keyword_once() -> R {
    let s = setup()?;
    let m = s.deliver(1, Some("a@example.org"))?;
    assert!(s.answer(m, true)?);
    assert!(s.marked(m)?, "shown at once");
    assert!(!s.answer(m, true)?, "a second tap");
    assert!(!s.answer(m, false)?);

    let outbox = s.store.list_outbox(s.account)?;
    assert_eq!(outbox.len(), 1);
    assert!(outbox[0].receipt);
    assert!(s.store.is_read_receipt(outbox[0].id)?);
    let ops = s.store.pending_ops(s.account)?;
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].kind, OpKind::MarkMdnSent);

    // Declined: the op, no receipt.
    let n = s.deliver(2, Some("b@example.org"))?;
    assert!(s.answer(n, false)?);
    assert_eq!(s.store.list_outbox(s.account)?.len(), 1);
    assert_eq!(s.store.pending_ops(s.account)?.len(), 2);

    // Already marked by the server (JMAP, in lower case): nothing.
    let id = s
        .store
        .upsert_message_header(&header(s.inbox, 3, None, r#"["$mdnsent"]"#))?;
    assert!(!s.answer(
        OpMessage {
            message_id: id,
            uid: 3
        },
        false
    )?);
    assert_eq!(s.store.pending_ops(s.account)?.len(), 2);
    Ok(())
}

#[test]
fn an_undo_of_the_message_leaves_the_keyword_queued() -> R {
    // The Undo of another action on the message cancels its queued ops; not
    // `$MDNSent`, whose receipt can't be taken back.
    let s = setup()?;
    let m = s.deliver(1, Some("a@example.org"))?;
    assert!(s.answer(m, false)?);
    s.store.cancel_queued(m.message_id)?;
    let ops = s.store.pending_ops(s.account)?;
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].kind, OpKind::MarkMdnSent);
    assert!(s.marked(m)?);
    Ok(())
}

#[test]
fn a_refused_keyword_is_kept_on_this_device() -> R {
    // With a Message-ID it survives a resync that drops the server's
    // keywords; without one it stays on the row.
    let s = setup()?;
    let with = s.deliver(1, Some("a@example.org"))?;
    let without = s.deliver(2, None)?;
    assert!(s.answer(with, false)?);
    assert!(s.answer(without, false)?);
    for op in s.store.pending_ops(s.account)? {
        s.store.fail_op(op.id)?;
    }
    assert!(s.store.pending_ops(s.account)?.is_empty());
    assert!(s.marked(with)?);
    assert!(s.marked(without)?);

    s.store
        .upsert_message_header(&header(s.inbox, 1, Some("a@example.org"), "[]"))?;
    s.store
        .upsert_message_header(&header(s.inbox, 2, None, "[]"))?;
    assert!(s.marked(with)?, "kept after a resync");
    assert!(s.marked(without)?);
    Ok(())
}

#[test]
fn a_keyword_kept_here_follows_the_message_and_leaves_its_colours() -> R {
    // PERMANENTFLAGS without `\*` (RFC 9051 §7.1): kept on this device, on
    // every copy of the message in the account, beside a kept colour.
    let s = setup()?;
    let m = s.deliver(1, Some("a@example.org"))?;
    s.store
        .set_local_colour(s.inbox, &[m], ColourLabel::Work, true)?;
    s.store.keep_mdn_sent_local(s.inbox, &[m])?;
    assert!(s.marked(m)?);

    let archive = folder(&s.store, s.account, "Archive")?;
    let copy = s
        .store
        .upsert_message_header(&header(archive, 5, Some("a@example.org"), "[]"))?;
    let copy = OpMessage {
        message_id: copy,
        uid: 5,
    };
    assert!(s.marked(copy)?, "the copy in another folder");
    let kept = s
        .store
        .get_message_header(copy.message_id)?
        .ok_or("copy")?
        .local_keywords_json;
    assert!(kept.contains("$label2"), "the colour stays: {kept}");
    Ok(())
}
