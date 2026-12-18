use super::*;
use crate::parse_message;
use proptest::prelude::*;

fn addr(name: Option<&str>, email: &str) -> Address {
    Address {
        name: name.map(str::to_owned),
        email: email.to_owned(),
    }
}

fn draft() -> OutgoingMessage {
    OutgoingMessage {
        priority: Default::default(),
        from: addr(Some("Ann Example"), "ann@example.org"),
        to: vec![addr(None, "bob@example.net")],
        cc: vec![],
        bcc: vec![],
        reply_to: vec![],
        subject: "Lunch".into(),
        body_text: "Hello Bob,\nsee you at noon.\n".into(),
        encoding: TransferEncoding::QuotedPrintable,
        in_reply_to: None,
        references: vec![],
        message_id: None,
        is_draft: false,
        attachments: Vec::new(),
        rich: None,
        calendar: None,
        autocrypt: None,
        request_read_receipt: false,
        report: None,
    }
}

const RANDOM: [u8; 16] = [0xab; 16];
/// 24 Nov 2026 21:32:00 UTC.
const DATE: i64 = 1_795_555_920;

fn build(d: &OutgoingMessage) -> Vec<u8> {
    build_with(d, DATE, &RANDOM).expect("builds")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).expect("ascii")
}

/// Every line ends in CRLF, there is no bare CR or LF, and no line is over
/// 998 octets.
fn assert_wire_format(bytes: &[u8]) {
    assert!(bytes.ends_with(b"\r\n"));
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            assert_eq!(bytes.get(i.wrapping_sub(1)), Some(&b'\r'), "bare LF at {i}");
        }
        if b == b'\r' {
            assert_eq!(bytes.get(i + 1), Some(&b'\n'), "bare CR at {i}");
        }
    }
    for line in bytes.split(|&b| b == b'\n') {
        assert!(line.len() <= MAX_LINE + 1, "line of {} octets", line.len());
    }
}

fn header_block(bytes: &[u8]) -> String {
    let s = String::from_utf8_lossy(bytes);
    s.split("\r\n\r\n").next().unwrap_or_default().to_owned()
}

#[test]
fn simple_message_is_exact() {
    let got = text(&build(&draft()));
    let id = "ab".repeat(16);
    assert_eq!(
        got,
        format!(
            "Date: Tue, 24 Nov 2026 21:32:00 +0000\r\n\
             From: Ann Example <ann@example.org>\r\n\
             To: bob@example.net\r\n\
             Subject: Lunch\r\n\
             Message-ID: <{id}@example.org>\r\n\
             MIME-Version: 1.0\r\n\
             Content-Type: text/plain; charset=utf-8\r\n\
             Content-Transfer-Encoding: quoted-printable\r\n\
             \r\n\
             Hello Bob,\r\n\
             see you at noon.\r\n"
        )
    );
}

#[test]
fn round_trips_through_the_parser() {
    let mut d = draft();
    d.from = addr(Some("Zoë Ångström"), "zoe@example.org");
    d.to = vec![
        addr(Some("Bob \"The Builder\" B."), "bob@example.net"),
        addr(Some("Example, Carol"), "carol@example.com"),
        addr(None, "dan@example.org"),
    ];
    d.cc = vec![addr(Some("Émile 日本"), "emile@example.org")];
    d.bcc = vec![addr(Some("Secret"), "hidden@example.org")];
    d.subject = "Grüße aus Köln — 会議の件 ✈ and a fairly long tail to force folding".into();
    d.body_text = "Grüße!\n\nA line with trailing space \nand = signs\r\n.leading dot\n".into();

    let raw = build(&d);
    assert_wire_format(&raw);
    let parsed = parse_message(&raw).expect("parses");
    assert_eq!(parsed.subject.as_deref(), Some(d.subject.as_str()));
    assert_eq!(parsed.from, vec![d.from.clone()]);
    assert_eq!(parsed.to, d.to);
    assert_eq!(parsed.cc, d.cc);
    assert!(parsed.bcc.is_empty());
    assert_eq!(
        parsed.message_id.as_deref(),
        Some(format!("{}@example.org", "ab".repeat(16)).as_str())
    );
    assert_eq!(parsed.date, Some(DATE));
    let body = parsed.text_plain.unwrap_or_default().replace("\r\n", "\n");
    assert_eq!(body, d.body_text.replace("\r\n", "\n"));
}

#[test]
fn never_writes_bcc() {
    let mut d = draft();
    d.to.clear();
    d.bcc = vec![addr(Some("Hidden"), "hidden@example.org")];
    let raw = text(&build(&d));
    assert!(!raw.to_ascii_lowercase().contains("bcc:"));
    assert!(!raw.contains("hidden@example.org"));
    assert!(!raw.contains("\r\nTo:"));
}

