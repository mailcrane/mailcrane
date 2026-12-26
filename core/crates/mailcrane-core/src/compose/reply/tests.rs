use super::*;
use mailcrane_store::AccountId;

const OWN: &str = "me@example.org";
const HEADER: &str = "On 24 Nov 2026, at 10:42, Ana wrote:";

fn addr(name: Option<&str>, email: &str) -> Address {
    Address {
        name: name.map(str::to_owned),
        email: email.to_owned(),
    }
}

fn original() -> ParsedMessage {
    ParsedMessage {
        subject: Some("Lunch".into()),
        from: vec![addr(Some("Ana"), "ana@example.net")],
        to: vec![
            addr(Some("Me"), "ME@Example.org"),
            addr(None, "bob@example.com"),
        ],
        cc: vec![
            addr(Some("Carol, C."), "carol@example.com"),
            addr(None, "Bob@example.com"),
        ],
        date: Some(1_795_516_920),
        message_id: Some("m3@example.net".into()),
        text_plain: Some("Hi all,\n\nnoon?\n".into()),
        ..ParsedMessage::default()
    }
}

fn draft(o: &ParsedMessage, kind: ReplyKind) -> ComposeDraft {
    draft_for(o, kind, HEADER, OWN, AccountId(1), 0)
}

#[test]
fn recipients_follow_reply_to_from_and_reply_all_rules() {
    let o = original();
    let reply = draft(&o, ReplyKind::Reply);
    assert_eq!(reply.to, ["Ana <ana@example.net>"]);
    assert!(reply.cc.is_empty());

    let mut with_reply_to = o.clone();
    with_reply_to.reply_to = vec![addr(None, "list@example.net")];
    assert_eq!(
        draft(&with_reply_to, ReplyKind::Reply).to,
        ["list@example.net"]
    );

    // Reply All: the sender, the other To, then Cc; the account itself (in
    // any case) and duplicates (in any case) are left out.
    let all = draft(&o, ReplyKind::ReplyAll);
    assert_eq!(all.to, ["Ana <ana@example.net>", "bob@example.com"]);
    assert_eq!(all.cc, ["\"Carol, C.\" <carol@example.com>"]);

    let forward = draft(&o, ReplyKind::Forward);
    assert!(forward.to.is_empty() && forward.cc.is_empty() && forward.bcc.is_empty());
}

#[test]
fn formatted_entries_parse_back_to_the_same_addresses() {
    for a in [
        addr(Some("Carol, C."), "carol@example.com"),
        addr(Some("Say \"hi\""), "q@example.com"),
        addr(Some("José"), "jose@example.com"),
        addr(Some("  "), "blank@example.com"),
        addr(None, "bare@example.com"),
    ] {
        let entry = format_entry(&a);
        let parsed = mailcrane_mime::parse_address_list(&entry).expect(&entry);
        assert_eq!(parsed.len(), 1, "{entry}");
        assert_eq!(parsed[0].email, a.email, "{entry}");
    }
}

#[test]
fn subject_prefixes_are_never_stacked() {
    for (subject, kind, want) in [
        ("Lunch", ReplyKind::Reply, "Re: Lunch"),
        ("Re: Lunch", ReplyKind::Reply, "Re: Lunch"),
        ("RE: Lunch", ReplyKind::ReplyAll, "RE: Lunch"),
        ("re:Lunch", ReplyKind::Reply, "re:Lunch"),
        ("Lunch", ReplyKind::Forward, "Fwd: Lunch"),
        ("Fwd: Lunch", ReplyKind::Forward, "Fwd: Lunch"),
        ("Fw: Lunch", ReplyKind::Forward, "Fw: Lunch"),
        ("FWD: Lunch", ReplyKind::Forward, "FWD: Lunch"),
        ("Re: Lunch", ReplyKind::Forward, "Fwd: Re: Lunch"),
        ("", ReplyKind::Reply, "Re: "),
    ] {
        let mut o = original();
        o.subject = Some(subject.into());
        assert_eq!(draft(&o, kind).subject, want, "{subject:?} {kind:?}");
    }
}

