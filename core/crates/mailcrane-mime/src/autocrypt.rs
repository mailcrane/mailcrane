//! The header fields Autocrypt Level 1 reads from a received message (#528): the sender, the
//! date, the recipients, whether it's a report, and the raw `Autocrypt` and `Autocrypt-Gossip`
//! values. Parsing those values is `mailcrane_pgp::parse_autocrypt`'s job, and what they change is
//! `mailcrane-core`'s.

use std::fmt;

use crate::model::Address;
use crate::{headers, parse_limited, MimeError};

/// At most this many `Autocrypt` values are kept, the first ones. Only one valid value counts, but
/// invalid ones (a relay's, or one for another address) don't void it (Level 1 "Updating Autocrypt
/// Peer State"), so the core parses each. Past this many, [`AutocryptFields::more_autocrypt`] is
/// set and none counts.
pub const MAX_AUTOCRYPT_VALUES: usize = 8;

/// At most this many `Autocrypt-Gossip` values are kept, the first ones: one per recipient, and
/// an encrypted message never names more than the sender encrypts to.
pub const MAX_GOSSIP_VALUES: usize = 100;

/// What Autocrypt reads from a message's top-level header.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct AutocryptFields {
    /// `From`.
    pub from: Vec<Address>,
    /// `To`.
    pub to: Vec<Address>,
    /// `Cc`.
    pub cc: Vec<Address>,
    /// `Date`, Unix seconds.
    pub date: Option<i64>,
    /// Whether the top-level type is `multipart/report` (a bounce or a read receipt): Level 1
    /// "Updating Autocrypt Peer State" leaves peer state alone for those.
    pub is_report: bool,
    /// The `Autocrypt` values, at most [`MAX_AUTOCRYPT_VALUES`].
    pub autocrypt: Vec<String>,
    /// Whether there were more `Autocrypt` values than [`MAX_AUTOCRYPT_VALUES`].
    pub more_autocrypt: bool,
    /// The `Autocrypt-Gossip` values, at most [`MAX_GOSSIP_VALUES`]. They count only in a
    /// decrypted entity (Level 1 "Key Gossip").
    pub gossip: Vec<String>,
}

impl fmt::Debug for AutocryptFields {
    // Addresses and keys are personal data: only counts reach a log.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AutocryptFields")
            .field("from", &self.from.len())
            .field("to", &self.to.len())
            .field("cc", &self.cc.len())
            .field("date", &self.date)
            .field("is_report", &self.is_report)
            .field("autocrypt", &self.autocrypt.len())
            .field("more_autocrypt", &self.more_autocrypt)
            .field("gossip", &self.gossip.len())
            .finish()
    }
}

/// The fields of `raw`'s top-level header Autocrypt reads: a whole message, or a decrypted MIME
/// entity (its own header, for `Autocrypt-Gossip`). The limits in [`crate::limits`] apply as for
/// [`crate::parse_message`]. Only the header block is parsed, so a large body costs nothing.
pub fn autocrypt_fields(raw: &[u8]) -> Result<AutocryptFields, MimeError> {
    let message = parse_limited(header_block(raw))?;
    let root = message.root();
    let values = |name: &str, max: usize| -> Vec<String> {
        root.headers()
            .iter()
            .filter(|h| h.name().as_str().eq_ignore_ascii_case(name))
            .filter_map(|h| headers::raw_value(h.raw_value()))
            .take(max)
            .collect()
    };
    let is_report = root.content_type().is_some_and(|ct| {
        ct.ctype().eq_ignore_ascii_case("multipart")
            && ct
                .subtype()
                .is_some_and(|sub| sub.eq_ignore_ascii_case("report"))
    });
    let mut autocrypt = values("Autocrypt", MAX_AUTOCRYPT_VALUES.saturating_add(1));
    let more_autocrypt = autocrypt.len() > MAX_AUTOCRYPT_VALUES;
    autocrypt.truncate(MAX_AUTOCRYPT_VALUES);
    Ok(AutocryptFields {
        from: headers::addresses(root.from()),
        to: headers::addresses(root.to()),
        cc: headers::addresses(root.cc()),
        date: root.date().map(|d| d.to_timestamp()),
        is_report,
        autocrypt,
        more_autocrypt,
        gossip: values("Autocrypt-Gossip", MAX_GOSSIP_VALUES),
    })
}

