//! Reading an mbox file (RFC 4155) one message at a time.
//!
//! A message starts at a `From ` line followed by a sender and a plausible
//! asctime date (the "From_ line"); a body line that merely starts with
//! `From ` is not a separator. Both quoting styles are read: mboxo, where a
//! body `From ` line was written as `>From ` and can't be told from a real
//! `>From ` (left as it is), and mboxrd, where every `>*From ` line got one
//! more `>` (one is taken off again). The style is decided once, from the
//! first separator: the `From MAILER-DAEMON` separators this app's export
//! writes mean mboxrd, anything else mboxo. Deciding later, on a `>>From `
//! line, would read the messages before it one way and those after it the
//! other, and in an mboxo file such a line is just text. An mboxrd file from
//! elsewhere is read as mboxo, which leaves one `>` too many on a quoted line
//! and changes nothing else. Memory is bounded by one message: a longer one
//! is skipped without keeping its bytes.

use std::io::{self, BufRead};

use super::{header_flags, Item, MAX_MESSAGE_BYTES};

/// The longest line still looked at as a possible separator. Real ones
/// are under 100 bytes.
const MAX_SEPARATOR_BYTES: usize = 1024;

/// What a separator line says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Separator {
    /// The date, Unix seconds, if it is a real time.
    pub(crate) date: Option<i64>,
    /// The sender is `MAILER-DAEMON`, as in this app's mboxrd export.
    pub(crate) daemon: bool,
}

/// Reads messages from an mbox stream.
pub(crate) struct MboxReader<R> {
    input: R,
    /// The first line has been read.
    started: bool,
    /// The input is used up, or not mail.
    done: bool,
    /// The separator that starts the next message.
    pending: Option<Separator>,
    /// The file is mboxrd.
    rd: bool,
}

impl<R: BufRead> MboxReader<R> {
    pub(crate) fn new(input: R) -> Self {
        Self {
            input,
            started: false,
            done: false,
            pending: None,
            rd: false,
        }
    }

    /// The input, to ask how much of it was read.
    pub(crate) fn input(&self) -> &R {
        &self.input
    }

    /// The next message, or `None` at the end. A file whose first line
    /// isn't a separator (an empty file included) gives one
    /// [`Item::NotMail`] and then ends.
    pub(crate) fn next_item(&mut self) -> io::Result<Option<Item>> {
        if self.done {
            return Ok(None);
        }
        if !self.started {
            self.started = true;
            let mut line = Vec::new();
            let len = read_line(&mut self.input, &mut line, MAX_SEPARATOR_BYTES)?;
            match (len <= MAX_SEPARATOR_BYTES)
                .then(|| separator(&line))
                .flatten()
            {
                Some(sep) => {
                    // Only this app's export counts as mboxrd: an mboxrd
                    // file from another program is read as mboxo, so its
                    // quoted `>From ` lines keep one `>` too many (#3132).
                    self.rd = sep.daemon;
                    self.pending = Some(sep);
                }
                None => {
                    self.done = true;
                    return Ok(Some(Item::NotMail));
                }
            }
        }
        let Some(sep) = self.pending.take() else {
            self.done = true;
            return Ok(None);
        };
        let mut message = Vec::new();
        let mut oversized = false;
        loop {
            let start = message.len();
            let keep = if oversized {
                MAX_SEPARATOR_BYTES
            } else {
                MAX_MESSAGE_BYTES
                    .saturating_add(1)
                    .saturating_sub(start)
                    .max(MAX_SEPARATOR_BYTES)
            };
            let len = read_line(&mut self.input, &mut message, keep)?;
            if len == 0 {
                self.done = true;
                break;
            }
            let line = message.get(start..).unwrap_or_default();
            if len <= MAX_SEPARATOR_BYTES {
                if let Some(next) = separator(line) {
                    self.pending = Some(next);
                    message.truncate(start);
                    break;
                }
            }
            if oversized || len > keep || message.len() > MAX_MESSAGE_BYTES {
                // Only the start of each line is still needed, to find the
                // next separator.
                oversized = true;
                message.clear();
            }
        }
        if oversized {
            return Ok(Some(Item::TooLarge));
        }
        // The blank line before a separator, and at the end, is the
        // separator's (RFC 4155 §2).
        if message.ends_with(b"\r\n\r\n") {
            message.truncate(message.len().saturating_sub(2));
        } else if message.ends_with(b"\n\n") {
            message.truncate(message.len().saturating_sub(1));
        }
        if self.rd {
            unquote_rd(&mut message);
        }
        Ok(Some(match header_flags(&message) {
            Some(found) => Item::Message(super::FileMessage {
                raw: message,
                flags: found.flags,
                date: sep.date,
                message_id: found.message_id,
            }),
            None => Item::NotMail,
        }))
    }
}