#[test]
fn thread_headers_for_each_kind_of_original() {
    // With References.
    let mut o = original();
    o.references = vec!["m1@example.net".into(), "m2@example.net".into()];
    o.in_reply_to = vec!["m2@example.net".into()];
    let d = draft(&o, ReplyKind::Reply);
    assert_eq!(d.in_reply_to.as_deref(), Some("m3@example.net"));
    assert_eq!(
        d.references,
        ["m1@example.net", "m2@example.net", "m3@example.net"]
    );

    // Only In-Reply-To.
    let mut o = original();
    o.in_reply_to = vec!["m2@example.net".into()];
    assert_eq!(
        draft(&o, ReplyKind::ReplyAll).references,
        ["m2@example.net", "m3@example.net"]
    );

    // Neither.
    assert_eq!(
        draft(&original(), ReplyKind::Reply).references,
        ["m3@example.net"]
    );

    // No Message-ID at all.
    let mut o = original();
    o.message_id = None;
    let d = draft(&o, ReplyKind::Reply);
    assert_eq!(d.in_reply_to, None);
    assert!(d.references.is_empty());

    // 30 references plus the Message-ID: the first and the newest 19.
    let mut o = original();
    o.references = (1..=30).map(|n| format!("r{n}@example.net")).collect();
    let refs = draft(&o, ReplyKind::Reply).references;
    assert_eq!(refs.len(), 20);
    assert_eq!(refs[0], "r1@example.net");
    assert_eq!(refs[1], "r13@example.net");
    assert_eq!(refs[19], "m3@example.net");

    // A forward starts a new thread.
    let d = draft(&o, ReplyKind::Forward);
    assert_eq!(d.in_reply_to, None);
    assert!(d.references.is_empty());
}

#[test]
fn reply_quotes_line_by_line_under_the_given_header() {
    let d = draft(&original(), ReplyKind::Reply);
    assert_eq!(
        d.body_text,
        format!("\n\n{HEADER}\n> Hi all,\n>\n> noon?\n")
    );
}

#[test]
fn forward_includes_the_original_headers_and_text() {
    let d = draft_for(
        &original(),
        ReplyKind::Forward,
        "---------- Forwarded message ----------",
        OWN,
        AccountId(1),
        0,
    );
    assert!(d
        .body_text
        .starts_with("\n\n---------- Forwarded message ----------\n"));
    assert!(d.body_text.contains("From: Ana <ana@example.net>\n"));
    assert!(d
        .body_text
        .contains("Date: Tue, 24 Nov 2026 10:42:00 +0000\n"));
    assert!(d.body_text.contains("Subject: Lunch\n"));
    assert!(d
        .body_text
        .contains("To: Me <ME@Example.org>, bob@example.com\n"));
    assert!(d
        .body_text
        .contains("Cc: \"Carol, C.\" <carol@example.com>"));
    assert!(d.body_text.ends_with("\nHi all,\n\nnoon?\n"));
}

#[test]
fn reply_and_forward_subjects_have_no_bidi_controls() {
    // #333: the fixture's subject carries RLO, LRO, RLI, FSI and PDI.
    let path = format!(
        "{}/../../../tests/fixtures/mime/bidi-subject-attachment.eml",
        env!("CARGO_MANIFEST_DIR")
    );
    let raw = std::fs::read(path).expect("fixture");
    let o = mailcrane_mime::parse_message(&raw).expect("parse");
    assert!(o
        .subject
        .as_deref()
        .is_some_and(|s| s.chars().any(mailcrane_mime::is_bidi_control)));
    let plain = "Invoice fdp.exe for March 2026 paid";
    for (kind, want) in [
        (ReplyKind::Reply, format!("Re: {plain}")),
        (ReplyKind::ReplyAll, format!("Re: {plain}")),
        (ReplyKind::Forward, format!("Fwd: {plain}")),
    ] {
        let d = draft(&o, kind);
        assert_eq!(d.subject, want, "{kind:?}");
        assert!(
            !d.body_text.chars().any(mailcrane_mime::is_bidi_control),
            "{kind:?} body"
        );
    }
    // A prefix hidden behind an override is still recognised.
    let mut o = original();
    o.subject = Some("\u{202d}Re: Lunch\u{202c}".into());
    assert_eq!(draft(&o, ReplyKind::Reply).subject, "Re: Lunch");
}

/// #1246: a plain part holding an HTML document is quoted and forwarded as
/// its visible text; plain text that only starts with `<` stays as it is.
#[test]
fn a_plain_part_holding_html_is_quoted_as_its_visible_text() {
    let mut o = original();
    o.text_plain = Some("<html><body><p>Hi all,</p><p>noon?</p></body></html>".into());
    let reply = draft(&o, ReplyKind::Reply).body_text;
    assert!(reply.contains("> Hi all,\n> noon?"), "{reply}");
    assert!(!reply.contains("<p>"), "{reply}");
    let forward = draft(&o, ReplyKind::Forward).body_text;
    assert!(forward.contains("Hi all,\nnoon?"), "{forward}");
    assert!(!forward.contains("<body>"), "{forward}");

    o.text_plain = Some("<bodyshop@example.org> wrote:\nnoon?".into());
    let reply = draft(&o, ReplyKind::Reply).body_text;
    assert!(
        reply.contains("> <bodyshop@example.org> wrote:\n> noon?"),
        "{reply}"
    );
}

