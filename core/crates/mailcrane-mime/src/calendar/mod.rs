//! Calendar invites (#263): a bounded reader for the one event an iMIP
//! message carries (RFC 6047 over RFC 5546 over RFC 5545), and the writer
//! for the REPLY we send back.
//!
//! The reader keeps only what the invite card shows and what a reply needs.
//! It never panics: every limit in [`crate::limits`] is an error, and a
//! value it can't read is left out rather than guessed.

mod lines;
mod reply;
pub(crate) mod time;
mod tz;

pub use lines::{escape_text, fold, quote_param, unescape_text};
pub use reply::{reply_ics, ReplyEvent};

use crate::limits::{
    MAX_CALENDAR_BYTES, MAX_CALENDAR_DEPTH, MAX_CALENDAR_EVENTS, MAX_CALENDAR_UID_BYTES,
    MAX_REPLY_TIMEZONE_BYTES,
};
use lines::Property;
use time::{Date, LocalDateTime};

/// Why a calendar object couldn't be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CalendarError {
    #[error("calendar object too large")]
    TooLarge,
    #[error("calendar line too long")]
    LineTooLong,
    #[error("too many calendar properties")]
    TooManyProperties,
    #[error("calendar components nested too deeply")]
    TooDeep,
    #[error("too many events")]
    TooManyEvents,
    #[error("BEGIN and END don't match")]
    Unbalanced,
    #[error("no VCALENDAR")]
    NoCalendar,
    #[error("no VEVENT")]
    NoEvent,
    #[error("VEVENT without a usable UID")]
    NoUid,
}

/// The iTIP method (RFC 5546 §1.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Method {
    /// An invitation, or an update to one: it can be answered.
    Request,
    /// The organizer cancelled the event (or this attendee's place in it).
    Cancel,
    /// An attendee's answer.
    Reply,
    /// An attendee proposes a change.
    Counter,
    /// Information only; also used when METHOD is missing or unknown.
    Publish,
}

impl Method {
    fn parse(value: Option<&str>) -> Self {
        match value.map(str::trim).map(str::to_ascii_uppercase).as_deref() {
            Some("REQUEST") => Self::Request,
            Some("CANCEL") => Self::Cancel,
            Some("REPLY") => Self::Reply,
            Some("COUNTER") => Self::Counter,
            _ => Self::Publish,
        }
    }
}

/// An attendee's participation status (RFC 5545 §3.2.12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PartStat {
    NeedsAction,
    Accepted,
    Tentative,
    Declined,
    Delegated,
    /// Anything else (`COMPLETED`, `IN-PROCESS`, an x-name).
    Other,
}

impl PartStat {
    fn parse(value: Option<&str>) -> Self {
        match value.map(str::to_ascii_uppercase).as_deref() {
            None | Some("NEEDS-ACTION") => Self::NeedsAction,
            Some("ACCEPTED") => Self::Accepted,
            Some("TENTATIVE") => Self::Tentative,
            Some("DECLINED") => Self::Declined,
            Some("DELEGATED") => Self::Delegated,
            Some(_) => Self::Other,
        }
    }

    /// The value as RFC 5545 writes it.
    pub fn as_ical(self) -> &'static str {
        match self {
            Self::NeedsAction | Self::Other => "NEEDS-ACTION",
            Self::Accepted => "ACCEPTED",
            Self::Tentative => "TENTATIVE",
            Self::Declined => "DECLINED",
            Self::Delegated => "DELEGATED",
        }
    }
}

/// When an event starts or ends.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum EventTime {
    /// A UTC time (`...Z`), as seconds since the epoch.
    Utc { epoch: i64 },
    /// A wall-clock time (`2026-12-03T09:00:00`) in a zone named by an
    /// IANA-looking TZID, for the app to resolve; or a TZID nothing here
    /// could resolve, which the app shows as "time zone not given" when its
    /// zone database doesn't know it either.
    Zoned { local: String, tzid: String },
    /// A wall-clock time whose offset came from the message's own
    /// VTIMEZONE; `label` is its TZID.
    Offset {
        local: String,
        offset_minutes: i32,
        label: String,
    },
    /// A wall-clock time with no zone (RFC 5545 §3.3.5 form 1): the same
    /// clock time wherever the reader is.
    Floating { local: String },
    /// A whole day (`VALUE=DATE`): `2026-12-03`.
    AllDay { date: String },
}

