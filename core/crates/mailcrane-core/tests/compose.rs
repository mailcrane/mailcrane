//! Sending a composed message against the testkit's fake SMTP server.
//! Never a real mailbox. Nested in `compose` so that
//! `cargo test -p mailcrane-core compose` runs these too.

#![cfg(test)]

mod compose {
    use std::time::Duration;

    use mailcrane_core::compose::*;
    use mailcrane_core::secrets::{Secret, SecretKey, SecretStore};
    use mailcrane_mime::{parse_message, AddressProblem};
    use mailcrane_store::{AccountId, NewAccount, Security, Store};
    use mailcrane_testkit::{FakeSmtp, Fault, MemorySecretStore};

    /// Only a hang guard: a busy machine (a Gradle build, disk or memory
    /// pressure) can stall the fake servers for seconds, and a short limit
    /// would fail the test for that alone (#409, as in #362).
    const HANG_GUARD: Duration = Duration::from_secs(60);

    struct Setup {
        smtp: FakeSmtp,
        store: Store,
        secrets: MemorySecretStore,
        account: AccountId,
    }

    async fn setup(faults: &[Fault], security: Security) -> Setup {
        let mut builder = FakeSmtp::builder();
        for fault in faults {
            builder = builder.fault(fault.clone());
        }
        let smtp = builder.start().await.expect("fake smtp");
        let port = match security {
            Security::Tls => smtp.addr().port(),
            Security::Starttls => smtp.starttls_addr().port(),
        };
        let store = Store::open_in_memory().expect("store");
        let account = store
            .insert_account(&NewAccount {
                display_name: "Ann Example".into(),
                email: "ann@example.org".into(),
                imap_host: "localhost".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "localhost".into(),
                smtp_port: port,
                smtp_security: security,
                username: "ann@example.org".into(),
            })
            .expect("account");
        let secrets = MemorySecretStore::new();
        secrets
            .put(
                &SecretKey::account_password(account.0),
                &Secret::from_string("s3cret-value".into()),
            )
            .expect("password");
        Setup {
            smtp,
            store,
            secrets,
            account,
        }
    }

    fn options(s: &Setup) -> SendOptions {
        SendOptions {
            timeout: HANG_GUARD,
            extra_root_certs: vec![s.smtp.root_cert_der().to_vec()],
        }
    }

    fn draft(account: AccountId) -> ComposeDraft {
        ComposeDraft {
            security: Default::default(),
            priority: Default::default(),
            request_read_receipt: false,
            keep_photo_details: false,
            account_id: account,
            to: vec!["Bob Example <bob@example.net>".into()],
            cc: vec!["\"Example, Carol\" <carol@example.com>".into()],
            bcc: vec!["dan@example.org".into()],
            subject: "Grüße".into(),
            body_text: "Hello Bob,\nsee you at noon.\n".into(),
            in_reply_to: None,
            references: vec![],
            attachments: Vec::new(),
            forward_attachments_of: None,
            forward_excluded: Vec::new(),
            rich: None,
            identity: None,
        }
    }

    async fn run(s: &Setup, d: &ComposeDraft) -> Result<SendReport, SendError> {
        tokio::time::timeout(2 * HANG_GUARD, send(&s.store, &s.secrets, d, &options(s)))
            .await
            .expect("send must not hang")
    }

    /// What the app does with a prepared send (the FFI's `send_with`): send it,
    /// then settle a rejected login against the sign-in it read the password
    /// under (#1873).
    async fn finish(
        store: &Store,
        account: AccountId,
        prepared: mailcrane_core::compose::PreparedSend,
    ) -> Result<(), SendError> {
        let epoch = prepared.sign_in_epoch();
        mailcrane_core::compose::send_prepared(prepared)
            .await
            .map(|_| ())
            .map_err(|e| mailcrane_core::compose::settle_sign_out(store, account, epoch, e))
    }