#[test]
fn replies_and_forwards_quote_the_folded_history_too() {
    // #1376: the reader folds a trailing quote; a reply or forward still
    // quotes the whole stored text, history included.
    let mut o = original();
    o.text_plain = Some("Thanks!\n\nOn Tue, Ben wrote:\n> line 1\n> line 2\n".into());
    let reply = draft(&o, ReplyKind::Reply);
    assert!(
        reply.body_text.ends_with(&format!(
            "{HEADER}\n> Thanks!\n>\n> On Tue, Ben wrote:\n> > line 1\n> > line 2\n"
        )),
        "{}",
        reply.body_text
    );
    let forward = draft(&o, ReplyKind::Forward);
    assert!(
        forward
            .body_text
            .ends_with("Thanks!\n\nOn Tue, Ben wrote:\n> line 1\n> line 2\n"),
        "{}",
        forward.body_text
    );
}

/// An HTML message whose text spells control characters as entities.
fn html_with_controls() -> ParsedMessage {
    mailcrane_mime::parse_message(
        b"From: Ana <ana@example.net>\r\nTo: me@example.org\r\nSubject: s\r\n\
          MIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
          <p>Ann&#x1B;[31m<br>Bob&#13;</p>\r\n",
    )
    .expect("parse")
}

/// No control character but a line feed in `body`.
fn assert_no_controls(body: &str) {
    assert!(
        !body.chars().any(|c| c != '\n' && c.is_control()),
        "{body:?}"
    );
}

/// #2539: a reply quotes an HTML message's text without the control
/// characters its entities spelled.
#[test]
fn a_reply_quotes_no_control_character_an_entity_spelled() {
    let reply = draft(&html_with_controls(), ReplyKind::Reply);
    assert_no_controls(&reply.body_text);
    assert!(
        reply.body_text.contains("> Ann[31m\n> Bob\n"),
        "{:?}",
        reply.body_text
    );
}

/// #2539: so does a forward.
#[test]
fn a_forward_carries_no_control_character_an_entity_spelled() {
    let forward = draft(&html_with_controls(), ReplyKind::Forward);
    assert_no_controls(&forward.body_text);
    assert!(
        forward.body_text.ends_with("\nAnn[31m\nBob\n"),
        "{:?}",
        forward.body_text
    );
}

/// #2539 self-review: a quote keeps the original's tabs and bidi marks.
#[test]
fn a_quote_keeps_tabs_and_bidi_marks() {
    let mut o = original();
    o.text_plain = Some("a\tb\n\u{5DE}\u{200F} 50$\n".into());
    let reply = draft(&o, ReplyKind::Reply);
    assert!(
        reply.body_text.ends_with("> a\tb\n> \u{5DE}\u{200F} 50$\n"),
        "{:?}",
        reply.body_text
    );
}

#[test]
fn a_quote_has_no_bidi_override_or_line_separator() {
    // #2550 review: U+202E would reverse the quoted line, and U+2028 would
    // break it with no `> ` on the second half.
    let mut o = original();
    o.text_plain = Some("ok\u{2028}I agree\n\u{202E}gnp.exe\n".into());
    let reply = draft(&o, ReplyKind::Reply);
    assert!(
        reply.body_text.ends_with("> ok\n> I agree\n> gnp.exe\n"),
        "{:?}",
        reply.body_text
    );
}