/// An organizer or attendee.
#[derive(Clone, PartialEq, Eq)]
pub struct Participant {
    /// The address from a `mailto:` value, as written (not lower-cased).
    pub address: String,
    /// `CN`, unescaped.
    pub name: Option<String>,
    pub partstat: PartStat,
    /// `RSVP=TRUE`.
    pub rsvp: bool,
    /// The address of the `SENT-BY` parameter's `mailto:` value, as written
    /// (RFC 5545 §3.2.18: who acts for this participant), or `None` without
    /// one or for another URI. The sender writes it, so it is a claim only.
    pub sent_by: Option<String>,
}

/// The event an invite carries, and what answering it needs.
#[derive(Clone, PartialEq, Eq)]
pub struct Invite {
    pub method: Method,
    pub uid: String,
    pub sequence: u32,
    pub summary: Option<String>,
    pub location: Option<String>,
    pub start: Option<EventTime>,
    pub end: Option<EventTime>,
    pub organizer: Option<Participant>,
    pub attendees: Vec<Participant>,
    /// The RRULE's `FREQ` keyword (`DAILY`, `WEEKLY`, …), for the app to
    /// word; `None` if the event doesn't repeat.
    pub recurrence: Option<String>,
    /// `STATUS:CANCELLED` on the event itself.
    pub cancelled: bool,
    /// The invite is about one changed occurrence of a repeating event
    /// (it has a RECURRENCE-ID and no master event).
    pub changed_occurrence: bool,
    /// The event has a RECURRENCE-ID, readable or not.
    pub(crate) has_recurrence_id: bool,
    /// The RECURRENCE-ID for the reply (RFC 5546 §3.2.3), rebuilt from its
    /// value: the time, its TZID, `VALUE=DATE` and a
    /// `RANGE=THISANDFUTURE`, nothing else of the sender's (#2588); see
    /// `recurrence_line`.
    pub(crate) recurrence_id_line: Option<String>,
    /// The occurrence the RECURRENCE-ID names, written the same way however
    /// the line was: see [`Invite::occurrence`].
    pub(crate) occurrence_key: Option<String>,
    /// The VTIMEZONE blocks the event's times refer to, as content lines,
    /// copied into the reply so its RECURRENCE-ID still resolves.
    pub(crate) timezone_lines: Vec<String>,
}

// Invites hold personal data: names, addresses, places. Never log it.
impl std::fmt::Debug for Invite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Invite")
            .field("method", &self.method)
            .field("sequence", &self.sequence)
            .field("attendees", &self.attendees.len())
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for Participant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Participant")
            .field("partstat", &self.partstat)
            .finish_non_exhaustive()
    }
}

impl Invite {
    /// The attendee whose address is `email`, compared without case.
    pub fn attendee(&self, email: &str) -> Option<&Participant> {
        self.attendees
            .iter()
            .find(|a| a.address.eq_ignore_ascii_case(email.trim()))
    }

    /// Whether the invite has a RECURRENCE-ID.
    pub fn has_recurrence_id(&self) -> bool {
        self.has_recurrence_id
    }

    /// The occurrence the RECURRENCE-ID names (RFC 5545 §3.8.4.4), as
    /// `2026-12-03T09:00:00[Z]` or `2026-12-03`, then `;TZID=` and `;RANGE=` if
    /// given: with the UID, it names what a reply answers. At most
    /// [`MAX_OCCURRENCE_KEY_BYTES`]. `None` without a RECURRENCE-ID, or if
    /// its value can't be read: such an invite can't be answered.
    pub fn occurrence(&self) -> Option<&str> {
        self.occurrence_key.as_deref()
    }
}

/// A component and what's inside it.
#[derive(Debug, Default)]
pub(crate) struct Component {
    /// Upper-case.
    pub name: String,
    pub props: Vec<Property>,
    pub children: Vec<Component>,
}

