//! Drafts, replies, forwards, Undo and Edit of S/MIME mail (#2433, #2443): an S/MIME message is
//! opened with the user's S/MIME keys only (`smime::open::open_stored`), never with the OpenPGP
//! key wrap, and comes back as an editable draft (or a quoted reply) with its text, its files and
//! `SecurityScheme::Smime`, never with its `smime.p7m`. The messages are what the real send path
//! (`enqueue_protected_with`) builds for alice (the RSA `.p12` fixture, imported into the test
//! key operations), plus the `tests/fixtures/smime/messages/` ones `openssl cms` made. Every
//! identity is on example.org.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use mailcrane_core::compose::{
    prepare_reply_with_keys, ComposeDraft, ComposeSecurity, ReplyKind, Scheme,
};
use mailcrane_core::drafts::{
    compose_of_fields, fields_of_compose, open_draft, open_draft_with_keys, save_draft, DraftError,
    OwnKeys, SmimeAccess,
};
use mailcrane_core::outbox::{
    edit_with_keys, enqueue_protected_with, undo_send, undo_send_with_keys, OutboxError,
};
use mailcrane_core::smime;
use mailcrane_mime::{parse_message, OutgoingAttachment};
use mailcrane_smime::test_ops::{TestChainValidator, TestKeyOps};
use mailcrane_smime::SmimeKeyStore;
use mailcrane_store::{
    AccountId, DraftFields, Flags, FolderId, FolderRole, MessageId, NewAccount, NewFolder,
    NewMessageHeader, OutboxId, Security, SecurityScheme, Store,
};
use mailcrane_testkit::MemoryKeyWrap;

const PASSWORD: &str = "fixture-password";
const NOW: i64 = 1_800_000_000;
const ALICE: &str = "alice@example.org";
const OSCAR: &str = "oscar@example.org";
const CANARY: &str = "CANARY-2433-smime-draft-plaintext";
const FILE_CANARY: &str = "CANARY-2433-smime-file-bytes";
/// What `signed-opaque-stream.eml` signs (its `.expected` file, OpenSSL's verdict).
const OPAQUE_TEXT: &str = "Hello from the example.org S/MIME message fixtures.";

const SMIME_BOTH: ComposeSecurity = ComposeSecurity {
    sign: true,
    encrypt: true,
    allow_unencrypted: false,
    scheme: Scheme::Smime,
};
const SMIME_SIGN: ComposeSecurity = ComposeSecurity {
    sign: true,
    encrypt: false,
    allow_unencrypted: true,
    scheme: Scheme::Smime,
};

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/smime/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|w| w == needle.as_bytes())
}

struct World {
    _dir: tempfile::TempDir,
    store: Store,
    account: AccountId,
    fingerprint: String,
    keys: TestKeyOps,
    validator: TestChainValidator,
    kw: MemoryKeyWrap,
}

/// alice's account with her S/MIME certificate and key, oscar's certificate, an Inbox and a
/// Drafts folder.
fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice Example".into(),
            email: ALICE.into(),
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.org".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: ALICE.into(),
        })
        .unwrap();
    let keys = TestKeyOps::new();
    let own = smime::import_pkcs12(
        &store,
        &keys,
        account,
        &fixture("alice-pbes2-aes.p12"),
        PASSWORD,
        NOW,
    )
    .unwrap();
    smime::add_peer_certificate(&store, account, &fixture("oscar-9999.der"), None, NOW).unwrap();
    for (name, role) in [("INBOX", FolderRole::Inbox), ("Drafts", FolderRole::Drafts)] {
        store
            .upsert_folder(&NewFolder {
                account_id: account,
                remote_name: name.into(),
                display_name: name.into(),
                delimiter: Some("/".into()),
                role: Some(role),
                uidvalidity: Some(1),
                uidnext: Some(100),
                highestmodseq: None,
                is_subscribed: true,
                selectable: true,
                virtual_role: None,
            })
            .unwrap();
    }
    World {
        _dir: dir,
        store,
        account,
        fingerprint: own.fingerprint,
        keys,
        validator: TestChainValidator::new(vec![fixture("ca.der")]),
        kw: MemoryKeyWrap::new(),
    }
}