#[test]
fn header_injection_is_impossible() {
    let mut d = draft();
    d.subject = "Hi\r\nBcc: evil@example.net\r\n\r\nbody".into();
    d.from.name = Some("Ann\nX-Evil: 1".into());
    d.to = vec![addr(
        Some("Bob\r\nBcc: evil@example.net"),
        "bob@example.net",
    )];
    let raw = build(&d);
    assert_wire_format(&raw);
    let headers = header_block(&raw);
    for line in headers.split("\r\n") {
        assert!(
            line.starts_with(' ')
                || [
                    "Date:",
                    "From:",
                    "To:",
                    "Subject:",
                    "Message-ID:",
                    "MIME-Version:",
                    "Content-Type:",
                    "Content-Transfer-Encoding:"
                ]
                .iter()
                .any(|h| line.starts_with(h)),
            "unexpected header line {line:?}"
        );
    }
    let parsed = parse_message(&raw).expect("parses");
    assert!(parsed.bcc.is_empty());
    assert_eq!(
        parsed.subject.as_deref(),
        Some("Hi  Bcc: evil@example.net    body")
    );

    for email in [
        "bob@example.net\r\nBcc: evil@example.net",
        "bob@example.net\n",
        "bob\0@example.net",
    ] {
        let mut d = draft();
        d.to = vec![addr(None, email)];
        assert_eq!(
            build_with(&d, DATE, &RANDOM),
            Err(BuildError::InvalidAddress {
                field: AddressField::To,
                index: 0,
                problem: AddressProblem::ControlCharacter
            })
        );
    }
    let mut d = draft();
    d.from.email = "ann@example.org\r\nX: y".into();
    assert!(matches!(
        build_with(&d, DATE, &RANDOM),
        Err(BuildError::InvalidAddress {
            field: AddressField::From,
            ..
        })
    ));
    let mut d = draft();
    d.bcc = vec![addr(None, "ok@example.org"), addr(None, "x@y\r\n")];
    assert!(matches!(
        build_with(&d, DATE, &RANDOM),
        Err(BuildError::InvalidAddress {
            field: AddressField::Bcc,
            index: 1,
            ..
        })
    ));
}

#[test]
fn long_lines_and_long_words_stay_within_limits() {
    let mut d = draft();
    d.subject = "x".repeat(3000);
    d.body_text = format!("{}\n{}", "y".repeat(5000), "é".repeat(2000));
    d.from.name = Some("N".repeat(2000));
    d.to = (0..40)
        .map(|i| addr(Some("Some Body"), &format!("person{i}@example.org")))
        .collect();
    let raw = build(&d);
    assert_wire_format(&raw);
    let parsed = parse_message(&raw).expect("parses");
    assert_eq!(parsed.subject.as_deref(), Some(d.subject.as_str()));
    assert_eq!(parsed.to.len(), 40);
    assert_eq!(parsed.from[0].name, d.from.name);
    let body = parsed.text_plain.unwrap_or_default().replace("\r\n", "\n");
    assert_eq!(body.trim_end(), d.body_text);
}

#[test]
fn ascii_subject_keeps_spacing_when_folded() {
    let mut d = draft();
    d.subject = format!("{}  double  spaced {}", "word ".repeat(30), "end");
    let raw = build(&d);
    assert_wire_format(&raw);
    assert!(header_block(&raw).contains("\r\n "), "folded");
    let parsed = parse_message(&raw).expect("parses");
    assert_eq!(parsed.subject.as_deref(), Some(d.subject.as_str()));
}

#[test]
fn subject_that_looks_encoded_is_encoded() {
    let mut d = draft();
    d.subject = "=?UTF-8?B?aGk=?=".into();
    let parsed = parse_message(&build(&d)).expect("parses");
    assert_eq!(parsed.subject.as_deref(), Some("=?UTF-8?B?aGk=?="));
}

#[test]
fn eight_bit_when_asked_and_possible() {
    let mut d = draft();
    d.encoding = TransferEncoding::EightBit;
    d.body_text = "Grüße\n".into();
    let raw = build(&d);
    let s = String::from_utf8(raw.clone()).expect("utf-8");
    assert!(s.contains("Content-Transfer-Encoding: 8bit\r\n"));
    assert!(s.ends_with("\r\n\r\nGrüße\r\n"));
    assert_eq!(
        parse_message(&raw).expect("parses").text_plain.as_deref(),
        Some("Grüße\r\n")
    );

    d.body_text = "z".repeat(1200);
    let s = text(&build(&d));
    assert!(s.contains("Content-Transfer-Encoding: quoted-printable\r\n"));
}

#[test]
fn message_ids_are_unique_and_use_the_sender_domain() {
    let d = draft();
    let ids: std::collections::HashSet<String> = (0..50)
        .map(|_| {
            let raw = build_message(&d).expect("builds");
            parse_message(&raw)
                .expect("parses")
                .message_id
                .expect("has id")
        })
        .collect();
    assert_eq!(ids.len(), 50);
    assert!(ids.iter().all(|id| id.ends_with("@example.org")));
}

#[test]
fn refuses_bad_drafts() {
    let mut d = draft();
    d.to.clear();
    assert_eq!(build_with(&d, DATE, &RANDOM), Err(BuildError::NoRecipients));

    let mut d = draft();
    d.to = vec![addr(None, "a@example.org"); MAX_RECIPIENTS + 1];
    assert_eq!(
        build_with(&d, DATE, &RANDOM),
        Err(BuildError::TooManyRecipients)
    );

    let mut d = draft();
    d.body_text = "a".repeat(MAX_BODY_BYTES + 1);
    assert_eq!(build_with(&d, DATE, &RANDOM), Err(BuildError::TooLarge));

    let mut d = draft();
    d.cc = vec![addr(None, "not-an-address")];
    assert_eq!(
        build_with(&d, DATE, &RANDOM),
        Err(BuildError::InvalidAddress {
            field: AddressField::Cc,
            index: 0,
            problem: AddressProblem::MissingAt
        })
    );
}

#[test]
fn dates_format_correctly() {
    assert_eq!(format_date(0), "Thu, 1 Jan 1970 00:00:00 +0000");
    assert_eq!(format_date(951_782_400), "Tue, 29 Feb 2000 00:00:00 +0000");
    assert_eq!(format_date(-5), "Thu, 1 Jan 1970 00:00:00 +0000");
    assert_eq!(format_date(i64::MAX), "Fri, 31 Dec 9999 23:59:59 +0000");
}

