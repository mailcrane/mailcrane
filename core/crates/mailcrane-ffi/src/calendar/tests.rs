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
        // Nothing after the claim but a hidden character: no organiser line
        // at all, never an empty one (#2672 review).
        (5, "security\u{FF20}yourbank.example@\u{200B}", None),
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

/// An invite to test@example.org with `from` as its From header (none when
/// empty) and `organizer` as its ORGANIZER line.
fn invite_from(method: &str, from: &str, organizer: &str) -> Vec<u8> {
    let from = if from.is_empty() {
        String::new()
    } else {
        format!("From: {from}\r\n")
    };
    format!(
        "{from}To: test@example.org\r\nSubject: Invitation\r\nMIME-Version: 1.0\r\n\
Content-Type: text/calendar; method={method}; charset=utf-8\r\n\r\n\
BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:{method}\r\nBEGIN:VEVENT\r\n\
UID:mismatch@example.com\r\nDTSTAMP:20261221T090000Z\r\n\
DTSTART:20261230T140000Z\r\nSUMMARY:Budget review\r\n{organizer}\r\n\
ATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:test@example.org\r\n\
END:VEVENT\r\nEND:VCALENDAR\r\n"
    )
    .into_bytes()
}

/// The warning's sender (#2667), when the card has one.
fn warned(c: &InviteCard) -> Option<&str> {
    match &c.organiser_sender {
        Some(OrganiserSender::OtherOrganisation { from }) => Some(from),
        _ => None,
    }
}

/// #2667, criterion 1: an organiser from another organisation than the From
/// gets "Sent by <From>, not by the organiser"; the buttons stay, and the
/// answer still goes to the organiser (criterion 4).
#[test]
fn an_organiser_from_another_organisation_than_the_from_is_named() {
    let (_dir, path, folder) = setup("test@example.org");
    let raw = invite_from(
        "REQUEST",
        "Mallory <mallory@example.com>",
        "ORGANIZER;CN=\"CEO\":mailto:ceo@company.example",
    );
    let m = deliver(&path, folder, 1, &raw);
    let c = card(&path, m);
    assert_eq!(warned(&c), Some("mallory@example.com"));
    assert_eq!(
        c.organizer,
        Some(InvitePerson {
            name: "CEO".into(),
            email: "ceo@company.example".into(),
        })
    );
    assert!(c.is_attendee);
    assert!(c.can_reply);
    reply_to_invite(
        path.clone(),
        m,
        InviteAnswer::Accepted,
        "Accepted".into(),
        0,
    )
    .expect("reply");
    let store = Store::open(&path).expect("store");
    let account = store.list_accounts().expect("accounts")[0].id;
    let outbox = store.list_outbox(account).expect("outbox");
    assert_eq!(outbox.len(), 1);
    assert_eq!(
        outbox[0].envelope_to,
        vec!["ceo@company.example".to_owned()]
    );
}

/// #2667, criteria 2 and 3: one organisation, whatever the host, case or
/// IDN form, gives no warning, only the neutral "Sent by" (#2670).
#[test]
fn an_organiser_of_the_froms_organisation_is_not_flagged() {
    let (_dir, path, folder) = setup("test@example.org");
    for (uid, from, organizer) in [
        (1, "alice@company.example", "bob@company.example"),
        (2, "calendar@corp.company.example", "bob@company.example"),
        (3, "Alice <alice@Company.EXAMPLE>", "bob@company.example"),
        (4, "a@пример.рф", "b@xn--e1afmkfd.xn--p1ai"),
    ] {
        let raw = invite_from("REQUEST", from, &format!("ORGANIZER:mailto:{organizer}"));
        let m = deliver(&path, folder, uid, &raw);
        assert!(
            matches!(
                card(&path, m).organiser_sender,
                Some(OrganiserSender::SameOrganisation { .. })
            ),
            "{from} / {organizer}"
        );
    }
}

/// #2670, criterion 1: two free-mail accounts are one organisation, so a
/// stranger's invite in the CEO's name gave no line at all before. It now
/// names the From, neutrally.
#[test]
fn another_address_of_the_organisers_organisation_is_named() {
    let (_dir, path, folder) = setup("test@example.org");
    let raw = invite_from(
        "REQUEST",
        "Mallory <mallory@example.com>",
        "ORGANIZER;CN=\"CEO\":mailto:ceo.company@example.com",
    );
    let m = deliver(&path, folder, 1, &raw);
    let c = card(&path, m);
    assert_eq!(
        c.organiser_sender,
        Some(OrganiserSender::SameOrganisation {
            from: "mallory@example.com".into()
        })
    );
    assert!(c.can_reply);
}