impl Component {
    pub fn prop(&self, name: &str) -> Option<&Property> {
        self.props.iter().find(|p| p.name == name)
    }

    pub fn value(&self, name: &str) -> Option<&str> {
        self.prop(name).map(|p| p.value.as_str())
    }

    /// This VTIMEZONE again as content lines, unfolded, for a reply, and
    /// the TZID it was written under, which the reply's RECURRENCE-ID must
    /// repeat exactly. Only what RFC 5545 §3.6.5 needs for a timezone is
    /// copied, each value checked, so the reply carries none of the
    /// sender's own text but the TZID (#2588): the zone's TZID and a
    /// LAST-MODIFIED that is a UTC date-time; each STANDARD or DAYLIGHT
    /// observance's DTSTART, TZOFFSETFROM, TZOFFSETTO, RRULE and RDATE.
    /// TZURL, TZNAME, COMMENT, X- properties, every parameter but a known
    /// VALUE, and any nested component are left out.
    ///
    /// The zone is copied whole or not at all: `None` if any observance has
    /// a value that isn't well formed (an RRULE or RDATE may hold only the
    /// characters its grammar uses, §3.3.10, §3.8.5.2), if it has none, or
    /// if the copy would pass [`MAX_REPLY_TIMEZONE_BYTES`]. A part of a zone
    /// could give the occurrence another time; the reply then names the
    /// zone without it (see `recurrence_line`).
    fn timezone_lines(&self) -> Option<(String, Vec<String>)> {
        let tzid = self.value("TZID")?.trim();
        if tzid.is_empty() || tzid.chars().any(|c| c == '"' || c.is_control()) {
            return None;
        }
        // Only an RDATE carries a VALUE (§3.8.5.2), from `rdate_value`.
        let line = |p: &Property, value: Option<&str>| {
            Property {
                name: p.name.clone(),
                params: value
                    .map(|v| vec![("VALUE".to_owned(), vec![v.to_owned()])])
                    .unwrap_or_default(),
                value: p.value.trim().to_owned(),
            }
            .to_line()
        };
        let mut out = vec!["BEGIN:VTIMEZONE".to_owned(), format!("TZID:{tzid}")];
        if let Some(modified) = self
            .prop("LAST-MODIFIED")
            .filter(|p| is_utc_stamp(&p.value))
        {
            out.push(line(modified, None));
        }
        let mut observances = 0;
        for c in &self.children {
            if !matches!(c.name.as_str(), "STANDARD" | "DAYLIGHT") {
                continue;
            }
            observances += 1;
            let start = c.prop("DTSTART").filter(|p| is_local_stamp(&p.value))?;
            let from = c.prop("TZOFFSETFROM").filter(|p| is_offset(&p.value))?;
            let to = c.prop("TZOFFSETTO").filter(|p| is_offset(&p.value))?;
            out.push(format!("BEGIN:{}", c.name));
            out.extend([line(start, None), line(from, None), line(to, None)]);
            for p in &c.props {
                let (extra, value) = match p.name.as_str() {
                    "RRULE" => ("=;,+-", None),
                    "RDATE" => (",/+-", rdate_value(p)?),
                    _ => continue,
                };
                if !is_rule_text(&p.value.to_ascii_uppercase(), extra) {
                    return None;
                }
                out.push(line(p, value));
            }
            out.push(format!("END:{}", c.name));
        }
        out.push("END:VTIMEZONE".to_owned());
        let size: usize = out.iter().map(String::len).sum();
        (observances > 0 && size <= MAX_REPLY_TIMEZONE_BYTES).then(|| (tzid.to_owned(), out))
    }
}

/// `YYYYMMDDTHHMMSS`: an observance's DTSTART, a local date-time (§3.6.5).
fn is_local_stamp(v: &str) -> bool {
    let v = v.trim().as_bytes();
    v.len() == 15
        && v.iter().enumerate().all(|(i, b)| {
            if i == 8 {
                *b == b'T'
            } else {
                b.is_ascii_digit()
            }
        })
}

