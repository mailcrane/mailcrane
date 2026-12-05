use super::*;
use mailcrane_mime::calendar::Method;
use mailcrane_store::{Flags, NewAccount, NewFolder, NewMessageHeader, OutboxState, Security};

const NOW: i64 = 1_796_300_000;

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/mime/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(path).expect("fixture")
}

struct Setup {
    store: Store,
    account: AccountId,
    folder: mailcrane_store::FolderId,
    next_uid: u32,
}

impl Setup {
    fn new(email: &str) -> Self {
        let store = Store::open_in_memory().expect("store");
        let account = store
            .insert_account(&NewAccount {
                display_name: "Alice Example".into(),
                email: email.into(),
                imap_host: "localhost".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "localhost".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: email.into(),
            })
            .expect("account");
        let folder = store
            .upsert_folder(&NewFolder {
                account_id: account,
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
        Self {
            store,
            account,
            folder,
            next_uid: 1,
        }
    }

    fn deliver(&mut self, raw: &[u8]) -> MessageId {
        let uid = self.next_uid;
        self.next_uid += 1;
        let id = self
            .store
            .upsert_message_header(&NewMessageHeader {
                folder_id: self.folder,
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
                date: NOW,
                internal_date: NOW,
                size: raw.len() as i64,
                flags: Flags::default(),
                keywords_json: "[]".into(),
                has_attachments: false,
                snippet: String::new(),
                attachment_names: Vec::new(),
            })
            .expect("message");
        assert!(self.store.store_body(id, raw, NOW).expect("body"));
        id
    }

    fn state(&self, message: MessageId) -> InviteState {
        invite_state(&self.store, message)
            .expect("store")
            .expect("an invite")
    }
}

#[test]
fn an_attendee_is_offered_the_buttons() {
    let mut s = Setup::new("alice@example.org");
    let m = s.deliver(&fixture("invite-request.eml"));
    let state = s.state(m);
    assert_eq!(state.invite.method, Method::Request);
    assert!(state.is_attendee);
    assert!(state.can_reply);
    assert_eq!(state.my_answer, None);
}

#[test]
fn accept_sends_an_imip_reply_to_the_organizer() {
    // RFC 5546 §3.2.3 / RFC 6047 §2.4: METHOD:REPLY in the object and in
    // the Content-Type, the same UID, only the replying ATTENDEE.
    let mut s = Setup::new("alice@example.org");
    let m = s.deliver(&fixture("invite-request.eml"));
    let id = reply(
        &s.store,
        m,
        InviteAnswer::Accepted,
        "Accepted: Team sync",
        0,
        NOW,
    )
    .expect("queued");
    let out = s
        .store
        .get_outbox(id)
        .expect("store")
        .expect("in the outbox");
    assert_eq!(out.envelope_to, ["olga@example.com"]);
    assert_eq!(out.fields.subject, "Accepted: Team sync");
    assert_eq!(
        out.fields.in_reply_to.as_deref(),
        Some("invite-request-1@example.com")
    );
    assert_eq!(
        mailcrane_mime::imip_method(&out.raw)
            .ok()
            .flatten()
            .as_deref(),
        Some("REPLY")
    );
    let sent = parse_message(&out.raw).expect("parses");
    let r = sent.invite.expect("the reply's calendar part");
    assert_eq!(r.method, Method::Reply);
    assert_eq!(r.uid, "7kq3h1example0abc@example.com");
    assert_eq!(r.sequence, 0);
    assert_eq!(r.attendees.len(), 1);
    assert_eq!(r.attendees[0].address, "alice@example.org");
    assert_eq!(r.attendees[0].partstat, PartStat::Accepted);
    assert_eq!(
        r.organizer.as_ref().map(|o| o.address.as_str()),
        Some("olga@example.com")
    );
    // Nothing but what a reply needs.
    assert_eq!(r.summary, None);
    assert_eq!(r.location, None);

    let state = s.state(m);
    assert!(!state.can_reply);
    let answer = state.my_answer.expect("recorded");
    assert_eq!(answer.answer, InviteAnswer::Accepted);
    assert_eq!(answer.state, InviteReplyState::Pending);
}

#[test]
fn every_answer_sets_its_partstat() {
    for (answer, want) in [
        (InviteAnswer::Accepted, PartStat::Accepted),
        (InviteAnswer::Tentative, PartStat::Tentative),
        (InviteAnswer::Declined, PartStat::Declined),
    ] {
        let mut s = Setup::new("alice@example.org");
        let m = s.deliver(&fixture("invite-request.eml"));
        let id = reply(&s.store, m, answer, "Answer", 0, NOW).expect("queued");
        let out = s.store.get_outbox(id).expect("store").expect("queued");
        let r = parse_message(&out.raw)
            .expect("parses")
            .invite
            .expect("reply");
        assert_eq!(r.attendees[0].partstat, want);
    }
}

#[test]
fn the_account_is_matched_without_case() {
    let mut s = Setup::new("Alice@Example.ORG");
    let m = s.deliver(&fixture("invite-request.eml"));
    assert!(s.state(m).can_reply);
    reply(&s.store, m, InviteAnswer::Declined, "Declined", 0, NOW).expect("queued");
}

#[test]
fn no_reply_is_sent_when_the_account_is_not_an_attendee() {
    let mut s = Setup::new("bob@example.org");
    let m = s.deliver(&fixture("invite-request.eml"));
    let state = s.state(m);
    assert!(!state.is_attendee);
    assert!(!state.can_reply);
    let err = reply(&s.store, m, InviteAnswer::Accepted, "Accepted", 0, NOW).expect_err("refused");
    assert!(matches!(err, InviteError::NotAnAttendee), "{err:?}");
    assert!(s.store.list_outbox(s.account).expect("store").is_empty());
}

#[test]
fn a_cancel_offers_no_buttons_and_cannot_be_answered() {
    let mut s = Setup::new("alice@example.org");
    let m = s.deliver(&fixture("invite-cancel.eml"));
    let state = s.state(m);
    assert_eq!(state.invite.method, Method::Cancel);
    assert!(!state.can_reply);
    let err = reply(&s.store, m, InviteAnswer::Accepted, "Accepted", 0, NOW).expect_err("refused");
    assert!(matches!(err, InviteError::NotAnswerable), "{err:?}");
    assert!(s.store.list_outbox(s.account).expect("store").is_empty());
}

#[test]
fn a_reply_that_fails_leaves_the_card_as_it_was() {
    let mut s = Setup::new("alice@example.org");
    let m = s.deliver(&fixture("invite-request.eml"));
    let id = reply(&s.store, m, InviteAnswer::Accepted, "Accepted", 0, NOW).expect("queued");
    assert!(s.store.claim_outbox(id).expect("claim"));
    s.store.outbox_failed(id, 1, "refused").expect("fail");
    let state = s.state(m);
    assert_eq!(state.my_answer, None);
    assert!(state.can_reply);
}

#[test]
fn a_sent_reply_shows_until_the_organizer_updates_the_invite() {
    let mut s = Setup::new("alice@example.org");
    let raw = fixture("invite-request.eml");
    let m = s.deliver(&raw);
    let id = reply(&s.store, m, InviteAnswer::Tentative, "Maybe", 0, NOW).expect("queued");
    assert!(s.store.claim_outbox(id).expect("claim"));
    s.store.outbox_sent(id, &[], NOW).expect("sent");
    let state = s.state(m);
    assert_eq!(
        state.my_answer.map(|a| a.state),
        Some(InviteReplyState::Sent)
    );
    assert!(!state.can_reply);

    // The organizer sends SEQUENCE:1: the buttons come back.
    let text = String::from_utf8(raw).expect("utf-8");
    assert!(text.contains("SEQUENCE:0"));
    let updated = s.deliver(text.replace("SEQUENCE:0", "SEQUENCE:1").as_bytes());
    let state = s.state(updated);
    assert_eq!(state.invite.sequence, 1);
    assert_eq!(state.my_answer, None);
    assert!(state.can_reply);
    // The old copy of the invite still shows nothing newer than itself.
    assert!(s.state(m).my_answer.is_some());
}

#[test]
fn undo_takes_the_reply_back_and_never_makes_a_draft() {
    let mut s = Setup::new("alice@example.org");
    let m = s.deliver(&fixture("invite-request.eml"));
    let id = reply(
        &s.store,
        m,
        InviteAnswer::Accepted,
        "Accepted",
        NOW + 10,
        NOW,
    )
    .expect("queued");
    // The plain undo send refuses: the reply has no draft to go back to,
    // and stays queued.
    let err = crate::outbox::undo_send(&s.store, id, NOW).expect_err("no draft");
    assert!(
        matches!(err, crate::outbox::OutboxError::NotFound),
        "{err:?}"
    );
    assert_eq!(
        s.store.get_outbox(id).expect("store").map(|o| o.state),
        Some(OutboxState::Queued)
    );
    assert!(s.store.list_drafts(s.account).expect("store").is_empty());

    assert!(undo_reply(&s.store, id).expect("undo"));
    assert!(s.store.get_outbox(id).expect("store").is_none());
    let state = s.state(m);
    assert_eq!(state.my_answer, None);
    assert!(state.can_reply);
    assert!(!undo_reply(&s.store, id).expect("undo"), "already gone");
}

#[test]
fn the_reply_text_is_one_short_line() {
    let long = format!(
        "Accepted:\r\nBcc: x@example.net \u{202E}{}",
        "a".repeat(400)
    );
    let line = one_line(&long);
    assert!(!line.contains('\r') && !line.contains('\n'));
    assert!(!line.chars().any(mailcrane_mime::is_bidi_control));
    assert_eq!(line.chars().count(), MAX_REPLY_TEXT_CHARS);
    assert!(line.starts_with("Accepted: Bcc: x@example.net a"));
}

#[test]
fn a_message_without_an_invite_has_no_state() {
    let mut s = Setup::new("alice@example.org");
    let m = s.deliver(b"From: olga@example.com\r\nSubject: Hi\r\n\r\nHello\r\n");
    assert_eq!(invite_state(&s.store, m).expect("store"), None);
    let err = reply(&s.store, m, InviteAnswer::Accepted, "Accepted", 0, NOW).expect_err("none");
    assert!(matches!(err, InviteError::NotFound), "{err:?}");
}

/// The fixture as an invite about one occurrence, with `line` as its
/// RECURRENCE-ID.
fn occurrence_invite(line: &str) -> Vec<u8> {
    let text = String::from_utf8(fixture("invite-request.eml")).expect("utf-8");
    let uid = "UID:7kq3h1example0abc@example.com\r\n";
    assert!(text.contains(uid));
    text.replacen(uid, &format!("{uid}{line}\r\n"), 1)
        .into_bytes()
}

#[test]
fn an_occurrence_is_answered_under_its_time_however_it_is_written() {
    let mut s = Setup::new("alice@example.org");
    let m = s.deliver(&occurrence_invite(
        "RECURRENCE-ID;VALUE=DATE-TIME;TZID=Europe/Berlin:20261204T090000",
    ));
    reply(&s.store, m, InviteAnswer::Accepted, "Accepted", 0, NOW).expect("queued");
    // The same occurrence, written by another client: the answer shows.
    let again = s.deliver(&occurrence_invite(
        "RECURRENCE-ID;TZID=\"Europe/Berlin\";VALUE=DATE-TIME:20261204T090000",
    ));
    assert!(s.state(again).my_answer.is_some());
    // Another occurrence is unanswered.
    let other = s.deliver(&occurrence_invite(
        "RECURRENCE-ID;TZID=Europe/Berlin:20261211T090000",
    ));
    assert!(s.state(other).can_reply);
}

#[test]
fn an_occurrence_that_cannot_be_read_offers_no_buttons() {
    let mut s = Setup::new("alice@example.org");
    let long_zone = "Z".repeat(2000);
    for line in [
        "RECURRENCE-ID:soon".to_owned(),
        format!("RECURRENCE-ID;TZID={long_zone}:20261204T090000"),
    ] {
        let m = s.deliver(&occurrence_invite(&line));
        assert!(!s.state(m).can_reply);
        let err = reply(&s.store, m, InviteAnswer::Accepted, "Accepted", 0, NOW)
            .expect_err("not answerable");
        assert!(matches!(err, InviteError::NotAnswerable), "{err:?}");
    }
    assert!(s.store.list_outbox(s.account).expect("store").is_empty());
}

#[test]
fn an_answered_invite_is_not_answered_again() {
    let mut s = Setup::new("alice@example.org");
    let m = s.deliver(&fixture("invite-request.eml"));
    let id = reply(&s.store, m, InviteAnswer::Accepted, "Yes", 30, NOW).expect("queued");
    // While the reply waits, and once it has gone.
    for _ in 0..2 {
        let before = s.store.list_outbox(s.account).expect("store").len();
        let err = reply(&s.store, m, InviteAnswer::Declined, "No", 30, NOW).expect_err("refused");
        assert!(matches!(err, InviteError::AlreadyAnswered), "{err:?}");
        assert_eq!(s.store.list_outbox(s.account).expect("store").len(), before);
        if s.store.claim_outbox(id).expect("claim") {
            s.store.outbox_sent(id, &[], NOW).expect("sent");
        }
    }
}

#[test]
fn an_update_is_not_answered_while_the_earlier_reply_is_being_sent() {
    let mut s = Setup::new("alice@example.org");
    let raw = String::from_utf8(fixture("invite-request.eml")).expect("utf-8");
    let m = s.deliver(raw.as_bytes());
    let first = reply(&s.store, m, InviteAnswer::Accepted, "Yes", 0, NOW).expect("queued");
    assert!(s.store.claim_outbox(first).expect("claim"));
    let updated = s.deliver(raw.replace("SEQUENCE:0", "SEQUENCE:1").as_bytes());
    let err = reply(&s.store, updated, InviteAnswer::Declined, "No", 0, NOW).expect_err("refused");
    assert!(matches!(err, InviteError::EarlierReplySending), "{err:?}");
    // The first reply is still tracked: its result reaches the card.
    s.store.outbox_sent(first, &[], NOW).expect("sent");
    assert_eq!(
        s.state(m).my_answer.map(|a| a.state),
        Some(InviteReplyState::Sent)
    );
}

#[test]
fn an_unreadable_occurrence_does_not_show_the_whole_event_answer() {
    let mut s = Setup::new("alice@example.org");
    let m = s.deliver(&fixture("invite-request.eml"));
    reply(&s.store, m, InviteAnswer::Accepted, "Accepted", 0, NOW).expect("queued");
    let garbage = s.deliver(&occurrence_invite("RECURRENCE-ID:garbage"));
    assert_eq!(s.state(garbage).my_answer, None);
}