/// #2670, criterion 2: another organisation keeps #2667's warning.
#[test]
fn another_organisation_keeps_the_warning() {
    let (_dir, path, folder) = setup("test@example.org");
    let raw = invite_from(
        "REQUEST",
        "mallory@attacker.example",
        "ORGANIZER:mailto:ceo@company.example",
    );
    let m = deliver(&path, folder, 1, &raw);
    assert_eq!(
        card(&path, m).organiser_sender,
        Some(OrganiserSender::OtherOrganisation {
            from: "mallory@attacker.example".into()
        })
    );
}

/// #2670, criteria 3 and 4: the organiser's own address gives no line,
/// whatever the domain's case or IDN form. The local part is compared as
/// written: a dot, a `+tag` or another case is another address (neutral
/// line), as is the user's own address forwarded by a colleague.
#[test]
fn only_the_organisers_own_address_has_no_line() {
    let (_dir, path, folder) = setup("test@example.org");
    for (uid, from, organizer, line) in [
        (1, "bob@company.example", "bob@company.example", false),
        (2, "Bob <bob@Company.EXAMPLE>", "bob@company.example", false),
        (3, "bob@пример.рф", "bob@xn--e1afmkfd.xn--p1ai", false),
        (4, "bob@company.example.", "bob@company.example", false),
        (5, "b.ob@company.example", "bob@company.example", true),
        (6, "bob+cal@company.example", "bob@company.example", true),
        (7, "Bob@company.example", "bob@company.example", true),
        (8, "carol@example.org", "test@example.org", true),
    ] {
        let raw = invite_from("REQUEST", from, &format!("ORGANIZER:mailto:{organizer}"));
        let m = deliver(&path, folder, uid, &raw);
        let sender = card(&path, m).organiser_sender;
        assert_eq!(sender.is_some(), line, "{from} / {organizer}: {sender:?}");
        assert!(
            !matches!(sender, Some(OrganiserSender::OtherOrganisation { .. })),
            "{from} / {organizer}"
        );
    }
}

/// #2670: the address comparison by itself.
#[test]
fn same_address_folds_only_the_domain() {
    assert!(same_address("bob@company.example", "bob@COMPANY.example"));
    assert!(same_address(" bob@пример.рф", "bob@xn--e1afmkfd.xn--p1ai"));
    assert!(!same_address("Bob@company.example", "bob@company.example"));
    assert!(!same_address(
        "bob+x@company.example",
        "bob@company.example"
    ));
    assert!(!same_address("bob", "bob"));
    assert!(!same_address("", ""));
    // Self-review: what IDNA mapping would erase is another address as shown.
    let organiser = "bob@mail.company.example";
    for from in [
        "bob@m%61il.company.example",
        "bob@ma\u{AD}il.company.example",
        "bob@ma\u{200B}il.company.example",
        "bob@\u{FF4D}ail.company.example",
    ] {
        assert!(!same_address(from, organiser), "{from:?}");
    }
    // Third self-review: a compatibility letter isn't its ASCII look-alike,
    // and an address always matches itself, whatever its domain holds.
    assert!(!same_address(
        "bob@\u{212A}ompany.example",
        "bob@kompany.example"
    ));
    for own in [
        "ali@\u{645}\u{6cc}\u{200C}\u{644}.example",
        "bob@xn--zz.example",
        "bob@mail.1",
    ] {
        assert!(same_address(own, own), "{own:?}");
    }
    assert!(same_address("bob@пример.xn--p1ai", "bob@xn--e1afmkfd.рф"));
}

/// Self-review: the neutral line shows the From as the reader does, so an
/// address claiming another organisation by itself shows only its real
/// domain, not the claim.
#[test]
fn the_sender_line_shows_the_from_as_the_reader_does() {
    let (_dir, path, folder) = setup("test@example.org");
    let raw = invite_from(
        "REQUEST",
        "\"ceo@bank.example\"@freemail.example",
        "ORGANIZER:mailto:ceo@freemail.example",
    );
    let m = deliver(&path, folder, 1, &raw);
    match card(&path, m).organiser_sender {
        Some(OrganiserSender::SameOrganisation { from }) => {
            assert!(!from.contains("bank.example"), "{from}");
        }
        other => panic!("{other:?}"),
    }
}