/// Appends the next line, its line end included, to `out`, keeping at most
/// `keep` of its bytes. Returns the whole line's length: 0 at the end.
fn read_line<R: BufRead>(input: &mut R, out: &mut Vec<u8>, keep: usize) -> io::Result<usize> {
    let mut len = 0usize;
    loop {
        let (used, end) = {
            let buf = match input.fill_buf() {
                Ok(buf) => buf,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            if buf.is_empty() {
                return Ok(len);
            }
            let (used, end) = match buf.iter().position(|&b| b == b'\n') {
                Some(i) => (i.saturating_add(1), true),
                None => (buf.len(), false),
            };
            let room = keep.saturating_sub(len);
            out.extend_from_slice(buf.get(..used.min(room)).unwrap_or_default());
            (used, end)
        };
        input.consume(used);
        len = len.saturating_add(used);
        if end {
            return Ok(len);
        }
    }
}

/// The line without its line end.
fn trim_end(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

/// Whether `line` starts with one or more `>` and then `From `.
fn quoted_from(line: &[u8]) -> Option<usize> {
    let quotes = line.iter().take_while(|&&b| b == b'>').count();
    (quotes > 0 && line.get(quotes..)?.starts_with(b"From ")).then_some(quotes)
}

/// Takes one `>` off every `>*From ` line (mboxrd, RFC 4155 §2 notes).
fn unquote_rd(message: &mut Vec<u8>) {
    let mut out = 0usize;
    let mut at_line_start = true;
    let mut i = 0usize;
    while let Some(&b) = message.get(i) {
        if at_line_start && message.get(i..).and_then(quoted_from).is_some() {
            // Skip this `>`.
            i = i.saturating_add(1);
            at_line_start = false;
            continue;
        }
        if let Some(slot) = message.get_mut(out) {
            *slot = b;
        }
        out = out.saturating_add(1);
        i = i.saturating_add(1);
        at_line_start = b == b'\n';
    }
    message.truncate(out);
}

const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// `line` as a separator: `From <sender> <asctime date>` (RFC 4155 §2), the
/// date as `ctime` writes it (`Mon Jan  1 10:00:00 2024`), with or without
/// seconds and with a time zone before or after the year. `None` when the
/// date isn't there or isn't plausible.
pub(crate) fn separator(line: &[u8]) -> Option<Separator> {
    let text = std::str::from_utf8(trim_end(line).strip_prefix(b"From ")?).ok()?;
    let tokens: Vec<&str> = text.split_ascii_whitespace().collect();
    let sender = tokens.first()?;
    // The sender may have spaces in it: the date starts at the first
    // weekday followed by a month.
    let at = (1..tokens.len()).find(|&i| {
        tokens.get(i).is_some_and(|t| WEEKDAYS.contains(t))
            && tokens
                .get(i.saturating_add(1))
                .is_some_and(|t| MONTHS.contains(t))
    })?;
    let rest = tokens.get(at.saturating_add(1)..)?;
    let month = MONTHS.iter().position(|m| Some(m) == rest.first())?;
    let day = number(rest.get(1)?, 1, 2)?;
    let mut time = rest.get(2)?.split(':');
    let hour = number(time.next()?, 1, 2)?;
    let minute = number(time.next()?, 2, 2)?;
    let second = match time.next() {
        Some(s) => number(s, 2, 2)?,
        None => 0,
    };
    if time.next().is_some() {
        return None;
    }
    // The year, with an optional zone on either side; nothing after.
    let (year, zone) = match rest.get(3..)? {
        [year] => (number(year, 4, 4)?, None),
        [a, b] => match (number(a, 4, 4), number(b, 4, 4)) {
            (Some(year), None) => (year, Some(*b)),
            (None, Some(year)) => (year, Some(*a)),
            _ => return None,
        },
        _ => return None,
    };
    let offset = match zone {
        None => Some(0),
        Some(zone) => zone_offset(zone),
    };
    let month = i64::try_from(month).ok()?.checked_add(1)?;
    if !(1..=days_in_month(year, month)).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let date = days_from_civil(year, month, day)
        .and_then(|d| d.checked_mul(86_400))
        .and_then(|s| s.checked_add(hour * 3600 + minute * 60 + second))
        .and_then(|s| s.checked_sub(offset?));
    Some(Separator {
        date,
        daemon: *sender == "MAILER-DAEMON",
    })
}

/// `text` as a number of `min` to `max` ASCII digits.
fn number(text: &str, min: usize, max: usize) -> Option<i64> {
    if !(min..=max).contains(&text.len()) || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// A zone's offset east of UTC in seconds: `+hhmm`/`-hhmm`, or a name
/// (`UTC`, `GMT`, `PST`, ...), which is taken as UTC: the separator date
/// only matters to the minute for display, and names are ambiguous.
fn zone_offset(zone: &str) -> Option<i64> {
    let sign = match zone.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        b if b.is_ascii_alphabetic()
            && zone.len() <= 5
            && zone.bytes().all(|b| b.is_ascii_alphabetic()) =>
        {
            return Some(0)
        }
        _ => return None,
    };
    let hhmm = number(zone.get(1..)?, 4, 4)?;
    let (h, m) = (hhmm / 100, hhmm % 100);
    (h <= 23 && m <= 59).then_some(sign * (h * 3600 + m * 60))
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 (Howard Hinnant's days-from-civil), checked.
fn days_from_civil(year: i64, month: i64, day: i64) -> Option<i64> {
    let y = if month <= 2 {
        year.checked_sub(1)?
    } else {
        year
    };
    let era = y.div_euclid(400);
    let yoe = y.checked_sub(era.checked_mul(400)?)?;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe
        .checked_mul(365)?
        .checked_add(yoe / 4)?
        .checked_sub(yoe / 100)?
        .checked_add(doy)?;
    era.checked_mul(146_097)?
        .checked_add(doe)?
        .checked_sub(719_468)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(file: &[u8]) -> Vec<Item> {
        let mut reader = MboxReader::new(file);
        let mut out = Vec::new();
        while let Ok(Some(item)) = reader.next_item() {
            out.push(item);
        }
        out
    }

    fn raw(item: &Item) -> &[u8] {
        match item {
            Item::Message(m) => &m.raw,
            _ => b"<not a message>",
        }
    }

    #[test]
    fn separators_need_a_sender_and_a_plausible_date() {
        let date = |l: &str| separator(l.as_bytes()).map(|s| s.date);
        // 2024-01-01 10:00:00 UTC.
        assert_eq!(
            date("From alice@example.org Mon Jan  1 10:00:00 2024\n"),
            Some(Some(1_704_103_200))
        );
        assert_eq!(
            date("From - Mon Jan 01 10:00:00 2024\r\n"),
            Some(Some(1_704_103_200))
        );
        assert_eq!(
            date("From x Mon Jan  1 10:00 2024"),
            Some(Some(1_704_103_200))
        );
        assert_eq!(
            date("From x Mon Jan  1 12:00:00 +0200 2024"),
            Some(Some(1_704_103_200))
        );
        assert_eq!(
            date("From x Mon Jan  1 10:00:00 2024 UTC"),
            Some(Some(1_704_103_200))
        );
        assert_eq!(
            date("From Alice Example <a@example.org> Mon Jan  1 10:00:00 2024"),
            Some(Some(1_704_103_200))
        );
        // A date before 1970 is still a separator; the date is kept as is.
        assert_eq!(date("From x Wed Dec 31 23:59:59 1969"), Some(Some(-1)));
        // Not separators: a body line, no date, a bad date, no sender.
        assert_eq!(date("From me to you, with love\n"), None);
        assert_eq!(date("From x\n"), None);
        assert_eq!(date("From x Mon Feb 30 10:00:00 2024"), None);
        assert_eq!(date("From x Mon Jan  1 25:00:00 2024"), None);
        assert_eq!(date("From x Mon Jan  1 10:00:00 24"), None);
        assert_eq!(date("From Mon Jan  1 10:00:00 2024"), None);
        assert_eq!(date(">From x Mon Jan  1 10:00:00 2024"), None);
        assert_eq!(date("from x Mon Jan  1 10:00:00 2024"), None);
        assert!(separator(b"From MAILER-DAEMON Mon Jan  1 10:00:00 2024").is_some_and(|s| s.daemon));
    }

    #[test]
    fn mboxo_keeps_quoted_from_lines_and_mboxrd_unquotes_them() {
        let mboxo =
            b"From x Mon Jan  1 10:00:00 2024\nSubject: a\n\n>From here\nFrom me to you\n\n";
        let found = items(mboxo);
        assert_eq!(found.len(), 1);
        assert_eq!(
            raw(&found[0]),
            b"Subject: a\n\n>From here\nFrom me to you\n"
        );

        // A `>>From ` line doesn't make the file mboxrd: in mboxo it is text,
        // and later messages would be read differently from earlier ones.
        let two = b"From x Mon Jan  1 10:00:00 2024\nSubject: a\n\n>From you\n\nFrom y Tue Jan  2 10:00:00 2024\nSubject: b\n\n>>From me\n>From you\n\n";
        let found = items(two);
        assert_eq!(raw(&found[0]), b"Subject: a\n\n>From you\n");
        assert_eq!(raw(&found[1]), b"Subject: b\n\n>>From me\n>From you\n");

        // This app's export is mboxrd.
        let export = b"From MAILER-DAEMON Mon Jan  1 10:00:00 2024\nSubject: a\n\n>From you\n\n";
        assert_eq!(raw(&items(export)[0]), b"Subject: a\n\nFrom you\n");
    }

    #[test]
    fn crlf_files_and_a_missing_last_newline_are_read() {
        let file = b"From x Mon Jan  1 10:00:00 2024\r\nSubject: a\r\n\r\nbody\r\n\r\nFrom y Tue Jan  2 10:00:00 2024\r\nSubject: b\r\n\r\nlast";
        let found = items(file);
        assert_eq!(found.len(), 2);
        assert_eq!(raw(&found[0]), b"Subject: a\r\n\r\nbody\r\n");
        assert_eq!(raw(&found[1]), b"Subject: b\r\n\r\nlast");
    }

    #[test]
    fn a_file_that_is_not_mail_says_so_once() {
        assert!(matches!(items(b"").as_slice(), [Item::NotMail]));
        assert!(matches!(
            items(b"\xff\xd8\xff\xe0\x00\x10JFIF\x00").as_slice(),
            [Item::NotMail]
        ));
        assert!(matches!(
            items(b"From me to you\nSubject: a\n\n").as_slice(),
            [Item::NotMail]
        ));
        // A separator with no header block after it.
        assert!(matches!(
            items(b"From x Mon Jan  1 10:00:00 2024\nnot a header\n").as_slice(),
            [Item::NotMail]
        ));
    }

    #[test]
    fn a_message_over_the_limit_is_skipped_and_the_next_one_read() {
        let mut file = b"From x Mon Jan  1 10:00:00 2024\nSubject: big\n\n".to_vec();
        let line = vec![b'a'; 1024 * 1024];
        while file.len() <= MAX_MESSAGE_BYTES {
            file.extend_from_slice(&line);
            file.push(b'\n');
        }
        file.extend_from_slice(b"\nFrom y Tue Jan  2 10:00:00 2024\nSubject: small\n\nok\n");
        let found = items(&file);
        assert_eq!(found.len(), 2);
        assert!(matches!(found[0], Item::TooLarge));
        assert_eq!(raw(&found[1]), b"Subject: small\n\nok\n");
    }

    #[test]
    fn one_line_over_the_limit_is_skipped_too() {
        let mut file = b"From x Mon Jan  1 10:00:00 2024\nSubject: big\n\n".to_vec();
        file.resize(file.len() + MAX_MESSAGE_BYTES + 10, b'a');
        file.extend_from_slice(b"\nFrom y Tue Jan  2 10:00:00 2024\nSubject: small\n\n");
        let found = items(&file);
        assert!(matches!(
            found.as_slice(),
            [Item::TooLarge, Item::Message(_)]
        ));
    }
}