#[test]
fn base64_matches_rfc_4648_vectors() {
    let cases = [
        ("", ""),
        ("f", "Zg=="),
        ("fo", "Zm8="),
        ("foo", "Zm9v"),
        ("foobar", "Zm9vYmFy"),
    ];
    for (input, want) in cases {
        assert_eq!(base64(input.as_bytes()), want);
    }
}

proptest! {
    #[test]
    fn any_text_builds_to_valid_wire_format_and_round_trips(
        subject in "\\PC{0,300}",
        name in "\\PC{0,100}",
        body in "(\\PC|\r|\n|\t){0,2000}",
        eight_bit in any::<bool>(),
    ) {
        let mut d = draft();
        d.subject = subject;
        d.to = vec![addr(Some(&name), "bob@example.net")];
        d.body_text = body;
        d.encoding = if eight_bit { TransferEncoding::EightBit } else { TransferEncoding::QuotedPrintable };
        let raw = build(&d);
        assert_wire_format(&raw);
        prop_assert!(!header_block(&raw).to_ascii_lowercase().contains("\r\nbcc"));
        let parsed = parse_message(&raw).expect("parses");
        prop_assert_eq!(parsed.to.len(), 1);
        prop_assert_eq!(parsed.to[0].email.as_str(), "bob@example.net");
    }

    /// The entity that gets signed (RFC 3156 §3): whatever the text, every
    /// line is 7-bit and at most 76 characters (RFC 2045 §6.7), none starts
    /// with "From " or "." (which relays rewrite), none ends in white space,
    /// and the quoted-printable decodes back to the text, CRLF-terminated.
    #[test]
    fn the_signed_entity_is_strict_7bit_and_decodes_back(
        body in "(From |\\.|  |\t|\n|\\PC){0,400}",
    ) {
        let mut d = draft();
        d.body_text = body.clone();
        let parts = build_parts(&d).expect("builds");
        let entity = &parts.entity;
        prop_assert!(entity.is_ascii());
        let text = String::from_utf8(entity.clone()).expect("ascii");
        prop_assert!(text.ends_with("\r\n"));
        let (head, qp) = text.split_once("\r\n\r\n").expect("a header block");
        prop_assert!(head.to_ascii_lowercase().contains("content-transfer-encoding: quoted-printable"));
        for line in text[..text.len() - 2].split("\r\n") {
            prop_assert!(!line.contains('\r') && !line.contains('\n'), "bare CR or LF");
            prop_assert!(line.len() <= 76, "{line:?}");
            prop_assert!(!line.starts_with("From ") && !line.starts_with('.'), "{line:?}");
            prop_assert!(!line.ends_with(' ') && !line.ends_with('\t'), "{line:?}");
        }
        let mut want = body.replace('\n', "\r\n");
        if !want.ends_with("\r\n") || want.is_empty() {
            want.push_str("\r\n");
        }
        prop_assert_eq!(decode_quoted_printable(qp), want.into_bytes());
    }
}