/// #2549: a Subject with control characters, decoded from an encoded word
/// or holding a line break as it is (a JMAP server's `subject`), stays on
/// one line in a reply and forward, so the forwarded block gets no extra
/// `To:` line.
#[test]
fn a_subject_with_a_decoded_line_break_stays_on_one_line() {
    let raw = b"From: Ana <ana@example.net>\r\n\
To: me@example.org\r\n\
Subject: =?utf-8?q?Hi=0D=0ATo:_boss@example.org=1B=07?=\r\n\
Message-ID: <m9@example.net>\r\n\
\r\n\
noon?\r\n";
    let parsed = mailcrane_mime::parse_message(raw).expect("parse");
    // The parser leaves the decoded ESC and BEL in.
    assert!(
        parsed
            .subject
            .as_deref()
            .is_some_and(|s| s.chars().any(char::is_control)),
        "{:?}",
        parsed.subject
    );
    let mut as_is = original();
    as_is.subject = Some("Hi\r\nTo: boss@example.org\u{1B}\u{7}".into());
    for o in [parsed, as_is] {
        let shown = if o.subject.as_deref().is_some_and(|s| s.contains('\n')) {
            "Hi To: boss@example.org"
        } else {
            "HiTo: boss@example.org"
        };
        assert_eq!(draft(&o, ReplyKind::Reply).subject, format!("Re: {shown}"));
        let forward = draft(&o, ReplyKind::Forward);
        assert_eq!(forward.subject, format!("Fwd: {shown}"));
        assert!(
            forward.body_text.contains(&format!("\nSubject: {shown}\n")),
            "{}",
            forward.body_text
        );
        assert!(
            !forward.body_text.contains("\nTo: boss@example.org"),
            "{}",
            forward.body_text
        );
        assert!(!forward.body_text.contains(['\u{1B}', '\u{7}']));
    }
}

/// #2556: a display name with a line separator (U+2028) or a bidi
/// override can't add a header line to a forwarded block, or reverse one.
#[test]
fn a_name_with_a_line_separator_stays_on_its_line() {
    let raw = "From: =?utf-8?q?Ana=E2=80=A8To:_boss@example.org?= <ana@example.net>\r\n\
To: =?utf-8?q?Me=E2=80=AEgro?= <me@example.org>\r\n\
Subject: Lunch\r\n\
Message-ID: <m10@example.net>\r\n\
\r\n\
noon?\r\n";
    let parsed = mailcrane_mime::parse_message(raw.as_bytes()).expect("parse");
    let forward = draft(&parsed, ReplyKind::Forward);
    assert!(
        !forward.body_text.contains("\nTo: boss@example.org"),
        "{}",
        forward.body_text
    );
    assert!(
        forward
            .body_text
            // The name claims boss@example.org, so only the address is quoted (#2864).
            .contains("\nFrom: ana@example.net\n"),
        "{}",
        forward.body_text
    );
    assert!(
        !forward.body_text.contains(['\u{2028}', '\u{202E}']),
        "{}",
        forward.body_text
    );
}

/// #2556 self-review: an address whose quoted local part holds a line
/// separator can't add a line to the forwarded block either.
#[test]
fn an_address_with_a_line_separator_stays_on_its_line() {
    let mut o = original();
    o.from = vec![addr(
        None,
        "\"ana\u{2028}To: boss@example.org\"@example.net",
    )];
    let forward = draft(&o, ReplyKind::Forward);
    assert!(
        !forward.body_text.contains("\nTo: boss@example.org"),
        "{}",
        forward.body_text
    );
    assert!(
        !forward.body_text.contains('\u{2028}'),
        "{}",
        forward.body_text
    );
}

/// The problem each entry of a field parses back to.
fn problems(entries: &[String]) -> Vec<Option<mailcrane_mime::AddressProblem>> {
    entries
        .iter()
        .map(|e| {
            mailcrane_mime::split_address_list(e, true).entries[0]
                .result
                .clone()
                .err()
        })
        .collect()
}

/// #2563: a Reply-To whose quoted local part holds a bidi override shows
/// in the reply as a problem chip with U+FFFD where the override was, in a
/// reply and a reply-all alike, and a send with it is refused.
#[test]
fn an_address_with_a_bidi_override_is_a_problem_chip_in_a_reply() {
    let raw = "From: Ana <ana@example.net>\r\n\
Reply-To: \"x\u{202e}gro.elpmaxe@evil\"@example.net\r\n\
To: me@example.org\r\n\
Subject: Lunch\r\n\
Message-ID: <m11@example.net>\r\n\
\r\n\
noon?\r\n";
    let parsed = mailcrane_mime::parse_message(raw.as_bytes()).expect("parse");
    for kind in [ReplyKind::Reply, ReplyKind::ReplyAll] {
        let reply = draft(&parsed, kind);
        assert_eq!(reply.to.len(), 1, "{kind:?}: {:?}", reply.to);
        assert!(!reply.to[0].contains('\u{202e}'), "{:?}", reply.to);
        assert!(reply.to[0].contains('\u{FFFD}'), "{:?}", reply.to);
        assert_eq!(
            problems(&reply.to),
            [Some(mailcrane_mime::AddressProblem::ControlCharacter)]
        );
        match crate::compose::validate_recipients(&reply) {
            Err(crate::compose::SendError::InvalidRecipients(errors)) => {
                assert_eq!(
                    errors[0].problem,
                    mailcrane_mime::AddressProblem::ControlCharacter
                );
            }
            other => panic!("{kind:?}: sent with a hidden character: {other:?}"),
        }
    }
}

