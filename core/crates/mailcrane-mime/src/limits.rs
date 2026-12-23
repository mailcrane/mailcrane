//! Limits on what [`crate::parse_message`] accepts. Going over a limit is an
//! error; nothing is silently cut off.

/// Largest input accepted: 50 MiB.
pub const MAX_INPUT_BYTES: usize = 50 * 1024 * 1024;

/// Deepest nesting of multiparts and `message/rfc822` parts below the
/// top-level message.
pub const MAX_DEPTH: usize = 20;

/// Most MIME parts (multipart containers included) in one input.
pub const MAX_PARTS: usize = 1000;

/// At most this many Received and Authentication-Results headers are kept,
/// topmost first.
pub const MAX_TRACE_HEADERS: usize = 64;

/// Largest calendar object (`text/calendar` part or `.ics` file) read for an
/// invite (#263): 1 MiB. A real invite is a few KiB.
pub const MAX_CALENDAR_BYTES: usize = 1024 * 1024;

/// Longest unfolded content line in a calendar object, in octets.
pub const MAX_CALENDAR_LINE_BYTES: usize = 10_000;

/// Most content lines in one calendar object.
pub const MAX_CALENDAR_PROPERTIES: usize = 5_000;

/// Deepest nesting of components (`VCALENDAR` > `VTIMEZONE` > `DAYLIGHT` is
/// three).
pub const MAX_CALENDAR_DEPTH: usize = 4;

/// Most `VEVENT`s in one calendar object.
pub const MAX_CALENDAR_EVENTS: usize = 50;

/// Longest `UID` kept, in octets; a longer one makes the invite unreadable.
pub const MAX_CALENDAR_UID_BYTES: usize = 1024;

/// Most of a sender's `VTIMEZONE` copied into a reply, in octets of content
/// lines (#2588). A zone's rules are a few hundred; one with its whole
/// history, a few KiB. Observances past it are left out.
pub const MAX_REPLY_TIMEZONE_BYTES: usize = 16 * 1024;

/// The longest subject or sender name shown on one line, in chars (RFC 5322
/// §2.1.1's line limit): the apps get no more, and
/// [`crate::line_shows_nothing`] looks no further.
pub const MAX_SHOWN_CHARS: usize = 998;
