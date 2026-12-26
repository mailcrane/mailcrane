//! Attachments (M2-04): saving received ones safely, and sending,
//! forwarding and undoing a send with them.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use mailcrane_core::attachments::{asks_before_opening, save_attachment, AttachmentError};
use mailcrane_core::compose::{
    build_for_sending, forward_attachments, prepare_reply, ComposeDraft, ForwardedFile, ReplyKind,
};
use mailcrane_mime::{build_message, parse_message, Address, OutgoingAttachment, OutgoingMessage};
use mailcrane_store::{
    AccountId, Flags, FolderId, MessageId, NewAccount, NewFolder, NewMessageHeader, Security, Store,
};

fn setup() -> (Store, AccountId, FolderId) {
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: "alice@example.org".into(),
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.org".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: "alice@example.org".into(),
        })
        .expect("account");
    let folder = store
        .upsert_folder(&NewFolder {
            account_id: account,
            remote_name: "INBOX".into(),
            display_name: "Inbox".into(),
            delimiter: None,
            role: None,
            uidvalidity: None,
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("folder");
    (store, account, folder)
}

/// Stores a downloaded message with these attachments; returns its id.
fn received(store: &Store, folder: FolderId, files: &[(&str, &[u8])]) -> MessageId {
    let raw = build_message(&OutgoingMessage {
        from: Address {
            name: Some("Bob".into()),
            email: "bob@example.net".into(),
        },
        to: vec![Address {
            name: None,
            email: "alice@example.org".into(),
        }],
        subject: "Files".into(),
        body_text: "Here you go".into(),
        attachments: files
            .iter()
            .map(|(name, bytes)| OutgoingAttachment {
                filename: (*name).into(),
                mime_type: "application/octet-stream".into(),
                bytes: bytes.to_vec(),
            })
            .collect(),
        ..OutgoingMessage::default()
    })
    .expect("build");
    stored(store, folder, &raw)
}

/// Stores `raw` as a received message in `folder`.
fn stored(store: &Store, folder: FolderId, raw: &[u8]) -> MessageId {
    let id = store
        .upsert_message_header(&NewMessageHeader {
            folder_id: folder,
            uid: 1,
            message_id_header: Some("files@example.net".into()),
            in_reply_to: None,
            references_json: "[]".into(),
            thread_id: None,
            subject: "Files".into(),
            from_name: Some("Bob".into()),
            from_addr: Some("bob@example.net".into()),
            to_json: "[]".into(),
            cc_json: "[]".into(),
            date: 1_000,
            internal_date: 1_000,
            size: i64::try_from(raw.len()).unwrap_or(0),
            flags: Flags::default(),
            keywords_json: "[]".into(),
            has_attachments: true,
            snippet: String::new(),
            attachment_names: None,
        })
        .expect("header");
    store.store_body(id, raw, 1_000).expect("body");
    id
}

fn mime_fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/mime/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn part_ids(store: &Store, id: MessageId) -> Vec<String> {
    let raw = store.get_body(id).expect("body").expect("body");
    parse_message(&raw)
        .expect("parse")
        .attachments
        .into_iter()
        .map(|a| a.part_id)
        .collect()
}

#[test]
fn hostile_names_are_saved_only_inside_the_folder() {
    let (store, _, folder) = setup();
    let id = received(
        &store,
        folder,
        &[
            ("../../escape.txt", b"one"),
            ("..\\..\\escape2.txt", b"two"),
            ("CON", b"three"),
            ("a\u{202e}gpj.exe", b"four"),
            ("same.txt", b"five"),
            ("same.txt", b"six"),
        ],
    );
    let outer = tempfile::tempdir().expect("dir");
    let dest = outer.path().join("attachments");
    std::fs::create_dir(&dest).expect("mkdir");
    let mut names = Vec::new();
    for part in part_ids(&store, id) {
        let path = save_attachment(&store, id, &part, &dest).expect("save");
        assert_eq!(
            path.parent().map(std::path::Path::to_path_buf),
            Some(dest.canonicalize().expect("canon")),
            "{path:?}"
        );
        names.push(
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_owned(),
        );
    }
    assert_eq!(
        names,
        [
            "escape.txt",
            "escape2.txt",
            "_CON",
            "agpj.exe",
            "same.txt",
            "same (2).txt"
        ]
    );
    // Nothing landed next to the folder.
    let outside: Vec<_> = std::fs::read_dir(outer.path()).expect("list").collect();
    assert_eq!(outside.len(), 1);
    assert_eq!(
        std::fs::read(dest.join("same (2).txt")).expect("read"),
        b"six"
    );
    let err = save_attachment(&store, id, "999", &dest).expect_err("missing part");
    assert!(matches!(err, AttachmentError::NotFound));
}

#[test]
fn a_hidden_extension_is_saved_as_the_real_one() {
    // #1258: the app's "Open anyway?" check runs on the saved file's name,
    // because these names lose their disguise when they're saved.
    // A synthetic fixture: building it ourselves would clean the names.
    let raw = std::fs::read(format!(
        "{}/../../../tests/fixtures/mime/attachment-hidden-extension.eml",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("fixture");
    let (store, _, folder) = setup();
    let id = stored(&store, folder, &raw);
    let dest = tempfile::tempdir().expect("dir");
    let names: Vec<String> = part_ids(&store, id)
        .iter()
        .map(|part| {
            let path = save_attachment(&store, id, part, dest.path()).expect("save");
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_owned()
        })
        .collect();
    assert_eq!(
        names,
        [
            "update.apk",
            "update (2).apk",
            "page.html",
            "a.pdf",
            "report.pdf"
        ]
    );
}

#[test]
fn the_active_types_ask_before_opening_and_the_quiet_ones_dont() {
    // #1262, #1264: a synthetic fixture with one attachment per active type
    // under a harmless name, an extension-only one, `.html` (saved as `html`),
    // and two that must stay quiet.
    let raw = std::fs::read(format!(
        "{}/../../../tests/fixtures/mime/attachment-active-types.eml",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("fixture");
    let (store, _, folder) = setup();
    let id = stored(&store, folder, &raw);
    let dest = tempfile::tempdir().expect("dir");
    let infos = parse_message(&raw).expect("parse").attachments;
    let mut seen = Vec::new();
    for info in &infos {
        let name = info.filename.clone().unwrap_or_default();
        let path = save_attachment(&store, id, &info.part_id, dest.path()).expect("save");
        let saved = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_owned();
        let asks = asks_before_opening(&name, &saved, &info.mime_type);
        let quiet = matches!(name.as_str(), "fwd.eml" | "invoice.xml");
        assert_eq!(
            asks, !quiet,
            "{name:?} saved as {saved:?} ({})",
            info.mime_type
        );
        seen.push((name, saved));
    }
    // Every attachment of the fixture is there, `.html` saved without its dot.
    for want in [
        "notes1.dat",
        "notes2.dat",
        "notes3.dat",
        "notes4.dat",
        "notes5.dat",
        "notes6.dat",
        "notes7.dat",
        "notes8.dat",
        "page.xht",
        "page.mhtml",
        "a.pdf",
        ".html",
    ] {
        assert!(
            seen.iter().any(|(n, _)| n == want),
            "{want} missing in {seen:?}"
        );
    }
    assert!(seen.contains(&(".html".to_owned(), "html".to_owned())));
}

#[test]
fn forwarding_takes_the_attachments_along_and_sending_includes_new_ones() {
    let (store, account, folder) = setup();
    let id = received(&store, folder, &[("plan.pdf", b"%PDF-1.7 fake")]);
    let mut draft = prepare_reply(&store, id, ReplyKind::Forward, "Forwarded:").expect("forward");
    assert_eq!(draft.forward_attachments_of, Some(id));
    draft.to = vec!["carol@example.com".into()];
    draft.attachments.push(OutgoingAttachment {
        filename: "notes.txt".into(),
        mime_type: "text/plain".into(),
        bytes: b"see page 2".to_vec(),
    });
    let built = build_for_sending(&store, &draft).expect("build");
    let parsed = parse_message(&built.raw).expect("parse");
    let names: Vec<Option<String>> = parsed
        .attachments
        .iter()
        .map(|a| a.filename.clone())
        .collect();
    assert_eq!(names, [Some("notes.txt".into()), Some("plan.pdf".into())]);
    // A reply doesn't carry them.
    let reply = prepare_reply(&store, id, ReplyKind::Reply, "Wrote:").expect("reply");
    assert_eq!(reply.forward_attachments_of, None);
    let _ = account;
}

/// #1444: a forwarded file the user attached again (saved from the original, here under
/// another name) goes once, with the name the user gave it; the original's other files still go.
#[test]
fn forwarding_a_file_the_draft_already_carries_sends_it_once() {
    let (store, _, folder) = setup();
    let id = received(
        &store,
        folder,
        &[
            ("plan.pdf", &b"%PDF-1.7 fake"[..]),
            ("map.png", &b"\x89PNG map"[..]),
        ],
    );
    let mut draft = prepare_reply(&store, id, ReplyKind::Forward, "Forwarded:").expect("forward");
    draft.to = vec!["carol@example.com".into()];
    draft.attachments.push(OutgoingAttachment {
        filename: "plan (1).pdf".into(),
        mime_type: "application/pdf".into(),
        bytes: b"%PDF-1.7 fake".to_vec(),
    });
    let built = build_for_sending(&store, &draft).expect("build");
    let names: Vec<Option<String>> = parse_message(&built.raw)
        .expect("parse")
        .attachments
        .iter()
        .map(|a| a.filename.clone())
        .collect();
    assert_eq!(names, [Some("plan (1).pdf".into()), Some("map.png".into())]);
}

#[test]
fn a_forwarded_attachment_name_loses_its_direction_tricks() {
    // #711: the sender's raw name went out as is, so `invoice<RLO>fdp.exe` reached the next recipient,
    // under the user's name, displayed as `invoiceexe.pdf`.
    let (store, _, folder) = setup();
    // A synthetic fixture: building it ourselves would clean the name (AGENTS.md section 7).
    let raw = std::fs::read_to_string(format!(
        "{}/../../../tests/fixtures/mime/attachment-rlo-filename.eml",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("fixture");
    let id = stored(&store, folder, raw.as_bytes());
    let original = parse_message(raw.as_bytes()).expect("parse");
    assert_eq!(
        original
            .attachments
            .first()
            .and_then(|a| a.filename.clone())
            .as_deref(),
        Some("invoice\u{202E}fdp.exe"),
        "the original really carries the override"
    );
    let mut draft = prepare_reply(&store, id, ReplyKind::Forward, "Forwarded:").expect("forward");
    draft.to = vec!["carol@example.com".into()];
    // A file the user picked, with the same trick, is cleaned the same way.
    draft.attachments.push(OutgoingAttachment {
        filename: "photo\u{2067}gpj.scr".into(),
        mime_type: "application/octet-stream".into(),
        bytes: b"x".to_vec(),
    });
    let built = build_for_sending(&store, &draft).expect("build");
    let rlo = "\u{202E}".as_bytes();
    assert!(
        !built.raw.windows(rlo.len()).any(|w| w == rlo),
        "no override in the sent message"
    );
    assert!(!String::from_utf8_lossy(&built.raw)
        .to_ascii_uppercase()
        .contains("%E2%80%AE"));
    let names: Vec<Option<String>> = parse_message(&built.raw)
        .expect("parse")
        .attachments
        .iter()
        .map(|a| a.filename.clone())
        .collect();
    assert_eq!(
        names,
        [Some("photogpj.scr".into()), Some("invoicefdp.exe".into())]
    );
}

#[test]
fn a_plain_draft_has_no_attachments() {
    let (store, account, _) = setup();
    let draft = ComposeDraft {
        security: Default::default(),
        priority: Default::default(),
        request_read_receipt: false,
        keep_photo_details: false,
        account_id: account,
        to: vec!["bob@example.net".into()],
        cc: vec![],
        bcc: vec![],
        subject: "Hi".into(),
        body_text: "Hello".into(),
        in_reply_to: None,
        references: vec![],
        attachments: Vec::new(),
        forward_attachments_of: None,
        forward_excluded: Vec::new(),
        rich: None,
        identity: None,
    };
    let built = build_for_sending(&store, &draft).expect("build");
    assert!(parse_message(&built.raw)
        .expect("parse")
        .attachments
        .is_empty());
    assert!(!String::from_utf8_lossy(&built.raw).contains("multipart"));
}

/// #1405: a forward takes the files the reader lists. An inline PDF is listed, so it goes; an
/// image the HTML shows is not, nor is a signature, so a message with only those has nothing to
/// forward.
#[test]
fn forwarding_takes_what_the_reader_lists() {
    let (store, _, folder) = setup();
    let inline_pdf = [
        "From: bob@example.net",
        "To: alice@example.org",
        "Subject: Files",
        "MIME-Version: 1.0",
        "Content-Type: multipart/related; boundary=\"b\"",
        "",
        "--b",
        "Content-Type: text/html",
        "",
        "<p><img src=\"cid:logo@example.net\"> The plan is attached.</p>",
        "--b",
        "Content-Type: image/png",
        "Content-ID: <logo@example.net>",
        "Content-Disposition: inline; filename=logo.png",
        "",
        "PNG",
        "--b",
        "Content-Type: application/pdf",
        "Content-ID: <plan@example.net>",
        "Content-Disposition: inline; filename=plan.pdf",
        "",
        "%PDF-1.7 fake",
        "--b--",
        "",
    ]
    .join("\r\n");
    let id = stored(&store, folder, inline_pdf.as_bytes());
    let mut draft = prepare_reply(&store, id, ReplyKind::Forward, "Forwarded:").expect("forward");
    assert_eq!(draft.forward_attachments_of, Some(id));
    draft.to = vec!["carol@example.com".into()];
    let built = build_for_sending(&store, &draft).expect("build");
    let names: Vec<Option<String>> = parse_message(&built.raw)
        .expect("parse")
        .attachments
        .into_iter()
        .map(|a| a.filename)
        .collect();
    assert_eq!(names, [Some("plan.pdf".into())]);

    let only_logo = std::fs::read(format!(
        "{}/../../../tests/fixtures/mime/inline-cid-only.eml",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("fixture");
    let id = stored(&store, folder, &only_logo);
    let draft = prepare_reply(&store, id, ReplyKind::Forward, "Forwarded:").expect("forward");
    assert_eq!(draft.forward_attachments_of, None);

    // A logo shown only in the folded quote of a reply chain is shown too (#1702): it isn't
    // forwarded as a separate file.
    let id = stored(&store, folder, &mime_fixture("reply-chain-quoted-logo.eml"));
    let draft = prepare_reply(&store, id, ReplyKind::Forward, "Forwarded:").expect("forward");
    assert_eq!(draft.forward_attachments_of, None);

    // Of two images with one Content-ID the HTML shows the first: the second goes along.
    let id = stored(&store, folder, &mime_fixture("inline-cid-duplicate.eml"));
    let mut draft = prepare_reply(&store, id, ReplyKind::Forward, "Forwarded:").expect("forward");
    assert_eq!(draft.forward_attachments_of, Some(id));
    draft.to = vec!["carol@example.com".into()];
    let built = build_for_sending(&store, &draft).expect("build");
    let names: Vec<Option<String>> = parse_message(&built.raw)
        .expect("parse")
        .attachments
        .into_iter()
        .map(|a| a.filename)
        .collect();
    assert_eq!(names, [Some("photo2.png".into())]);

    // A signature is PGP/MIME's own part (#1427), never listed, so never forwarded.
    let signed = std::fs::read(format!(
        "{}/../../../tests/fixtures/mime/composed-pgp-signed.eml",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("fixture");
    let id = stored(&store, folder, &signed);
    let draft = prepare_reply(&store, id, ReplyKind::Forward, "Forwarded:").expect("forward");
    assert_eq!(
        draft.forward_attachments_of, None,
        "signature.asc stays behind"
    );
}

/// #2043: the reader shows an invite's nameless calendar part as the card, not as a file, but a
/// forward still carries it, named `invite.ics`, so the forward still works as an invite.
#[test]
fn a_forwarded_invite_keeps_its_calendar_part_as_invite_ics() {
    let (store, _account, folder) = setup();
    let id = stored(&store, folder, &mime_fixture("invite-cancel.eml"));
    let mut draft = prepare_reply(&store, id, ReplyKind::Forward, "Forwarded:").expect("forward");
    assert_eq!(draft.forward_attachments_of, Some(id));
    let chips = forward_attachments(&store, id, &[])
        .expect("read")
        .expect("downloaded");
    let chips: Vec<(&str, &str)> = chips
        .iter()
        .map(|f| (f.filename.as_str(), f.mime_type.as_str()))
        .collect();
    assert_eq!(chips, [("invite.ics", "text/calendar")]);
    draft.to = vec!["carol@example.com".into()];
    let built = build_for_sending(&store, &draft).expect("build");
    let sent = parse_message(&built.raw).expect("parse");
    let files: Vec<(Option<&str>, &str)> = sent
        .attachments
        .iter()
        .map(|a| (a.filename.as_deref(), a.mime_type.as_str()))
        .collect();
    assert_eq!(files, [(Some("invite.ics"), "text/calendar")]);
    assert!(sent.invite.is_some(), "the forward is still an invite");

    // Beside a named copy, both go: the alternative under the name it is given.
    let id = stored(&store, folder, &mime_fixture("invite-request.eml"));
    let chips = forward_attachments(&store, id, &[])
        .expect("read")
        .expect("downloaded");
    let names: Vec<&str> = chips.iter().map(|f| f.filename.as_str()).collect();
    assert_eq!(names, ["invite.ics", "invite.ics"]);
}

/// The names of the files `draft` sends.
fn sent_names(store: &Store, draft: &ComposeDraft) -> Vec<Option<String>> {
    let built = build_for_sending(store, draft).expect("build");
    parse_message(&built.raw)
        .expect("parse")
        .attachments
        .into_iter()
        .map(|a| a.filename)
        .collect()
}

fn positions_and_names(files: &[ForwardedFile]) -> Vec<(u32, &str)> {
    files
        .iter()
        .map(|f| (f.position, f.filename.as_str()))
        .collect()
}

/// #1349: compose lists the files a forward carries, each with its position; the logo the
/// HTML shows isn't one, and a hostile name comes cleaned.
#[test]
fn a_forward_lists_its_files_by_position() {
    let (store, _, folder) = setup();
    let id = stored(&store, folder, &mime_fixture("forward-four-files.eml"));
    let files = forward_attachments(&store, id, &[])
        .expect("list")
        .expect("downloaded");
    assert_eq!(
        positions_and_names(&files),
        [
            (0, "report.pdf"),
            (1, "notes.txt"),
            (2, "notes.txt"),
            (3, "invoicefdp.exe"),
        ]
    );
    assert_eq!(files[0].mime_type, "application/pdf");
    assert_eq!(files[0].size, b"%PDF-1.7 report".len() as u64);
    assert_eq!(files[1].size, b"first notes".len() as u64);
}

/// #1349: a removed file stays behind, named by position, so of two files with one name only
/// the removed one goes; a position past the end changes nothing.
#[test]
fn a_removed_forwarded_file_is_not_sent() {
    let (store, _, folder) = setup();
    let id = stored(&store, folder, &mime_fixture("forward-four-files.eml"));
    let mut draft = prepare_reply(&store, id, ReplyKind::Forward, "Forwarded:").expect("forward");
    draft.to = vec!["carol@example.com".into()];
    assert_eq!(sent_names(&store, &draft).len(), 4);

    draft.forward_excluded = vec![1, 3, 99];
    let built = build_for_sending(&store, &draft).expect("build");
    let sent: Vec<(Option<String>, Vec<u8>)> = mailcrane_mime::attachments_of(&built.raw)
        .expect("parse")
        .into_iter()
        .map(|a| (a.filename, a.bytes))
        .collect();
    assert_eq!(
        sent,
        [
            (Some("report.pdf".into()), b"%PDF-1.7 report".to_vec()),
            (Some("notes.txt".into()), b"second notes".to_vec()),
        ]
    );

    draft.forward_excluded = vec![0, 1, 2, 3];
    assert!(sent_names(&store, &draft).is_empty());
}

/// #1349: a forwarded file the user attached again is listed once, as theirs; when they remove
/// their copy it is listed as forwarded again, so it never goes out unseen.
#[test]
fn a_file_the_user_attached_again_is_listed_once() {
    let (store, _, folder) = setup();
    let id = stored(&store, folder, &mime_fixture("forward-four-files.eml"));
    let own = OutgoingAttachment {
        filename: "my report.pdf".into(),
        mime_type: "application/pdf".into(),
        bytes: b"%PDF-1.7 report".to_vec(),
    };
    let files = forward_attachments(&store, id, std::slice::from_ref(&own))
        .expect("list")
        .expect("downloaded");
    assert_eq!(
        positions_and_names(&files),
        [(1, "notes.txt"), (2, "notes.txt"), (3, "invoicefdp.exe")]
    );
    let files = forward_attachments(&store, id, &[])
        .expect("list")
        .expect("downloaded");
    assert_eq!(files[0].position, 0);

    // Sent with theirs, it goes once, under their name.
    let mut draft = prepare_reply(&store, id, ReplyKind::Forward, "Forwarded:").expect("forward");
    draft.to = vec!["carol@example.com".into()];
    draft.attachments.push(own);
    draft.forward_excluded = vec![1, 2, 3];
    assert_eq!(sent_names(&store, &draft), [Some("my report.pdf".into())]);
}

/// #1349: an original that's gone lists nothing and the forward still sends; one whose body
/// isn't downloaded lists `None`, for compose's "will be included" line.
#[test]
fn a_gone_or_unread_original_lists_no_chips() {
    let (store, _, folder) = setup();
    let id = stored(&store, folder, &mime_fixture("forward-four-files.eml"));
    let mut draft = prepare_reply(&store, id, ReplyKind::Forward, "Forwarded:").expect("forward");
    draft.to = vec!["carol@example.com".into()];
    store.delete_message_row(id).expect("delete");
    assert_eq!(
        forward_attachments(&store, id, &[]).expect("list"),
        Some(Vec::new())
    );
    assert!(sent_names(&store, &draft).is_empty());

    let id = store
        .upsert_message_header(&NewMessageHeader {
            folder_id: folder,
            uid: 2,
            message_id_header: Some("unread@example.net".into()),
            in_reply_to: None,
            references_json: "[]".into(),
            thread_id: None,
            subject: "Files".into(),
            from_name: None,
            from_addr: Some("bob@example.net".into()),
            to_json: "[]".into(),
            cc_json: "[]".into(),
            date: 1_000,
            internal_date: 1_000,
            size: 10,
            flags: Flags::default(),
            keywords_json: "[]".into(),
            has_attachments: true,
            snippet: String::new(),
            attachment_names: None,
        })
        .expect("header");
    assert_eq!(forward_attachments(&store, id, &[]).expect("list"), None);
}

/// #3013, path 6: a forwarded photo loses its details like the user's own,
/// and a reply or forward starts with the details removed.
#[test]
fn strip_photo_details_from_a_forwarded_photo() {
    let (store, _, folder) = setup();
    let path = format!(
        "{}/../../../tests/fixtures/photos/gps-camera-owner.jpg",
        env!("CARGO_MANIFEST_DIR")
    );
    let original = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let id = received(&store, folder, &[("beach.jpg", &original)]);
    let mut draft = prepare_reply(&store, id, ReplyKind::Forward, "Forwarded:").expect("forward");
    assert!(!draft.keep_photo_details, "a forward starts without them");
    let reply = prepare_reply(&store, id, ReplyKind::Reply, "Wrote:").expect("reply");
    assert!(!reply.keep_photo_details, "a reply starts without them");
    draft.to = vec!["carol@example.com".into()];
    let sent = |draft: &ComposeDraft| {
        let built = build_for_sending(&store, draft).expect("build");
        mailcrane_mime::attachments_of(&built.raw)
            .expect("parse")
            .into_iter()
            .map(|a| a.bytes)
            .collect::<Vec<_>>()
    };
    let files = sent(&draft);
    assert_eq!(files.len(), 1);
    for detail in [
        "ExampleCam",
        "Ann Example",
        "owner@example.org",
        "12.345678",
    ] {
        assert!(
            !files[0]
                .windows(detail.len())
                .any(|w| w == detail.as_bytes()),
            "{detail} was forwarded"
        );
    }
    draft.keep_photo_details = true;
    assert_eq!(sent(&draft), [original]);
}

/// #3019: a forward that keeps its original's files has an attachment, so "I attached the
/// report" asks nothing; with every file removed, or the original deleted, it asks; with the
/// original's body not downloaded it can't tell, so it doesn't ask.
#[test]
fn a_forward_counts_the_files_it_keeps() {
    use mailcrane_core::compose::attachment_hint::forgot_attachment;
    let (store, _, folder) = setup();
    let id = stored(&store, folder, &mime_fixture("forward-four-files.eml"));
    let mut draft = prepare_reply(&store, id, ReplyKind::Forward, "Forwarded:").expect("forward");
    draft.body_text = format!("I attached the report.{}", draft.body_text);
    assert!(!forgot_attachment(&store, &draft).expect("check"));
    draft.forward_excluded = vec![0, 1, 2];
    assert!(!forgot_attachment(&store, &draft).expect("check"));
    draft.forward_excluded = vec![0, 1, 2, 3];
    assert!(forgot_attachment(&store, &draft).expect("check"));
    draft.attachments.push(OutgoingAttachment {
        filename: "report.pdf".into(),
        mime_type: "application/pdf".into(),
        bytes: b"%PDF-1.7".to_vec(),
    });
    assert!(!forgot_attachment(&store, &draft).expect("check"));
    draft.attachments.clear();
    draft.forward_excluded.clear();
    store.delete_message_row(id).expect("delete");
    assert!(forgot_attachment(&store, &draft).expect("check"));

    let unread = store
        .upsert_message_header(&NewMessageHeader {
            folder_id: folder,
            uid: 3,
            message_id_header: Some("unread@example.net".into()),
            in_reply_to: None,
            references_json: "[]".into(),
            thread_id: None,
            subject: "Files".into(),
            from_name: None,
            from_addr: Some("bob@example.net".into()),
            to_json: "[]".into(),
            cc_json: "[]".into(),
            date: 1_000,
            internal_date: 1_000,
            size: 10,
            flags: Flags::default(),
            keywords_json: "[]".into(),
            has_attachments: true,
            snippet: String::new(),
            attachment_names: None,
        })
        .expect("header");
    draft.forward_attachments_of = Some(unread);
    assert!(!forgot_attachment(&store, &draft).expect("check"));
}