impl World {
    /// Both schemes' keys, as the FFI passes them.
    fn own_keys(&self) -> OwnKeys<'_> {
        OwnKeys {
            pgp: Some(&self.kw),
            smime: Some(SmimeAccess {
                ops: &self.keys,
                validator: &self.validator,
            }),
        }
    }

    fn draft(&self, security: ComposeSecurity) -> ComposeDraft {
        ComposeDraft {
            account_id: self.account,
            to: vec![OSCAR.into()],
            cc: vec![],
            bcc: vec![],
            subject: "Plans".into(),
            body_text: format!("Hello,\n{CANARY}\nFrom Alice\n"),
            in_reply_to: None,
            references: vec![],
            attachments: vec![OutgoingAttachment {
                filename: "plan.txt".into(),
                mime_type: "text/plain".into(),
                bytes: FILE_CANARY.as_bytes().to_vec(),
            }],
            forward_attachments_of: None,
            forward_excluded: Vec::new(),
            rich: None,
            priority: Default::default(),
            request_read_receipt: false,
            keep_photo_details: false,
            security: Some(security),
            identity: None,
        }
    }

    /// Queues the draft through the real S/MIME send path.
    fn queue(&self, security: ComposeSecurity) -> OutboxId {
        enqueue_protected_with(
            &self.store,
            &self.kw,
            &self.keys,
            &self.draft(security),
            None,
            NOW + 600,
            NOW,
        )
        .unwrap()
    }

    /// What the send path built for the draft: an S/MIME message alice can decrypt (her own copy).
    fn sent(&self, security: ComposeSecurity) -> Vec<u8> {
        let id = self.queue(security);
        let raw = self.store.get_outbox(id).unwrap().unwrap().raw;
        assert!(!contains(&raw, CANARY), "no plaintext in what is sent");
        assert!(!contains(&raw, FILE_CANARY));
        raw
    }

    fn folder(&self, role: FolderRole) -> FolderId {
        self.store
            .list_folders(self.account)
            .unwrap()
            .into_iter()
            .find(|f| f.details.role == Some(role))
            .map(|f| f.id)
            .unwrap()
    }

    /// Stores `raw` as a downloaded message in the folder with `role`.
    fn stored(&self, role: FolderRole, uid: u32, raw: &[u8]) -> MessageId {
        let parsed = parse_message(raw).unwrap();
        let id = self
            .store
            .upsert_message_header(&NewMessageHeader {
                folder_id: self.folder(role),
                uid,
                message_id_header: parsed.message_id.clone(),
                in_reply_to: None,
                references_json: "[]".into(),
                thread_id: None,
                subject: parsed.subject.clone().unwrap_or_default(),
                from_name: None,
                from_addr: parsed.from.first().map(|a| a.email.clone()),
                to_json: "[]".into(),
                cc_json: "[]".into(),
                date: NOW,
                internal_date: NOW,
                size: i64::try_from(raw.len()).unwrap_or(0),
                flags: Flags::default(),
                keywords_json: "[]".into(),
                has_attachments: false,
                snippet: String::new(),
                attachment_names: None,
            })
            .unwrap();
        self.store.store_body(id, raw, NOW).unwrap();
        id
    }

    fn fields(&self, draft: mailcrane_store::DraftId) -> DraftFields {
        self.store.get_draft(draft).unwrap().unwrap().fields
    }

    /// The keystore loses alice's key, as after a device transfer.
    fn lose_key(&self) {
        let alias = smime::key_alias(self.account, &self.fingerprint);
        self.keys.delete_key(&alias).unwrap();
    }
}

/// The draft holds the queued message's text and file, encrypted with S/MIME again.
fn assert_editable(fields: &DraftFields) {
    assert!(fields.body.contains(CANARY), "the decrypted text");
    assert_eq!(fields.subject, "Plans");
    assert_eq!(fields.to, [OSCAR]);
    assert!(fields.security.encrypt);
    assert_eq!(fields.security.scheme, SecurityScheme::Smime);
    let files: Vec<_> = fields
        .attachments
        .iter()
        .map(|a| (a.filename.as_str(), a.bytes.as_slice()))
        .collect();
    assert_eq!(
        files,
        [("plan.txt", FILE_CANARY.as_bytes())],
        "never smime.p7m"
    );
}

/// #2433, Undo: a queued S/MIME-encrypted message comes back as the draft it was, with its text,
/// its file and S/MIME, decrypted with the sender's own copy.
#[test]
fn undo_of_a_queued_smime_message_gives_back_its_text_files_and_scheme() {
    let w = world();
    let id = w.queue(SMIME_BOTH);
    let draft = undo_send_with_keys(&w.store, w.own_keys(), id, NOW)
        .unwrap()
        .expect("undone");
    assert_editable(&w.fields(draft));
    assert!(w.fields(draft).security.sign);
    assert!(
        w.store.get_outbox(id).unwrap().is_none(),
        "it's no longer queued"
    );
}