/// Quoted-printable decoding for the test above (RFC 2045 §6.7): `=XX` is a
/// byte, `=` at the end of a line a soft line break.
fn decode_quoted_printable(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'=' {
            if bytes[i + 1..].starts_with(b"\r\n") {
                i += 3;
                continue;
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).expect("hex");
            out.push(u8::from_str_radix(hex, 16).expect("hex"));
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

/// The builder's output for a fixed draft, kept as a fixture so changes to
/// the wire format show up in review. Run with `MAILCRANE_BLESS=1` to
/// rewrite it after an intended change.
#[test]
fn matches_golden_fixture() {
    let path = format!(
        "{}/../../../tests/fixtures/mime/composed-utf8.eml",
        env!("CARGO_MANIFEST_DIR")
    );
    let mut d = draft();
    d.from = addr(Some("Zoë Example"), "zoe@example.org");
    d.to = vec![
        addr(Some("Bob \"B\" Example"), "bob@example.net"),
        addr(Some("Example, Carol"), "carol@example.com"),
    ];
    d.cc = vec![addr(None, "dan@example.org")];
    d.bcc = vec![addr(Some("Hidden"), "hidden@example.org")];
    d.subject = "Grüße — meeting notes for Thursday's planning session (draft)".into();
    d.body_text = "Hi all,\n\nNotes: café = 3 €, tea = 2 €.  \n.\nBye\n".into();
    let built = build(&d);
    if std::env::var_os("MAILCRANE_BLESS").is_some() {
        std::fs::write(&path, &built).expect("write fixture");
    }
    let want = std::fs::read(&path).expect("fixture exists");
    assert_eq!(text(&built), text(&want));
}

#[test]
fn reply_headers_round_trip_through_the_parser() {
    let mut d = draft();
    d.in_reply_to = Some("parent@example.net".into());
    d.references = (1..=20).map(|n| format!("id{n}@example.net")).collect();
    let bytes = build(&d);
    assert_wire_format(&bytes);
    let head = header_block(&bytes);
    assert!(head.contains("In-Reply-To: <parent@example.net>\r\n"));
    let parsed = crate::parse_message(&bytes).expect("parses");
    assert_eq!(parsed.in_reply_to, ["parent@example.net"]);
    assert_eq!(parsed.references, d.references);
}

#[test]
fn hostile_message_ids_are_left_out() {
    let mut d = draft();
    d.in_reply_to = Some("bad\r\nBcc: x@example.net".into());
    d.references = vec![
        "ok@example.net".into(),
        "no-at-sign".into(),
        "has space@example.net".into(),
        "<angle@example.net>".into(),
        String::new(),
        format!("{}@example.net", "a".repeat(300)),
        "caf\u{e9}@example.net".into(),
    ];
    let bytes = build(&d);
    assert_wire_format(&bytes);
    let head = header_block(&bytes);
    assert!(!head.contains("In-Reply-To"));
    assert!(!head.contains("Bcc"));
    assert!(head.contains("References: <ok@example.net>\r\n"));
}

#[test]
fn no_reply_headers_without_ids() {
    let head = header_block(&build(&draft()));
    assert!(!head.contains("In-Reply-To"));
    assert!(!head.contains("References"));
}

#[test]
fn drafts_keep_a_fixed_message_id_and_may_have_no_recipients() {
    let mut d = draft();
    d.to.clear();
    assert_eq!(
        crate::build::build_with(&d, DATE, &RANDOM),
        Err(BuildError::NoRecipients)
    );
    d.is_draft = true;
    d.message_id = Some("fixed1@example.org".into());
    let bytes = build(&d);
    assert_wire_format(&bytes);
    let head = header_block(&bytes);
    assert!(head.contains("Message-ID: <fixed1@example.org>\r\n"));
    assert!(!head.contains("To:"));

    // An invalid fixed id falls back to a random one.
    d.message_id = Some("bad id\r\nX: y".into());
    let head = header_block(&build(&d));
    assert!(!head.contains("X: y"));
    assert!(head.contains("@example.org>\r\n"));
}

#[test]
fn new_message_ids_are_unique_and_safe() {
    let a = crate::new_message_id("example.org").expect("id");
    let b = crate::new_message_id("example.org").expect("id");
    assert_ne!(a, b);
    assert!(a.ends_with("@example.org"));
    let odd = crate::new_message_id("exa mple\r\n.org>").expect("id");
    assert!(odd.ends_with("@example.org"));
    assert!(crate::new_message_id("")
        .expect("id")
        .ends_with("@localhost"));
}

#[test]
fn an_outgoing_attachment_name_follows_the_received_name_rules() {
    // #711: bidi controls and paths went out as is; now every outgoing name goes through
    // safe_filename, the same rules as a received name saved to disk.
    let cases = [
        ("invoice\u{202E}fdp.exe", "invoicefdp.exe"),
        ("../../etc/passwd", "passwd"),
        (r"a/b\c.pdf", "c.pdf"),
        ("CON.txt", "_CON.txt"),
        ("\u{202E}\u{2066}", "attachment"),
    ];
    for (name, want) in cases {
        let mut message = draft();
        message.attachments = vec![OutgoingAttachment {
            filename: name.into(),
            mime_type: "application/octet-stream".into(),
            bytes: b"x".to_vec(),
        }];
        let raw = build_message(&message).expect("build");
        let parsed = parse_message(&raw).expect("parse");
        let got = parsed.attachments.first().and_then(|a| a.filename.clone());
        assert_eq!(got.as_deref(), Some(want), "{name:?}");
    }
}

#[test]
fn priority_is_written_for_high_and_low_only() {
    // #264: X-Priority (de facto) and Importance (RFC 2156 §5.3).
    let built = |priority| {
        let mut d = draft();
        d.priority = priority;
        String::from_utf8(build_message(&d).unwrap()).unwrap()
    };
    let high = built(crate::Priority::High);
    assert!(high.contains("\r\nX-Priority: 1 (Highest)\r\n"), "{high}");
    assert!(high.contains("\r\nImportance: high\r\n"));
    let low = built(crate::Priority::Low);
    assert!(
        low.contains("\r\nX-Priority: 5 (Lowest)\r\n") && low.contains("\r\nImportance: low\r\n")
    );
    let normal = built(crate::Priority::Normal);
    assert!(
        !normal.contains("X-Priority") && !normal.contains("Importance"),
        "{normal}"
    );
    // And it reads back as it was written.
    assert_eq!(
        crate::parse_message(high.as_bytes()).unwrap().priority,
        crate::Priority::High
    );
    assert_eq!(
        crate::parse_message(low.as_bytes()).unwrap().priority,
        crate::Priority::Low
    );
}

/// #1057: a message to a local part over 64 characters builds (compose and SMTP accept it too).
#[test]
fn a_long_local_part_builds() {
    let mut d = draft();
    let long = format!("{}@lists.example.org", "v".repeat(100));
    d.to = vec![addr(None, &long)];
    let raw = build_message(&d).expect("builds");
    assert!(String::from_utf8_lossy(&raw).contains(&long));
}

fn reply_ics() -> String {
    "BEGIN:VCALENDAR\r\nPRODID:-//Mailcrane//Mailcrane//EN\r\nVERSION:2.0\r\nMETHOD:REPLY\r\n\
BEGIN:VEVENT\r\nUID:u1@example.com\r\nDTSTAMP:20261203T120000Z\r\n\
ORGANIZER:mailto:bob@example.net\r\nATTENDEE;PARTSTAT=ACCEPTED:mailto:ann@example.org\r\n\
END:VEVENT\r\nEND:VCALENDAR\r\n"
        .to_owned()
}

#[test]
fn calendar_part_goes_last_in_an_alternative() {
    // RFC 6047 §2.4: a text/calendar part with a method parameter that
    // matches METHOD; RFC 2046 §5.1.4: the richest version last.
    for bad in ["reply\r\nX-Evil: 1", "", "\r\n", "re ply"] {
        let d = OutgoingMessage {
            calendar: Some(CalendarPart {
                method: bad.into(),
                ics: reply_ics(),
            }),
            ..draft()
        };
        assert_eq!(
            build_with(&d, DATE, &RANDOM),
            Err(BuildError::InvalidCalendarMethod),
            "{bad:?}"
        );
    }
    let d = OutgoingMessage {
        calendar: Some(CalendarPart {
            method: "reply".into(),
            ics: reply_ics(),
        }),
        ..draft()
    };
    let bytes = build(&d);
    assert_wire_format(&bytes);
    let t = text(&bytes);
    assert!(t.contains("Content-Type: multipart/alternative;"));
    assert!(t.contains("text/calendar; charset=utf-8; method=REPLY"));
    let plain_at = t.find("text/plain").expect("plain");
    let cal_at = t.find("text/calendar").expect("calendar");
    assert!(plain_at < cal_at);

    let parsed = parse_message(&bytes).expect("parses");
    assert_eq!(
        parsed.text_plain.as_deref(),
        Some("Hello Bob,\r\nsee you at noon.\r\n")
    );
    let invite = parsed.invite.expect("invite");
    assert_eq!(invite.method, crate::calendar::Method::Reply);
    assert_eq!(invite.uid, "u1@example.com");
}

#[test]
fn calendar_part_with_rich_text_follows_the_html() {
    let rich = crate::richtext::RichDoc::default();
    let d = OutgoingMessage {
        rich: Some(rich),
        calendar: Some(CalendarPart {
            method: "REPLY".into(),
            ics: reply_ics(),
        }),
        ..draft()
    };
    let t = text(&build(&d));
    let html_at = t.find("text/html").expect("html");
    let cal_at = t.find("text/calendar").expect("calendar");
    assert!(html_at < cal_at);
    assert_eq!(
        crate::imip_method(t.as_bytes()).ok().flatten().as_deref(),
        Some("REPLY")
    );
}

#[test]
fn calendar_part_counts_toward_the_size_limit() {
    let d = OutgoingMessage {
        calendar: Some(CalendarPart {
            method: "REPLY".into(),
            ics: "x".repeat(MAX_BODY_BYTES + 1),
        }),
        ..draft()
    };
    assert_eq!(build_with(&d, DATE, &RANDOM), Err(BuildError::TooLarge));
}

// OpenPGP (#527, RFC 3156): the split into headers and entity, and the two
// wrappers. The armored text here is a stand-in: crate mailcrane-pgp makes
// the real thing, and mailcrane-core's tests open what it makes.

const ARMORED_SIGNATURE: &str =
    "-----BEGIN PGP SIGNATURE-----\n\nc3RhbmQtaW4=\n=AAAA\n-----END PGP SIGNATURE-----\n";
const ARMORED_MESSAGE: &str =
    "-----BEGIN PGP MESSAGE-----\n\nc3RhbmQtaW4=\n=AAAA\n-----END PGP MESSAGE-----\n";

fn parts(d: &OutgoingMessage) -> MessageParts {
    build_parts_fixed(d, DATE, &RANDOM).expect("builds")
}

#[test]
fn the_parts_put_together_are_the_plain_message() {
    let mut d = draft();
    d.attachments = vec![OutgoingAttachment {
        filename: "a.txt".into(),
        mime_type: "text/plain".into(),
        bytes: b"attached".to_vec(),
    }];
    let p = build_parts_with(&d, DATE, &RANDOM, BodyEncoding::Draft(d.encoding)).expect("builds");
    let mut joined = p.headers.clone();
    joined.extend_from_slice(&p.entity);
    assert_eq!(joined, build(&d));
    assert!(!text(&p.headers).contains("Content-Type"));
    assert!(text(&p.entity).starts_with("Content-Type: multipart/mixed;"));
}

#[test]
fn the_entity_is_seven_bit_whatever_the_draft_asks() {
    let mut d = draft();
    d.encoding = TransferEncoding::EightBit;
    d.body_text = "Grüße  \nFrom here on\n.\n.. two dots\nend".into();
    let p = parts(&d);
    assert!(p.entity.iter().all(|b| *b < 0x80), "{}", text(&p.entity));
    assert_wire_format(&p.entity);
    let entity = text(&p.entity);
    assert!(entity.contains("Content-Transfer-Encoding: quoted-printable"));
    assert!(entity.contains("\r\nGr=C3=BC=C3=9Fe =20\r\n"), "{entity}");
    assert!(entity.contains("\r\n=46rom here on\r\n"), "{entity}");
    assert!(entity.contains("\r\n=2E\r\n"), "{entity}");
    assert!(entity.contains("\r\n=2E. two dots\r\n"), "{entity}");
    // The plain path is unchanged: a lone dot stays a dot there.
    d.encoding = TransferEncoding::QuotedPrintable;
    assert!(text(&build(&d)).contains("\r\n.\r\n"));
}

#[test]
fn a_from_after_a_soft_line_break_is_encoded_too() {
    let mut d = draft();
    d.body_text = format!("{}From x", "a".repeat(75));
    let entity = text(&parts(&d).entity);
    assert!(entity.contains("=\r\n=46rom x\r\n"), "{entity}");
}

#[test]
fn the_signed_message_carries_the_entity_byte_for_byte() {
    let mut d = draft();
    d.bcc = vec![addr(None, "hidden@example.org")];
    let p = parts(&d);
    let raw = pgp_signed_message(&p, "pgp-sha256", ARMORED_SIGNATURE);
    assert_wire_format(&raw);
    assert!(!header_block(&raw).to_ascii_lowercase().contains("\r\nbcc"));
    let crate::protected::Protection::Signed(signed) =
        crate::protected::protection(&raw).expect("parses")
    else {
        panic!("not signed: {}", text(&raw));
    };
    assert_eq!(signed.signed, p.entity);
    assert_eq!(signed.micalg.as_deref(), Some("pgp-sha256"));
    assert!(text(&signed.signature).starts_with("-----BEGIN PGP SIGNATURE-----"));
    let parsed = parse_message(&raw).expect("parses");
    assert_eq!(parsed.subject.as_deref(), Some("Lunch"));
}

#[test]
fn the_encrypted_message_has_the_version_part_and_the_ciphertext_only() {
    let mut d = draft();
    d.body_text = "CANARY-527".into();
    let p = parts(&d);
    let raw = pgp_encrypted_message(&p, ARMORED_MESSAGE);
    assert_wire_format(&raw);
    assert!(!text(&raw).contains("CANARY-527"));
    let crate::protected::Protection::Encrypted(encrypted) =
        crate::protected::protection(&raw).expect("parses")
    else {
        panic!("not encrypted: {}", text(&raw));
    };
    let ciphertext = text(&encrypted.ciphertext).replace("\r\n", "\n");
    assert_eq!(ciphertext.trim_end(), ARMORED_MESSAGE.trim_end());
}

#[test]
fn a_hostile_micalg_cant_break_the_header() {
    let raw = pgp_signed_message(
        &parts(&draft()),
        "pgp-sha256\r\nBcc: x\"",
        ARMORED_SIGNATURE,
    );
    let headers = header_block(&raw);
    assert!(headers.contains("micalg=pgp-sha256Bccx;"), "{headers}");
    assert!(!headers.to_ascii_lowercase().contains("\r\nbcc"));
    // Nothing left after filtering: never an empty `micalg=`.
    let raw = pgp_signed_message(&parts(&draft()), "\"\r\n", ARMORED_SIGNATURE);
    assert!(header_block(&raw).contains("micalg=pgp-sha256;"));
}

/// The wrappers' output for a fixed draft, kept as fixtures so changes to
/// the wire format show up in review (`MAILCRANE_BLESS=1` rewrites them).
#[test]
fn pgp_wrappers_match_golden_fixtures() {
    let mut d = draft();
    d.from = addr(Some("Zoë Example"), "zoe@example.org");
    d.subject = "Grüße".into();
    d.body_text = "Hi,\n\nFrom now on: café = 3 €.  \n.\nBye\n".into();
    let p = parts(&d);
    for (name, built) in [
        (
            "composed-pgp-signed.eml",
            pgp_signed_message(&p, "pgp-sha256", ARMORED_SIGNATURE),
        ),
        (
            "composed-pgp-encrypted.eml",
            pgp_encrypted_message(&p, ARMORED_MESSAGE),
        ),
    ] {
        let path = format!(
            "{}/../../../tests/fixtures/mime/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        if std::env::var_os("MAILCRANE_BLESS").is_some() {
            std::fs::write(&path, &built).expect("write fixture");
        }
        let want = std::fs::read(&path).expect("fixture exists");
        assert_eq!(text(&built), text(&want), "{name}");
    }
}

/// The S/MIME wrappers' output (#668) for the same fixed draft as the OpenPGP
/// ones, kept as fixtures so changes to the wire format show up in review
/// (`MAILCRANE_BLESS=1` rewrites them). The CMS inside is a real one from
/// `tests/fixtures/smime/` (not over this text: the reading side's own
/// fixtures check signatures), so the fixtures parse like a sent message.
#[test]
fn smime_wrappers_match_golden_fixtures() {
    let mut d = draft();
    d.from = addr(Some("Zoë Example"), "zoe@example.org");
    d.subject = "Grüße".into();
    d.body_text = "Hi,\n\nFrom now on: café = 3 €.  \n.\nBye\n".into();
    let p = parts(&d);
    let signature = smime_fixture("cms-signed-detached.der");
    let enveloped = smime_fixture("cms-enveloped.der");
    for (name, built) in [
        (
            "composed-smime-signed.eml",
            smime_signed_message(&p, "sha-256", &signature),
        ),
        (
            "composed-smime-enveloped.eml",
            smime_enveloped_message(&p, &enveloped, false),
        ),
    ] {
        let path = format!(
            "{}/../../../tests/fixtures/mime/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        if std::env::var_os("MAILCRANE_BLESS").is_some() {
            std::fs::write(&path, &built).expect("write fixture");
        }
        let want = std::fs::read(&path).expect("fixture exists");
        assert_eq!(text(&built), text(&want), "{name}");
    }
}

fn smime_fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/smime/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).expect("smime fixture exists")
}

