//! Drafts and replies of encrypted mail (#527 part B), against the testkit's fake IMAP server:
//! a draft that will be sent encrypted reaches the server's Drafts folder encrypted to the
//! sender's own key only (decision 1), opens again decrypted, and a reply or forward of an
//! encrypted message quotes its decrypted text and turns encryption on. Every identity is on
//! example.org or example.net.

#![cfg(test)]

use std::time::Duration;

use mailcrane_core::compose::{prepare_reply, prepare_reply_protected, ReplyKind};
use mailcrane_core::drafts::{
    open_draft, open_draft_protected, open_draft_with_keys, save_draft, upload_drafts, DraftError,
    OwnKeys, SmimeAccess, UploadReport,
};
use mailcrane_core::pgp::{self, open_protected, ContentKind, Secrets};
use mailcrane_core::secret_at_rest::WrapPolicy;
use mailcrane_imap::{save_folders, ImapConfig, ImapSecurity, Secret, Session};
use mailcrane_mime::{
    build_parts, parse_message, pgp_encrypted_message, Address, OutgoingAttachment, OutgoingMessage,
};
use mailcrane_pgp::SecretKeyMaterial;
use mailcrane_smime::test_ops::{TestChainValidator, TestKeyOps};
use mailcrane_store::{
    AccountId, DraftFields, DraftSecurity, Flags, FolderId, FolderRole, MessageId, NewAccount,
    NewMessageHeader, Security, Store,
};
use mailcrane_testkit::{FakeImap, MemoryKeyWrap};

const USER: &str = "alice@example.org";
const PASSWORD: &str = "s3cret-value";
const NOW: i64 = 1_800_000_000;
const CANARY: &str = "CANARY-527-draft-plaintext";
/// The text `encrypted.eml` decrypts to (tests/fixtures/pgp/encrypted.inner.eml).
const FIXTURE_CANARY: &str = "canary-6f1c2a9e0d4b7e35";

const ENCRYPT: DraftSecurity = DraftSecurity {
    chosen: true,
    sign: false,
    encrypt: true,
    scheme: mailcrane_store::SecurityScheme::OpenPgp,
};

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/pgp/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

struct World {
    _dir: tempfile::TempDir,
    imap: FakeImap,
    store: Store,
    kw: MemoryKeyWrap,
    account: AccountId,
    /// bob's secret key, generated here: a recipient who must not read a draft. It has no
    /// `Clone`, so a test takes it.
    bob: Option<SecretKeyMaterial>,
}

/// alice's account on a fake IMAP server with a Drafts folder, with her own key when `own_key`,
/// and bob's public key.
async fn world(own_key: bool) -> World {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![])
        .folder("Drafts", vec![])
        .special_use("Drafts", "\\Drafts")
        .start()
        .await
        .expect("fake imap");
    let dir = tempfile::tempdir().expect("dir");
    let store = Store::open(dir.path().join("m.db")).expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice Example".into(),
            email: USER.into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: USER.into(),
        })
        .expect("account");
    let mut session = connect(&imap).await;
    let listed = session.list_folders().await.expect("list");
    save_folders(&store, account, &listed).expect("save");
    session.logout().await;
    let kw = MemoryKeyWrap::new();
    if own_key {
        pgp::import(
            &store,
            &kw,
            &fixture("alice.sec.asc"),
            None,
            None,
            WrapPolicy::Plain,
            NOW,
        )
        .expect("alice's key");
    }
    let bob = mailcrane_pgp::generate("Bob <bob@example.net>").expect("bob's key");
    let public = bob.public_key_bytes().expect("public");
    pgp::import(&store, &kw, &public, None, None, WrapPolicy::Plain, NOW).expect("bob's key");
    World {
        _dir: dir,
        imap,
        store,
        kw,
        account,
        bob: Some(bob),
    }
}

async fn connect(imap: &FakeImap) -> Session {
    let mut config = ImapConfig::new("localhost", imap.addr().port(), ImapSecurity::ImplicitTls)
        .with_extra_root_cert(imap.root_cert_der().to_vec());
    config.command_timeout = Duration::from_millis(500);
    Session::connect(&config, USER, &Secret::new(PASSWORD))
        .await
        .expect("connects")
}

impl World {
    async fn upload(&self, now: i64) -> UploadReport {
        let mut session = connect(&self.imap).await;
        let report = upload_drafts(&self.store, &mut session, self.account, now)
            .await
            .expect("upload");
        session.logout().await;
        report
    }