/// #2563: each hidden character in a recipient's address, in the name too,
/// gives a flagged chip; the same address twice is one chip.
#[test]
fn every_hidden_character_in_an_address_is_shown_and_flagged() {
    for email in [
        "ana@exam\u{2028}ple.net",
        "a\u{200e}na@example.net",
        "a\u{200f}na@example.net",
        "a\u{200b}na@example.net",
        "ana\u{2029}@example.net",
        "ana@example.net\r\nBcc: x@example.org",
    ] {
        let mut o = original();
        o.from = vec![addr(Some("Ana\u{202e} \u{2028}"), email), addr(None, email)];
        let reply = draft(&o, ReplyKind::Reply);
        assert_eq!(reply.to.len(), 1, "{email:?}: {:?}", reply.to);
        assert!(reply.to[0].contains('\u{FFFD}'), "{:?}", reply.to);
        assert!(
            !reply.to[0].contains(['\u{202e}', '\u{2028}', '\r', '\n']),
            "{:?}",
            reply.to
        );
        assert_eq!(
            problems(&reply.to),
            [Some(mailcrane_mime::AddressProblem::ControlCharacter)],
            "{email:?}"
        );
    }
}

/// #2563: a look-alike of the user's own address is not taken for it and
/// left out, and a look-alike of a recipient doesn't stand in for the real
/// one: both compare the address as it came, not as it is shown.
#[test]
fn a_look_alike_of_an_own_or_known_address_is_kept_and_flagged() {
    let mut o = original();
    o.to = vec![
        addr(None, "m\u{200b}e@example.org"),
        addr(None, "b\u{200b}ob@example.com"),
        addr(None, "bob@example.com"),
    ];
    o.cc = Vec::new();
    let all = draft(&o, ReplyKind::ReplyAll);
    assert_eq!(
        all.to,
        [
            "Ana <ana@example.net>",
            "m\u{FFFD}e@example.org",
            "b\u{FFFD}ob@example.com",
            "bob@example.com",
        ]
    );
    assert_eq!(
        problems(&all.to),
        [
            None,
            Some(mailcrane_mime::AddressProblem::ControlCharacter),
            Some(mailcrane_mime::AddressProblem::ControlCharacter),
            None,
        ]
    );
}

/// #2563: an address with nothing hidden, a name with ordinary non-ASCII
/// letters, an RTL name with its mark and an emoji with its joiner are
/// written as before.
#[test]
fn an_address_with_nothing_hidden_is_written_as_before() {
    for (a, entry) in [
        (
            addr(Some("Zoë"), "zoe@example.org"),
            "Zoë <zoe@example.org>",
        ),
        (addr(None, "a+b.c@sub.example.org"), "a+b.c@sub.example.org"),
        (
            addr(Some("שלום\u{200f}"), "s@example.org"),
            "שלום <s@example.org>",
        ),
    ] {
        assert_eq!(format_entry(&a), entry);
    }
    let own = format_own_entry(&addr(Some("שלום\u{200f}"), "s@example.org"));
    assert_eq!(own, "\"שלום\u{200f}\" <s@example.org>");
    assert!(mailcrane_mime::parse_address_list(&own).is_ok(), "{own}");
}

/// #2723: a name that claims another organisation than its address is left
/// off the entry a reply builds, as the reader's rows leave it off; the
/// address, and so the recipient, is the stored one.
#[test]
fn a_reply_all_entry_loses_a_look_alike_name_and_keeps_its_address() {
    let mut o = original();
    o.cc = vec![
        addr(Some("YourBank.Example."), "y@attacker.example"),
        addr(Some("ceo@example.com"), "z@attacker.example"),
        addr(Some("Ann Lee"), "ann@example.com"),
        addr(Some("Example Corp"), "a@example.com"),
        addr(Some("b@example.com"), "b@example.com"),
    ];
    let all = draft(&o, ReplyKind::ReplyAll);
    assert_eq!(
        all.cc,
        [
            "y@attacker.example",
            "z@attacker.example",
            "Ann Lee <ann@example.com>",
            "Example Corp <a@example.com>",
            "\"b@example.com\" <b@example.com>",
        ]
    );
    // No recipient dropped or changed: the same addresses, in the same order.
    assert_eq!(all.cc.len(), o.cc.len());
}