/// #2667, tricky inputs: with no From address, or no organiser address to
/// compare, the card warns; with no From it says "an unknown sender" (""
/// here). An answer comes from an attendee, so it is never compared.
#[test]
fn an_organiser_that_cannot_be_compared_is_flagged() {
    let (_dir, path, folder) = setup("test@example.org");
    let mallory = "mallory@example.com";
    for (uid, method, from, organizer, want) in [
        (
            1,
            "REQUEST",
            "",
            "ORGANIZER:mailto:bob@company.example",
            Some(""),
        ),
        (
            2,
            "REQUEST",
            "undisclosed",
            "ORGANIZER:mailto:bob@company.example",
            Some(""),
        ),
        (
            3,
            "REQUEST",
            mallory,
            "ORGANIZER:http://company.example/bob",
            Some(mallory),
        ),
        (4, "REQUEST", mallory, "X-NO-ORGANIZER:x", Some(mallory)),
        (
            5,
            "CANCEL",
            mallory,
            "ORGANIZER:mailto:ceo@company.example",
            Some(mallory),
        ),
        (
            6,
            "PUBLISH",
            mallory,
            "ORGANIZER:mailto:ceo@company.example",
            Some(mallory),
        ),
        (
            7,
            "REPLY",
            mallory,
            "ORGANIZER:mailto:test@example.org",
            None,
        ),
        (
            8,
            "COUNTER",
            mallory,
            "ORGANIZER:mailto:test@example.org",
            None,
        ),
    ] {
        let m = deliver(&path, folder, uid, &invite_from(method, from, organizer));
        assert_eq!(
            warned(&card(&path, m)),
            want,
            "{method} from {from:?}, {organizer}"
        );
    }
}

/// The QA fixture (#2667): Mallory's invite in the CEO's name.
#[test]
fn the_organiser_mismatch_fixture() {
    let (_dir, path, folder) = setup("test@example.org");
    let m = deliver(
        &path,
        folder,
        1,
        &fixture("mime", "invite-organiser-mismatch.eml"),
    );
    let c = card(&path, m);
    assert_eq!(warned(&c), Some("mallory@example.com"));
    assert!(c.can_reply);
}

/// The QA fixture (#2670): Mallory's invite in the name of another account
/// at her provider.
#[test]
fn the_organiser_same_provider_fixture() {
    let (_dir, path, folder) = setup("test@example.org");
    let m = deliver(
        &path,
        folder,
        1,
        &fixture("mime", "invite-organiser-same-provider.eml"),
    );
    let c = card(&path, m);
    assert_eq!(
        c.organiser_sender,
        Some(OrganiserSender::SameOrganisation {
            from: "mallory@example.com".into()
        })
    );
    assert!(c.can_reply);
}

/// Where the answer to `m`, the database's only one, goes: Accept, then
/// the outbox's envelope recipients.
fn answered_to(path: &str, m: i64) -> Vec<String> {
    reply_to_invite(
        path.to_owned(),
        m,
        InviteAnswer::Accepted,
        "Accepted".into(),
        0,
    )
    .expect("reply");
    let store = Store::open(path).expect("store");
    let account = store.list_accounts().expect("accounts")[0].id;
    let outbox = store.list_outbox(account).expect("outbox");
    assert_eq!(outbox.len(), 1);
    outbox[0].envelope_to.clone()
}

/// #2675, criterion 1: the From is the organiser's `SENT-BY`, of another
/// organisation: the neutral "for the organiser" line, the buttons, and the
/// answer to the organiser, never to the `SENT-BY` (criterion 6).
#[test]
fn a_from_the_organiser_says_sends_for_it_is_named_neutrally() {
    let (_dir, path, folder) = setup("test@example.org");
    let m = deliver(
        &path,
        folder,
        1,
        &fixture("mime", "invite-organiser-sent-by.eml"),
    );
    let c = card(&path, m);
    assert_eq!(
        c.organiser_sender,
        Some(OrganiserSender::OnBehalf {
            from: "assistant@corp.example".into()
        })
    );
    assert!(c.can_reply);
    assert_eq!(answered_to(&path, m), ["boss@company.example"]);
    // Bare, in another case, or with its domain in capitals, the same.
    for (uid, from, organizer) in [
        (
            2,
            "assistant@corp.example",
            "ORGANIZER;SENT-BY=mailto:assistant@corp.example:mailto:boss@company.example",
        ),
        (
            3,
            "assistant@CORP.example",
            "ORGANIZER;sent-by=\"MAILTO:assistant@corp.EXAMPLE\":mailto:boss@company.example",
        ),
    ] {
        let m = deliver(&path, folder, uid, &invite_from("REQUEST", from, organizer));
        assert!(
            matches!(
                card(&path, m).organiser_sender,
                Some(OrganiserSender::OnBehalf { .. })
            ),
            "{organizer}"
        );
    }
}