/// An observance's RDATE value type (§3.8.5.2), in the RFC's case, when
/// every value in its list has that form: `Some(None)` for date-times with
/// no VALUE (the default), `None` when the type is unknown or a value
/// doesn't fit it, so the zone isn't copied. Value types are
/// case-insensitive (§3.2): `period` is PERIOD.
fn rdate_value(p: &Property) -> Option<Option<&'static str>> {
    let stamp = |v: &str| is_local_stamp(v) || is_utc_stamp(v);
    let kind = match p.param("VALUE").map(str::trim) {
        None => None,
        Some(v) => Some(
            ["DATE-TIME", "DATE", "PERIOD"]
                .into_iter()
                .find(|t| v.eq_ignore_ascii_case(t))?,
        ),
    };
    let fits = |v: &str| match kind {
        None | Some("DATE-TIME") => stamp(v),
        Some("DATE") => v.len() == 8 && v.bytes().all(|b| b.is_ascii_digit()),
        _ => v
            .split_once('/')
            .is_some_and(|(start, rest)| stamp(start) && !rest.is_empty()),
    };
    p.value.trim().split(',').all(fits).then_some(kind)
}

/// `YYYYMMDDTHHMMSSZ`: a UTC date-time, as LAST-MODIFIED is (§3.8.7.3).
fn is_utc_stamp(v: &str) -> bool {
    let v = v.trim();
    v.strip_suffix('Z').is_some_and(is_local_stamp)
}

/// A UTC offset, `+HHMM` or `+HHMMSS` (§3.3.14), up to ±18:00: a zone's
/// oldest observance may hold a local mean time past ±14:00 (Manila was
/// -15:56 before 1844), and the zone is copied as the organizer wrote it,
/// but a wider one is no real zone, and many calendars' offset types stop
/// at ±18:00. Resolving event times keeps its own cap. `-0000` isn't
/// allowed.
fn is_offset(v: &str) -> bool {
    let v = v.trim().as_bytes();
    let (sign, digits) = match v.split_first() {
        Some((sign @ (b'+' | b'-'), digits)) => (*sign, digits),
        _ => return false,
    };
    let two = |i: usize| -> Option<u8> {
        let pair = digits.get(i..i + 2)?;
        pair.iter()
            .all(u8::is_ascii_digit)
            .then(|| (pair[0] - b'0') * 10 + (pair[1] - b'0'))
    };
    let parts = match digits.len() {
        4 => [two(0), two(2), Some(0)],
        6 => [two(0), two(2), two(4)],
        _ => return false,
    };
    let [Some(hours), Some(minutes), Some(seconds)] = parts else {
        return false;
    };
    (hours < 18 || (hours == 18 && minutes == 0 && seconds == 0))
        && minutes <= 59
        && seconds <= 59
        && !(sign == b'-' && hours == 0 && minutes == 0 && seconds == 0)
}

/// Only ASCII letters, digits and `extra`: what an RRULE (§3.3.10) or an
/// RDATE list of dates, date-times or periods (§3.3.9) is written with.
fn is_rule_text(v: &str, extra: &str) -> bool {
    let v = v.trim();
    !v.is_empty()
        && v.chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || extra.contains(c))
}

/// Reads the first VCALENDAR in `text` into its component tree. Unknown
/// components are kept (and count toward the limits) but nothing reads them.
pub(crate) fn read_calendar(bytes: &[u8]) -> Result<Component, CalendarError> {
    if bytes.len() > MAX_CALENDAR_BYTES {
        return Err(CalendarError::TooLarge);
    }
    let text = String::from_utf8_lossy(bytes);
    let mut stack: Vec<Component> = Vec::new();
    let mut events = 0usize;
    for line in lines::unfold(&text)? {
        let Some(prop) = lines::parse_line(&line) else {
            continue;
        };
        match prop.name.as_str() {
            "BEGIN" => {
                let name = prop.value.trim().to_ascii_uppercase();
                if stack.is_empty() && name != "VCALENDAR" {
                    // A calendar object starts with its VCALENDAR (§3.4).
                    return Err(CalendarError::NoCalendar);
                }
                if stack.len() >= MAX_CALENDAR_DEPTH {
                    return Err(CalendarError::TooDeep);
                }
                if name == "VEVENT" {
                    events += 1;
                    if events > MAX_CALENDAR_EVENTS {
                        return Err(CalendarError::TooManyEvents);
                    }
                }
                stack.push(Component {
                    name,
                    ..Component::default()
                });
            }
            "END" => {
                let name = prop.value.trim().to_ascii_uppercase();
                let done = stack.pop().ok_or(CalendarError::Unbalanced)?;
                if done.name != name {
                    return Err(CalendarError::Unbalanced);
                }
                match stack.last_mut() {
                    Some(parent) => parent.children.push(done),
                    // The first VCALENDAR is all we read.
                    None => return Ok(done),
                }
            }
            _ => {
                if let Some(current) = stack.last_mut() {
                    current.props.push(prop);
                }
            }
        }
    }
    if stack.is_empty() {
        Err(CalendarError::NoCalendar)
    } else {
        Err(CalendarError::Unbalanced)
    }
}