    #[tokio::test]
    async fn sends_end_to_end_over_tls_and_starttls() {
        for security in [Security::Tls, Security::Starttls] {
            let s = setup(&[], security).await;
            let report = run(&s, &draft(s.account)).await.expect("sent");
            assert!(report.rejected.is_empty());

            let sent = s.smtp.sent().await;
            assert_eq!(sent.len(), 1);
            let m = &sent[0];
            assert_eq!(m.envelope_from.as_deref(), Some("ann@example.org"));
            assert_eq!(
                m.envelope_to,
                vec!["bob@example.net", "carol@example.com", "dan@example.org"]
            );
            let raw = String::from_utf8_lossy(&m.data).to_ascii_lowercase();
            assert!(!raw.contains("bcc:"), "no Bcc header on the wire");
            assert!(!raw.contains("dan@example.org"));

            let parsed = parse_message(&m.data).expect("parses");
            assert_eq!(parsed.subject.as_deref(), Some("Grüße"));
            assert_eq!(parsed.from[0].name.as_deref(), Some("Ann Example"));
            assert_eq!(parsed.from[0].email, "ann@example.org");
            assert_eq!(parsed.to[0].email, "bob@example.net");
            assert_eq!(parsed.cc[0].name.as_deref(), Some("Example, Carol"));
            assert!(parsed
                .message_id
                .unwrap_or_default()
                .ends_with("@example.org"));
            assert_eq!(
                parsed.text_plain.unwrap_or_default().replace("\r\n", "\n"),
                "Hello Bob,\nsee you at noon.\n"
            );
        }
    }

    #[tokio::test]
    async fn a_reply_carries_thread_headers_on_the_wire() {
        use mailcrane_store::{Flags, NewFolder, NewMessageHeader};
        let s = setup(&[], Security::Tls).await;
        let folder = s
            .store
            .upsert_folder(&NewFolder {
                account_id: s.account,
                remote_name: "INBOX".into(),
                display_name: "INBOX".into(),
                delimiter: Some("/".into()),
                role: None,
                uidvalidity: Some(1),
                uidnext: Some(2),
                highestmodseq: None,
                is_subscribed: true,
                selectable: true,
                virtual_role: None,
            })
            .expect("folder");
        let raw = b"From: Bob Example <bob@example.net>\r\n\
To: Ann Example <ann@example.org>, carol@example.com\r\n\
Subject: Lunch\r\n\
Message-ID: <m2@example.net>\r\n\
References: <m1@example.net>\r\n\
In-Reply-To: <m1@example.net>\r\n\
\r\n\
Noon?\r\n";
        let id = s
            .store
            .upsert_message_header(&NewMessageHeader {
                folder_id: folder,
                uid: 1,
                message_id_header: Some("m2@example.net".into()),
                in_reply_to: None,
                references_json: "[]".into(),
                thread_id: None,
                subject: "Lunch".into(),
                from_name: Some("Bob Example".into()),
                from_addr: Some("bob@example.net".into()),
                to_json: "[]".into(),
                cc_json: "[]".into(),
                date: 1_795_516_920,
                internal_date: 1_795_516_920,
                size: raw.len() as i64,
                flags: Flags::default(),
                keywords_json: "[]".into(),
                has_attachments: false,
                snippet: String::new(),
                attachment_names: None,
            })
            .expect("message");
        assert_eq!(
            prepare_reply(&s.store, id, ReplyKind::Reply, "Bob wrote:"),
            Err(ReplyError::BodyNotDownloaded)
        );
        s.store.store_body(id, raw, 0).expect("body");

        let mut reply =
            prepare_reply(&s.store, id, ReplyKind::ReplyAll, "Bob wrote:").expect("reply");
        assert_eq!(
            reply.to,
            ["Bob Example <bob@example.net>", "carol@example.com"]
        );
        reply.body_text.insert_str(0, "Noon works.");
        run(&s, &reply).await.expect("sent");

        let sent = s.smtp.sent().await;
        let parsed = parse_message(&sent[0].data).expect("parses");
        assert_eq!(parsed.subject.as_deref(), Some("Re: Lunch"));
        assert_eq!(parsed.in_reply_to, ["m2@example.net"]);
        assert_eq!(parsed.references, ["m1@example.net", "m2@example.net"]);
        let text = parsed.text_plain.unwrap_or_default().replace("\r\n", "\n");
        assert!(
            text.starts_with("Noon works.\n\nBob wrote:\n> Noon?"),
            "{text}"
        );
        assert_eq!(
            prepare_reply(
                &s.store,
                mailcrane_store::MessageId(999),
                ReplyKind::Reply,
                ""
            ),
            Err(ReplyError::NotFound)
        );
    }

