//! Signed and encrypted sending through the outbox (#527), against the testkit's fake SMTP
//! server: refused without recipient keys, no plaintext at rest, a copy of its own for each Bcc
//! recipient, and Undo and Delete taking the copies with the message. Every identity is on
//! example.org.

#![cfg(test)]

use std::time::Duration;

use mailcrane_core::compose::{ComposeDraft, ComposeSecurity, SendAttempt, SendError, SendOptions};
use mailcrane_core::outbox::*;
use mailcrane_core::pgp::{self, open_protected, Opened, PublicKey, Secrets};
use mailcrane_core::secret_at_rest::WrapPolicy;
use mailcrane_core::secrets::{Secret, SecretKey, SecretStore};
use mailcrane_pgp::SecretKeyMaterial;
use mailcrane_store::{AccountId, NewAccount, OutboxId, OutboxState, Security, Store};
use mailcrane_testkit::{FakeSmtp, Fault, MemoryKeyWrap, MemorySecretStore, Quirk};

const HANG_GUARD: Duration = Duration::from_secs(60);
const NOW: i64 = 1_800_000_000;
const ALICE: &str = "alice@example.org";
const CANARY: &str = "CANARY-527-outbox-plaintext";

const BOTH: ComposeSecurity = ComposeSecurity {
    sign: true,
    encrypt: true,
    allow_unencrypted: false,
    scheme: mailcrane_core::compose::Scheme::OpenPgp,
};

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/pgp/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

struct World {
    dir: tempfile::TempDir,
    smtp: FakeSmtp,
    store: Store,
    kw: MemoryKeyWrap,
    secrets: MemorySecretStore,
    account: AccountId,
    /// The secret keys of bob, carol and erin, generated here, to read as them.
    peers: Vec<(String, SecretKeyMaterial)>,
}

/// alice's account with her own key, and the public keys of bob, carol and erin. dave has none.
async fn world() -> World {
    world_on(FakeSmtp::builder().start().await.expect("fake smtp")).await
}

/// [`world`] on a fake SMTP server set up by the test.
async fn world_on(smtp: FakeSmtp) -> World {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice Example".into(),
            email: ALICE.into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: smtp.addr().port(),
            smtp_security: Security::Tls,
            username: ALICE.into(),
        })
        .unwrap();
    let secrets = MemorySecretStore::new();
    secrets
        .put(
            &SecretKey::account_password(account.0),
            &Secret::from_string("s3cret-value".into()),
        )
        .unwrap();
    let kw = MemoryKeyWrap::new();
    pgp::import(
        &store,
        &kw,
        &fixture("alice.sec.asc"),
        None,
        None,
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    let peers = ["bob", "carol", "erin"]
        .iter()
        .map(|name| {
            let email = format!("{name}@example.org");
            let secret = mailcrane_pgp::generate(&format!("{name} <{email}>")).unwrap();
            let public = secret.public_key_bytes().unwrap();
            pgp::import(&store, &kw, &public, None, None, WrapPolicy::Plain, NOW).unwrap();
            (email, secret)
        })
        .collect();
    World {
        dir,
        smtp,
        store,
        kw,
        secrets,
        account,
        peers,
    }
}

