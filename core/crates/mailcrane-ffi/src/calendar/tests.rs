use super::*;
use crate::messages::get_message;
use mailcrane_store::{Flags, FolderId, NewAccount, NewFolder, NewMessageHeader, Security};

const DATE: i64 = 1_796_300_000;

fn fixture(dir: &str, name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/{dir}/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(path).expect("fixture")
}

/// A database with one account (alice@example.org) and its inbox.
fn setup(email: &str) -> (tempfile::TempDir, String, FolderId) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("m.db").to_string_lossy().into_owned();
    let store = Store::open(&path).expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: email.into(),
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.org".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: email.into(),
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
    (dir, path, folder)
}

fn deliver(path: &str, folder: FolderId, uid: u32, raw: &[u8]) -> i64 {
    let store = Store::open(path).expect("store");
    let id = store
        .upsert_message_header(&NewMessageHeader {
            folder_id: folder,
            uid,
            message_id_header: None,
            in_reply_to: None,
            references_json: "[]".into(),
            thread_id: None,
            subject: "Invitation".into(),
            from_name: None,
            from_addr: Some("olga@example.com".into()),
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

fn card(path: &str, message: i64) -> InviteCard {
    get_message(path.to_owned(), message, false)
        .expect("message")
        .invite
        .expect("an invite card")
}

#[test]
fn the_card_shows_the_invite_and_offers_the_buttons() {
    let (_dir, path, folder) = setup("alice@example.org");
    let m = deliver(&path, folder, 1, &fixture("mime", "invite-request.eml"));
    let c = card(&path, m);
    assert_eq!(c.method, InviteMethod::Request);
    assert_eq!(c.title, "Team sync");
    assert_eq!(c.location, "Room 4; second floor");
    assert_eq!(
        c.start,
        Some(EventTime::Zoned {
            local: "2026-12-10T09:00:00".into(),
            tzid: "Europe/Berlin".into(),
        })
    );
    assert_eq!(
        c.organizer,
        Some(InvitePerson {
            name: "Olga Organizer".into(),
            email: "olga@example.com".into(),
        })
    );
    assert_eq!(c.recurrence.as_deref(), Some("WEEKLY"));
    assert!(!c.cancelled);
    assert!(c.is_attendee);
    assert!(c.can_reply);
    assert_eq!(c.my_answer, None);
}

#[test]
fn a_reply_shows_on_the_card_and_undo_brings_the_buttons_back() {
    let (_dir, path, folder) = setup("alice@example.org");
    let m = deliver(&path, folder, 1, &fixture("mime", "invite-request.eml"));
    let outbox = reply_to_invite(
        path.clone(),
        m,
        InviteAnswer::Declined,
        "Declined: Team sync".into(),
        10,
    )
    .expect("queued");
    let c = card(&path, m);
    assert_eq!(c.my_answer, Some(InviteAnswer::Declined));
    assert!(!c.answer_sent);
    assert!(!c.can_reply);

    assert_eq!(undo_invite_reply(path.clone(), outbox), Ok(true));
    let c = card(&path, m);
    assert_eq!(c.my_answer, None);
    assert!(c.can_reply);
    assert_eq!(undo_invite_reply(path.clone(), outbox), Ok(false));
}

#[test]
fn a_sent_reply_is_marked_sent() {
    let (_dir, path, folder) = setup("alice@example.org");
    let m = deliver(&path, folder, 1, &fixture("mime", "invite-request.eml"));
    let outbox = reply_to_invite(
        path.clone(),
        m,
        InviteAnswer::Accepted,
        "Accepted".into(),
        0,
    )
    .expect("queued");
    let store = Store::open(&path).expect("store");
    assert!(store.claim_outbox(OutboxId(outbox)).expect("claim"));
    store
        .outbox_sent(OutboxId(outbox), &[], DATE)
        .expect("sent");
    drop(store);
    let c = card(&path, m);
    assert_eq!(c.my_answer, Some(InviteAnswer::Accepted));
    assert!(c.answer_sent);
}

#[test]
fn someone_not_invited_is_told_and_nothing_is_sent() {
    let (_dir, path, folder) = setup("bob@example.org");
    let m = deliver(&path, folder, 1, &fixture("mime", "invite-request.eml"));
    let c = card(&path, m);
    assert!(!c.is_attendee);
    assert!(!c.can_reply);
    assert_eq!(
        reply_to_invite(
            path.clone(),
            m,
            InviteAnswer::Accepted,
            "Accepted".into(),
            0
        ),
        Err(InviteFailure::NotAnAttendee)
    );
    let store = Store::open(&path).expect("store");
    let account = store.list_accounts().expect("accounts")[0].id;
    assert!(store.list_outbox(account).expect("outbox").is_empty());
}

#[test]
fn a_cancel_is_shown_cancelled_without_buttons() {
    let (_dir, path, folder) = setup("alice@example.org");
    let m = deliver(&path, folder, 1, &fixture("mime", "invite-cancel.eml"));
    let c = card(&path, m);
    assert_eq!(c.method, InviteMethod::Cancel);
    assert!(c.cancelled);
    assert!(!c.can_reply);
    assert_eq!(
        reply_to_invite(
            path.clone(),
            m,
            InviteAnswer::Accepted,
            "Accepted".into(),
            0
        ),
        Err(InviteFailure::NotAnswerable)
    );
}

#[test]
fn invite_text_reaches_the_card_without_bidi_controls_or_line_breaks() {
    let (_dir, path, folder) = setup("alice@example.org");
    let ics = fixture("calendar", "hostile-bidi.ics");
    let mut raw = b"From: olga@example.com\r\nTo: alice@example.org\r\nSubject: Invitation\r\n\
MIME-Version: 1.0\r\nContent-Type: text/calendar; method=REQUEST; charset=utf-8\r\n\r\n"
        .to_vec();
    raw.extend_from_slice(&ics);
    let m = deliver(&path, folder, 1, &raw);
    let c = card(&path, m);
    let organizer = c.organizer.clone().expect("organizer");
    for text in [&c.title, &c.location, &organizer.name, &organizer.email] {
        assert!(
            !text.chars().any(mailcrane_mime::is_bidi_control),
            "bidi control in {text:?}"
        );
        assert!(!text.contains(['\r', '\n']), "line break in {text:?}");
    }
}

/// #2625: an organizer name that shows nothing (only invisible characters)
/// is no name, so the card shows the address alone, as for no name; a
/// visible name keeps its joiner.
#[test]
fn an_organizer_name_that_shows_nothing_is_no_name() {
    let (_dir, path, folder) = setup("alice@example.org");
    let ics = String::from_utf8(fixture("calendar", "hostile-bidi.ics")).expect("utf-8");
    for (uid, cn, want) in [
        (1, "\u{200b}", ""),
        (2, " \u{200c}\u{200d}\u{2060} ", ""),
        (3, "می\u{200c}خواهم", "می\u{200c}خواهم"),
        // #2648: marks with no letter under them only float.
        (4, "\u{336}\u{336}\u{300}", ""),
        (5, "Jose\u{301}", "Jose\u{301}"),
    ] {
        let ics = ics.replace("Mallory\u{202e}", cn);
        let mut raw = b"From: mallory@example.com\r\nTo: alice@example.org\r\n\
Subject: Invitation\r\nMIME-Version: 1.0\r\n\
Content-Type: text/calendar; method=REQUEST; charset=utf-8\r\n\r\n"
            .to_vec();
        raw.extend_from_slice(ics.as_bytes());
        let m = deliver(&path, folder, uid, &raw);
        let organizer = card(&path, m).organizer.expect("organizer");
        assert_eq!(organizer.name, want, "CN {cn:?}");
        assert_eq!(organizer.email, "mallory@example.com");
    }
}

/// #2660: an organizer CN that claims another organisation's address is no
/// name, so the card shows the real address alone; ordinary names, and the
/// organizer's own address as its name, still show.
#[test]
fn an_organizer_name_claiming_another_address_is_no_name() {
    let (_dir, path, folder) = setup("alice@example.org");
    let ics = String::from_utf8(fixture("calendar", "hostile-bidi.ics")).expect("utf-8");
    for (uid, cn, want) in [
        (1, "ceo@company.example", ""),
        (2, "CEO@Company.Example", ""),
        (3, "ceo@b\u{fc}cher.example", ""),
        (4, "Alice Example", "Alice Example"),
        (
            5,
            "\u{5e9}\u{5dc}\u{5d5}\u{5dd}",
            "\u{5e9}\u{5dc}\u{5d5}\u{5dd}",
        ),
        (6, "mallory@example.com", "mallory@example.com"),
    ] {
        let ics = ics.replace("Mallory\u{202e}", cn);
        let mut raw = b"From: mallory@example.com\r\nTo: alice@example.org\r\n\
Subject: Invitation\r\nMIME-Version: 1.0\r\n\
Content-Type: text/calendar; method=REQUEST; charset=utf-8\r\n\r\n"
            .to_vec();
        raw.extend_from_slice(ics.as_bytes());
        let m = deliver(&path, folder, uid, &raw);
        let organizer = card(&path, m).organizer.expect("organizer");
        assert_eq!(organizer.name, want, "CN {cn:?}");
        assert_eq!(organizer.email, "mallory@example.com");
    }
}

/// #2672: an organizer address that claims a domain by itself never
/// reaches the card: the calendar reader takes only a `mailto:` with one
/// `@` and something after it, so there is no organizer to show. One that
/// claims through a fullwidth `@` shows as the reader shows such a sender,
/// its real domain only (#2672 self-review).
#[test]
fn an_organizer_address_claiming_a_domain_by_itself_is_not_shown() {
    let (_dir, path, folder) = setup("alice@example.org");
    let ics = String::from_utf8(fixture("calendar", "hostile-bidi.ics")).expect("utf-8");
    for (uid, addr, want) in [
        (1, "yourbank.example", None),
        (2, "security@yourbank.example@x", None),
        (3, "mallory@example.com", Some("mallory@example.com")),
        (
            4,
            "security\u{FF20}yourbank.example@attacker.example",
            Some("attacker.example"),
        ),
    ] {
        let ics = ics.replace("mailto:mallory@example.com", &format!("mailto:{addr}"));
        let mut raw = b"From: mallory@example.com\r\nTo: alice@example.org\r\n\
Subject: Invitation\r\nMIME-Version: 1.0\r\n\
Content-Type: text/calendar; method=REQUEST; charset=utf-8\r\n\r\n"
            .to_vec();
        raw.extend_from_slice(ics.as_bytes());
        let m = deliver(&path, folder, uid, &raw);
        let organizer = card(&path, m).organizer.map(|o| o.email);
        assert_eq!(organizer.as_deref(), want, "{addr:?}");
    }
}

#[test]
fn a_message_without_an_invite_has_no_card() {
    let (_dir, path, folder) = setup("alice@example.org");
    let m = deliver(
        &path,
        folder,
        1,
        b"From: a@example.com\r\nSubject: Hi\r\n\r\nHello\r\n",
    );
    assert_eq!(get_message(path, m, false).expect("message").invite, None);
}

#[test]
fn a_second_answer_is_refused_until_the_first_is_taken_back() {
    let (_dir, path, folder) = setup("alice@example.org");
    let m = deliver(&path, folder, 1, &fixture("mime", "invite-request.eml"));
    let first =
        reply_to_invite(path.clone(), m, InviteAnswer::Accepted, "Yes".into(), 30).expect("queued");
    assert_eq!(
        reply_to_invite(path.clone(), m, InviteAnswer::Declined, "No".into(), 30),
        Err(InviteFailure::AlreadyAnswered)
    );
    assert_eq!(undo_invite_reply(path.clone(), first), Ok(true));
    reply_to_invite(path.clone(), m, InviteAnswer::Declined, "No".into(), 30).expect("queued");
}

#[test]
fn a_reply_that_cannot_be_built_is_not_blamed_on_the_organizer() {
    let build = |e| InviteFailure::from(InviteError::Build(e));
    assert_eq!(
        build(SendError::InvalidSender),
        InviteFailure::InvalidSender
    );
    assert_eq!(build(SendError::TooLarge), InviteFailure::NotBuilt);
    assert_eq!(build(SendError::Internal), InviteFailure::NotBuilt);
    assert_eq!(build(SendError::NoRecipients), InviteFailure::NoOrganizer);
    assert_eq!(build(SendError::Storage), InviteFailure::Storage);
}