/// #2433, Edit: the same, from Edit.
#[test]
fn edit_of_a_queued_smime_message_gives_back_its_text_files_and_scheme() {
    let w = world();
    let id = w.queue(SMIME_BOTH);
    let draft = edit_with_keys(&w.store, w.own_keys(), id, NOW).unwrap();
    assert_editable(&w.fields(draft));
}

/// Without the S/MIME keys, or with alice's key gone from the keystore, it can't be decrypted:
/// `Locked`, and the message stays queued rather than turning into an empty draft.
#[test]
fn undo_without_the_smime_key_is_locked_and_keeps_the_message_queued() {
    let w = world();
    let id = w.queue(SMIME_BOTH);
    assert!(matches!(
        undo_send(&w.store, id, NOW),
        Err(OutboxError::Locked)
    ));
    assert!(
        matches!(
            undo_send_with_keys(&w.store, OwnKeys::pgp(&w.kw), id, NOW),
            Err(OutboxError::Locked)
        ),
        "the OpenPGP key wrap never opens S/MIME"
    );
    w.lose_key();
    assert!(matches!(
        undo_send_with_keys(&w.store, w.own_keys(), id, NOW),
        Err(OutboxError::Locked)
    ));
    assert!(matches!(
        edit_with_keys(&w.store, w.own_keys(), id, NOW),
        Err(OutboxError::Locked)
    ));
    assert!(w.store.get_outbox(id).unwrap().is_some(), "still queued");
    assert!(w.store.list_drafts(w.account).unwrap().is_empty());
}

/// A signed-only S/MIME message comes back with its own files only: its signature is not one.
#[test]
fn undo_of_a_signed_smime_message_keeps_its_files_without_the_signature() {
    let w = world();
    let id = w.queue(SMIME_SIGN);
    let draft = undo_send_with_keys(&w.store, w.own_keys(), id, NOW)
        .unwrap()
        .expect("undone");
    let fields = w.fields(draft);
    assert!(fields.body.contains(CANARY));
    assert!(!fields.security.encrypt);
    assert_eq!(fields.security.scheme, SecurityScheme::Smime);
    let names: Vec<_> = fields
        .attachments
        .iter()
        .map(|a| a.filename.as_str())
        .collect();
    assert_eq!(names, ["plan.txt"], "never smime.p7s");
}

/// The scheme survives the whole way round: queued, undone, queued again and edited.
#[test]
fn smime_survives_undo_queue_and_edit_again() {
    let w = world();
    let id = w.queue(SMIME_BOTH);
    let draft = undo_send_with_keys(&w.store, w.own_keys(), id, NOW)
        .unwrap()
        .expect("undone");
    let mut again = w.draft(SMIME_BOTH);
    let fields = w.fields(draft);
    again.body_text = fields.body.clone();
    again.attachments = fields
        .attachments
        .iter()
        .map(|a| OutgoingAttachment {
            filename: a.filename.clone(),
            mime_type: a.mime_type.clone(),
            bytes: a.bytes.clone(),
        })
        .collect();
    assert_eq!(fields.security.scheme, SecurityScheme::Smime);
    let id = enqueue_protected_with(
        &w.store,
        &w.kw,
        &w.keys,
        &again,
        Some(draft),
        NOW + 600,
        NOW,
    )
    .unwrap();
    let edited = edit_with_keys(&w.store, w.own_keys(), id, NOW).unwrap();
    assert_editable(&w.fields(edited));
}

/// #2443, drafts: alice's own S/MIME-encrypted copy in the Drafts folder opens with its fields
/// and S/MIME; without the S/MIME keys, or with her key lost, it's `Locked`.
#[test]
fn an_own_smime_draft_copy_opens_with_its_fields() {
    let w = world();
    let raw = w.sent(SMIME_BOTH);
    let message = w.stored(FolderRole::Drafts, 1, &raw);
    assert!(matches!(
        open_draft(&w.store, message, NOW),
        Err(DraftError::Locked)
    ));
    let draft = open_draft_with_keys(&w.store, w.own_keys(), message, NOW).unwrap();
    assert_editable(&w.fields(draft));
}