    #[tokio::test]
    async fn invalid_recipients_send_nothing() {
        let s = setup(&[], Security::Tls).await;
        let mut d = draft(s.account);
        d.to.push("not an address".into());
        assert_eq!(
            run(&s, &d).await,
            Err(SendError::InvalidRecipients(vec![RecipientError {
                field: RecipientField::To,
                entry: 1,
                problem: AddressProblem::MissingAt
            }]))
        );
        d.to.clear();
        d.cc.clear();
        d.bcc.clear();
        assert_eq!(run(&s, &d).await, Err(SendError::NoRecipients));
        assert!(s.smtp.sent().await.is_empty());
    }

    #[tokio::test]
    async fn some_recipients_refused_are_reported() {
        let s = setup(
            &[Fault::RejectRecipient("carol@example.com".into())],
            Security::Tls,
        )
        .await;
        let report = run(&s, &draft(s.account)).await.expect("sent");
        assert_eq!(report.rejected, vec!["carol@example.com"]);
        assert_eq!(s.smtp.sent().await.len(), 1);
    }

    #[tokio::test]
    async fn a_rejected_login_on_a_direct_send_is_recorded() {
        // #867 review: the direct send recorded nothing, so every Send logged in again.
        let s = setup(&[Fault::RejectLogin], Security::Tls).await;
        assert_eq!(
            run(&s, &draft(s.account)).await,
            Err(SendError::SignInAgain)
        );
        assert!(s
            .store
            .needs_sign_in_for(s.account, mailcrane_store::SignInScope::Sending)
            .expect("read"));
        // And the next one doesn't try.
        assert_eq!(
            run(&s, &draft(s.account)).await,
            Err(SendError::SignInAgain)
        );
    }

    /// #1873: the user signed in again after the send read its password; the
    /// server's 535 is the old password's, so it signs nothing out, and the
    /// send is a temporary failure the outbox retries.
    #[tokio::test]
    async fn a_rejection_after_signing_in_again_is_not_recorded() {
        use mailcrane_store::SignInScope;
        let s = setup(&[Fault::RejectLogin], Security::Tls).await;
        let prepared =
            prepare_send(&s.store, &s.secrets, &draft(s.account), &options(&s)).expect("prepared");
        s.store.clear_sign_in_needed(s.account).expect("signed in");
        let got = finish(&s.store, s.account, prepared).await;
        assert!(
            matches!(got, Err(SendError::CannotConnect)),
            "temporary, not SignInAgain: {got:?}"
        );
        assert!(!s
            .store
            .needs_sign_in_for(s.account, SignInScope::Sending)
            .expect("read"));
    }

    /// #1873: without a sign-in in between, the same 535 is recorded.
    #[tokio::test]
    async fn a_rejection_with_no_new_sign_in_is_still_recorded() {
        use mailcrane_store::SignInScope;
        let s = setup(&[Fault::RejectLogin], Security::Tls).await;
        let prepared =
            prepare_send(&s.store, &s.secrets, &draft(s.account), &options(&s)).expect("prepared");
        let got = finish(&s.store, s.account, prepared).await;
        assert!(matches!(got, Err(SendError::SignInAgain)), "{got:?}");
        assert!(s
            .store
            .needs_sign_in_for(s.account, SignInScope::Sending)
            .expect("read"));
    }