/// Reads the invite in a calendar object (RFC 5545). Its METHOD decides
/// what can be done with it; the iMIP part's `method` parameter must match
/// it (RFC 6047 §2.4), so it isn't read separately.
pub fn parse_invite(bytes: &[u8]) -> Result<Invite, CalendarError> {
    let cal = read_calendar(bytes)?;
    let method = Method::parse(cal.value("METHOD"));
    let events: Vec<&Component> = cal.children.iter().filter(|c| c.name == "VEVENT").collect();
    // The master event; failing that, the first changed occurrence.
    let (event, changed_occurrence) =
        match events.iter().find(|e| e.prop("RECURRENCE-ID").is_none()) {
            Some(master) => (*master, false),
            None => (*events.first().ok_or(CalendarError::NoEvent)?, true),
        };
    let uid = event
        .value("UID")
        .map(|u| lines::unescape_text(u).trim().to_owned())
        .filter(|u| !u.is_empty() && u.len() <= MAX_CALENDAR_UID_BYTES)
        .ok_or(CalendarError::NoUid)?;
    let timezones: Vec<&Component> = cal
        .children
        .iter()
        .filter(|c| c.name == "VTIMEZONE")
        .collect();
    let start_prop = event.prop("DTSTART");
    let start = start_prop.and_then(|p| event_time(p, &timezones));
    let end = match event.prop("DTEND") {
        Some(p) => event_time(p, &timezones),
        None => match (start_prop, event.value("DURATION")) {
            (Some(p), Some(d)) => {
                time::parse_duration(d.trim()).and_then(|dur| shifted_time(p, dur, &timezones))
            }
            _ => None,
        },
    };
    let recurrence_id = event.prop("RECURRENCE-ID");
    // The zone the reply's RECURRENCE-ID refers to, if it can be copied.
    let copied_zone = match recurrence_id.and_then(raw_time) {
        Some(RawTime::Local(_, Some(tzid))) => {
            find_timezone(&timezones, &tzid).and_then(Component::timezone_lines)
        }
        _ => None,
    };
    let recurrence_id_line = recurrence_id
        .and_then(|p| recurrence_line(p, copied_zone.as_ref().map(|(tzid, _)| tzid.as_str())));
    let timezone_lines = copied_zone.map(|(_, lines)| lines).unwrap_or_default();
    let text = |name: &str| {
        event
            .value(name)
            .map(lines::unescape_text)
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty())
    };
    Ok(Invite {
        method,
        uid,
        sequence: event
            .value("SEQUENCE")
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0),
        summary: text("SUMMARY"),
        location: text("LOCATION"),
        start,
        end,
        organizer: event.prop("ORGANIZER").and_then(participant),
        attendees: event
            .props
            .iter()
            .filter(|p| p.name == "ATTENDEE")
            .filter_map(participant)
            .collect(),
        recurrence: event.value("RRULE").and_then(rrule_freq),
        cancelled: event
            .value("STATUS")
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("CANCELLED")),
        changed_occurrence,
        has_recurrence_id: recurrence_id.is_some(),
        recurrence_id_line,
        occurrence_key: recurrence_id.and_then(occurrence_key),
        timezone_lines,
    })
}