/// #2675, criterion 2: a `SENT-BY` that isn't the From changes nothing: the
/// sender writes it, so it can't take #2667's warning away. Nor can one of
/// the From's organisation but another address.
#[test]
fn a_sent_by_that_isnt_the_from_keeps_the_warning() {
    let (_dir, path, folder) = setup("test@example.org");
    for (uid, from, sent_by) in [
        (1, "mallory@attacker.example", "other@corp.example"),
        (2, "mallory@attacker.example", "mallory2@attacker.example"),
        (
            3,
            "mallory@attacker.example",
            "http://attacker.example/mallory",
        ),
    ] {
        let raw = invite_from(
            "REQUEST",
            from,
            &format!("ORGANIZER;SENT-BY=\"{}\":mailto:boss@company.example", {
                if sent_by.contains('@') {
                    format!("mailto:{sent_by}")
                } else {
                    sent_by.to_owned()
                }
            }),
        );
        let m = deliver(&path, folder, uid, &raw);
        let c = card(&path, m);
        assert_eq!(warned(&c), Some(from), "{sent_by}");
        assert!(c.can_reply);
    }
}

/// #2675, criterion 3: an organiser that is a shared Google calendar is
/// named neutrally, from a colleague or anyone else, at either of its
/// domains; one that only looks like one isn't.
#[test]
fn a_shared_calendar_organiser_is_named_neutrally() {
    let (_dir, path, folder) = setup("test@example.org");
    let m = deliver(
        &path,
        folder,
        1,
        &fixture("mime", "invite-organiser-calendar-id.eml"),
    );
    let c = card(&path, m);
    assert_eq!(
        c.organiser_sender,
        Some(OrganiserSender::SharedCalendar {
            from: "colleague@company.example".into()
        })
    );
    assert!(c.can_reply);
    assert_eq!(answered_to(&path, m), ["abc123@group.calendar.google.com"]);
    for (uid, organizer, shared) in [
        (2, "abc123@group.calendar.google.com", true),
        (3, "room1@resource.calendar.google.com", true),
        (4, "abc@GROUP.Calendar.Google.com.", true),
        (5, "abc@eu.group.calendar.google.com", false),
        (6, "x@group.calendar.google.com.evil.example", false),
        (7, "x@evilgroup.calendar.google.com", false),
        (8, "x@calendar.google.com", false),
    ] {
        let raw = invite_from(
            "REQUEST",
            "mallory@attacker.example",
            &format!("ORGANIZER;CN=Team calendar:mailto:{organizer}"),
        );
        let m = deliver(&path, folder, uid, &raw);
        let c = card(&path, m);
        if shared {
            assert_eq!(
                c.organiser_sender,
                Some(OrganiserSender::SharedCalendar {
                    from: "mallory@attacker.example".into()
                }),
                "{organizer}"
            );
        } else {
            assert_eq!(warned(&c), Some("mallory@attacker.example"), "{organizer}");
        }
    }
}

/// The same-organisation fixture with its provider's header made to say
/// `results` instead (`None`: no header).
fn same_org_with(results: Option<&str>) -> Vec<u8> {
    let raw =
        String::from_utf8(fixture("mime", "invite-organiser-same-org-failed.eml")).expect("text");
    let start = raw.find("Authentication-Results:").expect("header");
    let end = raw.find("Received:").expect("received");
    let header = results
        .map(|r| format!("Authentication-Results: mx1.example.org; {r}\r\n"))
        .unwrap_or_default();
    format!("{}{header}{}", &raw[..start], &raw[end..]).into_bytes()
}