/// `raw` up to and including the blank line that ends its header (RFC 5322 §2.1), or all of it
/// when there's none.
pub(crate) fn header_block(raw: &[u8]) -> &[u8] {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| i + 4)
        .into_iter()
        .chain(raw.windows(2).position(|w| w == b"\n\n").map(|i| i + 2))
        .min();
    end.and_then(|e| raw.get(..e)).unwrap_or(raw)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;

    #[test]
    fn reads_every_autocrypt_field() {
        let raw = b"From: Alice <alice@example.org>\r\n\
To: bob@example.org\r\n\
Cc: carol@example.org\r\n\
Date: Mon, 1 Jun 2026 10:00:00 +0000\r\n\
Autocrypt: addr=alice@example.org; keydata=\r\n AAAA\r\n BBBB\r\n\
Autocrypt-Gossip: addr=bob@example.org; keydata=CCCC\r\n\
Content-Type: text/plain\r\n\r\nhi\r\n";
        let f = autocrypt_fields(raw).unwrap();
        assert_eq!(f.from[0].email, "alice@example.org");
        assert_eq!(f.to[0].email, "bob@example.org");
        assert_eq!(f.cc[0].email, "carol@example.org");
        assert_eq!(f.date, Some(1_780_308_000));
        assert!(!f.is_report);
        assert_eq!(f.autocrypt.len(), 1);
        assert!(f.autocrypt[0].contains("AAAA") && f.autocrypt[0].contains("BBBB"));
        assert!(!f.autocrypt[0].contains('\n'), "unfolded");
        assert_eq!(f.gossip.len(), 1);
    }

    #[test]
    fn a_report_and_several_headers_are_seen() {
        let raw = b"From: a@example.org\r\n\
Autocrypt: addr=a@example.org; keydata=AAAA\r\n\
autocrypt: addr=a@example.org; keydata=BBBB\r\n\
Autocrypt: addr=a@example.org; keydata=CCCC\r\n\
Content-Type: multipart/report; report-type=delivery-status; boundary=x\r\n\r\n\
--x\r\nContent-Type: text/plain\r\n\r\nbounced\r\n--x--\r\n";
        let f = autocrypt_fields(raw).unwrap();
        assert!(f.is_report);
        assert_eq!(f.autocrypt.len(), 3, "case-insensitive");
        assert!(!f.more_autocrypt);
    }

    #[test]
    fn values_past_the_cap_are_flagged() {
        let at = |n: usize| {
            let mut raw = String::from("From: a@example.org\r\n");
            for i in 0..n {
                raw.push_str(&format!("Autocrypt: addr=a@example.org; keydata=A{i}\r\n"));
            }
            raw.push_str("\r\nhi\r\n");
            autocrypt_fields(raw.as_bytes()).unwrap()
        };
        let full = at(MAX_AUTOCRYPT_VALUES);
        assert_eq!(full.autocrypt.len(), MAX_AUTOCRYPT_VALUES);
        assert!(!full.more_autocrypt);
        let over = at(MAX_AUTOCRYPT_VALUES + 1);
        assert_eq!(over.autocrypt.len(), MAX_AUTOCRYPT_VALUES);
        assert!(over.more_autocrypt);
    }

    #[test]
    fn only_the_header_block_is_read() {
        let raw = b"From: a@example.org\n\nAutocrypt: addr=a@example.org; keydata=AAAA\r\n\r\n";
        let f = autocrypt_fields(raw).unwrap();
        assert!(
            f.autocrypt.is_empty(),
            "a header-like line in the body isn't a header"
        );
        assert_eq!(header_block(b"no blank line"), b"no blank line");
    }
}