/// The METHOD of a calendar object, if it can be read at all. Used to tell
/// our own REPLY in the outbox from anything else.
pub fn method_of(bytes: &[u8]) -> Option<Method> {
    read_calendar(bytes)
        .ok()
        .map(|cal| Method::parse(cal.value("METHOD")))
}

/// An address from a `mailto:` URI (RFC 6068), or `None` if it isn't one.
pub(crate) fn mailto_address(value: &str) -> Option<String> {
    let v = value.trim();
    let addr = v
        .get(..7)
        .filter(|scheme| scheme.eq_ignore_ascii_case("mailto:"))
        .and_then(|_| v.get(7..))?;
    // No query part, no list: one plain address.
    let addr = addr.split(['?', ',']).next()?.trim();
    let ok = addr.len() <= 254
        && addr
            .split_once('@')
            .is_some_and(|(l, d)| !l.is_empty() && !d.is_empty())
        // One '@' and nothing the reply's To, read as an address list,
        // would take as a second entry, a name, a group, a comment or a
        // quoted part: that list splits at ';' as well as ',' (#2587; RFC
        // 6068 §2: a mailto's `to` holds addr-specs). An international
        // address or an address literal is still one address and still
        // kept; only a literal (`[IPv6:...]`) may hold a ':'.
        && addr.matches('@').count() == 1
        && addr.split_once('@').is_some_and(|(l, d)| {
            !l.contains(':') && (!d.contains(':') || (d.starts_with('[') && d.ends_with(']')))
        })
        && !addr.chars().any(|c| {
            c.is_whitespace()
                || crate::address::hidden_in_address(c)
                || matches!(c, '<' | '>' | ';' | '"' | '(' | ')' | '\\')
        });
    ok.then(|| addr.to_owned())
}

fn participant(p: &Property) -> Option<Participant> {
    let (address, sent_by) = participant_address(p)?;
    Some(Participant {
        address,
        name: p
            .param("CN")
            .map(|n| n.trim().to_owned())
            .filter(|n| !n.is_empty()),
        partstat: PartStat::parse(p.param("PARTSTAT")),
        rsvp: p
            .param("RSVP")
            .is_some_and(|r| r.eq_ignore_ascii_case("TRUE")),
        sent_by,
    })
}

/// A participant's address and its `SENT-BY` address (RFC 5545 §3.2.18).
/// The URI is quoted there, but some clients leave it bare
/// (`SENT-BY=mailto:a@b.example:mailto:c@d.example`), and §3.2 lets no bare
/// value hold a `:`, so the line splits after `SENT-BY=mailto`, with the
/// rest left in the value: that is read as the `SENT-BY` address, a `:`, and
/// the participant's own URI. Only when both parts are addresses; any other
/// line keeps its value whole, and a `SENT-BY` that isn't a `mailto:` is
/// `None`.
fn participant_address(p: &Property) -> Option<(String, Option<String>)> {
    let sent_by = p.param("SENT-BY");
    if sent_by.is_some_and(|s| s.eq_ignore_ascii_case("mailto")) {
        let split = p.value.split_once(':').and_then(|(by, own)| {
            Some((
                mailto_address(own)?,
                mailto_address(&format!("mailto:{by}"))?,
            ))
        });
        if let Some((address, by)) = split {
            return Some((address, Some(by)));
        }
    }
    Some((mailto_address(&p.value)?, sent_by.and_then(mailto_address)))
}

fn rrule_freq(rule: &str) -> Option<String> {
    rule.split(';').find_map(|part| {
        let (k, v) = part.split_once('=')?;
        let v = v.trim().to_ascii_uppercase();
        let known = matches!(
            v.as_str(),
            "SECONDLY" | "MINUTELY" | "HOURLY" | "DAILY" | "WEEKLY" | "MONTHLY" | "YEARLY"
        );
        (k.trim().eq_ignore_ascii_case("FREQ") && known).then_some(v)
    })
}

/// The VTIMEZONE whose TZID is `tzid`, ignoring the leading `/` some
/// writers put on a globally unique one (§3.2.19).
fn find_timezone<'a>(timezones: &[&'a Component], tzid: &str) -> Option<&'a Component> {
    let bare = |id: &str| id.trim().trim_start_matches('/').trim().to_owned();
    let want = bare(tzid);
    timezones
        .iter()
        .find(|tz| tz.value("TZID").is_some_and(|id| bare(id) == want))
        .copied()
}