#[test]
fn an_own_smime_draft_copy_whose_key_is_lost_is_locked() {
    let w = world();
    let raw = w.sent(SMIME_BOTH);
    let message = w.stored(FolderRole::Drafts, 1, &raw);
    w.lose_key();
    assert!(matches!(
        open_draft_with_keys(&w.store, w.own_keys(), message, NOW),
        Err(DraftError::Locked)
    ));
}

/// A copy encrypted to someone else (dave) can never be decrypted here: it opens as before,
/// with its `smime.p7m` attached and not encrypted.
#[test]
fn an_smime_draft_copy_for_someone_else_keeps_its_p7m() {
    let w = world();
    let raw = fixture("messages/enveloped-for-dave.eml");
    let message = w.stored(FolderRole::Drafts, 1, &raw);
    let draft = open_draft_with_keys(&w.store, w.own_keys(), message, NOW).unwrap();
    let fields = w.fields(draft);
    assert!(!fields.security.encrypt);
    let names: Vec<_> = fields
        .attachments
        .iter()
        .map(|a| a.filename.as_str())
        .collect();
    assert_eq!(names, ["smime.p7m"]);
}

/// #2443, reply: the reply quotes the decrypted text, never the ciphertext, and is encrypted
/// with S/MIME; it carries no file.
#[test]
fn a_reply_to_an_smime_message_quotes_its_decrypted_text_and_stays_smime() {
    let w = world();
    let raw = w.sent(SMIME_BOTH);
    let message = w.stored(FolderRole::Inbox, 1, &raw);
    let reply =
        prepare_reply_with_keys(&w.store, w.own_keys(), message, ReplyKind::Reply, "x", NOW)
            .unwrap();
    assert!(
        reply.body_text.contains(&format!("> {CANARY}")),
        "{}",
        reply.body_text
    );
    assert!(reply.subject.contains("Plans"));
    assert!(reply.protection().encrypt);
    assert_eq!(reply.protection().scheme, Scheme::Smime);
    assert!(reply.attachments.is_empty());
    assert_eq!(reply.forward_attachments_of, None);
}

/// #2443, rule 123: a reply draft made from an S/MIME message keeps `SecurityScheme::Smime`
/// through save, get, enqueue, Undo send and outbox Edit.
#[test]
fn a_reply_draft_from_an_smime_message_stays_smime_through_save_undo_and_edit() {
    let w = world();
    let raw = w.sent(SMIME_BOTH);
    let message = w.stored(FolderRole::Inbox, 1, &raw);
    let mut reply =
        prepare_reply_with_keys(&w.store, w.own_keys(), message, ReplyKind::Reply, "x", NOW)
            .unwrap();
    reply.to = vec![OSCAR.into()];
    let saved = save_draft(&w.store, w.account, None, &fields_of_compose(reply), NOW).unwrap();
    let fields = w.fields(saved);
    assert_eq!(fields.security.scheme, SecurityScheme::Smime);
    assert!(fields.security.encrypt);
    let id = enqueue_protected_with(
        &w.store,
        &w.kw,
        &w.keys,
        &compose_of_fields(w.account, fields),
        Some(saved),
        NOW + 600,
        NOW,
    )
    .unwrap();
    let undone = undo_send_with_keys(&w.store, w.own_keys(), id, NOW)
        .unwrap()
        .expect("undone");
    let fields = w.fields(undone);
    assert_eq!(fields.security.scheme, SecurityScheme::Smime);
    assert!(
        fields.body.contains(&format!("> {CANARY}")),
        "{}",
        fields.body
    );
    let id = enqueue_protected_with(
        &w.store,
        &w.kw,
        &w.keys,
        &compose_of_fields(w.account, fields),
        Some(undone),
        NOW + 600,
        NOW,
    )
    .unwrap();
    let edited = w.fields(edit_with_keys(&w.store, w.own_keys(), id, NOW).unwrap());
    assert_eq!(edited.security.scheme, SecurityScheme::Smime);
    assert!(edited.security.encrypt);
    assert!(
        edited.body.contains(&format!("> {CANARY}")),
        "{}",
        edited.body
    );
}