/// #2675, criterion 4: the organiser's own address in the From, which the
/// sender check failed: the warning "the sender check failed" line; passed,
/// not verified, or not checked: no line, as before.
#[test]
fn a_failed_sender_check_on_the_organisers_own_address_is_named() {
    let (_dir, path, folder) = setup("test@example.org");
    let m = deliver(
        &path,
        folder,
        1,
        &fixture("mime", "invite-organiser-same-org-failed.eml"),
    );
    let detail = get_message(path.clone(), m, false).expect("message");
    assert_eq!(
        detail.sender_check.and_then(|c| c.verdict),
        Some(crate::messages::AuthVerdict::Failed)
    );
    let c = detail.invite.expect("an invite card");
    assert_eq!(
        c.organiser_sender,
        Some(OrganiserSender::CheckFailed {
            from: "ceo@company.example".into()
        })
    );
    assert!(c.can_reply);
    for (uid, results, verdict) in [
        (
            2,
            Some(
                "spf=pass smtp.mailfrom=company.example; \
                 dkim=pass header.d=company.example; dmarc=pass header.from=company.example",
            ),
            Some(crate::messages::AuthVerdict::Verified),
        ),
        (
            3,
            Some("spf=none; dkim=none; dmarc=none"),
            Some(crate::messages::AuthVerdict::NotVerified),
        ),
        (4, None, None),
    ] {
        let m = deliver(&path, folder, uid, &same_org_with(results));
        let detail = get_message(path.clone(), m, false).expect("message");
        assert_eq!(
            detail.sender_check.and_then(|c| c.verdict),
            verdict,
            "{results:?}"
        );
        assert_eq!(
            detail.invite.expect("card").organiser_sender,
            None,
            "{results:?}"
        );
    }
    // Another address of the organiser's organisation, failed: the same.
    let raw = String::from_utf8(fixture("mime", "invite-organiser-same-org-failed.eml"))
        .expect("text")
        .replace(
            "From: CEO <ceo@company.example>",
            "From: <cfo@company.example>",
        );
    let m = deliver(&path, folder, 5, raw.as_bytes());
    assert_eq!(
        card(&path, m).organiser_sender,
        Some(OrganiserSender::CheckFailed {
            from: "cfo@company.example".into()
        })
    );
}

/// #2675 self-review: a failed sender check keeps another organisation's
/// warning, though the organiser is a shared calendar or names the From as
/// its `SENT-BY`.
#[test]
fn a_failed_check_keeps_the_warning_whatever_the_sender_claims() {
    let (_dir, path, folder) = setup("test@example.org");
    let fail = "Authentication-Results: mx1.example.org; spf=fail smtp.mailfrom=corp.example; \
                dkim=none; dmarc=fail header.from=corp.example\r\n\
                Received: from out.attacker.example by mx2.example.org with ESMTPS; \
                Mon, 21 Dec 2026 09:00:01 +0000\r\n";
    for (uid, organizer) in [
        (1, "ORGANIZER:mailto:abc123@group.calendar.google.com"),
        (
            2,
            "ORGANIZER;SENT-BY=\"mailto:assistant@corp.example\":mailto:boss@company.example",
        ),
    ] {
        let raw = String::from_utf8(invite_from("REQUEST", "assistant@corp.example", organizer))
            .expect("text");
        let m = deliver(&path, folder, uid, format!("{fail}{raw}").as_bytes());
        let c = card(&path, m);
        assert_eq!(warned(&c), Some("assistant@corp.example"), "{organizer}");
        assert!(c.can_reply);
    }
}

/// #2675, criteria 5 and 6: another organisation with nothing declared keeps
/// #2667's warning whatever the sender check said, a scheduling service's
/// too; an answer (REPLY, COUNTER) still has no line, even failed.
#[test]
fn another_organisation_keeps_the_warning_whatever_the_check() {
    let (_dir, path, folder) = setup("test@example.org");
    let with = |results: &str, from: &str, method: &str| {
        let raw = String::from_utf8(invite_from(
            method,
            from,
            "ORGANIZER;CN=Host:mailto:host@company.example",
        ))
        .expect("text");
        format!(
            "Authentication-Results: mx1.example.org; {results}\r\n\
             Received: from out.scheduler.example by mx2.example.org with ESMTPS; \
             Mon, 21 Dec 2026 09:00:01 +0000\r\n{raw}"
        )
        .into_bytes()
    };
    let pass = "spf=pass smtp.mailfrom=scheduler.example; \
                dkim=pass header.d=scheduler.example; dmarc=pass header.from=scheduler.example";
    let fail = "spf=fail smtp.mailfrom=scheduler.example; dkim=none; \
                dmarc=fail header.from=scheduler.example";
    for (uid, results) in [(1, pass), (2, fail), (3, "spf=none; dkim=none; dmarc=none")] {
        let m = deliver(
            &path,
            folder,
            uid,
            &with(results, "notifications@scheduler.example", "REQUEST"),
        );
        let c = card(&path, m);
        assert_eq!(
            warned(&c),
            Some("notifications@scheduler.example"),
            "{results}"
        );
        assert!(c.can_reply);
    }
    for (uid, method) in [(4, "REPLY"), (5, "COUNTER")] {
        let m = deliver(
            &path,
            folder,
            uid,
            &with(fail, "host@company.example", method),
        );
        assert_eq!(card(&path, m).organiser_sender, None, "{method}");
    }
}