    /// #1873: the account deleted meanwhile is reported as gone.
    #[tokio::test]
    async fn a_rejection_for_a_deleted_account_says_it_is_gone() {
        let s = setup(&[Fault::RejectLogin], Security::Tls).await;
        let prepared =
            prepare_send(&s.store, &s.secrets, &draft(s.account), &options(&s)).expect("prepared");
        s.store.clear_sign_in_needed(s.account).expect("signed in");
        s.store.delete_account(s.account).expect("deleted");
        let got = finish(&s.store, s.account, prepared).await;
        assert!(matches!(got, Err(SendError::AccountNotFound)), "{got:?}");
    }

    #[tokio::test]
    async fn failures_are_classified() {
        let cases = [
            // 535: the credentials were rejected, so sign in again to send (#766).
            (Fault::RejectLogin, SendError::SignInAgain),
            (
                Fault::RejectLoginWith("534".into()),
                SendError::AppPasswordRequired,
            ),
            (Fault::TempFailure, SendError::Refused { temporary: true }),
            (Fault::PermFailure, SendError::Refused { temporary: false }),
        ];
        for (fault, want) in cases {
            let s = setup(std::slice::from_ref(&fault), Security::Tls).await;
            let got = run(&s, &draft(s.account)).await;
            assert_eq!(got, Err(want), "fault {fault:?}");
            assert!(s.smtp.sent().await.is_empty());
        }

        let s = setup(&[Fault::NoStartTls], Security::Starttls).await;
        assert_eq!(
            run(&s, &draft(s.account)).await,
            Err(SendError::StartTlsNotOffered)
        );

        let s = setup(
            &[Fault::RejectRecipient("x@example.org".into())],
            Security::Tls,
        )
        .await;
        let mut d = draft(s.account);
        d.to = vec!["x@example.org".into()];
        d.cc.clear();
        d.bcc.clear();
        assert_eq!(
            run(&s, &d).await,
            Err(SendError::RecipientsRejected {
                rejected: vec!["x@example.org".into()]
            })
        );
        assert!(s.smtp.sent().await.is_empty());
    }

    #[tokio::test]
    async fn untrusted_certificate_is_a_tls_failure() {
        let s = setup(&[], Security::Tls).await;
        let mut opts = options(&s);
        opts.extra_root_certs.clear();
        let got = send(&s.store, &s.secrets, &draft(s.account), &opts).await;
        assert_eq!(got, Err(SendError::TlsFailure));
        assert!(s.smtp.sent().await.is_empty());
    }

    #[tokio::test]
    async fn missing_account_or_password() {
        let s = setup(&[], Security::Tls).await;
        let mut d = draft(s.account);
        d.account_id = AccountId(999);
        assert_eq!(run(&s, &d).await, Err(SendError::AccountNotFound));

        s.secrets
            .delete(&SecretKey::account_password(s.account.0))
            .expect("delete");
        assert_eq!(
            run(&s, &draft(s.account)).await,
            Err(SendError::MissingCredentials)
        );
        assert!(s.smtp.sent().await.is_empty());
    }