/// #2443, forward: it carries the decrypted file, never `smime.p7m`, and nothing is read back
/// from the stored ciphertext when it's sent.
#[test]
fn a_forward_of_an_smime_message_carries_its_decrypted_files() {
    let w = world();
    let raw = w.sent(SMIME_BOTH);
    let message = w.stored(FolderRole::Inbox, 1, &raw);
    let forward = prepare_reply_with_keys(
        &w.store,
        w.own_keys(),
        message,
        ReplyKind::Forward,
        "x",
        NOW,
    )
    .unwrap();
    assert!(forward.body_text.contains(CANARY));
    assert!(forward.protection().encrypt);
    assert_eq!(forward.protection().scheme, Scheme::Smime);
    let files: Vec<_> = forward
        .attachments
        .iter()
        .map(|a| (a.filename.as_str(), a.bytes.as_slice()))
        .collect();
    assert_eq!(files, [("plan.txt", FILE_CANARY.as_bytes())]);
    assert_eq!(forward.forward_attachments_of, None);
}

/// One that can't be decrypted quotes nothing and forwards nothing, and the reply is still
/// S/MIME-encrypted by default.
#[test]
fn a_reply_to_an_smime_message_that_cant_be_decrypted_quotes_nothing() {
    let w = world();
    let raw = w.sent(SMIME_BOTH);
    let message = w.stored(FolderRole::Inbox, 1, &raw);
    w.lose_key();
    for kind in [ReplyKind::Reply, ReplyKind::Forward] {
        let draft =
            prepare_reply_with_keys(&w.store, w.own_keys(), message, kind, "x", NOW).unwrap();
        assert!(!draft.body_text.contains(CANARY));
        assert!(!draft.body_text.contains("MII"), "no ciphertext quoted");
        assert!(draft.protection().encrypt);
        assert_eq!(draft.protection().scheme, Scheme::Smime);
        assert!(draft.attachments.is_empty());
        assert_eq!(draft.forward_attachments_of, None, "never smime.p7m");
    }
}

/// An opaque signed S/MIME message has no text outside its CMS: the reply quotes what was
/// signed, and isn't encrypted.
#[test]
fn a_reply_to_an_opaque_signed_smime_message_quotes_what_was_signed() {
    let w = world();
    let raw = fixture("messages/signed-opaque-stream.eml");
    let message = w.stored(FolderRole::Inbox, 1, &raw);
    let reply =
        prepare_reply_with_keys(&w.store, w.own_keys(), message, ReplyKind::Reply, "x", NOW)
            .unwrap();
    assert!(reply.body_text.contains(OPAQUE_TEXT), "{}", reply.body_text);
    assert!(!reply.protection().encrypt);
    assert_eq!(reply.forward_attachments_of, None);
}

/// `raw` with its CMS's padding broken: the byte of the next-to-last ciphertext block that the
/// last padding byte is XORed with (AES-CBC, RFC 5652 §6.3), flipped, so the padding is never
/// valid. A content failure after the key transport, which a keystore that failed once leaves
/// too (a random content key, RFC 3218), rather than "not for us". The CMS's structure, its
/// headers and its recipient infos are as they were. The encrypted content is the CMS's last
/// element (DER, no unprotected attributes).
fn damaged(raw: &[u8]) -> Vec<u8> {
    use base64::Engine as _;
    let b64 = base64::engine::general_purpose::STANDARD;
    let body = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    let text: String = String::from_utf8_lossy(&raw[body..])
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let mut cms = b64.decode(text).unwrap();
    assert_ne!(cms[cms.len() - 2..], [0, 0], "definite lengths");
    let at = cms.len() - 17;
    cms[at] ^= 0xFF;
    let mut out = raw[..body].to_vec();
    for chunk in b64.encode(&cms).as_bytes().chunks(76) {
        out.extend_from_slice(chunk);
        out.extend_from_slice(b"\r\n");
    }
    out
}

/// An own copy whose content doesn't decrypt cleanly (#2433 review) may open later: it's
/// `Locked`, never an empty, unencrypted draft with its `smime.p7m` that would replace it.
#[test]
fn an_own_smime_copy_that_fails_to_decrypt_is_locked_not_opened_as_p7m() {
    let w = world();
    let raw = damaged(&w.sent(SMIME_BOTH));
    let message = w.stored(FolderRole::Drafts, 1, &raw);
    assert!(matches!(
        open_draft_with_keys(&w.store, w.own_keys(), message, NOW),
        Err(DraftError::Locked)
    ));
    assert!(w.store.list_drafts(w.account).unwrap().is_empty());
}

/// SMIMECapabilities advertising AES-256-GCM only (RFC 8551 §2.5.2, RFC 5084).
fn gcm_capabilities() -> Vec<u8> {
    let gcm_oid = [
        0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x2E,
    ];
    let one = [&[0x30, gcm_oid.len() as u8][..], &gcm_oid].concat();
    [&[0x30, one.len() as u8][..], &one].concat()
}