/// A TZID that names an IANA zone (`Europe/Berlin`, `America/Argentina/Salta`,
/// `UTC`), for the app's zone database. Outlook's Windows names
/// (`W. Europe Standard Time`) don't look like one.
fn looks_iana(tzid: &str) -> bool {
    let plain = matches!(tzid, "UTC" | "GMT" | "Etc/UTC" | "Etc/GMT");
    let path = tzid.contains('/')
        && tzid.len() <= 64
        && tzid.starts_with(|c: char| c.is_ascii_alphabetic())
        && tzid.split('/').all(|seg| {
            !seg.is_empty()
                && seg
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+'))
        });
    plain || path
}

/// The longest [`Invite::occurrence`].
pub const MAX_OCCURRENCE_KEY_BYTES: usize = 512;

/// The normalised form of a RECURRENCE-ID, so a key stays the same whatever
/// parameter order, case or folding the organizer's client used.
fn occurrence_key(p: &Property) -> Option<String> {
    let mut key = match raw_time(p)? {
        RawTime::Utc(t) => format!("{t}Z"),
        RawTime::Local(t, None) => t.to_string(),
        RawTime::Local(t, Some(tzid)) => format!("{t};TZID={tzid}"),
        RawTime::Day(d) => d.to_string(),
    };
    if let Some(range) = p.param("RANGE") {
        key.push_str(";RANGE=");
        key.push_str(&range.trim().to_ascii_uppercase());
    }
    (key.len() <= MAX_OCCURRENCE_KEY_BYTES && !key.chars().any(char::is_control)).then_some(key)
}

/// The reply's RECURRENCE-ID, built from what the invite's value says
/// rather than copied, so no parameter or text of the sender's goes out
/// with it (#2588). A local time whose zone the reply carries names it by
/// `copied_tzid`, exactly as the copied VTIMEZONE does. Otherwise the TZID
/// goes out as the invite gave it, with no VTIMEZONE: the message describes
/// no zone (as with a TZID that names an IANA zone), or one that can't be
/// copied whole. The reply goes back to the organizer, whose own calendar
/// defined that TZID, so it names the same occurrence; a time worked out
/// here from a zone that couldn't be copied could name another one. That
/// TZID is the organizer's own text, and [`MAX_OCCURRENCE_KEY_BYTES`]
/// bounds it: past that the invite can't be answered at all.
///
/// A deviation, chosen on purpose (#2606 review): RFC 5545 §3.2.19 asks
/// for a VTIMEZONE for every TZID that isn't a globally unique id.
/// Refusing the reply would lose the user's answer, and a UTC time can
/// name another occurrence at a DST change; the organizer's calendar
/// resolves its own TZID. This is left only for zones that are missing or
/// that [`Component::timezone_lines`] refuses to copy.
fn recurrence_line(p: &Property, copied_tzid: Option<&str>) -> Option<String> {
    let stamp = |t: LocalDateTime| {
        format!(
            "{:04}{:02}{:02}T{:02}{:02}{:02}",
            t.date.year, t.date.month, t.date.day, t.hour, t.minute, t.second
        )
    };
    let mut params = Vec::new();
    let value = match raw_time(p)? {
        RawTime::Utc(t) => format!("{}Z", stamp(t)),
        RawTime::Day(d) => {
            params.push(("VALUE".to_owned(), vec!["DATE".to_owned()]));
            format!("{:04}{:02}{:02}", d.year, d.month, d.day)
        }
        RawTime::Local(t, None) => stamp(t),
        RawTime::Local(t, Some(tzid)) => {
            // Not copied: the TZID as written, a leading `/` and all.
            let tzid = copied_tzid
                .or_else(|| p.param("TZID").map(str::trim))
                .map_or(tzid, str::to_owned);
            params.push(("TZID".to_owned(), vec![tzid]));
            stamp(t)
        }
    };
    if p.param("RANGE")
        .is_some_and(|r| r.trim().eq_ignore_ascii_case("THISANDFUTURE"))
    {
        params.push(("RANGE".to_owned(), vec!["THISANDFUTURE".to_owned()]));
    }
    Some(
        Property {
            name: "RECURRENCE-ID".to_owned(),
            params,
            value,
        }
        .to_line(),
    )
}