fn mime_fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/mime/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).expect("mime fixture exists")
}

/// RFC 8551 §3.5.3: the composed signed fixture parses as the text the user
/// wrote, with its signature as one `application/pkcs7-signature` part named
/// smime.p7s, whose bytes are the CMS given. That part is a protocol part
/// (#667): never listed as the user's file, nor taken along by a forward.
#[test]
fn the_composed_smime_signed_fixture_parses_as_text_and_one_signature() {
    let raw = mime_fixture("composed-smime-signed.eml");
    let parsed = parse_message(&raw).expect("parse");
    assert_eq!(parsed.subject.as_deref(), Some("Grüße"));
    assert_eq!(
        parsed
            .text_plain
            .as_deref()
            .map(|t| t.replace("\r\n", "\n")),
        Some("Hi,\n\nFrom now on: café = 3 €.  \n.\nBye\n".into())
    );
    let head = header_block(&raw);
    assert!(head.contains("multipart/signed"), "{head}");
    assert!(
        head.contains("protocol=\"application/pkcs7-signature\""),
        "{head}"
    );
    assert!(head.contains("micalg=sha-256"), "{head}");
    let files: Vec<(&str, Option<&str>)> = parsed
        .attachments
        .iter()
        .map(|a| (a.mime_type.as_str(), a.filename.as_deref()))
        .collect();
    assert_eq!(files, [("application/pkcs7-signature", Some("smime.p7s"))]);
    let signature_part = parsed.attachments[0].part_id.clone();
    assert_eq!(crate::protocol_parts(&raw), [signature_part]);
    assert!(crate::listed_part_ids(&raw, &parsed).is_empty());
    assert!(crate::forwarded_part_ids(&raw, &parsed).is_empty());
    assert_eq!(
        base64_after(&raw, "Content-Type: application/pkcs7-signature"),
        base64(&smime_fixture("cms-signed-detached.der"))
    );
}