/// #2723: a look-alike in the To of a reply-all or a plain reply (the sender
/// or the Reply-To) goes the same way.
#[test]
fn a_reply_and_a_reply_all_to_drop_a_look_alike_name_too() {
    let mut o = original();
    o.from = vec![addr(
        Some("security@yourbank.example"),
        "x@attacker.example",
    )];
    o.to = vec![
        addr(Some("Me"), OWN),
        addr(Some("ceo@example.com"), "z@attacker.example"),
    ];
    assert_eq!(draft(&o, ReplyKind::Reply).to, ["x@attacker.example"]);
    assert_eq!(
        draft(&o, ReplyKind::ReplyAll).to,
        ["x@attacker.example", "z@attacker.example"]
    );
    o.reply_to = vec![addr(Some("YourBank.Example."), "r@attacker.example")];
    assert_eq!(draft(&o, ReplyKind::Reply).to, ["r@attacker.example"]);
}

/// #2723: a name with bidi controls, or padded with them past the check's
/// cap, is read as it shows; an address with nothing to back a claim is not
/// one a name can claim.
#[test]
fn a_look_alike_name_hidden_behind_controls_or_padding_is_dropped() {
    let mut o = original();
    let padded = format!("{}ceo@example.com", "\u{202A}".repeat(5000));
    o.cc = vec![
        addr(Some(&padded), "p@attacker.example"),
        addr(Some("\u{202E}moc.elpmaxe@oec"), "q@attacker.example"),
        addr(Some("security@yourbank.example"), ""),
        addr(Some("Dana \u{202E}Lee"), "dana@example.com"),
    ];
    let all = draft(&o, ReplyKind::ReplyAll);
    // The address-less entry has no recipient and is left out as before.
    assert_eq!(all.cc.len(), 3);
    assert_eq!(all.cc[0], "p@attacker.example");
    assert_eq!(all.cc[1], "q@attacker.example");
    assert!(all.cc[2].ends_with("<dana@example.com>"));
}

/// #2723 review: a name padded with spaces, NBSP or combining marks past the check's cap, in front of or in
/// the middle of the claim, is dropped from the reply's entries (the chip and the sent Cc) as the reader's row is.
#[test]
fn a_look_alike_name_padded_with_blanks_or_marks_is_dropped() {
    let mut o = original();
    let names = [
        format!("{}ceo@example.com", " ".repeat(5000)),
        format!("{}ceo@example.com", "\u{A0}".repeat(5000)),
        format!("Ann{}ceo@example.com", " ".repeat(5000)),
        format!("{}ceo@example.com", "\u{301}".repeat(5000)),
        format!("{}security@yourbank.example", "\u{301} ".repeat(3000)),
        format!("{}ceo@example.com", "\u{3164}".repeat(5000)),
    ];
    o.cc = names
        .iter()
        .enumerate()
        .map(|(i, n)| addr(Some(n), &format!("p{i}@attacker.example")))
        .collect();
    let all = draft(&o, ReplyKind::ReplyAll);
    let want: Vec<String> = (0..names.len())
        .map(|i| format!("p{i}@attacker.example"))
        .collect();
    assert_eq!(all.cc, want);
    // A plain reply to a padded sender or Reply-To too.
    o.reply_to = vec![addr(Some(&names[1]), "r@attacker.example")];
    assert_eq!(draft(&o, ReplyKind::Reply).to, ["r@attacker.example"]);
}

/// #2864: a forward's quoted From, To and Cc write the bare address for an
/// entry whose name claims another address or organisation, entry by entry;
/// honest names, the sender's own address in another case and a plain
/// address stay as written.
#[test]
fn a_forwards_quoted_headers_drop_a_look_alike_name() {
    let mut o = original();
    o.from = vec![addr(Some("ceo@bank.example"), "x@evil.example")];
    o.to = vec![
        addr(Some("Ana Lima"), "ana@example.com"),
        addr(Some("security@yourbank.example"), "y@attacker.example"),
        addr(Some("X@Evil.Example"), "x@evil.example"),
    ];
    o.cc = vec![
        addr(Some("YourBank.Example."), "z@attacker.example"),
        addr(None, "plain@example.com"),
    ];
    let body = draft(&o, ReplyKind::Forward).body_text;
    assert!(body.contains("\nFrom: x@evil.example\n"), "{body}");
    assert!(
        body.contains(
            "\nTo: Ana Lima <ana@example.com>, y@attacker.example, \"X@Evil.Example\" <x@evil.example>\n"
        ) || body.contains(
            "\nTo: Ana Lima <ana@example.com>, y@attacker.example, X@Evil.Example <x@evil.example>\n"
        ),
        "{body}"
    );
    assert!(
        body.contains("\nCc: z@attacker.example, plain@example.com\n"),
        "{body}"
    );
}