/// What a DTSTART, DTEND or RECURRENCE-ID value says.
enum RawTime {
    Utc(LocalDateTime),
    Local(LocalDateTime, Option<String>),
    Day(Date),
}

fn raw_time(p: &Property) -> Option<RawTime> {
    let value = p.value.trim();
    let is_date = p
        .param("VALUE")
        .is_some_and(|v| v.eq_ignore_ascii_case("DATE"))
        || value.len() == 8;
    if is_date {
        return Date::parse(value).map(RawTime::Day);
    }
    if let Some(utc) = value.strip_suffix(['Z', 'z']) {
        return LocalDateTime::parse(utc).map(RawTime::Utc);
    }
    let local = LocalDateTime::parse(value)?;
    // Some writers put a leading `/` on a globally unique TZID (§3.2.19).
    let tzid = p
        .param("TZID")
        .map(|t| t.trim().trim_start_matches('/').to_owned())
        .filter(|t| !t.is_empty());
    Some(RawTime::Local(local, tzid))
}

fn resolve(raw: RawTime, timezones: &[&Component]) -> EventTime {
    match raw {
        RawTime::Utc(t) => EventTime::Utc { epoch: t.seconds() },
        RawTime::Day(d) => EventTime::AllDay {
            date: d.to_string(),
        },
        RawTime::Local(t, None) => EventTime::Floating {
            local: t.to_string(),
        },
        RawTime::Local(t, Some(tzid)) => {
            if !looks_iana(&tzid) {
                let offset = find_timezone(timezones, &tzid).and_then(|tz| tz::offset_at(tz, t));
                if let Some(seconds) = offset {
                    return EventTime::Offset {
                        local: t.to_string(),
                        offset_minutes: seconds / 60,
                        label: tzid,
                    };
                }
            }
            EventTime::Zoned {
                local: t.to_string(),
                tzid,
            }
        }
    }
}

fn event_time(p: &Property, timezones: &[&Component]) -> Option<EventTime> {
    raw_time(p).map(|raw| resolve(raw, timezones))
}

/// The start `p` moved on by `dur` (RFC 5545 §3.3.6): the days on the wall
/// clock, then the hours, minutes and seconds in exact time, so a DST change
/// in the zone's VTIMEZONE moves the end's wall-clock time. A zone the
/// message doesn't describe is left to the app's zone database, and the
/// exact part is added on the wall clock there.
fn shifted_time(p: &Property, dur: time::Duration, timezones: &[&Component]) -> Option<EventTime> {
    let wall =
        |t: LocalDateTime, secs: i64| LocalDateTime::from_seconds(t.seconds().checked_add(secs)?);
    let raw = match raw_time(p)? {
        RawTime::Utc(t) => RawTime::Utc(wall(
            t,
            dur.days.checked_mul(time::DAY)?.checked_add(dur.seconds)?,
        )?),
        RawTime::Local(t, tzid) => {
            let day_moved = wall(t, dur.days.checked_mul(time::DAY)?)?;
            let naive = wall(day_moved, dur.seconds)?;
            let zone = tzid.as_deref().and_then(|id| find_timezone(timezones, id));
            let end = match zone {
                Some(tz) if dur.seconds != 0 => {
                    match (tz::offset_at(tz, day_moved), tz::offset_at(tz, naive)) {
                        (Some(before), Some(after)) => wall(naive, i64::from(after - before))?,
                        _ => naive,
                    }
                }
                _ => naive,
            };
            RawTime::Local(end, tzid)
        }
        RawTime::Day(d) => RawTime::Day(Date::from_days(
            d.days()
                .checked_add(dur.days)?
                .checked_add(dur.seconds.div_euclid(time::DAY))?,
        )?),
    };
    Some(resolve(raw, timezones))
}

#[cfg(test)]
mod tests;