/// RFC 8551 §3.3: the composed enveloped fixture shows nothing of the text:
/// one `application/pkcs7-mime` body, smime-type enveloped-data, holding the
/// CMS given, with the outer headers only; it reads as S/MIME enveloped
/// (`protected::protection`, #667), so it's opened, not shown as a file.
#[test]
fn the_composed_smime_enveloped_fixture_holds_only_the_cms() {
    let raw = mime_fixture("composed-smime-enveloped.eml");
    let parsed = parse_message(&raw).expect("parse");
    assert!(!text(&raw).contains("café"));
    assert!(parsed.text_plain.as_deref().is_none_or(str::is_empty));
    let head = header_block(&raw);
    assert!(
        head.contains("Content-Type: application/pkcs7-mime; smime-type=enveloped-data;"),
        "{head}"
    );
    assert!(head.contains("smime.p7m"), "{head}");
    assert!(matches!(
        crate::protected::protection(&raw),
        Ok(crate::protected::Protection::SmimeEnveloped(cms))
            if cms.cms == smime_fixture("cms-enveloped.der")
    ));
    let body = text(&raw)
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.replace("\r\n", ""))
        .expect("body");
    assert_eq!(body.trim(), base64(&smime_fixture("cms-enveloped.der")));
}

/// RFC 5322 §3.6.2: an identity's Reply-To (#1661) is written; an address
/// that isn't an addr-spec is left out, and none writes nothing.
#[test]
fn reply_to_is_written_and_bad_addresses_left_out() {
    let mut d = draft();
    d.reply_to = vec![
        addr(Some("Desk"), "desk@example.org"),
        addr(None, "not an address"),
        addr(None, "a@b\r\nBcc: x@example.net"),
    ];
    let head = header_block(&build(&d));
    assert!(
        head.contains("\r\nReply-To: Desk <desk@example.org>\r\n"),
        "{head}"
    );
    assert!(!head.contains("not an address") && !head.contains("x@example.net"));
    assert!(!text(&build(&draft())).contains("Reply-To"));
}