/// #3054: an address that claims another organisation by itself is quoted
/// as the reader and its printout show it, only its real domain, entry by
/// entry; a kept honest name stays with it, as the printout keeps it, and an
/// honest entry in the same list is untouched. The expected lines are the
/// reader's answers for these inputs (`reader_addr`: `attacker.example`).
#[test]
fn a_forwards_quoted_headers_show_only_the_real_domain_of_a_claiming_address() {
    let mut o = original();
    o.from = vec![addr(
        Some("Security"),
        "security@yourbank.example@attacker.example",
    )];
    o.to = vec![
        addr(Some("Ana Lima"), "ana@example.com"),
        addr(None, "x@yourbank.example@attacker.example"),
    ];
    o.cc = vec![
        addr(Some("Bob"), "bob@yourbank.example@attacker.example"),
        addr(None, "plain@example.com"),
    ];
    let body = draft(&o, ReplyKind::Forward).body_text;
    assert!(
        body.contains("\nFrom: Security <attacker.example>\n"),
        "{body}"
    );
    assert!(
        body.contains("\nTo: Ana Lima <ana@example.com>, attacker.example\n"),
        "{body}"
    );
    assert!(
        body.contains("\nCc: Bob <attacker.example>, plain@example.com\n"),
        "{body}"
    );
    assert!(!body.contains("yourbank"), "{body}");
    // One line each, no header added by the rewrite.
    for header in ["From: ", "To: ", "Cc: "] {
        assert_eq!(
            body.lines().filter(|l| l.starts_with(header)).count(),
            1,
            "{body}"
        );
    }
}

/// #3054: a bare claim (`yourbank.example`, no `@`) has no organisation, so
/// the reader shows nothing for it and the forward leaves the entry out; a
/// list left empty prints its header with nothing after it, as an empty
/// list always has. An entry stored with no address keeps its name.
#[test]
fn a_forwards_quoted_headers_drop_a_bare_claim() {
    let mut o = original();
    o.from = vec![addr(None, "yourbank.example")];
    o.to = vec![
        addr(None, "yourbank.example"),
        addr(Some("Ana Lima"), "ana@example.com"),
    ];
    o.cc = vec![addr(None, "yourbank.example@")];
    let body = draft(&o, ReplyKind::Forward).body_text;
    assert!(body.contains("\nFrom: \n"), "{body}");
    assert!(
        body.contains("\nTo: Ana Lima <ana@example.com>\n"),
        "{body}"
    );
    assert!(body.contains("\nCc: \n"), "{body}");
    assert!(!body.contains("yourbank"), "{body}");
    // A kept name with a bare claim: the name alone, as the reader shows it
    // (self-review), never `Bob <>`.
    o.from = vec![addr(Some("Bob"), "yourbank.example")];
    o.cc = vec![
        addr(Some("Bob"), "yourbank.example"),
        addr(None, "plain@example.com"),
    ];
    let body = draft(&o, ReplyKind::Forward).body_text;
    assert!(body.contains("\nFrom: Bob\n"), "{body}");
    assert!(body.contains("\nCc: Bob, plain@example.com\n"), "{body}");
    assert!(!body.contains("yourbank"), "{body}");
}

/// #3059 review: a kept name left alone by a bare claim is still one entry
/// of the comma-joined line: one with a special (RFC 5322 §3.2.3) is quoted.
#[test]
fn a_forwards_name_alone_with_a_comma_stays_one_entry() {
    let mut o = original();
    o.cc = vec![
        addr(Some("Carol, C."), "yourbank.example"),
        addr(Some("Dan \"D\" Doe"), "yourbank.example"),
        addr(Some("Eve"), "yourbank.example"),
        addr(None, "plain@example.com"),
    ];
    let body = draft(&o, ReplyKind::Forward).body_text;
    assert!(
        body.contains("\nCc: \"Carol, C.\", \"Dan \\\"D\\\" Doe\", Eve, plain@example.com\n"),
        "{body}"
    );
}

