//! Reading one `.eml` file: one message, its bytes as given.

use std::io::{self, Read};

use super::{
    field_values, header_block, header_flags, FileMessage, Item, MailFlags, MAX_MESSAGE_BYTES,
};

/// Reads the message in `input`: [`Item::TooLarge`] past the limit (the
/// rest isn't read), [`Item::NotMail`] without a header block (an empty file
/// included). Dated by its first `Received:` field, else its `Date:`, else
/// not at all (the server then uses the time it gets it); marked read. A
/// leading mbox `From ` line, which some programs write when they save one
/// message, is left out: it is the mbox envelope, not part of the message
/// (RFC 4155 §2).
pub(crate) fn read_eml(input: &mut dyn Read) -> io::Result<Item> {
    let mut raw = Vec::new();
    let limit = u64::try_from(MAX_MESSAGE_BYTES)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    input.take(limit).read_to_end(&mut raw)?;
    if raw.len() > MAX_MESSAGE_BYTES {
        return Ok(Item::TooLarge);
    }
    // A UTF-8 byte order mark some Windows tools write is no part of the
    // message (RFC 5322 §2.2: a header starts with a field name).
    if raw.starts_with(b"\xEF\xBB\xBF") {
        raw.drain(..3);
    }
    drop_envelope(&mut raw);
    let Some(found) = header_flags(&raw) else {
        return Ok(Item::NotMail);
    };
    let date = header_block(&raw).and_then(eml_date);
    Ok(Item::Message(FileMessage {
        raw,
        flags: MailFlags {
            seen: true,
            ..MailFlags::default()
        },
        date,
        message_id: found.message_id,
        bare_id: found.bare_id,
    }))
}

/// Removes a first line that is an mbox separator, its line end included.
fn drop_envelope(raw: &mut Vec<u8>) {
    if !raw.starts_with(b"From ") {
        return;
    }
    let Some(end) = raw.iter().position(|&b| b == b'\n') else {
        return;
    };
    let line = raw.get(..end).unwrap_or_default();
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    if super::mbox::separator(line).is_some() {
        raw.drain(..=end);
    }
}

/// The date of the first `Received:` field (after its last `;`, RFC 5321
/// §4.4), else of `Date:` (RFC 5322 §3.6.1).
fn eml_date(header: &[u8]) -> Option<i64> {
    let received = field_values(header, b"Received").into_iter().next();
    received
        .and_then(|v| {
            let at = v.iter().rposition(|&b| b == b';')?;
            parse_date(v.get(at.saturating_add(1)..)?)
        })
        .or_else(|| {
            field_values(header, b"Date")
                .into_iter()
                .next()
                .and_then(|v| parse_date(&v))
        })
}

/// An RFC 5322 date (§3.3) as Unix seconds, read by the MIME parser from a
/// header block holding only that field.
pub(crate) fn parse_date(value: &[u8]) -> Option<i64> {
    let mut block = b"Date: ".to_vec();
    block.extend(value.iter().map(|&b| {
        if matches!(b, b'\r' | b'\n' | 0) {
            b' '
        } else {
            b
        }
    }));
    block.extend_from_slice(b"\r\n\r\n");
    mailcrane_mime::parse_message(&block).ok()?.date
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(bytes: &[u8]) -> Item {
        read_eml(&mut &bytes[..]).unwrap_or(Item::NotMail)
    }

    #[test]
    fn dated_by_the_first_received_field_else_date() {
        let both = b"Received: from a.example.net by b.example.org;\r\n Tue, 2 Jan 2024 10:00:00 +0000\r\nReceived: from c by d; Mon, 1 Jan 2024 10:00:00 +0000\r\nDate: Sun, 31 Dec 2023 10:00:00 +0000\r\n\r\nbody\r\n";
        match read(both) {
            Item::Message(m) => {
                assert_eq!(m.date, Some(1_704_189_600));
                assert!(m.flags.seen && !m.flags.answered && !m.flags.flagged);
                assert_eq!(m.raw, both);
            }
            _ => panic!("not read"),
        }
        let date_only = b"Date: Mon, 1 Jan 2024 10:00:00 +0000\r\n\r\nbody\r\n";
        assert!(matches!(read(date_only), Item::Message(m) if m.date == Some(1_704_103_200)));
        let neither = b"Subject: x\r\n\r\nbody\r\n";
        assert!(matches!(read(neither), Item::Message(m) if m.date.is_none()));
    }

    #[test]
    fn a_leading_mbox_from_line_is_left_out() {
        let saved = b"From - Mon Jan  1 10:00:00 2024\r\nSubject: x\r\n\r\nbody\r\n";
        assert!(matches!(read(saved), Item::Message(m) if m.raw == b"Subject: x\r\n\r\nbody\r\n"));
        // Not a separator: then it isn't mail either, and nothing is cut.
        assert!(matches!(read(b"From me to you\r\n\r\nbody"), Item::NotMail));
        // A UTF-8 byte order mark before the header is left out (#3131 review).
        assert!(
            matches!(read(b"\xEF\xBB\xBFSubject: x\r\n\r\nbody\r\n"), Item::Message(m) if m.raw == b"Subject: x\r\n\r\nbody\r\n")
        );
    }

    #[test]
    fn not_mail_and_too_large() {
        assert!(matches!(read(b""), Item::NotMail));
        assert!(matches!(
            read(b"\xff\xd8\xff\xe0\x00\x10JFIF"),
            Item::NotMail
        ));
        let mut big = b"Subject: x\r\n\r\n".to_vec();
        big.resize(MAX_MESSAGE_BYTES + 1, b'a');
        assert!(matches!(read(&big), Item::TooLarge));
    }
}