/// RFC 8098 §2.1 (#264): a request names the sender's address, once; none
/// when not asked.
#[test]
fn a_read_receipt_request_names_the_sender_once() {
    let mut d = draft();
    assert!(!text(&build(&d)).contains("Disposition-Notification-To"));
    d.request_read_receipt = true;
    let built = text(&build(&d));
    assert_eq!(
        built.matches("Disposition-Notification-To:").count(),
        1,
        "{built}"
    );
    assert!(built.contains("\r\nDisposition-Notification-To: <ann@example.org>\r\n"));
    assert_wire_format(built.as_bytes());
    let parsed = crate::parse_message(built.as_bytes()).expect("parses");
    assert_eq!(parsed.disposition_notification_to.len(), 1);
    assert_eq!(
        parsed.disposition_notification_to[0].email,
        "ann@example.org"
    );
}

/// RFC 8098 §3 and RFC 6522 (#264): a read receipt is `multipart/report`,
/// the text then the 7-bit disposition notification, and never asks for a
/// receipt itself.
#[test]
fn a_read_receipt_is_a_disposition_report() {
    let mut d = draft();
    d.subject = "Read: Lunch".into();
    d.body_text = "Your message was displayed.".into();
    d.request_read_receipt = true;
    d.report = Some(DispositionReport {
        original_message_id: Some("lunch@example.net".into()),
    });
    let built = text(&build(&d));
    assert_wire_format(built.as_bytes());
    assert!(!built.contains("Disposition-Notification-To"), "{built}");
    let boundary = "=_mcr_abababababababababababababababab";
    let want = format!(
        "Content-Type: multipart/report; report-type=disposition-notification;\r\n \
         boundary=\"{boundary}\"\r\n\r\n--{boundary}\r\n"
    );
    assert!(built.contains(&want), "{built}");
    let report = format!(
        "\r\n--{boundary}\r\nContent-Type: message/disposition-notification\r\n\r\n\
         Reporting-UA: Mailcrane\r\n\
         Final-Recipient: rfc822;ann@example.org\r\n\
         Original-Message-ID: <lunch@example.net>\r\n\
         Disposition: manual-action/MDN-sent-manually; displayed\r\n\
         \r\n--{boundary}--\r\n"
    );
    assert!(built.ends_with(&report), "{built}");
    let after_headers = built.split_once("\r\n\r\n").map_or("", |(_, b)| b);
    assert!(after_headers.is_ascii());
    let parsed = crate::parse_message(built.as_bytes()).expect("parses");
    assert!(parsed
        .text_plain
        .as_deref()
        .is_some_and(|t| t.contains("Your message was displayed.")));
    // No Original-Message-ID when the original had no valid one (§3.2.5).
    d.report = Some(DispositionReport {
        original_message_id: Some("no id\r\nBcc: x@example.com".into()),
    });
    let built = text(&build(&d));
    assert!(!built.contains("Original-Message-ID"), "{built}");
    assert!(!built.contains("Bcc:"), "{built}");
}