    /// A photo from `tests/fixtures/photos`, made by its `make-fixtures.py`
    /// with fake details (#3013).
    fn photo(name: &str) -> Vec<u8> {
        let path = format!(
            "{}/../../../tests/fixtures/photos/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    /// The fake details the fixture generator wrote, and the GPS latitude's
    /// rationals as it wrote them: the oracle, never read from the code.
    fn details() -> Vec<Vec<u8>> {
        let mut out: Vec<Vec<u8>> = [
            "ExampleCam",
            "EC-1 Mark II",
            "Ann Example",
            "owner@example.org",
            "12.345678",
            "THUMBNAIL-example",
            "VIDEO-example",
        ]
        .iter()
        .map(|s| s.as_bytes().to_vec())
        .collect();
        out.push(
            [12u32, 1, 20, 1, 444_408, 10_000]
                .iter()
                .flat_map(|v| v.to_be_bytes())
                .collect(),
        );
        out
    }

    fn has(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle)
    }

    /// The files a raw message carries, decoded.
    fn files_in(raw: &[u8]) -> Vec<Vec<u8>> {
        mailcrane_mime::attachments_of(raw)
            .expect("parse")
            .into_iter()
            .map(|a| a.bytes)
            .collect()
    }

    fn assert_stripped(raw: &[u8], count: usize) {
        let files = files_in(raw);
        assert_eq!(files.len(), count, "every file is sent");
        for file in &files {
            for detail in details() {
                assert!(
                    !has(file, &detail),
                    "{:?} reached the message",
                    String::from_utf8_lossy(&detail)
                );
            }
        }
    }

    fn with_photo(account: AccountId, name: &str, bytes: Vec<u8>) -> ComposeDraft {
        let mut d = draft(account);
        d.attachments.push(mailcrane_mime::OutgoingAttachment {
            filename: name.into(),
            mime_type: "image/jpeg".into(),
            bytes,
        });
        d
    }

    #[tokio::test]
    async fn strip_photo_details_on_the_wire_and_keeps_the_users_file() {
        let s = setup(&[], Security::Tls).await;
        let original = photo("gps-camera-owner.jpg");
        let d = with_photo(s.account, "beach.jpg", original.clone());
        run(&s, &d).await.expect("sent");
        let sent = s.smtp.sent().await;
        assert_eq!(sent.len(), 1);
        assert_stripped(&sent[0].data, 1);
        // The draft's own file is left as the user attached it.
        assert_eq!(d.attachments[0].bytes, original);
    }

    #[tokio::test]
    async fn strip_photo_details_not_when_the_draft_keeps_them() {
        let s = setup(&[], Security::Tls).await;
        let original = photo("gps-camera-owner.jpg");
        let mut d = with_photo(s.account, "beach.jpg", original.clone());
        d.keep_photo_details = true;
        run(&s, &d).await.expect("sent");
        let sent = s.smtp.sent().await;
        assert_eq!(files_in(&sent[0].data), [original]);
    }

    #[test]
    fn strip_photo_details_by_content_not_name_and_from_every_copy() {
        let store = Store::open_in_memory().expect("store");
        let account = store
            .insert_account(&NewAccount {
                display_name: "Alice".into(),
                email: "alice@example.org".into(),
                imap_host: "localhost".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "localhost".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: "alice@example.org".into(),
            })
            .expect("account");
        // A PNG named .jpg, and the same photo attached twice.
        let mut d = with_photo(account, "scan.jpg", photo("gps-text-xmp.png"));
        d.attachments.push(d.attachments[0].clone());
        d.attachments.push(mailcrane_mime::OutgoingAttachment {
            filename: "anim.webp".into(),
            mime_type: "image/webp".into(),
            bytes: photo("animated.webp"),
        });
        let built = build_for_sending(&store, &d).expect("built");
        assert_stripped(&built.raw, 3);
        // A file that isn't a photo goes as it is.
        let mut d = draft(account);
        let pdf = b"%PDF-1.7 Ann Example 12.345678".to_vec();
        d.attachments.push(mailcrane_mime::OutgoingAttachment {
            filename: "photo.jpg".into(),
            mime_type: "image/jpeg".into(),
            bytes: pdf.clone(),
        });
        let built = build_for_sending(&store, &d).expect("built");
        assert_eq!(files_in(&built.raw), [pdf]);
    }

    /// A HEIC with an item of an unknown type beside its Exif (#3237): the
    /// status is "couldn't check", and it still goes without the location.
    #[test]
    fn strip_photo_details_from_a_heic_that_cant_be_checked_in_full() {
        let mut heic = photo("gps-xmp.heic");
        let kind = heic
            .windows(4)
            .position(|w| w == b"hvc1")
            .expect("the image item's type");
        heic[kind..kind + 4].copy_from_slice(b"uri ");
        assert_eq!(
            mailcrane_mime::photo_details_status(&heic),
            mailcrane_mime::PhotoDetails::Unreadable
        );
        let store = Store::open_in_memory().expect("store");
        let account = store
            .insert_account(&NewAccount {
                display_name: "Alice".into(),
                email: "alice@example.org".into(),
                imap_host: "localhost".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "localhost".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: "alice@example.org".into(),
            })
            .expect("account");
        let d = with_photo(account, "beach.heic", heic);
        let built = build_for_sending(&store, &d).expect("built");
        assert_stripped(&built.raw, 1);
        assert!(has(&files_in(&built.raw)[0], b"uri "), "the item stays");
    }

    /// Path 4 and 5 (#3013): the outbox, a scheduled send, Undo and Edit.
    #[test]
    fn strip_photo_details_in_the_outbox_and_undo_keeps_the_choice() {
        use mailcrane_core::outbox::{edit, enqueue_from_draft, schedule, undo_send};
        let store = Store::open_in_memory().expect("store");
        let account = store
            .insert_account(&NewAccount {
                display_name: "Alice".into(),
                email: "alice@example.org".into(),
                imap_host: "localhost".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "localhost".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: "alice@example.org".into(),
            })
            .expect("account");
        const NOW: i64 = 1_800_000_000;
        let original = photo("gps-camera-owner.jpg");
        let raw_of = |id| store.get_outbox(id).expect("read").expect("queued").raw;
        for keep in [false, true] {
            let mut d = with_photo(account, "beach.jpg", original.clone());
            d.keep_photo_details = keep;

            let queued = enqueue_from_draft(&store, &d, None, NOW + 60, NOW).expect("queued");
            let scheduled = schedule(&store, &d, NOW + 3_600, NOW).expect("scheduled");
            for id in [queued, scheduled] {
                if keep {
                    assert_eq!(files_in(&raw_of(id)), std::slice::from_ref(&original));
                } else {
                    assert_stripped(&raw_of(id), 1);
                }
            }

            let back = undo_send(&store, queued, NOW + 1)
                .expect("undo")
                .expect("in time");
            let fields = store.get_draft(back).expect("read").expect("draft").fields;
            assert_eq!(fields.keep_photo_details, keep, "Undo keeps the choice");
            let again = mailcrane_core::drafts::compose_of_fields(account, fields);
            assert_eq!(again.keep_photo_details, keep);

            let edited = edit(&store, scheduled, NOW + 2).expect("edit");
            let fields = store
                .get_draft(edited)
                .expect("read")
                .expect("draft")
                .fields;
            assert_eq!(fields.keep_photo_details, keep, "Edit keeps the choice");
        }
    }

    /// The property over the paths (#3013): with the details kept off, no
    /// fixture's details reach a message built by Send now, the outbox or a
    /// scheduled send; with them kept, each file goes byte for byte.
    #[test]
    fn strip_photo_details_from_every_fixture_on_every_path() {
        use mailcrane_core::outbox::{enqueue, schedule};
        let store = Store::open_in_memory().expect("store");
        let account = store
            .insert_account(&NewAccount {
                display_name: "Alice".into(),
                email: "alice@example.org".into(),
                imap_host: "localhost".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "localhost".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: "alice@example.org".into(),
            })
            .expect("account");
        const NOW: i64 = 1_800_000_000;
        for name in [
            "gps-camera-owner.jpg",
            "exif-second-app1.jpg",
            "progressive.jpg",
            "fill-bytes.jpg",
            "motion-photo.jpg",
            "gps-text-xmp.png",
            "gps-xmp.webp",
            "animated.webp",
        ] {
            let original = photo(name);
            let mut d = with_photo(account, name, original.clone());
            for keep in [false, true] {
                d.keep_photo_details = keep;
                let built = build_for_sending(&store, &d).expect("built").raw;
                let queued = enqueue(&store, &d, NOW + 60, NOW).expect("queued");
                let scheduled = schedule(&store, &d, NOW + 3_600, NOW).expect("scheduled");
                let raws = [queued, scheduled]
                    .map(|id| store.get_outbox(id).expect("read").expect("queued").raw);
                for raw in std::iter::once(&built).chain(raws.iter()) {
                    if keep {
                        assert_eq!(files_in(raw), std::slice::from_ref(&original), "{name}");
                    } else {
                        assert_stripped(raw, 1);
                    }
                }
            }
        }
    }
}