    /// What the server's Drafts folder holds, not flagged `\Deleted`.
    async fn server_drafts(&self) -> Vec<Vec<u8>> {
        self.imap
            .mailbox()
            .messages("Drafts")
            .await
            .into_iter()
            .filter(|m| !m.flags.iter().any(|f| f == "\\Deleted"))
            .map(|m| m.raw)
            .collect()
    }

    fn folder(&self, role: Option<FolderRole>) -> FolderId {
        self.store
            .list_folders(self.account)
            .expect("folders")
            .into_iter()
            .find(|f| f.details.role == role)
            .map(|f| f.id)
            .expect("folder")
    }

    /// Stores `raw` as a downloaded message in `folder`.
    fn stored(&self, folder: FolderId, uid: u32, raw: &[u8]) -> MessageId {
        let id = self.header_only(folder, uid, raw);
        self.store.store_body(id, raw, NOW).expect("body");
        id
    }

    /// Stores the header row of `raw` in `folder`, its body not downloaded yet.
    fn header_only(&self, folder: FolderId, uid: u32, raw: &[u8]) -> MessageId {
        let parsed = parse_message(raw).expect("parses");
        self.store
            .upsert_message_header(&NewMessageHeader {
                folder_id: folder,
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
            .expect("header")
    }

    /// `message` encrypted to alice's key only, as another client would make it.
    fn encrypted_to_alice(&self, message: &OutgoingMessage) -> Vec<u8> {
        let parts = build_parts(message).expect("parts");
        pgp_encrypted_message(&parts, &self.encrypt_for_alice(&parts.entity))
    }

    /// `entity` encrypted to alice's own key, armored.
    fn encrypt_for_alice(&self, entity: &[u8]) -> String {
        let alice = self
            .store
            .pgp_keys()
            .expect("keys")
            .into_iter()
            .find(|k| k.wrapped.is_some())
            .expect("alice's key");
        mailcrane_pgp::encrypt(entity, &[&alice.public_key], None, NOW).expect("encrypts")
    }
}

fn fields(body: &str, security: DraftSecurity) -> DraftFields {
    DraftFields {
        to: vec!["Bob <bob@example.net>".into()],
        subject: "Plans".into(),
        body: body.into(),
        security,
        ..Default::default()
    }
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|w| w == needle.as_bytes())
}

/// Rule 47: today's upload appends the draft's text in the clear.
#[tokio::test]
async fn an_encrypted_draft_reaches_the_server_encrypted_to_the_sender_only() {
    let mut w = world(true).await;
    let mut bob = w.bob.take();
    let text = format!("Hello,\n{CANARY}\n");
    let id = save_draft(&w.store, w.account, None, &fields(&text, ENCRYPT), NOW).expect("saved");
    let report = w.upload(NOW).await;
    assert_eq!(report.uploaded, 1);

    let copies = w.server_drafts().await;
    assert_eq!(copies.len(), 1);
    let raw = &copies[0];
    assert!(!contains(raw, CANARY), "no plaintext in the server copy");
    let parsed = parse_message(raw).expect("parses");
    assert_eq!(
        parsed.subject.as_deref(),
        Some("..."),
        "the Subject is hidden (RFC 9788 §4.2.1)"
    );
    let outer_headers = &raw[..raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("headers")];
    assert!(!contains(outer_headers, "Plans"), "no subject in the clear");
    assert!(contains(raw, "multipart/encrypted"));

    // alice reads it with her own key.
    let opened = pgp::open_stored(&w.store, &w.kw, raw, USER)
        .expect("keys")
        .expect("protected");
    let content = opened.content.expect("decrypts");
    assert_eq!(content.kind, ContentKind::Entity);
    assert!(contains(&content.bytes, CANARY));
    assert!(
        contains(&content.bytes, "Subject: Plans\r\n"),
        "the Subject is a protected header inside"
    );

    // bob, a recipient of the message once it's sent, can't read the draft.
    let mut bobs = |_: &pgp::Recipients| Secrets {
        keys: bob.take().into_iter().collect(),
        missing: None,
    };
    let as_bob = open_protected(raw, USER, &[], &mut bobs).expect("protected");
    assert!(as_bob.content.is_none(), "encrypted to the sender only");

    // The local draft stays editable, as typed.
    let draft = w.store.get_draft(id).expect("read").expect("kept");
    assert!(draft.fields.body.contains(CANARY));
    assert!(!draft.dirty);
}

#[tokio::test]
async fn a_draft_not_to_be_encrypted_is_uploaded_as_it_is() {
    let w = world(true).await;
    save_draft(
        &w.store,
        w.account,
        None,
        &fields(CANARY, DraftSecurity::default()),
        NOW,
    )
    .expect("saved");
    w.upload(NOW).await;
    let copies = w.server_drafts().await;
    assert_eq!(copies.len(), 1);
    assert!(contains(&copies[0], CANARY));
}

/// Without an own key there's nothing to encrypt it to: it stays on this device, never in the
/// clear on the server, and is tried again with the backoff, so a key imported later uploads it
/// without an edit (review round 0).
#[tokio::test]
async fn without_an_own_key_an_encrypted_draft_stays_on_the_device() {
    let w = world(false).await;
    let id = save_draft(&w.store, w.account, None, &fields(CANARY, ENCRYPT), NOW).expect("saved");
    let report = w.upload(NOW).await;
    assert_eq!(report.uploaded, 0);
    assert!(w.server_drafts().await.is_empty(), "nothing uploaded");
    let draft = w.store.get_draft(id).expect("read").expect("kept");
    assert!(draft.dirty, "still to upload");
    assert!(draft.fields.body.contains(CANARY));
    assert_eq!(
        draft.attempts, 1,
        "a transient refusal, not the longest wait"
    );
}

/// An encrypted copy in the Drafts folder opens decrypted, with encryption still on; without the
/// key wrap it doesn't open, rather than as an empty draft that an edit would then upload over
/// the real one.
#[tokio::test]
async fn an_encrypted_draft_from_the_server_opens_decrypted() {
    let w = world(true).await;
    let raw = w.encrypted_to_alice(&OutgoingMessage {
        from: Address {
            name: None,
            email: USER.into(),
        },
        to: vec![Address {
            name: Some("Bob".into()),
            email: "bob@example.net".into(),
        }],
        subject: "From the other phone".into(),
        body_text: format!("{CANARY}\n"),
        message_id: Some("other-phone@example.org".into()),
        is_draft: true,
        attachments: vec![OutgoingAttachment {
            filename: "plan.txt".into(),
            mime_type: "text/plain".into(),
            bytes: b"step one".to_vec(),
        }],
        ..OutgoingMessage::default()
    });
    let message = w.stored(w.folder(Some(FolderRole::Drafts)), 7, &raw);

    assert!(matches!(
        open_draft(&w.store, message, NOW),
        Err(DraftError::Locked)
    ));
    assert!(w.store.list_drafts(w.account).expect("drafts").is_empty());

    let id = open_draft_protected(&w.store, &w.kw, message, NOW).expect("opens");
    let draft = w.store.get_draft(id).expect("read").expect("draft");
    assert!(draft.fields.body.contains(CANARY));
    assert_eq!(draft.fields.subject, "From the other phone");
    assert_eq!(draft.fields.to, ["Bob <bob@example.net>"]);
    assert!(draft.fields.security.encrypt, "it's sent encrypted too");
    assert_eq!(draft.fields.attachments.len(), 1);
    assert_eq!(draft.fields.attachments[0].filename, "plan.txt");
}

/// An S/MIME-encrypted copy in the Drafts folder (another client's, #667) is not an OpenPGP one
/// (#2433): it opens with the S/MIME keys only. Without them it's `Locked`, as an OpenPGP one
/// without its key wrap is; with keys that can't decrypt it (no own certificate here), it opens as
/// it did before S/MIME reading, with its `smime.p7m` attached and not encrypted.
#[tokio::test]
async fn an_smime_encrypted_draft_from_the_server_needs_the_smime_keys() {
    let w = world(true).await;
    let path = format!(
        "{}/../../../tests/fixtures/smime/messages/enveloped-cbc.eml",
        env!("CARGO_MANIFEST_DIR")
    );
    let raw = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let message = w.stored(w.folder(Some(FolderRole::Drafts)), 8, &raw);
    assert!(matches!(
        open_draft(&w.store, message, NOW),
        Err(DraftError::Locked)
    ));
    assert!(
        matches!(
            open_draft_protected(&w.store, &w.kw, message, NOW),
            Err(DraftError::Locked)
        ),
        "the OpenPGP key wrap never opens S/MIME"
    );
    let ops = TestKeyOps::new();
    let validator = TestChainValidator::new(Vec::new());
    let keys = OwnKeys {
        pgp: Some(&w.kw),
        smime: Some(SmimeAccess {
            ops: &ops,
            validator: &validator,
        }),
    };
    let id = open_draft_with_keys(&w.store, keys, message, NOW).expect("opens");
    let draft = w.store.get_draft(id).expect("read").expect("draft");
    assert!(!draft.fields.security.encrypt);
    assert_eq!(draft.fields.attachments.len(), 1);
    assert_eq!(draft.fields.attachments[0].filename, "smime.p7m");
}

/// A changed copy another device left (encrypted, with our Message-ID) can't be read by a
/// background sync: it stays on the server for the user to open, rather than being imported as
/// an empty draft.
#[tokio::test]
async fn an_encrypted_copy_changed_elsewhere_stays_on_the_server() {
    let w = world(true).await;
    let id = save_draft(&w.store, w.account, None, &fields("first", ENCRYPT), NOW).expect("saved");
    w.upload(NOW).await;
    let message_id = w
        .store
        .get_draft(id)
        .expect("read")
        .expect("draft")
        .message_id_header;
    let theirs = w.encrypted_to_alice(&OutgoingMessage {
        from: Address {
            name: None,
            email: USER.into(),
        },
        subject: "Plans".into(),
        body_text: format!("{CANARY}\n"),
        message_id: Some(message_id),
        is_draft: true,
        ..OutgoingMessage::default()
    });
    w.imap.mailbox().deliver("Drafts", theirs.clone()).await;

    save_draft(
        &w.store,
        w.account,
        Some(id),
        &fields("second", ENCRYPT),
        NOW + 1,
    )
    .expect("saved");
    w.upload(NOW + 1).await;

    let copies = w.server_drafts().await;
    assert_eq!(copies.len(), 2, "ours, and theirs left as it was");
    assert!(copies.contains(&theirs));
    let drafts = w.store.list_drafts(w.account).expect("drafts");
    assert_eq!(drafts.len(), 1, "no empty draft imported");

    // Opened from the Drafts folder, their copy comes in as a conflict copy with its own text,
    // not as our draft that shares its Message-ID.
    let ours = w.store.get_draft(id).expect("read").expect("draft");
    let their_uid = 2;
    assert_ne!(ours.server_uid, Some(their_uid));
    let drafts_folder = w.folder(Some(FolderRole::Drafts));
    // Without its body, it isn't taken for ours.
    let message = w.header_only(drafts_folder, their_uid, &theirs);
    assert!(matches!(
        open_draft_protected(&w.store, &w.kw, message, NOW + 2),
        Err(DraftError::BodyNotDownloaded)
    ));
    w.store.store_body(message, &theirs, NOW).expect("body");
    let opened = open_draft_protected(&w.store, &w.kw, message, NOW + 2).expect("opens");
    assert_ne!(opened, id);
    // Opened again, it's the same conflict copy, not another one.
    let again = open_draft_protected(&w.store, &w.kw, message, NOW + 3).expect("opens");
    assert_eq!(again, opened);
    assert_eq!(w.store.list_drafts(w.account).expect("drafts").len(), 2);
    let copy = w.store.get_draft(opened).expect("read").expect("draft");
    assert!(copy.is_conflict);
    assert!(copy.fields.body.contains(CANARY));
    assert_ne!(copy.message_id_header, ours.message_id_header);
    let ours_after = w.store.get_draft(id).expect("read").expect("draft");
    assert!(ours_after.fields.body.contains("second"), "ours unchanged");
}

/// A draft whose PGP/MIME structure is broken (one part, not RFC 3156 §4's two) counts as
/// encrypted: it doesn't open, rather than as a plain draft whose text is the armor, which an
/// edit would then upload in the clear over the real one.
#[tokio::test]
async fn a_malformed_encrypted_draft_does_not_open_as_a_plain_one() {
    let w = world(true).await;
    let raw = format!(
        "From: {USER}\r\nSubject: Broken\r\nMessage-ID: <broken@example.org>\r\n\
         MIME-Version: 1.0\r\nContent-Type: multipart/encrypted; \
         protocol=\"application/pgp-encrypted\"; boundary=\"b\"\r\n\r\n\
         --b\r\nContent-Type: application/octet-stream\r\n\r\n\
         -----BEGIN PGP MESSAGE-----\r\n\r\nwcBMA\r\n-----END PGP MESSAGE-----\r\n--b--\r\n"
    );
    let message = w.stored(w.folder(Some(FolderRole::Drafts)), 9, raw.as_bytes());

    assert!(matches!(
        open_draft(&w.store, message, NOW),
        Err(DraftError::Locked)
    ));
    assert!(matches!(
        open_draft_protected(&w.store, &w.kw, message, NOW),
        Err(DraftError::Locked)
    ));
    assert!(w.store.list_drafts(w.account).expect("drafts").is_empty());
}

/// An encrypted draft another client saved with protected headers (RFC 9788 §2: the outer
/// Subject is a placeholder) opens with the subject inside, and a reply to it uses that subject.
#[tokio::test]
async fn an_encrypted_draft_with_protected_headers_opens_with_its_real_subject() {
    let w = world(true).await;
    let parts = build_parts(&OutgoingMessage {
        from: Address {
            name: None,
            email: USER.into(),
        },
        to: vec![Address {
            name: None,
            email: "bob@example.net".into(),
        }],
        subject: "...".into(),
        body_text: "placeholder".into(),
        message_id: Some("protected@example.org".into()),
        is_draft: true,
        ..OutgoingMessage::default()
    })
    .expect("parts");
    let inner = format!(
        "Subject: The real plan\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{CANARY}\r\n"
    );
    let raw = pgp_encrypted_message(&parts, &w.encrypt_for_alice(inner.as_bytes()));
    let message = w.stored(w.folder(Some(FolderRole::Drafts)), 8, &raw);

    let id = open_draft_protected(&w.store, &w.kw, message, NOW).expect("opens");
    let draft = w.store.get_draft(id).expect("read").expect("draft");
    assert_eq!(draft.fields.subject, "The real plan");
    assert!(draft.fields.body.contains(CANARY));

    let reply =
        prepare_reply_protected(&w.store, &w.kw, message, ReplyKind::Reply, "x").expect("ready");
    assert_eq!(reply.subject, "Re: The real plan");

    // Edited and uploaded again, its subject stays hidden (#1581 review).
    let mut edited = draft.fields.clone();
    edited.body = format!("{CANARY}\nand more\n");
    save_draft(&w.store, w.account, Some(id), &edited, NOW + 1).expect("saved");
    w.upload(NOW + 1).await;
    let copies = w.server_drafts().await;
    let copy = copies
        .iter()
        .find(|c| contains(c, "multipart/encrypted"))
        .expect("uploaded encrypted");
    assert!(!contains(copy, "The real plan"), "no subject in the clear");
    assert_eq!(
        parse_message(copy).expect("parses").subject.as_deref(),
        Some("...")
    );
}

/// A reply to an inline-PGP encrypted message (a text/plain body holding a PGP MESSAGE block)
/// quotes its decrypted text, never the armored block, and is encrypted by default.
#[test]
fn a_reply_to_an_inline_encrypted_message_quotes_it_decrypted_and_encrypts() {
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let w = rt.block_on(world(true));
    let armored = w
        .encrypt_for_alice(format!("{CANARY}\n").as_bytes())
        .replace("\r\n", "\n")
        .replace('\n', "\r\n");
    let raw = format!(
        "From: Bob <bob@example.net>\r\nTo: {USER}\r\nSubject: Inline\r\n\
         Message-ID: <inline@example.net>\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n\
         {armored}"
    );
    let message = w.stored(w.folder(Some(FolderRole::Inbox)), 3, raw.as_bytes());

    let reply =
        prepare_reply_protected(&w.store, &w.kw, message, ReplyKind::Reply, "x").expect("ready");
    assert!(reply.body_text.contains(CANARY));
    assert!(!reply.body_text.contains("BEGIN PGP MESSAGE"));
    assert!(reply.protection().encrypt);
    assert_eq!(reply.subject, "Re: Inline");
}

/// A reply to an encrypted message quotes its decrypted text, in memory, and is encrypted by
/// default (Rule 47: today it quotes nothing readable and leaves encryption off).
#[test]
fn a_reply_to_an_encrypted_message_quotes_it_decrypted_and_encrypts() {
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let w = rt.block_on(world(true));
    let message = w.stored(
        w.folder(Some(FolderRole::Inbox)),
        1,
        &fixture("encrypted.eml"),
    );

    for kind in [ReplyKind::Reply, ReplyKind::ReplyAll, ReplyKind::Forward] {
        let draft =
            prepare_reply_protected(&w.store, &w.kw, message, kind, "Alice wrote:").expect("ready");
        assert!(draft.body_text.contains(FIXTURE_CANARY), "{kind:?}");
        assert!(draft.protection().encrypt, "{kind:?}");
        assert!(!draft.protection().allow_unencrypted);
    }
    let reply =
        prepare_reply_protected(&w.store, &w.kw, message, ReplyKind::Reply, "x").expect("ready");
    assert_eq!(reply.subject, "Re: Encrypted example");
    assert_eq!(reply.in_reply_to.as_deref(), Some("encrypted@example.org"));
}

/// It can't be decrypted (no key wrap): the reply quotes nothing and doesn't fail, and is still
/// encrypted by default.
#[test]
fn a_reply_to_an_encrypted_message_it_cant_open_quotes_nothing() {
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let w = rt.block_on(world(true));
    let message = w.stored(
        w.folder(Some(FolderRole::Inbox)),
        1,
        &fixture("encrypted.eml"),
    );
    for kind in [ReplyKind::Reply, ReplyKind::Forward] {
        let draft = prepare_reply(&w.store, message, kind, "Alice wrote:").expect("ready");
        assert!(!draft.body_text.contains("BEGIN PGP"), "{kind:?}");
        assert!(!draft.body_text.contains(FIXTURE_CANARY), "{kind:?}");
        assert!(draft.protection().encrypt, "{kind:?}");
        assert!(draft.attachments.is_empty());
        assert_eq!(
            draft.forward_attachments_of, None,
            "not the ciphertext parts"
        );
    }
    // A key that's on file but isn't the one it was encrypted to: the same.
    let other = rt.block_on(world(false));
    let message = other.stored(
        other.folder(Some(FolderRole::Inbox)),
        1,
        &fixture("encrypted.eml"),
    );
    let draft = prepare_reply_protected(&other.store, &other.kw, message, ReplyKind::Reply, "x")
        .expect("ready");
    assert!(!draft.body_text.contains(FIXTURE_CANARY));
    assert!(draft.protection().encrypt);
}

/// A forward of an encrypted message takes its decrypted files along, not the ciphertext parts.
#[test]
fn a_forward_of_an_encrypted_message_takes_its_decrypted_files() {
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let w = rt.block_on(world(true));
    let raw = w.encrypted_to_alice(&OutgoingMessage {
        from: Address {
            name: Some("Bob".into()),
            email: "bob@example.net".into(),
        },
        to: vec![Address {
            name: None,
            email: USER.into(),
        }],
        subject: "Files".into(),
        body_text: format!("{CANARY}\n"),
        message_id: Some("files@example.net".into()),
        attachments: vec![OutgoingAttachment {
            filename: "plan.pdf".into(),
            mime_type: "application/pdf".into(),
            bytes: b"%PDF-1.4 plan".to_vec(),
        }],
        ..OutgoingMessage::default()
    });
    let message = w.stored(w.folder(Some(FolderRole::Inbox)), 2, &raw);
    let draft = prepare_reply_protected(&w.store, &w.kw, message, ReplyKind::Forward, "Fwd:")
        .expect("ready");
    assert!(draft.body_text.contains(CANARY));
    assert_eq!(draft.forward_attachments_of, None);
    assert_eq!(draft.attachments.len(), 1);
    assert_eq!(draft.attachments[0].filename, "plan.pdf");
    assert_eq!(draft.attachments[0].bytes, b"%PDF-1.4 plan");
    assert!(draft.protection().encrypt);

    // A reply doesn't take files along.
    let reply =
        prepare_reply_protected(&w.store, &w.kw, message, ReplyKind::Reply, "x").expect("ready");
    assert!(reply.attachments.is_empty());
}

/// A plain message's reply is as before: nothing turned on.
#[test]
fn a_reply_to_a_plain_message_leaves_encryption_off() {
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let w = rt.block_on(world(true));
    let raw = mailcrane_mime::build_message(&OutgoingMessage {
        from: Address {
            name: None,
            email: "bob@example.net".into(),
        },
        to: vec![Address {
            name: None,
            email: USER.into(),
        }],
        subject: "Plain".into(),
        body_text: "plain text\n".into(),
        message_id: Some("plain@example.net".into()),
        ..OutgoingMessage::default()
    })
    .expect("build");
    let message = w.stored(w.folder(Some(FolderRole::Inbox)), 3, &raw);
    let draft =
        prepare_reply_protected(&w.store, &w.kw, message, ReplyKind::Reply, "x").expect("ready");
    assert!(draft.body_text.contains("plain text"));
    assert!(!draft.protection().encrypt);
}