/// Bytes that stand for a DER CMS: what the builders write is only base64 of them.
const FAKE_CMS: &[u8] = &[0x30, 0x82, 0x01, 0x00, 0xff, 0x00, 0x7f, 0x80, 0x0d, 0x0a];

/// The base64 body of the part after `marker` (the part's headers), lines joined.
fn base64_after(raw: &[u8], marker: &str) -> String {
    let t = text(raw);
    let Some(start) = t.find(marker) else {
        panic!("no {marker}: {t}");
    };
    let body = &t[start..];
    let body = body
        .split_once("\r\n\r\n")
        .map(|(_, b)| b)
        .unwrap_or_default();
    body.lines()
        .take_while(|l| !l.is_empty() && !l.starts_with("--"))
        .collect()
}

#[test]
fn the_smime_signed_message_carries_the_entity_byte_for_byte() {
    let mut d = draft();
    d.bcc = vec![addr(None, "hidden@example.org")];
    let p = parts(&d);
    let raw = smime_signed_message(&p, "sha-256", FAKE_CMS);
    assert_wire_format(&raw);
    let headers = header_block(&raw);
    assert!(!headers.to_ascii_lowercase().contains("\r\nbcc"));
    assert!(headers.contains("multipart/signed;"), "{headers}");
    assert!(
        headers.contains("protocol=\"application/pkcs7-signature\";"),
        "{headers}"
    );
    assert!(headers.contains("micalg=sha-256;"), "{headers}");
    let t = text(&raw);
    let boundary = format!("--=_mcss_{}", p.id);
    // The entity sits between the first two boundaries exactly as signed (RFC 1847 §2.1).
    let first = t.find(&format!("{boundary}\r\n")).expect("first boundary");
    let signed_start = first + boundary.len() + 2;
    let second = t[signed_start..]
        .find(&format!("\r\n{boundary}\r\n"))
        .expect("second boundary");
    assert_eq!(&raw[signed_start..signed_start + second], &p.entity[..]);
    assert!(t.contains("Content-Type: application/pkcs7-signature; name=\"smime.p7s\"\r\n"));
    assert!(t.contains("Content-Disposition: attachment; filename=\"smime.p7s\"\r\n"));
    assert_eq!(
        base64_after(&raw, "Content-Type: application/pkcs7-signature"),
        crate::build::base64(FAKE_CMS)
    );
    assert!(t.ends_with(&format!("\r\n{boundary}--\r\n")));
    let parsed = parse_message(&raw).expect("parses");
    assert_eq!(parsed.subject.as_deref(), Some("Lunch"));
}

#[test]
fn the_smime_signed_entity_has_no_outer_headers() {
    let p = parts(&draft());
    let entity = smime_signed_entity(&p, "sha-384", FAKE_CMS);
    assert_wire_format(&entity);
    let t = text(&entity);
    assert!(t.starts_with("Content-Type: multipart/signed;"), "{t}");
    assert!(t.contains("micalg=sha-384;"), "{t}");
    assert!(!t.contains("Subject:"), "{t}");
    let mut whole = p.headers.clone();
    whole.extend_from_slice(&entity);
    assert_eq!(whole, smime_signed_message(&p, "sha-384", FAKE_CMS));
}

#[test]
fn a_hostile_smime_micalg_cant_break_the_header() {
    let raw = smime_signed_message(&parts(&draft()), "SHA-256\r\nBcc: x\"", FAKE_CMS);
    let headers = header_block(&raw);
    assert!(headers.contains("micalg=sha-256bccx;"), "{headers}");
    assert!(!headers.to_ascii_lowercase().contains("\r\nbcc"));
    let raw = smime_signed_message(&parts(&draft()), "\"\r\n", FAKE_CMS);
    assert!(header_block(&raw).contains("micalg=sha-256;"));
}

#[test]
fn the_smime_enveloped_message_holds_the_cms_only() {
    let mut d = draft();
    d.body_text = "CANARY-668".into();
    let p = parts(&d);
    for (authenticated, smime_type) in [(false, "enveloped-data"), (true, "authEnveloped-data")] {
        let raw = smime_enveloped_message(&p, FAKE_CMS, authenticated);
        assert_wire_format(&raw);
        let t = text(&raw);
        assert!(!t.contains("CANARY-668"));
        let headers = header_block(&raw);
        assert!(headers.contains("Subject: Lunch"), "{headers}");
        assert!(
            headers.contains(&format!(
                "Content-Type: application/pkcs7-mime; smime-type={smime_type};"
            )),
            "{headers}"
        );
        assert!(headers.contains("name=\"smime.p7m\""), "{headers}");
        assert!(
            headers.contains("Content-Transfer-Encoding: base64"),
            "{headers}"
        );
        assert!(headers.contains("Content-Disposition: attachment; filename=\"smime.p7m\""));
        let body = t.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or_default();
        assert_eq!(body.replace("\r\n", ""), crate::build::base64(FAKE_CMS));
    }
}

#[test]
fn smime_base64_lines_stay_within_76_characters() {
    let cms = vec![0xa5u8; 1000];
    let raw = smime_enveloped_message(&parts(&draft()), &cms, false);
    assert_wire_format(&raw);
    let t = text(&raw);
    let body = t.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or_default();
    assert!(body.lines().all(|l| l.len() <= 76));
    assert_eq!(body.replace("\r\n", ""), crate::build::base64(&cms));
}