impl World {
    fn draft(&self, to: &[&str], bcc: &[&str], security: ComposeSecurity) -> ComposeDraft {
        ComposeDraft {
            account_id: self.account,
            to: to.iter().map(|a| (*a).to_owned()).collect(),
            cc: vec![],
            bcc: bcc.iter().map(|a| (*a).to_owned()).collect(),
            subject: "Plans".into(),
            body_text: format!("Hello,\n{CANARY}\nFrom Alice\n"),
            in_reply_to: None,
            references: vec![],
            attachments: Vec::new(),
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

    fn enqueue(&self, draft: &ComposeDraft, not_before: i64) -> Result<OutboxId, SendError> {
        enqueue_protected(&self.store, &self.kw, draft, None, not_before, NOW)
    }

    fn options(&self) -> SendOptions {
        SendOptions {
            timeout: HANG_GUARD,
            extra_root_certs: vec![self.smtp.root_cert_der().to_vec()],
        }
    }

    async fn send_due(&self, now: i64) -> OutboxReport {
        send_due(
            &self.store,
            &self.secrets,
            self.account,
            &self.options(),
            now,
        )
        .await
        .expect("send_due")
    }

    fn peer(&self, email: &str) -> SecretKeyMaterial {
        let (_, secret) = self.peers.iter().find(|(e, _)| e == email).unwrap();
        SecretKeyMaterial::from_unwrapped(zeroize::Zeroizing::new(secret.expose().to_vec()))
            .unwrap()
    }

    /// Opens `raw` as `email`, with alice's public key on file.
    fn open_as(&self, raw: &[u8], email: &str) -> Opened {
        let alice = mailcrane_pgp::parse_keys(&fixture("alice.sec.asc"))
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        let alice = mailcrane_pgp::unlock(alice, None)
            .unwrap()
            .public_key_bytes()
            .unwrap();
        let keys = [PublicKey {
            key: &alice,
            on_file: true,
        }];
        let mut slot = Some(self.peer(email));
        let mut secrets = |_: &pgp::Recipients| Secrets {
            keys: slot.take().into_iter().collect(),
            missing: None,
        };
        open_protected(raw, ALICE, &keys, &mut secrets).unwrap()
    }

    /// Every byte the database keeps on disk: the main file, the WAL and the journal.
    fn bytes_at_rest(&self) -> Vec<u8> {
        let mut all = Vec::new();
        for entry in std::fs::read_dir(self.dir.path()).unwrap() {
            all.extend(std::fs::read(entry.unwrap().path()).unwrap_or_default());
        }
        all
    }
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|w| w == needle.as_bytes())
}

fn plaintext(opened: &Opened) -> String {
    String::from_utf8_lossy(&opened.content.as_ref().expect("opened").bytes).into_owned()
}

#[tokio::test]
async fn an_encrypted_message_keeps_no_plaintext_at_rest_and_each_bcc_gets_its_own_copy() {
    let w = world().await;
    let id = w
        .enqueue(
            &w.draft(&["bob@example.org"], &["carol@example.org"], BOTH),
            0,
        )
        .unwrap();

    let row = w.store.get_outbox(id).unwrap().unwrap();
    assert!(row.encrypted);
    assert!(row.fields.body.is_empty(), "no body in the row");
    assert!(row.fields.rich_json.is_none());
    assert_eq!(row.fields.subject, "Plans", "the Subject stays");
    assert!(
        !row.envelope_to.iter().any(|a| a == "carol@example.org"),
        "carol gets her own copy, not the main message"
    );
    assert_eq!(w.store.outbox_bcc_copies(id).unwrap().len(), 1);
    assert!(
        !contains(&w.bytes_at_rest(), CANARY),
        "the text is nowhere in the database, its WAL or journal"
    );

    let report = w.send_due(NOW).await;
    assert_eq!((report.sent, report.remaining), (1, 0));
    let sent = w.smtp.sent().await;
    assert_eq!(sent.len(), 2, "carol's copy and the main message");
    let copy = sent
        .iter()
        .find(|m| m.envelope_to == ["carol@example.org"])
        .expect("carol's copy");
    let main = sent
        .iter()
        .find(|m| m.envelope_to == ["bob@example.org"])
        .expect("the main message");
    for m in [copy, main] {
        assert!(!contains(&m.data, CANARY), "encrypted on the wire");
        assert!(
            !String::from_utf8_lossy(&m.data)
                .to_ascii_lowercase()
                .contains("carol@"),
            "no one but carol's copy names carol, and that only in its envelope"
        );
    }
    assert!(plaintext(&w.open_as(&main.data, "bob@example.org")).contains(CANARY));
    assert!(plaintext(&w.open_as(&copy.data, "carol@example.org")).contains(CANARY));
    assert!(!contains(&w.bytes_at_rest(), CANARY), "nor after sending");
}

#[tokio::test]
async fn a_missing_recipient_key_refuses_the_send_unless_the_user_confirms() {
    let w = world().await;
    let draft = w.draft(&["bob@example.org", "dave@example.org"], &[], BOTH);
    match w.enqueue(&draft, 0) {
        Err(SendError::MissingKeys { addresses }) => {
            assert_eq!(addresses, ["dave@example.org"]);
        }
        other => panic!("{other:?}"),
    }
    assert!(
        w.store.list_outbox(w.account).unwrap().is_empty(),
        "nothing queued"
    );

    let confirmed = ComposeDraft {
        security: Some(ComposeSecurity {
            allow_unencrypted: true,
            ..BOTH
        }),
        ..draft
    };
    let id = w.enqueue(&confirmed, 0).unwrap();
    let row = w.store.get_outbox(id).unwrap().unwrap();
    assert!(!row.encrypted, "sent signed only");
    assert!(row.fields.body.contains(CANARY));
    assert!(contains(&row.raw, "BEGIN PGP SIGNATURE"));
}

#[tokio::test]
async fn the_plain_entry_points_refuse_a_protected_draft() {
    let w = world().await;
    let draft = w.draft(&["bob@example.org"], &[], BOTH);
    assert!(matches!(
        enqueue(&w.store, &draft, 0, NOW),
        Err(SendError::KeyUnavailable)
    ));
    assert!(w.store.list_outbox(w.account).unwrap().is_empty());
}

#[tokio::test]
async fn undo_and_edit_decrypt_the_message_and_need_the_key() {
    let w = world().await;
    let draft = w.draft(&["bob@example.org"], &["carol@example.org"], BOTH);
    let id = w.enqueue(&draft, NOW + 60).unwrap();

    // Without the key wrap nothing changes: it is still queued, copies and all.
    assert!(matches!(
        undo_send(&w.store, id, NOW),
        Err(OutboxError::Locked)
    ));
    assert!(matches!(edit(&w.store, id, NOW), Err(OutboxError::Locked)));
    assert_eq!(
        w.store.get_outbox(id).unwrap().unwrap().state,
        OutboxState::Queued
    );
    assert_eq!(w.store.outbox_bcc_copies(id).unwrap().len(), 1);

    let back = undo_send_protected(&w.store, &w.kw, id, NOW)
        .unwrap()
        .expect("in time");
    let saved = w.store.get_draft(back).unwrap().unwrap();
    assert!(
        saved.fields.body.contains(CANARY),
        "{:?}",
        saved.fields.body
    );
    assert_eq!(saved.fields.bcc, ["carol@example.org"]);
    // Sent again, it is encrypted again (self-review on #1537).
    assert_eq!(
        saved.fields.security,
        mailcrane_store::DraftSecurity {
            chosen: true,
            sign: true,
            encrypt: true,
            scheme: mailcrane_store::SecurityScheme::OpenPgp,
        }
    );
    let again = mailcrane_core::drafts::compose_of_fields(w.account, saved.fields.clone());
    assert!(again.protection().sign && again.protection().encrypt);
    assert!(w.store.get_outbox(id).unwrap().is_none());
    assert!(
        w.store.outbox_bcc_copies(id).unwrap().is_empty(),
        "the copies go with it"
    );
    assert!(w.smtp.sent().await.is_empty(), "nothing sent");

    let id = w.enqueue(&draft, NOW + 60).unwrap();
    let edited = edit_protected(&w.store, &w.kw, id, NOW).unwrap();
    let saved = w.store.get_draft(edited).unwrap().unwrap();
    assert!(saved.fields.body.contains(CANARY));
    assert!(saved.fields.security.encrypt, "Edit keeps it too");
}

#[tokio::test]
async fn a_retry_sends_only_the_bcc_copies_not_yet_accepted() {
    let w = world().await;
    let id = w
        .enqueue(
            &w.draft(
                &["bob@example.org"],
                &["carol@example.org", "erin@example.org"],
                BOTH,
            ),
            0,
        )
        .unwrap();
    let copies = w.store.outbox_bcc_copies(id).unwrap();
    let carol = copies
        .iter()
        .find(|c| c.address == "carol@example.org")
        .unwrap()
        .position;

    // A try that got carol's copy through, then lost the connection.
    let prepared = prepare(&w.store, &w.secrets, id, &w.options(), NOW).unwrap();
    assert!(prepared.is_some(), "claimed");
    let outcome = record_attempt(
        &w.store,
        id,
        SendAttempt {
            epoch: w.store.sign_in_epoch(w.account),
            result: Err(SendError::CannotConnect),
            bcc_sent: vec![carol],
            bcc_refused: vec![],
        },
        NOW,
    )
    .await
    .unwrap();
    assert!(matches!(outcome, SendOutcome::Queued { .. }), "{outcome:?}");

    let report = w.send_due(NOW + 3_600).await;
    assert_eq!((report.sent, report.remaining), (1, 0));
    let sent = w.smtp.sent().await;
    let mut to: Vec<_> = sent.iter().map(|m| m.envelope_to.join(",")).collect();
    to.sort();
    assert_eq!(to, ["bob@example.org", "erin@example.org"], "carol once");
}

#[tokio::test]
async fn delete_keeps_the_copies_for_undo_and_the_purge_drops_them() {
    let w = world().await;
    let id = w
        .enqueue(
            &w.draft(&["bob@example.org"], &["carol@example.org"], BOTH),
            NOW + 60,
        )
        .unwrap();
    delete(&w.store, id, NOW).unwrap();
    assert_eq!(w.store.outbox_bcc_copies(id).unwrap().len(), 1, "held");
    assert!(undo_delete(&w.store, id, NOW).unwrap());
    assert_eq!(w.store.outbox_bcc_copies(id).unwrap().len(), 1, "back");

    delete(&w.store, id, NOW).unwrap();
    purge_deleted(&w.store, NOW + DELETE_HOLD_SECS + 1).unwrap();
    assert!(w.store.outbox_bcc_copies(id).unwrap().is_empty(), "purged");
}

/// Self-review on #1537: a Bcc address the server refuses is listed as refused, as a To address
/// would be, and everyone else still gets the message.
#[tokio::test]
async fn a_refused_bcc_address_doesnt_stop_the_others() {
    let smtp = FakeSmtp::builder()
        .fault(Fault::RejectRecipient("erin@example.org".into()))
        .start()
        .await
        .expect("fake smtp");
    let w = world_on(smtp).await;
    let id = w
        .enqueue(
            &w.draft(
                &["bob@example.org"],
                &["carol@example.org", "erin@example.org"],
                BOTH,
            ),
            0,
        )
        .unwrap();
    let report = w.send_due(NOW).await;
    assert_eq!((report.sent, report.failed), (1, 0));
    let mut to: Vec<_> = w
        .smtp
        .sent()
        .await
        .iter()
        .map(|m| m.envelope_to.join(","))
        .collect();
    to.sort();
    assert_eq!(to, ["bob@example.org", "carol@example.org"]);
    let row = w.store.get_outbox(id).unwrap().unwrap();
    assert_eq!(row.state, OutboxState::Sent);
    assert_eq!(row.rejected, ["erin@example.org"]);
}

/// Every recipient a Bcc, and the server refuses them all: nobody got it, so it failed.
#[tokio::test]
async fn only_refused_bcc_copies_fail_the_send() {
    let smtp = FakeSmtp::builder()
        .fault(Fault::RejectRecipient("carol@example.org".into()))
        .start()
        .await
        .expect("fake smtp");
    let w = world_on(smtp).await;
    w.enqueue(&w.draft(&[], &["carol@example.org"], BOTH), 0)
        .unwrap();
    let report = w.send_due(NOW).await;
    assert_eq!((report.sent, report.failed), (0, 1));
}

/// Self-review on #1537: each copy is marked sent the moment the server takes it, before the
/// attempt is recorded, so an app killed part-way never sends it again.
#[tokio::test]
async fn each_bcc_copy_is_marked_sent_as_the_server_takes_it() {
    let w = world().await;
    let id = w
        .enqueue(
            &w.draft(
                &["bob@example.org"],
                &["carol@example.org", "erin@example.org"],
                BOTH,
            ),
            0,
        )
        .unwrap();
    let prepared = prepare(&w.store, &w.secrets, id, &w.options(), NOW)
        .unwrap()
        .unwrap();
    let mut marked = Vec::new();
    let attempt =
        mailcrane_core::compose::send_prepared_attempt(prepared, |position, delivered| {
            assert!(delivered);
            mark_copy_done(&w.store, id, position, delivered);
            marked.push(position);
        })
        .await;
    marked.sort();
    assert_eq!(marked, [0, 1]);
    // Not recorded yet (as if the app stopped here), and both are already marked.
    assert!(w
        .store
        .outbox_bcc_copies(id)
        .unwrap()
        .iter()
        .all(|c| c.sent));
    assert!(attempt.result.is_ok());
}

/// Self-review on #1537: once a Bcc copy went out, Undo and Edit are too late, as sending it
/// again would reach that recipient twice.
#[tokio::test]
async fn a_partly_sent_message_cant_be_taken_back() {
    let w = world().await;
    let id = w
        .enqueue(
            &w.draft(&["bob@example.org"], &["carol@example.org"], BOTH),
            NOW + 60,
        )
        .unwrap();
    w.store.outbox_bcc_sent(id, &[0]).unwrap();
    assert!(partly_sent(&w.store, id).unwrap());
    assert_eq!(undo_send_protected(&w.store, &w.kw, id, NOW).unwrap(), None);
    assert!(matches!(
        edit_protected(&w.store, &w.kw, id, NOW),
        Err(OutboxError::NotFound)
    ));
    assert_eq!(
        w.store.get_outbox(id).unwrap().unwrap().state,
        OutboxState::Queued,
        "still queued, to send the rest"
    );
}

/// Self-review on #1537: a scheduled encrypted message with Bcc copies isn't handed to a server
/// that could hold it, which would get only the main message: this device sends it all.
#[tokio::test]
async fn a_scheduled_message_with_bcc_copies_is_sent_by_this_device() {
    let smtp = FakeSmtp::builder()
        .quirk(Quirk::FutureRelease)
        .start()
        .await
        .expect("fake smtp");
    let w = world_on(smtp).await;
    let at = NOW + 3_600;
    let id = schedule_protected(
        &w.store,
        &w.kw,
        &w.draft(&["bob@example.org"], &["carol@example.org"], BOTH),
        at,
        NOW,
    )
    .unwrap();
    w.send_due(NOW).await;
    assert!(w.smtp.sent().await.is_empty(), "nothing handed over early");
    assert_eq!(
        w.store.get_outbox(id).unwrap().unwrap().schedule_mode,
        mailcrane_store::ScheduleMode::Device
    );
    let report = w.send_due(at).await;
    assert_eq!(report.sent, 1);
    assert_eq!(
        w.smtp.sent().await.len(),
        2,
        "carol's copy and the main message"
    );
}

/// #1537 review: a copy delivered in an earlier attempt still counts. Carol's copy went, then the
/// connection dropped; on the retry the server refuses Bob for good. Carol has it, so it was sent,
/// with Bob refused, and not failed.
#[tokio::test]
async fn a_retry_counts_the_copies_an_earlier_attempt_delivered() {
    let smtp = FakeSmtp::builder()
        .fault(Fault::RejectRecipient("bob@example.org".into()))
        .start()
        .await
        .expect("fake smtp");
    let w = world_on(smtp).await;
    let id = w
        .enqueue(
            &w.draft(&["bob@example.org"], &["carol@example.org"], BOTH),
            0,
        )
        .unwrap();
    assert!(prepare(&w.store, &w.secrets, id, &w.options(), NOW)
        .unwrap()
        .is_some());
    let outcome = record_attempt(
        &w.store,
        id,
        SendAttempt {
            epoch: w.store.sign_in_epoch(w.account),
            result: Err(SendError::CannotConnect),
            bcc_sent: vec![0],
            bcc_refused: vec![],
        },
        NOW,
    )
    .await
    .unwrap();
    assert!(matches!(outcome, SendOutcome::Queued { .. }), "{outcome:?}");

    let report = w.send_due(NOW + 3_600).await;
    assert_eq!((report.sent, report.failed), (1, 0));
    let row = w.store.get_outbox(id).unwrap().unwrap();
    assert_eq!(row.state, OutboxState::Sent);
    assert_eq!(row.rejected, ["bob@example.org"]);
}

/// #1537 review: a copy whose address is refused for good is done with but not delivered. With
/// it the only recipient, the send failed, nothing went out, and the message can still be taken
/// back to fix the address.
#[tokio::test]
async fn a_refused_bcc_copy_isnt_counted_as_delivered() {
    let smtp = FakeSmtp::builder()
        .fault(Fault::RejectRecipient("carol@example.org".into()))
        .start()
        .await
        .expect("fake smtp");
    let w = world_on(smtp).await;
    let id = w
        .enqueue(&w.draft(&[], &["carol@example.org"], BOTH), 0)
        .unwrap();
    let report = w.send_due(NOW).await;
    assert_eq!((report.sent, report.failed), (0, 1));
    let copies = w.store.outbox_bcc_copies(id).unwrap();
    assert!(copies[0].refused && !copies[0].sent, "{copies:?}");
    assert!(!partly_sent(&w.store, id).unwrap());
    let edited = edit_protected(&w.store, &w.kw, id, NOW).unwrap();
    assert_eq!(
        w.store.get_draft(edited).unwrap().unwrap().fields.bcc,
        ["carol@example.org"]
    );
}

/// #1537 review: a refused copy isn't sent again on a retry, and its address is still reported.
#[tokio::test]
async fn a_retry_reports_a_copy_refused_earlier_and_doesnt_send_it_again() {
    let w = world().await;
    let id = w
        .enqueue(
            &w.draft(&["bob@example.org"], &["carol@example.org"], BOTH),
            0,
        )
        .unwrap();
    assert!(prepare(&w.store, &w.secrets, id, &w.options(), NOW)
        .unwrap()
        .is_some());
    record_attempt(
        &w.store,
        id,
        SendAttempt {
            epoch: w.store.sign_in_epoch(w.account),
            result: Err(SendError::CannotConnect),
            bcc_sent: vec![],
            bcc_refused: vec![0],
        },
        NOW,
    )
    .await
    .unwrap();
    let report = w.send_due(NOW + 3_600).await;
    assert_eq!(report.sent, 1);
    let to: Vec<_> = w
        .smtp
        .sent()
        .await
        .iter()
        .map(|m| m.envelope_to.join(","))
        .collect();
    assert_eq!(to, ["bob@example.org"]);
    let row = w.store.get_outbox(id).unwrap().unwrap();
    assert_eq!(row.rejected, ["carol@example.org"]);
}

/// #3013, path 8: the photo loses its details before the message is signed
/// and encrypted, so the recipient's decrypted copy has none of them; Undo
/// gives back the draft's choice.
#[tokio::test]
async fn strip_photo_details_before_signing_and_encrypting() {
    let w = world().await;
    let path = format!(
        "{}/../../../tests/fixtures/photos/gps-camera-owner.jpg",
        env!("CARGO_MANIFEST_DIR")
    );
    let original = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut draft = w.draft(&["bob@example.org"], &[], BOTH);
    draft.attachments.push(mailcrane_mime::OutgoingAttachment {
        filename: "beach.jpg".into(),
        mime_type: "image/jpeg".into(),
        bytes: original,
    });
    let id = w.enqueue(&draft, NOW + 60).unwrap();
    let raw = w.store.get_outbox(id).unwrap().unwrap().raw;
    let opened = w.open_as(&raw, "bob@example.org");
    let inner = opened.content.as_ref().expect("opened").bytes.to_vec();
    let files = mailcrane_mime::attachments_of(&inner).unwrap();
    assert_eq!(files.len(), 1);
    for detail in [
        "ExampleCam",
        "Ann Example",
        "owner@example.org",
        "12.345678",
    ] {
        assert!(!contains(&files[0].bytes, detail), "{detail} was signed in");
    }
    let back = undo_send_protected(&w.store, &w.kw, id, NOW)
        .unwrap()
        .expect("in time");
    assert!(
        !w.store
            .get_draft(back)
            .unwrap()
            .unwrap()
            .fields
            .keep_photo_details
    );
}