/// #2433 review: signed, then encrypted with AES-256-GCM (oscar's certificate advertises it),
/// the own copy decrypts to the whole `multipart/signed`; Undo and Edit give back its files
/// without `smime.p7s`.
#[test]
fn undo_and_edit_after_gcm_sign_and_encrypt_keep_the_files_without_the_signature() {
    let w = world();
    smime::add_peer_certificate(
        &w.store,
        w.account,
        &fixture("oscar-9999.der"),
        Some(&gcm_capabilities()),
        NOW,
    )
    .unwrap();
    let id = w.queue(SMIME_BOTH);
    let raw = w.store.get_outbox(id).unwrap().unwrap().raw;
    assert!(contains(&raw, "authEnveloped-data"), "sent with AES-GCM");
    let draft = undo_send_with_keys(&w.store, w.own_keys(), id, NOW)
        .unwrap()
        .expect("undone");
    assert_editable(&w.fields(draft));
    let id = w.queue(SMIME_BOTH);
    let edited = edit_with_keys(&w.store, w.own_keys(), id, NOW).unwrap();
    assert_editable(&w.fields(edited));
}

/// #2443 review: a clear-signed message forwards as it is: its files are read from the stored
/// body when it's sent (never copied into the draft), parts beside the signed entity included.
#[test]
fn a_forward_of_a_clear_signed_smime_message_forwards_its_stored_files() {
    let w = world();
    let id = w.queue(SMIME_SIGN);
    let raw = w.store.get_outbox(id).unwrap().unwrap().raw;
    let message = w.stored(FolderRole::Inbox, 1, &raw);
    let forward = prepare_reply_with_keys(
        &w.store,
        w.own_keys(),
        message,
        ReplyKind::Forward,
        "x",
        NOW,
    )
    .unwrap();
    assert!(forward.body_text.contains(CANARY), "{}", forward.body_text);
    assert!(!forward.protection().encrypt);
    assert!(
        forward.attachments.is_empty(),
        "no bytes copied into the draft"
    );
    assert_eq!(forward.forward_attachments_of, Some(message));
}

/// #2433 review: an S/MIME draft copy whose CMS doesn't parse at all never opens, on any
/// retry: it opens as it is, its `smime.p7m` attached, never `Locked` for good.
#[test]
fn an_smime_draft_copy_whose_cms_does_not_parse_keeps_its_p7m() {
    let w = world();
    let raw = b"From: alice@example.org\r\nTo: oscar@example.org\r\nSubject: Broken\r\n\
MIME-Version: 1.0\r\nContent-Type: application/pkcs7-mime; smime-type=enveloped-data; \
name=\"smime.p7m\"\r\nContent-Disposition: attachment; filename=\"smime.p7m\"\r\n\
Content-Transfer-Encoding: base64\r\n\r\nMIIBAAQDAAAA\r\n";
    let message = w.stored(FolderRole::Drafts, 1, raw);
    let draft = open_draft_with_keys(&w.store, w.own_keys(), message, NOW).unwrap();
    let fields = w.fields(draft);
    assert!(!fields.security.encrypt);
    let names: Vec<_> = fields
        .attachments
        .iter()
        .map(|a| a.filename.as_str())
        .collect();
    assert_eq!(names, ["smime.p7m"]);
}

/// #2443 review: a `pkcs7-mime` that isn't encrypted (compressed-data, RFC 3274; or an old
/// client's opaque signed message with no `smime-type`) is never read as encrypted: the reply
/// isn't forced to S/MIME encryption, with the keys or without them.
#[test]
fn a_reply_to_an_unencrypted_pkcs7_mime_is_not_encrypted() {
    let w = world();
    let compressed = fixture("messages/compressed.eml");
    let untyped = String::from_utf8(fixture("messages/signed-opaque-stream.eml"))
        .unwrap()
        .replace("smime-type=signed-data; ", "")
        .into_bytes();
    for (uid, raw) in [(1, compressed), (2, untyped)] {
        let message = w.stored(FolderRole::Inbox, uid, &raw);
        for keys in [w.own_keys(), OwnKeys::default()] {
            let reply =
                prepare_reply_with_keys(&w.store, keys, message, ReplyKind::Reply, "x", NOW)
                    .unwrap();
            assert!(!reply.protection().encrypt, "uid {uid}");
        }
    }
}