/// #3054: what isn't a claim of another organisation stays as written: a
/// quoted local part holding an `@` and an address that claims its own
/// domain.
#[test]
fn a_forwards_quoted_headers_keep_an_honest_quoted_local_part() {
    let mut o = original();
    o.from = vec![addr(None, "\"a@b\"@evil.example")];
    o.to = vec![addr(None, "x@attacker.example@attacker.example")];
    o.cc = vec![];
    let body = draft(&o, ReplyKind::Forward).body_text;
    assert!(body.contains("\nFrom: \"a@b\"@evil.example\n"), "{body}");
    assert!(
        body.contains("\nTo: x@attacker.example@attacker.example\n"),
        "{body}"
    );
}

/// #3054: the forward and the reader answer from one rule
/// ([`crate::phishing::shown_address`]), so a padded or hidden claim, the
/// fullwidth and small `@` included, is quoted as the reader shows it, never
/// with the claim, and a line separator in it can't start a header line.
#[test]
fn a_forwards_quoted_addresses_follow_the_readers_rule() {
    let padded = format!("x@yourbank.example@attacker.example{}", " ".repeat(5000));
    let cases = [
        "x@yourbank.example@attacker.example\u{AD}",
        "  x@yourbank.example@attacker.example  ",
        padded.as_str(),
        "x\u{FF20}yourbank.example@attacker.example",
        "x\u{FE6B}yourbank.example@attacker.example",
        "x@YourBank.Example@Attacker.Example",
        "x@yourbank.example@attacker.example\u{2028}To: y@evil.example",
        "yourbank.example",
        "ana@example.com",
    ];
    for email in cases {
        let mut o = original();
        o.from = vec![addr(None, email)];
        o.cc = vec![];
        let body = draft(&o, ReplyKind::Forward).body_text;
        let shown = crate::phishing::shown_address(email);
        let want = format_entry(&addr(None, &shown));
        let want = mailcrane_mime::line_chars(&want);
        assert!(
            body.contains(&format!("\nFrom: {want}\n")),
            "{email:?}: {body}"
        );
        assert!(
            !body.to_lowercase().contains("yourbank.example@"),
            "{email:?}: {body}"
        );
        assert_eq!(
            body.lines().filter(|l| l.starts_with("To: ")).count(),
            1,
            "{email:?}: {body}"
        );
    }
}

/// #3054: hundreds of claiming entries are rewritten one by one without a
/// slowdown, every one to its real domain.
#[test]
fn a_forwards_quoted_headers_rewrite_a_long_list() {
    let mut o = original();
    o.to = (0..500)
        .map(|i| addr(None, &format!("u{i}@yourbank.example@attacker{i}.example")))
        .collect();
    let body = draft(&o, ReplyKind::Forward).body_text;
    let to = body.lines().find(|l| l.starts_with("To: ")).unwrap();
    assert_eq!(to.matches(", ").count(), 499, "{to}");
    assert!(to.contains("attacker499.example"), "{to}");
    assert!(!to.contains("yourbank"), "{to}");
}

/// #2864: the padding that evades a reply's check (#2863) does not evade the
/// forward's either, and a separator in a kept name is still stripped (#2556).
#[test]
fn a_forwards_quoted_headers_drop_a_padded_look_alike_name() {
    let mut o = original();
    let names = [
        format!("{}ceo@example.com", " ".repeat(5000)),
        format!("{}ceo@example.com", "\u{A0}".repeat(5000)),
        format!("{}ceo@example.com", "\u{301}".repeat(5000)),
        format!("{}ceo@example.com", "\u{3164}".repeat(5000)),
    ];
    o.from = vec![addr(Some(&names[0]), "p0@attacker.example")];
    o.to = names[1..]
        .iter()
        .enumerate()
        .map(|(i, n)| addr(Some(n), &format!("p{}@attacker.example", i + 1)))
        .collect();
    o.cc = vec![addr(Some("Dana\u{2028}Lee"), "dana@example.com")];
    let body = draft(&o, ReplyKind::Forward).body_text;
    assert!(body.contains("\nFrom: p0@attacker.example\n"), "{body}");
    assert!(
        body.contains("\nTo: p1@attacker.example, p2@attacker.example, p3@attacker.example\n"),
        "{body}"
    );
    assert!(
        body.contains("\nCc: Dana Lee <dana@example.com>\n"),
        "{body}"
    );
}
