//! The iTIP REPLY an attendee sends back (RFC 5546 §3.2.3).

use super::lines::{escape_text, fold, quote_param};
use super::time::LocalDateTime;
use super::{Invite, PartStat};

/// What goes into a reply.
pub struct ReplyEvent<'a> {
    /// The invite being answered.
    pub invite: &'a Invite,
    /// The attendee answering, as the invite wrote the address.
    pub attendee: &'a str,
    /// The attendee's name as the invite gave it, if any.
    pub attendee_name: Option<&'a str>,
    pub answer: PartStat,
    /// When the reply was made (DTSTAMP), seconds since the epoch.
    pub now: i64,
}

/// The REPLY calendar object, CRLF line breaks, lines folded at 75 octets.
/// `None` if the invite has no organizer to send it to, or `now` is outside
/// years 1–9999.
///
/// RFC 5546 §3.2.3 asks for ATTENDEE (only the one replying), DTSTAMP,
/// ORGANIZER and UID; SEQUENCE when it isn't 0; RECURRENCE-ID when the
/// reply is about one occurrence (with the VTIMEZONE it refers to).
pub fn reply_ics(r: &ReplyEvent<'_>) -> Option<String> {
    let invite = r.invite;
    let organizer = invite.organizer.as_ref()?;
    let stamp = LocalDateTime::from_seconds(r.now)?;
    let mut lines: Vec<String> = vec![
        "BEGIN:VCALENDAR".into(),
        "PRODID:-//Mailcrane//Mailcrane//EN".into(),
        "VERSION:2.0".into(),
        "METHOD:REPLY".into(),
    ];
    lines.extend(invite.timezone_lines.iter().cloned());
    lines.push("BEGIN:VEVENT".into());
    lines.push(format!("UID:{}", escape_text(&invite.uid)));
    if invite.sequence != 0 {
        lines.push(format!("SEQUENCE:{}", invite.sequence));
    }
    lines.push(format!(
        "DTSTAMP:{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        stamp.date.year, stamp.date.month, stamp.date.day, stamp.hour, stamp.minute, stamp.second
    ));
    lines.push(participant_line(
        "ORGANIZER",
        "",
        organizer.name.as_deref(),
        &organizer.address,
    ));
    lines.push(participant_line(
        "ATTENDEE",
        &format!(";PARTSTAT={}", r.answer.as_ical()),
        r.attendee_name,
        r.attendee,
    ));
    // An answer about one occurrence never goes out as one about the
    // whole series.
    match &invite.recurrence_id_line {
        Some(line) => lines.push(line.clone()),
        None if invite.has_recurrence_id => return None,
        None => {}
    }
    lines.push("END:VEVENT".into());
    lines.push("END:VCALENDAR".into());
    let mut out = String::new();
    for line in lines {
        // No line may carry a line break of its own: every copied value has
        // been cleaned, and this keeps it so whatever is added later.
        let line: String = line
            .chars()
            .filter(|c| *c == '\t' || !c.is_control())
            .collect();
        out.push_str(&fold(&line));
        out.push_str("\r\n");
    }
    Some(out)
}

fn participant_line(name: &str, params: &str, cn: Option<&str>, address: &str) -> String {
    let cn = cn
        .map(|n| format!(";CN={}", quote_param(n)))
        .unwrap_or_default();
    format!("{name}{params}{cn}:mailto:{address}")
}
