//! Feeds arbitrary bytes to the iCalendar invite parser (RFC 5545), and
//! builds a reply from what it reads. Any panic or hang is a finding; an
//! error is a correct answer.
#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use mailcrane_mime::calendar::{method_of, parse_invite, reply_ics, PartStat, ReplyEvent};

fuzz_target!(|data: &[u8]| {
    let _ = method_of(data);
    if let Ok(invite) = parse_invite(data) {
        if let Some(attendee) = invite.attendees.first() {
            let _ = reply_ics(&ReplyEvent {
                invite: &invite,
                attendee: &attendee.address,
                attendee_name: attendee.name.as_deref(),
                answer: PartStat::Accepted,
                now: 1_796_300_000,
            });
        }
    }
});
