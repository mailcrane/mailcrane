use super::*;
use proptest::prelude::*;

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/calendar/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn invite(name: &str) -> Invite {
    parse_invite(&fixture(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn offset(local: &str, minutes: i32, label: &str) -> Option<EventTime> {
    Some(EventTime::Offset {
        local: local.into(),
        offset_minutes: minutes,
        label: label.into(),
    })
}

fn utc(y: i64, mo: u8, d: u8, h: u8, mi: u8) -> i64 {
    let date = Date::new(y, mo, d).expect("date");
    LocalDateTime {
        date,
        hour: h,
        minute: mi,
        second: 0,
    }
    .seconds()
}

#[test]
fn google_invite_with_an_iana_zone() {
    let i = invite("google-iana.ics");
    assert_eq!(i.method, Method::Request);
    assert_eq!(i.uid, "7kq3h1example0abc@example.com");
    assert_eq!(i.sequence, 0);
    assert_eq!(i.summary.as_deref(), Some("Team sync"));
    // §3.3.11: `\;` is a semicolon.
    assert_eq!(i.location.as_deref(), Some("Room 4; second floor"));
    assert_eq!(
        i.start,
        Some(EventTime::Zoned {
            local: "2026-12-10T09:00:00".into(),
            tzid: "Europe/Berlin".into()
        })
    );
    assert_eq!(
        i.end,
        Some(EventTime::Zoned {
            local: "2026-12-10T09:30:00".into(),
            tzid: "Europe/Berlin".into()
        })
    );
    assert_eq!(i.recurrence.as_deref(), Some("WEEKLY"));
    let organizer = i.organizer.as_ref().expect("organizer");
    assert_eq!(organizer.address, "olga@example.com");
    assert_eq!(organizer.name.as_deref(), Some("Olga Organizer"));
    assert_eq!(i.attendees.len(), 2);
    // The attendee line is folded in the middle of `RSVP=TRUE`.
    let me = i.attendee("ALICE@example.org").expect("attendee");
    assert!(me.rsvp);
    assert_eq!(me.partstat, PartStat::NeedsAction);
    assert!(!i.changed_occurrence);
    assert!(!i.cancelled);
}

#[test]
fn outlook_windows_zone_resolves_from_its_vtimezone() {
    let i = invite("outlook-windows.ics");
    assert_eq!(i.sequence, 2);
    assert_eq!(
        i.start,
        offset("2026-07-15T14:00:00", 120, "W. Europe Standard Time")
    );
    assert_eq!(
        i.end,
        offset("2026-07-15T15:30:00", 120, "W. Europe Standard Time")
    );
    // A quoted CN keeps its comma.
    let organizer = i.organizer.as_ref().expect("organizer");
    assert_eq!(organizer.name.as_deref(), Some("Bob, Builder"));
    // The address is kept as written; matching ignores case.
    assert_eq!(
        i.attendees.first().map(|a| a.address.as_str()),
        Some("Alice@Example.org")
    );
    assert!(i.attendee("alice@example.org").is_some());

    let winter = invite("outlook-winter.ics");
    assert_eq!(
        winter.start,
        offset("2026-12-15T10:00:00", 60, "W. Europe Standard Time")
    );
}

#[test]
fn us_summer_time_starts_before_the_eus() {
    // 20 March 2026: New York is on summer time (since 8 March), Berlin
    // isn't yet (29 March). A reader that assumed EU dates would say -05:00.
    let i = invite("outlook-dst-gap.ics");
    assert_eq!(
        i.start,
        offset("2026-03-20T09:00:00", -240, "Eastern Standard Time")
    );
}

#[test]
fn offsets_change_at_the_onset_hour() {
    // W. Europe: summer time from 02:00 on 29 March 2026, winter time from
    // 03:00 on 25 October.
    let cal = read_calendar(&fixture("outlook-windows.ics")).expect("calendar");
    let tz = cal
        .children
        .iter()
        .find(|c| c.name == "VTIMEZONE")
        .expect("tz");
    let at = |s: &str| tz::offset_at(tz, LocalDateTime::parse(s).expect("time"));
    assert_eq!(at("20260329T015959"), Some(3600));
    assert_eq!(at("20260329T020000"), Some(7200));
    assert_eq!(at("20261025T025959"), Some(7200));
    assert_eq!(at("20261025T030000"), Some(3600));
    assert_eq!(at("20260101T000000"), Some(3600));
}

#[test]
fn thunderbird_duration_and_iana_zone() {
    let i = invite("thunderbird.ics");
    assert_eq!(i.sequence, 1);
    assert_eq!(
        i.end,
        Some(EventTime::Zoned {
            local: "2027-01-06T21:00:00".into(),
            tzid: "Europe/London".into()
        })
    );
    assert_eq!(i.recurrence.as_deref(), Some("MONTHLY"));
    // An organizer line with only an address.
    assert_eq!(i.organizer.as_ref().map(|o| o.name.clone()), Some(None));
}

#[test]
fn utc_floating_and_all_day_times() {
    let u = invite("utc.ics");
    assert_eq!(
        u.start,
        Some(EventTime::Utc {
            epoch: utc(2026, 12, 4, 15, 0)
        })
    );
    assert_eq!(
        u.end,
        Some(EventTime::Utc {
            epoch: utc(2026, 12, 4, 16, 30)
        })
    );

    let f = invite("floating.ics");
    assert_eq!(f.method, Method::Publish);
    assert_eq!(
        f.start,
        Some(EventTime::Floating {
            local: "2026-12-24T18:00:00".into()
        })
    );
    assert!(f.organizer.is_none());

    let d = invite("all-day.ics");
    assert_eq!(
        d.start,
        Some(EventTime::AllDay {
            date: "2026-12-31".into()
        })
    );
    assert_eq!(
        d.end,
        Some(EventTime::AllDay {
            date: "2027-01-01".into()
        })
    );
}

#[test]
fn cancel_and_changed_occurrence() {
    let c = invite("cancel.ics");
    assert_eq!(c.method, Method::Cancel);
    assert!(c.cancelled);
    assert_eq!(c.sequence, 1);

    let o = invite("occurrence.ics");
    assert!(o.changed_occurrence);
    assert_eq!(
        o.start,
        offset("2026-07-16T11:30:00", 120, "W. Europe Standard Time")
    );
    assert_eq!(
        o.recurrence_id_line.as_deref(),
        Some("RECURRENCE-ID;TZID=W. Europe Standard Time:20260716T100000")
    );
    // The zone the RECURRENCE-ID names goes into the reply.
    assert_eq!(
        o.timezone_lines.first().map(String::as_str),
        Some("BEGIN:VTIMEZONE")
    );
    assert_eq!(
        o.timezone_lines.last().map(String::as_str),
        Some("END:VTIMEZONE")
    );
}

#[test]
fn unknown_tzid_and_wide_offsets_are_left_unresolved() {
    let ics = b"BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VTIMEZONE\r\nTZID:Odd\r\n\
BEGIN:STANDARD\r\nDTSTART:16010101T000000\r\nTZOFFSETFROM:+1500\r\nTZOFFSETTO:+1500\r\n\
END:STANDARD\r\nEND:VTIMEZONE\r\nBEGIN:VEVENT\r\nUID:x@example.com\r\n\
DTSTART;TZID=Odd:20261204T090000\r\nDTEND;TZID=Nowhere:20261204T100000\r\n\
END:VEVENT\r\nEND:VCALENDAR\r\n";
    let i = parse_invite(ics).expect("invite");
    assert_eq!(
        i.start,
        Some(EventTime::Zoned {
            local: "2026-12-04T09:00:00".into(),
            tzid: "Odd".into()
        })
    );
    assert_eq!(
        i.end,
        Some(EventTime::Zoned {
            local: "2026-12-04T10:00:00".into(),
            tzid: "Nowhere".into()
        })
    );
}

#[test]
fn missing_method_reads_as_publish() {
    let ics = b"BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:a@example.com\nEND:VEVENT\nEND:VCALENDAR\n";
    assert_eq!(parse_invite(ics).map(|i| i.method), Ok(Method::Publish));
}

#[test]
fn hostile_calendars_are_errors() {
    let deep = "BEGIN:VCALENDAR\nBEGIN:A\nBEGIN:B\nBEGIN:C\nBEGIN:D\nEND:D\nEND:C\nEND:B\nEND:A\nEND:VCALENDAR\n";
    assert_eq!(
        parse_invite(deep.as_bytes()).err(),
        Some(CalendarError::TooDeep)
    );

    let crossed = "BEGIN:VCALENDAR\nBEGIN:VEVENT\nEND:VCALENDAR\nEND:VEVENT\n";
    assert_eq!(
        parse_invite(crossed.as_bytes()).err(),
        Some(CalendarError::Unbalanced)
    );

    let unclosed = "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:a@example.com\n";
    assert_eq!(
        parse_invite(unclosed.as_bytes()).err(),
        Some(CalendarError::Unbalanced)
    );

    let mut many = String::from("BEGIN:VCALENDAR\n");
    for i in 0..=crate::limits::MAX_CALENDAR_EVENTS {
        many.push_str(&format!("BEGIN:VEVENT\nUID:{i}@example.com\nEND:VEVENT\n"));
    }
    many.push_str("END:VCALENDAR\n");
    assert_eq!(
        parse_invite(many.as_bytes()).err(),
        Some(CalendarError::TooManyEvents)
    );

    let long = format!(
        "BEGIN:VCALENDAR\nX-A:{}\n",
        "a".repeat(crate::limits::MAX_CALENDAR_LINE_BYTES)
    );
    assert_eq!(
        parse_invite(long.as_bytes()).err(),
        Some(CalendarError::LineTooLong)
    );

    // Folding can't get around the line limit.
    let folded = format!("BEGIN:VCALENDAR\nX-A:a\n{}", " aaaaaaaaaa\n".repeat(1100));
    assert_eq!(
        parse_invite(folded.as_bytes()).err(),
        Some(CalendarError::LineTooLong)
    );

    let lines = "X-A:a\n".repeat(crate::limits::MAX_CALENDAR_PROPERTIES + 1);
    assert_eq!(
        parse_invite(format!("BEGIN:VCALENDAR\n{lines}").as_bytes()).err(),
        Some(CalendarError::TooManyProperties)
    );

    let big = vec![b' '; crate::limits::MAX_CALENDAR_BYTES + 1];
    assert_eq!(parse_invite(&big).err(), Some(CalendarError::TooLarge));

    let no_uid = "BEGIN:VCALENDAR\nBEGIN:VEVENT\nSUMMARY:x\nEND:VEVENT\nEND:VCALENDAR\n";
    assert_eq!(
        parse_invite(no_uid.as_bytes()).err(),
        Some(CalendarError::NoUid)
    );

    let long_uid = format!(
        "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:{}\nEND:VEVENT\nEND:VCALENDAR\n",
        "u".repeat(crate::limits::MAX_CALENDAR_UID_BYTES + 1)
    );
    assert_eq!(
        parse_invite(long_uid.as_bytes()).err(),
        Some(CalendarError::NoUid)
    );

    assert_eq!(parse_invite(b"").err(), Some(CalendarError::NoCalendar));
    assert_eq!(
        parse_invite(b"BEGIN:VCALENDAR\nEND:VCALENDAR\n").err(),
        Some(CalendarError::NoEvent)
    );
}

#[test]
fn bad_values_are_left_out() {
    let ics = "BEGIN:VCALENDAR\nMETHOD:REQUEST\nBEGIN:VEVENT\nUID:a@example.com\n\
DTSTART:20260230T090000Z\nDTEND:99999999T000000\nSEQUENCE:-4\n\
ORGANIZER:http://example.com/\nATTENDEE:mailto:not an address\n\
ATTENDEE;CN=Ok:mailto:ok@example.org?subject=x\nRRULE:FREQ=SOMETIMES\n\
END:VEVENT\nEND:VCALENDAR\n";
    let i = parse_invite(ics.as_bytes()).expect("invite");
    assert_eq!(i.start, None, "30 February doesn't exist");
    assert_eq!(i.end, None);
    assert_eq!(i.sequence, 0);
    assert!(i.organizer.is_none());
    assert_eq!(i.attendees.len(), 1);
    assert_eq!(
        i.attendees.first().map(|a| a.address.as_str()),
        Some("ok@example.org")
    );
    assert_eq!(i.recurrence, None);
}

/// #2587: a mailto holds one address. A `;` (which the reply's To splits
/// at, as at `,`) or anything that doesn't read back as that one address is
/// no organizer or attendee at all, so Accept can't copy a second address
/// the sender picked, and "you" can't be matched by a padded attendee.
#[test]
fn a_mailto_with_a_second_address_is_no_participant() {
    for value in [
        "mailto:boss@example.com;spy@example.net",
        "mailto:boss@example.com; spy@example.net",
        "mailto:boss@example.com;",
        "mailto:\"a;b\"@example.com",
        "mailto:boss@exa\u{200b}mple.com",
        "mailto:boss@@example.com",
        "mailto:boss@example.com(spy@example.net)",
        "mailto:<boss@example.com>",
        "mailto:Boss:spy@example.net",
        "mailto:boss@example.com:spy",
    ] {
        let ics = format!(
            "BEGIN:VCALENDAR\nMETHOD:REQUEST\nBEGIN:VEVENT\nUID:a@example.com\n\
ORGANIZER;CN=Boss:{value}\nATTENDEE:{value}\n\
ATTENDEE;CN=Ok:mailto:ok@example.org\nEND:VEVENT\nEND:VCALENDAR\n"
        );
        let i = parse_invite(ics.as_bytes()).expect("invite");
        assert!(i.organizer.is_none(), "{value:?}");
        assert_eq!(
            i.attendees
                .iter()
                .map(|a| a.address.as_str())
                .collect::<Vec<_>>(),
            ["ok@example.org"],
            "{value:?}"
        );
    }
    // One plain address, a query or a second `,` entry cut off, still is.
    for (value, address) in [
        ("mailto:Boss@Example.com", "Boss@Example.com"),
        ("mailto:boss@example.com?subject=x", "boss@example.com"),
        (
            "mailto:boss@example.com,other@example.com",
            "boss@example.com",
        ),
        // #2587 self-review: an international address and an address
        // literal are one address too.
        ("mailto:jörg@bücher.example", "jörg@bücher.example"),
        ("mailto:user@[192.0.2.1]", "user@[192.0.2.1]"),
        ("mailto:user@[IPv6:2001:db8::1]", "user@[IPv6:2001:db8::1]"),
    ] {
        let ics = format!(
            "BEGIN:VCALENDAR\nMETHOD:REQUEST\nBEGIN:VEVENT\nUID:a@example.com\n\
ORGANIZER:{value}\nEND:VEVENT\nEND:VCALENDAR\n"
        );
        let i = parse_invite(ics.as_bytes()).expect("invite");
        assert_eq!(
            i.organizer.as_ref().map(|o| o.address.as_str()),
            Some(address),
            "{value:?}"
        );
    }
}

/// #2675: the `SENT-BY` address (RFC 5545 §3.2.18), quoted as §3.2 asks,
/// bare as some clients write it, or in another case; a value that isn't
/// a `mailto:` is no address, and the participant's own address stays.
#[test]
fn sent_by_is_read_quoted_bare_or_in_any_case() {
    for (line, address, sent_by) in [
        (
            "ORGANIZER;CN=Boss;SENT-BY=\"mailto:assistant@corp.example\":mailto:boss@company.example",
            Some("boss@company.example"),
            Some("assistant@corp.example"),
        ),
        (
            "ORGANIZER;SENT-BY=mailto:assistant@corp.example:mailto:boss@company.example",
            Some("boss@company.example"),
            Some("assistant@corp.example"),
        ),
        (
            "organizer;sent-by=\"MAILTO:Assistant@Corp.example\":mailto:boss@company.example",
            Some("boss@company.example"),
            Some("Assistant@Corp.example"),
        ),
        (
            "ORGANIZER;SENT-BY=\"http://corp.example/a\":mailto:boss@company.example",
            Some("boss@company.example"),
            None,
        ),
        (
            "ORGANIZER;SENT-BY=\"mailto:a;b@corp.example\":mailto:boss@company.example",
            Some("boss@company.example"),
            None,
        ),
        // Bare, but what follows isn't an address and a URI: the value as
        // written, which here is the participant's own `mailto:`.
        (
            "ORGANIZER;SENT-BY=mailto:mailto:boss@company.example",
            Some("boss@company.example"),
            None,
        ),
        ("ORGANIZER:mailto:boss@company.example", Some("boss@company.example"), None),
    ] {
        let ics = format!(
            "BEGIN:VCALENDAR\nMETHOD:REQUEST\nBEGIN:VEVENT\nUID:a@example.com\n\
{line}\nATTENDEE;SENT-BY=\"mailto:pa@corp.example\":mailto:alice@example.org\n\
END:VEVENT\nEND:VCALENDAR\n"
        );
        let i = parse_invite(ics.as_bytes()).expect("invite");
        let o = i.organizer.as_ref();
        assert_eq!(o.map(|o| o.address.as_str()), address, "{line}");
        assert_eq!(o.and_then(|o| o.sent_by.as_deref()), sent_by, "{line}");
        assert_eq!(
            i.attendees[0].sent_by.as_deref(),
            Some("pa@corp.example"),
            "{line}"
        );
    }
}

#[test]
fn debug_output_holds_no_personal_data() {
    let i = invite("google-iana.ics");
    let shown = format!("{i:?} {:?}", i.attendees);
    for secret in ["Team sync", "olga", "alice", "Room 4", "7kq3h1"] {
        assert!(!shown.contains(secret), "{secret} in {shown}");
    }
}

#[test]
fn reply_has_what_rfc_5546_asks_for() {
    let i = invite("outlook-windows.ics");
    let ics = reply_ics(&ReplyEvent {
        invite: &i,
        attendee: "Alice@Example.org",
        attendee_name: Some("Alice Example"),
        answer: PartStat::Accepted,
        now: utc(2026, 12, 3, 12, 0),
    })
    .expect("reply");
    assert!(ics.ends_with("END:VCALENDAR\r\n"));
    assert!(
        ics.lines().all(|l| l.len() <= 76),
        "folded at 75 octets + CR"
    );
    let back = parse_invite(ics.as_bytes()).expect("reads back");
    assert_eq!(back.method, Method::Reply);
    assert_eq!(back.uid, i.uid);
    assert_eq!(back.sequence, 2);
    assert_eq!(back.attendees.len(), 1, "only the attendee replying");
    let me = back.attendees.first().expect("attendee");
    assert_eq!(me.address, "Alice@Example.org");
    assert_eq!(me.partstat, PartStat::Accepted);
    assert_eq!(me.name.as_deref(), Some("Alice Example"));
    assert_eq!(
        back.organizer
            .as_ref()
            .map(|o| (o.address.as_str(), o.name.as_deref())),
        Some(("bob@example.com", Some("Bob, Builder")))
    );
    assert!(ics.contains("DTSTAMP:20261203T120000Z\r\n"));
    assert!(
        !ics.contains("SUMMARY"),
        "nothing beyond what the reply needs"
    );
}

#[test]
fn reply_to_an_occurrence_names_it_with_its_zone() {
    let i = invite("occurrence.ics");
    let ics = reply_ics(&ReplyEvent {
        invite: &i,
        attendee: "alice@example.org",
        attendee_name: None,
        answer: PartStat::Declined,
        now: 0,
    })
    .expect("reply");
    let back = parse_invite(ics.as_bytes()).expect("reads back");
    assert!(back.changed_occurrence);
    assert_eq!(back.recurrence_id_line, i.recurrence_id_line);
    assert!(ics.contains("BEGIN:VTIMEZONE\r\nTZID:W. Europe Standard Time\r\n"));
    assert!(ics.contains("PARTSTAT=DECLINED"));
}

/// #2588: the zone a changed occurrence names is copied into the reply
/// whole, with only what a timezone needs (RFC 5545 §3.6.5), each value
/// checked, and the RECURRENCE-ID is rebuilt from its value. Whatever else
/// the sender put in them, an ATTENDEE, a nested VEVENT, an X- property or
/// parameter, a TZURL, a TZNAME or text in a value, stays out of what the
/// user sends. A zone that can't be copied whole is left out, and the
/// RECURRENCE-ID then names the organizer's zone as it came.
#[test]
fn a_reply_copies_only_the_timezone_from_the_senders_zone() {
    let reply_for = |zone: &str| {
        let ics = format!(
            "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\n{zone}BEGIN:VEVENT\r\n\
UID:z@example.com\r\nORGANIZER:mailto:bob@example.com\r\n\
ATTENDEE:mailto:alice@example.org\r\n\
RECURRENCE-ID;X-AD=\"https://example.net/rid\";TZID=Z:20261203T090000\r\n\
DTSTART;TZID=Z:20261203T090000\r\n\
END:VEVENT\r\nEND:VCALENDAR\r\n"
        );
        let i = parse_invite(ics.as_bytes()).expect("invite");
        let reply = reply_ics(&ReplyEvent {
            invite: &i,
            attendee: "alice@example.org",
            attendee_name: None,
            answer: PartStat::Accepted,
            now: 0,
        })
        .expect("reply");
        let back = parse_invite(reply.as_bytes()).expect("reads back");
        assert_eq!(back.recurrence_id_line, i.recurrence_id_line);
        assert!(!reply.contains("example.net"), "{reply}");
        reply
    };
    let zone_of = |reply: &str| {
        reply
            .split("BEGIN:VTIMEZONE\r\n")
            .nth(1)
            .and_then(|rest| rest.split("END:VTIMEZONE\r\n").next())
            .map(str::to_owned)
    };
    let standard = "BEGIN:STANDARD\r\nDTSTART:16011028T030000\r\nTZOFFSETFROM:+0200\r\n\
TZOFFSETTO:+0100\r\nRRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\r\nEND:STANDARD\r\n";

    let reply = reply_for(
        "BEGIN:VTIMEZONE\r\nTZID:Z\r\nX-AD:https://example.net/track\r\n\
TZURL:https://example.net/t1\r\nTZURL:https://example.net/t2\r\n\
LAST-MODIFIED:not a time\r\n\
ATTENDEE;PARTSTAT=ACCEPTED:mailto:other@example.net\r\n\
BEGIN:VEVENT\r\nUID:other@example.com\r\nEND:VEVENT\r\n\
BEGIN:STANDARD\r\nDTSTART;X-NOTE=hi;VALUE=\"value text\":16010101T000000\r\n\
TZOFFSETFROM:+0100\r\nTZOFFSETTO:+0100\r\nTZNAME:name text\r\nCOMMENT:comment text\r\n\
RRULE:freq=yearly;bymonth=10;byday=-1su\r\n\
BEGIN:X-INNER\r\nX-DEEP:deeper\r\nEND:X-INNER\r\nEND:STANDARD\r\n\
END:VTIMEZONE\r\n",
    );
    assert_eq!(
        zone_of(&reply).as_deref(),
        Some(
            "TZID:Z\r\nBEGIN:STANDARD\r\nDTSTART:16010101T000000\r\nTZOFFSETFROM:+0100\r\n\
TZOFFSETTO:+0100\r\nRRULE:freq=yearly;bymonth=10;byday=-1su\r\nEND:STANDARD\r\n"
        )
    );
    for left_out in ["X-", "text", "deeper", "TZURL", "other@"] {
        assert!(!reply.contains(left_out), "{left_out}");
    }
    assert_eq!(reply.matches("BEGIN:VEVENT").count(), 1);
    assert!(reply.contains("\r\nRECURRENCE-ID;TZID=Z:20261203T090000\r\n"));

    // One observance can't be copied (a space in its rule): no part of the
    // zone goes out, as it could give another time. The occurrence names
    // the organizer's zone as it came, which the organizer can resolve.
    let reply = reply_for(&format!(
        "BEGIN:VTIMEZONE\r\nTZID:Z\r\n{standard}BEGIN:DAYLIGHT\r\n\
DTSTART:16010325T020000\r\nTZOFFSETFROM:+0100\r\nTZOFFSETTO:+0200\r\n\
RRULE:FREQ=YEARLY; BYMONTH=3;BYDAY=-1SU\r\nEND:DAYLIGHT\r\nEND:VTIMEZONE\r\n"
    ));
    assert_eq!(zone_of(&reply), None);
    assert!(
        reply.contains("\r\nRECURRENCE-ID;TZID=Z:20261203T090000\r\n"),
        "{reply}"
    );
    assert!(!reply.contains("BYMONTH"));

    // Over the cap: left out, the zone named as it came.
    let reply = reply_for(&format!(
        "BEGIN:VTIMEZONE\r\nTZID:Z\r\nBEGIN:STANDARD\r\nDTSTART:19990101T000000\r\n\
TZOFFSETFROM:+0100\r\nTZOFFSETTO:+0100\r\n{}END:STANDARD\r\n\
END:VTIMEZONE\r\n",
        // Many short lines: one long one would fail the line limit first.
        "RDATE:19990101T000000\r\n".repeat(1_100)
    ));
    assert_eq!(zone_of(&reply), None);
    assert!(
        reply.contains("\r\nRECURRENCE-ID;TZID=Z:20261203T090000\r\n"),
        "{reply}"
    );

    // #2606 review: a full-history zone's first observance holds a local
    // mean time past ±14:00 (Sitka +14:58:47, Manila -15:56), and a value
    // type in lower case is still one. Both are copied, VALUE in the RFC's
    // case, so a PERIOD stays a PERIOD.
    let reply = reply_for(
        "BEGIN:VTIMEZONE\r\nTZID:Z\r\nBEGIN:STANDARD\r\nDTSTART:18450101T000000\r\n\
TZOFFSETFROM:+145847\r\nTZOFFSETTO:-155600\r\n\
RDATE;VALUE=period:19990101T000000/PT1H\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n",
    );
    assert_eq!(
        zone_of(&reply).as_deref(),
        Some(
            "TZID:Z\r\nBEGIN:STANDARD\r\nDTSTART:18450101T000000\r\n\
TZOFFSETFROM:+145847\r\nTZOFFSETTO:-155600\r\n\
RDATE;VALUE=PERIOD:19990101T000000/PT1H\r\nEND:STANDARD\r\n"
        ),
        "{reply}"
    );
    // An offset that isn't one (hours past 23, minutes past 59, `-0000`,
    // the wrong length) still keeps the whole zone out.
    for bad in [
        "+2400", "+1801", "-180001", "+0160", "-0000", "-000000", "+01000", "0100", "+01a0",
    ] {
        let reply = reply_for(&format!(
            "BEGIN:VTIMEZONE\r\nTZID:Z\r\nBEGIN:STANDARD\r\nDTSTART:16010101T000000\r\n\
TZOFFSETFROM:+0100\r\nTZOFFSETTO:{bad}\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n"
        ));
        assert_eq!(zone_of(&reply), None, "{bad}");
    }

    // ±18:00 is the widest offset copied.
    let reply = reply_for(
        "BEGIN:VTIMEZONE\r\nTZID:Z\r\nBEGIN:STANDARD\r\nDTSTART:16010101T000000\r\n\
TZOFFSETFROM:+1800\r\nTZOFFSETTO:-180000\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n",
    );
    assert!(zone_of(&reply).is_some(), "{reply}");

    // A VALUE goes out only on an RDATE, and only when every value has its
    // form; one that doesn't keeps the whole zone out.
    let reply = reply_for(
        "BEGIN:VTIMEZONE\r\nTZID:Z\r\nBEGIN:STANDARD\r\n\
DTSTART;VALUE=period:16010101T000000\r\nTZOFFSETFROM;VALUE=date:+0100\r\n\
TZOFFSETTO:+0100\r\nRRULE;VALUE=period:FREQ=YEARLY\r\n\
RDATE;VALUE=Date:19990101,20000101\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n",
    );
    assert_eq!(
        zone_of(&reply).as_deref(),
        Some(
            "TZID:Z\r\nBEGIN:STANDARD\r\nDTSTART:16010101T000000\r\nTZOFFSETFROM:+0100\r\n\
TZOFFSETTO:+0100\r\nRRULE:FREQ=YEARLY\r\nRDATE;VALUE=DATE:19990101,20000101\r\n\
END:STANDARD\r\n"
        ),
        "{reply}"
    );
    for bad in [
        "RDATE;VALUE=DATE:19990101T000000",
        "RDATE;VALUE=PERIOD:19990101T000000",
        "RDATE:19990101",
        "RDATE;VALUE=TEXT:19990101T000000",
        "RDATE;VALUE=PERIOD:19990101T000000/PT1H,19990101",
    ] {
        let reply = reply_for(&format!(
            "BEGIN:VTIMEZONE\r\nTZID:Z\r\nBEGIN:STANDARD\r\nDTSTART:16010101T000000\r\n\
TZOFFSETFROM:+0100\r\nTZOFFSETTO:+0100\r\n{bad}\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n"
        ));
        assert_eq!(zone_of(&reply), None, "{bad}");
    }

    // Its only observance can't be read either: the TZID goes back to the
    // organizer as it came, with no zone.
    let reply = reply_for(
        "BEGIN:VTIMEZONE\r\nTZID:Z\r\nBEGIN:STANDARD\r\nDTSTART:16010101T000000\r\n\
TZOFFSETFROM:+0100\r\nTZOFFSETTO:soon\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n",
    );
    assert_eq!(zone_of(&reply), None);
    assert!(reply.contains("\r\nRECURRENCE-ID;TZID=Z:20261203T090000\r\n"));

    // Thousands of TZURL lines in the zone itself copy nothing, and the
    // RECURRENCE-ID names the zone exactly as the copy does, leading `/`
    // and all (§3.2.19).
    let reply = reply_for(&format!(
        "BEGIN:VTIMEZONE\r\nTZID:/Z\r\n{}{standard}END:VTIMEZONE\r\n",
        "TZURL:https://example.net/track\r\n".repeat(3_000)
    ));
    assert!(zone_of(&reply).is_some_and(|z| z.starts_with("TZID:/Z\r\nBEGIN:STANDARD")));
    assert!(reply.contains("\r\nRECURRENCE-ID;TZID=/Z:20261203T090000\r\n"));
    assert!(!reply.contains("TZURL"));
    // With no zone in the message, the TZID goes back as written, its
    // leading `/` (a globally unique id, RFC 5545 §3.2.19) and all.
    let ics = "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:z@example.com\r\n\
ORGANIZER:mailto:bob@example.com\r\nATTENDEE:mailto:alice@example.org\r\n\
RECURRENCE-ID;TZID=/example.org/Europe/Berlin:20261203T090000\r\n\
END:VEVENT\r\nEND:VCALENDAR\r\n";
    let i = parse_invite(ics.as_bytes()).expect("invite");
    assert_eq!(
        i.recurrence_id_line.as_deref(),
        Some("RECURRENCE-ID;TZID=/example.org/Europe/Berlin:20261203T090000")
    );

    // A RECURRENCE-ID that can't be read gives no reply at all, never one
    // about the whole series.
    let ics = "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:z@example.com\r\n\
ORGANIZER:mailto:bob@example.com\r\nATTENDEE:mailto:alice@example.org\r\n\
RECURRENCE-ID:soon\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let i = parse_invite(ics.as_bytes()).expect("invite");
    assert!(i.has_recurrence_id() && i.occurrence().is_none());
    assert_eq!(
        reply_ics(&ReplyEvent {
            invite: &i,
            attendee: "alice@example.org",
            attendee_name: None,
            answer: PartStat::Accepted,
            now: 0,
        }),
        None
    );
}

#[test]
fn no_reply_without_an_organizer() {
    let i = invite("floating.ics");
    let r = ReplyEvent {
        invite: &i,
        attendee: "alice@example.org",
        attendee_name: None,
        answer: PartStat::Accepted,
        now: 0,
    };
    assert_eq!(reply_ics(&r), None);
}

#[test]
fn text_escapes_round_trip() {
    let text = "a,b;c\\d\ne";
    assert_eq!(escape_text(text), "a\\,b\\;c\\\\d\\ne");
    assert_eq!(unescape_text(&escape_text(text)), text);
}

#[test]
fn caret_encoded_parameters() {
    // RFC 6868: ^' is a DQUOTE, ^^ a caret.
    let p = lines::parse_line("ATTENDEE;CN=\"A ^'B^' ^^\":mailto:a@example.org").expect("line");
    assert_eq!(p.param("CN"), Some("A \"B\" ^"));
}

#[test]
fn durations() {
    let total = |s| time::parse_duration(s).map(time::Duration::total);
    assert_eq!(total("PT1H30M"), Some(5400));
    assert_eq!(total("P1W"), Some(7 * 86_400));
    assert_eq!(total("-PT15M"), Some(-900));
    assert_eq!(total("P1DT2H"), Some(93_600));
    assert_eq!(
        time::parse_duration("-P1DT2H"),
        Some(time::Duration {
            days: -1,
            seconds: -7200
        })
    );
    for bad in ["", "P", "PT", "1H", "P1H", "PT1D", "P99999999999D", "P1"] {
        assert_eq!(time::parse_duration(bad), None, "{bad}");
    }
}

#[test]
fn utc_offsets() {
    assert_eq!(time::parse_utc_offset("+0100"), Some(3600));
    assert_eq!(time::parse_utc_offset("-0430"), Some(-16_200));
    assert_eq!(time::parse_utc_offset("+1400"), Some(50_400));
    for bad in ["+1401", "0100", "+01", "+0160", "-9999"] {
        assert_eq!(time::parse_utc_offset(bad), None, "{bad}");
    }
}

#[test]
fn dates_round_trip_through_days() {
    for (y, m, d) in [
        (1, 1, 1),
        (1970, 1, 1),
        (2000, 2, 29),
        (2026, 12, 3),
        (9999, 12, 31),
    ] {
        let date = Date::new(y, m, d).expect("date");
        assert_eq!(Date::from_days(date.days()), Some(date));
    }
    assert_eq!(
        Date::new(2026, 12, 3).map(Date::weekday),
        Some(4),
        "a Thursday"
    );
    assert_eq!(Date::new(2100, 2, 29), None);
}

proptest! {
    #[test]
    fn unfold_undoes_fold(line in "[A-Z]{1,8}:[ -~\u{e9}\u{4e2d}\u{1f600}]{0,400}") {
        let folded = fold(&line);
        prop_assert!(folded.split("\r\n").all(|l| l.len() <= 75));
        prop_assert_eq!(lines::unfold(&folded).ok(), Some(vec![line]));
    }

    #[test]
    fn any_bytes_are_an_answer_or_an_error(bytes in proptest::collection::vec(any::<u8>(), 0..2048)) {
        let _ = parse_invite(&bytes);
    }

    #[test]
    fn calendar_shaped_noise_never_panics(
        body in proptest::collection::vec(
            prop_oneof![
                Just("BEGIN:VEVENT".to_owned()),
                Just("END:VEVENT".to_owned()),
                Just("BEGIN:VTIMEZONE".to_owned()),
                Just("END:VTIMEZONE".to_owned()),
                Just("UID:x".to_owned()),
                "DTSTART(;TZID=[A-Za-z/ ]{0,10})?:[0-9TZ]{0,16}",
                "DTEND(;VALUE=DATE)?:[0-9TZ]{0,16}",
                "DURATION:[-+PTWDHMS0-9]{0,10}",
                "TZOFFSET(TO|FROM):[-+0-9]{0,7}",
                "RRULE:[A-Z=;,0-9-]{0,40}",
                "ATTENDEE(;CN=\"[^\"]{0,5}\")?:mailto:[a-z@.]{0,12}",
            ],
            0..40,
        )
    ) {
        let ics = format!("BEGIN:VCALENDAR\r\n{}\r\nEND:VCALENDAR\r\n", body.join("\r\n"));
        let _ = parse_invite(ics.as_bytes());
    }
}

/// A W. Europe zone whose summer rule stops after 2026, with UNTIL in UTC.
const WE_ZONE: &str = "BEGIN:VTIMEZONE\r\nTZID:WE\r\n\
BEGIN:STANDARD\r\nDTSTART:16011028T030000\r\nTZOFFSETFROM:+0200\r\nTZOFFSETTO:+0100\r\n\
RRULE:FREQ=YEARLY;BYDAY=-1SU;BYMONTH=10\r\nEND:STANDARD\r\n\
BEGIN:DAYLIGHT\r\nDTSTART:16010325T020000\r\nTZOFFSETFROM:+0100\r\nTZOFFSETTO:+0200\r\n\
RRULE:FREQ=YEARLY;BYDAY=-1SU;BYMONTH=3;UNTIL=20260329T010000Z\r\nEND:DAYLIGHT\r\n\
END:VTIMEZONE\r\n";

fn we_event(props: &str) -> Invite {
    let ics = format!(
        "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\n{WE_ZONE}BEGIN:VEVENT\r\n\
UID:dst@example.com\r\n{props}END:VEVENT\r\nEND:VCALENDAR\r\n"
    );
    parse_invite(ics.as_bytes()).expect("invite")
}

#[test]
fn an_until_in_utc_is_compared_in_utc() {
    // UNTIL=20260329T010000Z is 02:00 local, the 2026 onset itself (§3.3.10):
    // read as wall-clock time it would drop the last summer.
    let i = we_event("DTSTART;TZID=WE:20260601T120000\r\n");
    assert_eq!(i.start, offset("2026-06-01T12:00:00", 120, "WE"));
    let i = we_event("DTSTART;TZID=WE:20270601T120000\r\n");
    assert_eq!(i.start, offset("2027-06-01T12:00:00", 60, "WE"));
}

#[test]
fn a_duration_s_hours_are_exact_and_its_days_nominal() {
    // §3.3.6: PT1H from 01:30 on the night clocks go forward ends at 03:30.
    let i = we_event("DTSTART;TZID=WE:20260329T013000\r\nDURATION:PT1H\r\n");
    assert_eq!(i.end, offset("2026-03-29T03:30:00", 120, "WE"));
    // P1D keeps the wall-clock time across the change.
    let i = we_event("DTSTART;TZID=WE:20260328T100000\r\nDURATION:P1D\r\n");
    assert_eq!(i.end, offset("2026-03-29T10:00:00", 120, "WE"));
}

#[test]
fn a_tzid_with_a_leading_slash_finds_its_vtimezone() {
    let i = we_event("DTSTART;TZID=\"/WE\":20260601T120000\r\n");
    assert_eq!(i.start, offset("2026-06-01T12:00:00", 120, "WE"));
}

#[test]
fn a_bare_cr_in_a_copied_line_cannot_add_lines_to_the_reply() {
    // RFC 5545 §3.1: a value holds no control character but HTAB. A bare CR
    // left in one would start a line the invite's author chose.
    let ics = fixture("hostile-bare-cr.ics");
    assert!(ics.windows(2).any(|w| w[0] == b'\r' && w[1] != b'\n'));
    let answer = |i: &Invite| {
        reply_ics(&ReplyEvent {
            invite: i,
            attendee: "alice@example.org",
            attendee_name: None,
            answer: PartStat::Accepted,
            now: 0,
        })
    };
    // Its RECURRENCE-ID can't be read, so there is no reply at all (#2588).
    assert_eq!(answer(&parse_invite(&ics).expect("invite")), None);
    // With that line clean, the bare CR in the zone still adds no line.
    let text = String::from_utf8(ics).expect("utf-8");
    let rid = "RECURRENCE-ID;TZID=X:20261204T090000\r";
    let at = text.find(rid).expect("rid") + rid.len() - 1;
    let end = at + text[at..].find("\r\n").expect("line end");
    let ics = format!("{}{}", &text[..at], &text[end..]);
    let i = parse_invite(ics.as_bytes()).expect("invite");
    let reply = reply_ics(&ReplyEvent {
        invite: &i,
        attendee: "alice@example.org",
        attendee_name: None,
        answer: PartStat::Accepted,
        now: 0,
    })
    .expect("reply");
    let bare_cr = reply
        .char_indices()
        .any(|(at, c)| c == '\r' && reply.get(at + 1..at + 2) != Some("\n"));
    assert!(!bare_cr, "no CR outside a CRLF");
    // What was after a CR is left as inert text inside the value, never as
    // a line of its own.
    let lines: Vec<&str> = reply.split("\r\n").collect();
    assert_eq!(lines.iter().filter(|l| **l == "BEGIN:VEVENT").count(), 1);
    assert!(!lines
        .iter()
        .any(|l| l.starts_with("ATTENDEE;PARTSTAT=ACCEPTED:mailto:other")));
    let back = parse_invite(reply.as_bytes()).expect("reads back");
    assert_eq!(back.attendees.len(), 1);
}

#[test]
fn a_zone_that_dropped_dst_uses_the_rule_that_changed_last() {
    // Full history of a zone that stopped DST: winter time from 17 February
    // 2019 for good. DAYLIGHT's DTSTART is later than STANDARD's, but its
    // last onset (4 November 2018) is earlier.
    let ics = String::from_utf8(fixture("stopped-dst.ics")).expect("utf-8");
    let i = parse_invite(ics.as_bytes()).expect("invite");
    assert_eq!(i.start, offset("2026-01-15T10:00:00", -180, "South"));
    // While the rules ran, January was summer time.
    let earlier = ics.replace("20260115T100000", "20180115T100000");
    let i = parse_invite(earlier.as_bytes()).expect("invite");
    assert_eq!(i.start, offset("2018-01-15T10:00:00", -120, "South"));
}
