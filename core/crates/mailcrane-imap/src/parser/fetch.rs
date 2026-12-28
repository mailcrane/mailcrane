//! `FETCH` and `SEARCH` responses (RFC 9051 §7.5.2 and §7.3.2).
//!
//! `ENVELOPE` and `BODYSTRUCTURE` are read into a generic nested list first,
//! with limits on depth and size, then checked for the shape the RFC gives.
//! A `FETCH` response that does not fit is reported as
//! [`Untagged::FetchMalformed`] so one bad message does not spoil the rest
//! of a batch.

use super::{is_atom_char, Cursor, ParseError, Untagged};

/// Deepest nesting accepted in `ENVELOPE` and `BODYSTRUCTURE`.
const MAX_DEPTH: usize = 32;
/// Most list items and strings accepted in one `FETCH` response.
const MAX_NODES: usize = 20_000;
/// Most flags kept from one message's `FLAGS` (#1497). A message with more
/// is [`Untagged::FetchMalformed`], so it alone is skipped, not the batch.
pub(crate) const MAX_FLAGS: usize = 4096;
/// Most digits of a non-zero `<origin>` kept in a `FETCH` item's key: a
/// `u64`'s width. A longer origin is read past under the same key (#2278).
const MAX_ORIGIN_DIGITS: usize = 20;

/// One address of an `ENVELOPE` (RFC 9051 §7.5.2). Text is as sent: it can
/// hold RFC 2047 encoded words.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EnvelopeAddress {
    /// Display name.
    pub name: Option<Vec<u8>>,
    /// Local part (the mailbox name).
    pub mailbox: Option<Vec<u8>>,
    /// Domain.
    pub host: Option<Vec<u8>>,
}

/// An `ENVELOPE` (RFC 9051 §7.5.2). Text is as sent, not decoded.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Envelope {
    /// The `Date` header.
    pub date: Option<Vec<u8>>,
    /// The `Subject` header.
    pub subject: Option<Vec<u8>>,
    /// `From`.
    pub from: Vec<EnvelopeAddress>,
    /// `To`.
    pub to: Vec<EnvelopeAddress>,
    /// `Cc`.
    pub cc: Vec<EnvelopeAddress>,
    /// `In-Reply-To`.
    pub in_reply_to: Option<Vec<u8>>,
    /// `Message-ID`.
    pub message_id: Option<Vec<u8>>,
}

/// The data of one `* n FETCH (...)` response.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FetchData {
    /// Message sequence number.
    pub seq: u32,
    /// `UID`.
    pub uid: Option<u32>,
    /// `FLAGS`, as sent (`\Seen`, keywords).
    pub flags: Option<Vec<String>>,
    /// `INTERNALDATE`, as sent (`24-Nov-2026 10:46:51 +0000`).
    pub internal_date: Option<String>,
    /// `RFC822.SIZE`.
    pub size: Option<u64>,
    /// `ENVELOPE`.
    pub envelope: Option<Envelope>,
    /// Whether `BODYSTRUCTURE` has a part marked as an attachment.
    pub has_attachment: Option<bool>,
    /// The file names `BODYSTRUCTURE` gives, as sent (#1441). `Some` with
    /// `BODYSTRUCTURE`, even when it has none.
    pub attachment_names: Option<Vec<RawAttachmentName>>,
    /// `BODY[HEADER.FIELDS (...)]`: the raw header lines.
    pub header_fields: Option<Vec<u8>>,
    /// `BODY[]`: the whole raw message.
    pub body: Option<Vec<u8>>,
    /// Where the text a reader shows is, from `BODYSTRUCTURE` (#2052).
    /// `Some` with `BODYSTRUCTURE`, even when there is none.
    pub text_part: Option<TextLocation>,
    /// `BODY[<part>]`: one numbered part's body, as sent (still in its
    /// transfer encoding), with its part number (#2052).
    pub part_body: Option<(String, Vec<u8>)>,
    /// `MODSEQ` (RFC 7162 §3.1.4.1): the message's mod-sequence. When header sync
    /// merges copies, the last copy with FLAGS brings its own (none if it had
    /// none) and a later copy with only MODSEQ updates it (`fetch::next_modseq`).
    pub modseq: Option<u64>,
}

/// Most file names kept from one message's `BODYSTRUCTURE` (#1441).
pub const MAX_ATTACHMENT_NAMES: usize = 100;
/// Most bytes, as sent, of one file name's parameter values (#1441). A
/// longer name is left out rather than cut, as a cut encoded name can't be
/// decoded.
pub const MAX_ATTACHMENT_NAME_BYTES: usize = 1024;
/// Most parameters of one file name, `filename` or `name` (#1884). One is
/// usual, and RFC 2231 §3 continuations need a few; empty values add no
/// bytes, so without this a name could hold thousands. A name with more is
/// left out, like one over [`MAX_ATTACHMENT_NAME_BYTES`].
pub const MAX_ATTACHMENT_NAME_PARAMS: usize = 64;
/// Most bytes of one parameter's key, after it is read as UTF-8 (#1884). An
/// RFC 2231 §3 key such as `filename*12*` needs 12; a name with a longer key
/// is left out, like one over [`MAX_ATTACHMENT_NAME_BYTES`], so keys are
/// bounded too, not only values.
pub const MAX_ATTACHMENT_KEY_BYTES: usize = 32;
/// Most file name parameters kept from one message's `BODYSTRUCTURE`, all
/// names together (#1884): 16 for each of [`MAX_ATTACHMENT_NAMES`], room for
/// long non-ASCII names split into RFC 2231 continuations in both `filename`
/// and `name`. When a part's names would go over it, its `name` fallback is
/// dropped first, and the part is left out if its `filename` still doesn't
/// fit.
pub const MAX_ATTACHMENT_PARAMS: usize = MAX_ATTACHMENT_NAMES * 16;

/// One part's file name as `BODYSTRUCTURE` gives it (#1441): the parameters
/// that can carry it, as sent, so they can be decoded like the full parse
/// decodes the part's header (RFC 2231 pieces, RFC 2047 encoded words).
/// Keys are lower-cased.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RawAttachmentName {
    /// The disposition's `filename` parameters: `filename`, `filename*`,
    /// `filename*0`, `filename*1*`, … (RFC 2183 §2.3, RFC 2231).
    pub filename: Vec<(String, Vec<u8>)>,
    /// The body parameters' `name` ones, the same way (RFC 2045 §5.1).
    pub name: Vec<(String, Vec<u8>)>,
}

/// The parameters of `list` (`body-fld-param`, RFC 9051 §9) named `key` or
/// `key*…`, keys lower-cased, in the order sent. A NIL value is skipped. At
/// most `limit` are collected: a file name passes one more than
/// [`MAX_ATTACHMENT_NAME_PARAMS`], enough to tell it is over (#1884).
fn named_params(list: Option<&Value>, key: &str, limit: usize) -> Vec<(String, Vec<u8>)> {
    let Some(Value::List(pairs)) = list else {
        return Vec::new();
    };
    pairs
        .as_chunks::<2>()
        .0
        .iter()
        .filter_map(|kv| match kv {
            [Value::Text(k), Value::Text(v)] => {
                let k = String::from_utf8_lossy(k).to_ascii_lowercase();
                let ours = k == key || k.strip_prefix(key).is_some_and(|r| r.starts_with('*'));
                ours.then(|| (k, v.clone()))
            }
            _ => None,
        })
        .take(limit)
        .collect()
}

/// One single part a reader shows as the message's text (#2052): what a
/// text-only download needs to ask for it and decode it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextPart {
    /// Its part number (RFC 9051 §6.4.5): `1` for a message of one part,
    /// `1.2` for the second part of the first part, and so on. Only digits
    /// and dots.
    pub section: String,
    /// `text/html` rather than `text/plain`.
    pub html: bool,
    /// Its `charset` parameter, if it has one that reads as a charset name
    /// (letters, digits and `-_.:+`, at most [`MAX_LABEL`] bytes).
    pub charset: Option<String>,
    /// Its `Content-Transfer-Encoding`, under the same rule as `charset`.
    pub encoding: Option<String>,
    /// The size `BODYSTRUCTURE` gives for it, in octets: only the server's
    /// word, never trusted for a limit.
    pub size: u64,
}

/// Where a message's readable text is, as its `BODYSTRUCTURE` says (#2052).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextLocation {
    /// The first `text/plain` or `text/html` part a reader shows; in a
    /// `multipart/alternative`, its `text/plain` part over its `text/html`
    /// one.
    Part(TextPart),
    /// The message is encrypted (`multipart/encrypted`,
    /// `application/pkcs7-mime`): nothing in it is readable text.
    Encrypted,
    /// No part a reader shows as text: images only, a calendar, an
    /// attached message, text only in attachments.
    NoText,
    /// More than one text part a reader shows beside each other (not
    /// versions of one text in a `multipart/alternative`): the full parse
    /// reads them all and checks them all for armour (#526), so one part
    /// alone can't stand for the message.
    Several,
}

/// The longest `charset` or transfer encoding name a [`TextPart`] keeps.
pub const MAX_LABEL: usize = 40;

/// `value` as a charset or encoding name, if it reads as one.
fn label(value: Option<&[u8]>) -> Option<String> {
    let value = value?.trim_ascii();
    let fits = !value.is_empty()
        && value.len() <= MAX_LABEL
        && value
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:+".contains(b));
    fits.then(|| String::from_utf8_lossy(value).into_owned())
}

/// What [`structure`] finds.
#[derive(Default)]
struct Found {
    attached: bool,
    names: Vec<RawAttachmentName>,
    /// The parameters `names` holds, for [`MAX_ATTACHMENT_PARAMS`].
    params: usize,
    /// The first `text/plain` or `text/html` part a reader shows, in
    /// the structure's order.
    text: Option<TextPart>,
    /// When `text` is `text/html` directly in a `multipart/alternative`,
    /// that multipart's part number: a `text/plain` sibling in it is the
    /// same text, and preferred.
    alternative: Option<String>,
    /// The first such `text/plain` sibling.
    plain_sibling: Option<TextPart>,
    /// Whether the message is encrypted content: the message itself, or
    /// what comes first in it, before any text.
    encrypted: bool,
    /// The part numbers of the `multipart/alternative` parts walked, at
    /// most [`MAX_ALTERNATIVES`]: text in one of their parts is another
    /// version of text in another.
    alternatives: Vec<String>,
    /// Whether a text part is shown beside `text`, not as a version of it.
    more_text: bool,
}

/// The most `multipart/alternative` part numbers [`Found`] keeps. Past
/// them, later text is taken as more text, never as a version of `text`:
/// the message is then left to the full parse.
const MAX_ALTERNATIVES: usize = 64;

impl Found {
    /// Where the text is, once the whole structure is walked.
    fn text_location(&mut self) -> TextLocation {
        if self.encrypted {
            TextLocation::Encrypted
        } else if self.more_text {
            TextLocation::Several
        } else if let Some(part) = self.plain_sibling.take().or_else(|| self.text.take()) {
            TextLocation::Part(part)
        } else {
            TextLocation::NoText
        }
    }

    /// Notes a single part as the text if it is the first `text/plain` or
    /// `text/html` part the full parse shows as a body, never filed
    /// ([`filed`]) and never a protocol part, or the `text/plain` sibling
    /// of that first part when it is `text/html` in an alternative.
    fn note_text(
        &mut self,
        items: &[Value],
        disposition: Option<&[Value]>,
        place: Place,
        section: &str,
    ) {
        let is = |i: usize, k: &str| items.get(i).is_some_and(|v| v.text_is(k));
        // Encrypted content the reader opens as the message (RFC 8551
        // §3.2: the message itself, or the first part of its multipart,
        // often with `filename=smime.p7m`), not an encrypted file attached
        // after readable text.
        if place.first
            && self.text.is_none()
            && is(0, "APPLICATION")
            && (is(1, "PKCS7-MIME") || is(1, "X-PKCS7-MIME") || is(1, "PGP-ENCRYPTED"))
        {
            self.encrypted = true;
        }
        let html = is(1, "HTML");
        let kind = Disposition::of(disposition);
        let shown = !filed(items, kind, place, has_file_name(items, disposition));
        if !shown || place.protocol || !is(0, "TEXT") || !(is(1, "PLAIN") || html) {
            return;
        }
        // The multipart this part is directly in.
        let parent = section.rsplit_once('.').map_or("", |(p, _)| p);
        let in_alternative = place.parent == Parent::Alternative;
        if self.text.is_some() {
            // Only a plain sibling of an html text still counts.
            let sibling = !html
                && in_alternative
                && self.plain_sibling.is_none()
                && self.alternative.as_deref() == Some(parent);
            if !sibling {
                if !self.is_version_of_text(section) {
                    self.more_text = true;
                }
                return;
            }
        }
        let text = |i: usize| match items.get(i) {
            Some(Value::Text(t)) => Some(t.as_slice()),
            _ => None,
        };
        let charset = match items.get(2) {
            Some(Value::List(pairs)) => pairs.as_chunks::<2>().0.iter().find_map(|kv| match kv {
                [Value::Text(k), Value::Text(v)] if k.eq_ignore_ascii_case(b"charset") => {
                    Some(v.as_slice())
                }
                _ => None,
            }),
            _ => None,
        };
        let size = text(6)
            .and_then(|s| std::str::from_utf8(s).ok())
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let part = TextPart {
            section: section.to_owned(),
            html,
            charset: label(charset),
            encoding: label(text(5)),
            size,
        };
        if self.text.is_some() {
            self.plain_sibling = Some(part);
        } else {
            if html && in_alternative {
                self.alternative = Some(parent.to_owned());
            }
            self.text = Some(part);
        }
    }
}

impl Found {
    /// Whether the part numbered `section` is another version of `text`:
    /// the smallest multipart holding both is a `multipart/alternative`
    /// (RFC 2046 §5.1.4), so they are in different ones of its parts.
    fn is_version_of_text(&self, section: &str) -> bool {
        let Some(text) = &self.text else {
            return false;
        };
        let mut common: Vec<&str> = Vec::new();
        for (a, b) in text.section.split('.').zip(section.split('.')) {
            if a != b {
                break;
            }
            common.push(a);
        }
        let holder = common.join(".");
        self.alternatives.contains(&holder)
    }
}

/// Whether a part has a non-empty file name, as the full parse reads it:
/// the disposition's `filename` when it has one, else the type's `name`.
fn has_file_name(items: &[Value], disposition: Option<&[Value]>) -> bool {
    let limit = MAX_ATTACHMENT_NAME_PARAMS.saturating_add(1);
    let filename = named_params(disposition.and_then(|d| d.get(1)), "filename", limit);
    if filename.is_empty() {
        has_value(&named_params(items.get(2), "name", limit))
    } else {
        has_value(&filename)
    }
}

/// The multipart a part sits in, as far as the full parse's attachment rule
/// cares (#1441).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Parent {
    Related,
    Alternative,
    /// `mixed`, any other subtype, or none: the message itself.
    Other,
}

/// Where a single part sits: its multipart, whether it's that one's
/// first part (a one-part message's body is its first), and whether it's a
/// PGP/MIME protocol part (see [`protocol_parts`]).
#[derive(Clone, Copy)]
struct Place {
    parent: Parent,
    first: bool,
    protocol: bool,
}

/// The indexes of a multipart's parts that are PGP/MIME protocol parts,
/// never the user's files: the full parse leaves them out (#1427,
/// `mailcrane_mime::protected::protocol_part_ids`). They are the first two
/// parts of a `multipart/encrypted` with RFC 3156 §4's protocol, and the
/// second part of a `multipart/signed` with §5's when that part is
/// `application/pgp-signature`, or with S/MIME's (RFC 8551 §3.5.3, and the
/// `x-` form older clients send) when that part is
/// `application/pkcs7-signature` or its `x-` form: the `smime.p7s` (#667).
fn protocol_parts(items: &[Value], bodies: usize) -> std::ops::Range<usize> {
    let subtype = items.get(bodies);
    // Scanned in place, not copied: a list of thousands of empty
    // `protocol` parameters costs no allocation, and a real one after them
    // is still found (#1884).
    let says = |want: &str| {
        let Some(Value::List(pairs)) = items.get(bodies + 1) else {
            return false;
        };
        pairs.as_chunks::<2>().0.iter().any(|kv| {
            matches!(kv, [Value::Text(k), Value::Text(v)]
                if k.eq_ignore_ascii_case(b"protocol")
                    && v.trim_ascii().eq_ignore_ascii_case(want.as_bytes()))
        })
    };
    let is_type = |i: usize, subtypes: &[&str]| {
        matches!(items.get(i), Some(Value::List(c))
            if c.first().is_some_and(|v| v.text_is("APPLICATION"))
                && c.get(1).is_some_and(|v| subtypes.iter().any(|s| v.text_is(s))))
    };
    let is_signature = |i: usize| is_type(i, &["PGP-SIGNATURE"]);
    let signed = subtype.is_some_and(|s| s.text_is("SIGNED"));
    let smime_signed = signed
        && (says("application/pkcs7-signature") || says("application/x-pkcs7-signature"))
        && is_type(1, &["PKCS7-SIGNATURE", "X-PKCS7-SIGNATURE"]);
    if subtype.is_some_and(|s| s.text_is("ENCRYPTED")) && says("application/pgp-encrypted") {
        0..2
    } else if signed && says("application/pgp-signature") && is_signature(1) || smime_signed {
        1..2
    } else {
        0..0
    }
}

/// Whether `part`, a single part's `BODYSTRUCTURE`, is an S/MIME
/// `application/pkcs7-mime` (or its `x-` form) that is the message's own,
/// not a file: its `smime-type` is neither `certs-only` nor
/// `compressed-data` (which the reader can't open yet, RFC 8551 §3.6);
/// ciphertext (`enveloped-data`, `authEnveloped-data`) whatever its name,
/// and a `signed-data` one or one with no `smime-type` only when it has no
/// file name or RFC 8551 §3.2.1's `smime.p7m`, so a lone `contract.pdf.p7m`
/// the sender named stays a file. That is the CMS the full parse opens as
/// the whole message when it is the message itself or the only part of a
/// `multipart/mixed` message (#2443,
/// `mailcrane_mime::protected::protocol_part_ids`).
fn opens_as_smime(part: &Value) -> bool {
    let Value::List(items) = part else {
        return false;
    };
    let is = |i: usize, k: &str| items.get(i).is_some_and(|v| v.text_is(k));
    if !is(0, "APPLICATION") || !(is(1, "PKCS7-MIME") || is(1, "X-PKCS7-MIME")) {
        return false;
    }
    let smime_type = match items.get(2) {
        Some(Value::List(pairs)) => pairs.as_chunks::<2>().0.iter().find_map(|kv| match kv {
            [Value::Text(k), Value::Text(v)] if k.eq_ignore_ascii_case(b"smime-type") => {
                Some(v.trim_ascii().to_ascii_lowercase())
            }
            _ => None,
        }),
        _ => None,
    };
    match smime_type.as_deref() {
        Some(b"certs-only" | b"compressed-data") => false,
        Some(b"enveloped-data" | b"authenveloped-data") => true,
        _ => smime_p7m_or_unnamed(items, single_disposition(items)),
    }
}

/// Whether a part's file name, as the full parse picks it ([`has_file_name`]),
/// is missing, empty or `smime.p7m` in any case: each whole parameter
/// (`filename`, or RFC 2231's `filename*` with its `charset'lang'` prefix
/// and `%` escapes), and its `filename*0`, `filename*1*`, … pieces joined.
/// An RFC 2047 encoded word isn't decoded here and counts as a name of its
/// own.
fn smime_p7m_or_unnamed(items: &[Value], disposition: Option<&[Value]>) -> bool {
    let limit = MAX_ATTACHMENT_NAME_PARAMS.saturating_add(1);
    let filename = named_params(disposition.and_then(|d| d.get(1)), "filename", limit);
    let (key, picked) = if filename.is_empty() {
        ("name", named_params(items.get(2), "name", limit))
    } else {
        ("filename", filename)
    };
    let mut names: Vec<Vec<u8>> = Vec::new();
    let mut pieces: Vec<u8> = Vec::new();
    for (k, v) in &picked {
        match k.get(key.len()..).unwrap_or_default() {
            "" => names.push(v.clone()),
            "*" => names.push(percent_decoded(after_language(v))),
            "*0*" => pieces.extend(percent_decoded(after_language(v))),
            piece if piece.ends_with('*') => pieces.extend(percent_decoded(v)),
            _ => pieces.extend_from_slice(v),
        }
    }
    names.push(pieces);
    names.iter().all(|n| {
        let n = n.trim_ascii();
        n.is_empty() || n.eq_ignore_ascii_case(b"smime.p7m")
    })
}

/// An RFC 2231 §4 extended value without its `charset'language'` prefix.
fn after_language(value: &[u8]) -> &[u8] {
    let mut quotes = value.iter().enumerate().filter(|(_, b)| **b == b'\'');
    match (quotes.next(), quotes.next()) {
        (Some(_), Some((at, _))) => value.get(at.saturating_add(1)..).unwrap_or_default(),
        _ => value,
    }
}

/// `value` with RFC 2231 §4's `%XX` escapes decoded; a bad escape stays as sent.
fn percent_decoded(value: &[u8]) -> Vec<u8> {
    let hex = |b: u8| char::from(b).to_digit(16);
    let mut out = Vec::with_capacity(value.len());
    let mut i = 0;
    while let Some(&b) = value.get(i) {
        let escaped = (b == b'%')
            .then(|| {
                Some((
                    hex(*value.get(i.saturating_add(1))?)?,
                    hex(*value.get(i.saturating_add(2))?)?,
                ))
            })
            .flatten();
        match escaped {
            Some((hi, lo)) => {
                out.push(u8::try_from(hi.saturating_mul(16).saturating_add(lo)).unwrap_or(b'%'));
                i = i.saturating_add(3);
            }
            None => {
                out.push(b);
                i = i.saturating_add(1);
            }
        }
    }
    out
}

/// A single part's disposition (`body-fld-dsp`, RFC 9051 §9,
/// `body-ext-1part`) at its place: after the seven basic fields, the type's
/// own ones (TEXT's lines; MESSAGE/RFC822's envelope, body and lines) and
/// the MD5. A list further on is a `body-extension`, never the disposition,
/// whatever it looks like.
fn single_disposition(items: &[Value]) -> Option<&[Value]> {
    let is = |i: usize, k: &str| items.get(i).is_some_and(|v| v.text_is(k));
    let at = if is(0, "TEXT") {
        9
    } else if is(0, "MESSAGE")
        && (is(1, "RFC822") || is(1, "GLOBAL"))
        && matches!(items.get(7..9), Some([Value::List(_), Value::List(_)]))
    {
        // The envelope and body are there: an IMAP4rev1 server
        // (RFC 3501) sends MESSAGE/GLOBAL as a basic type, without them.
        11
    } else {
        8
    };
    match items.get(at) {
        Some(Value::List(d))
            if matches!(d.as_slice(), [Value::Text(_), Value::List(_) | Value::Nil]) =>
        {
            Some(d.as_slice())
        }
        _ => None,
    }
}

/// A part's `Content-Disposition` type.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Disposition {
    None,
    Inline,
    Attachment,
    Other,
}

impl Disposition {
    /// The type of a `body-fld-dsp` read at its place, if there is one.
    fn of(disposition: Option<&[Value]>) -> Self {
        match disposition.and_then(|d| d.first()) {
            None => Self::None,
            Some(k) if k.text_is("INLINE") => Self::Inline,
            Some(k) if k.text_is("ATTACHMENT") => Self::Attachment,
            Some(_) => Self::Other,
        }
    }
}

/// Whether the full parse files a part as a non-inline attachment, the
/// parts whose names it indexes (#1441). This is mail-parser 1.0.2's rule
/// (`parser/classify.rs`: `Container::rfc8621_lists` picks the attachments,
/// `renders_inline` marks some of them inline), which the full parse
/// follows (`mailcrane_mime` `file_parts`):
/// - shown in place: an `inline` disposition, or none on a part of a
///   `multipart/related` other than its first;
/// - a body part, never filed: `text/plain`, `text/html`, an image, audio or
///   video part without an `attachment` disposition that is its container's
///   first part, or isn't in a `related` and is media or has no file name
///   (a named text part after the first is a file);
/// - in an `alternative`, media is filed, not shown as a body.
///
/// Everything else is filed: other text (`text/csv`), `application/*`
/// whatever its Content-ID, an attached message. Left out: media in a
/// `mixed` once both bodies are found is filed too; that needs the whole
/// walk's state and is rare.
fn filed(items: &[Value], disposition: Disposition, place: Place, has_name: bool) -> bool {
    let is = |i: usize, k: &str| items.get(i).is_some_and(|v| v.text_is(k));
    if disposition == Disposition::Inline
        || disposition == Disposition::None && place.parent == Parent::Related && !place.first
    {
        return false;
    }
    let text_body = is(0, "TEXT") && (is(1, "PLAIN") || is(1, "HTML"));
    let media = ["IMAGE", "AUDIO", "VIDEO"].iter().any(|k| is(0, k));
    let body = (text_body || media)
        && disposition != Disposition::Attachment
        && (place.first || place.parent != Parent::Related && (media || !has_name));
    !body || place.parent == Parent::Alternative && media
}

/// Whether a parameter list from [`named_params`] holds a non-empty value.
fn has_value(params: &[(String, Vec<u8>)]) -> bool {
    params.iter().any(|(_, v)| !v.is_empty())
}

impl Found {
    /// Keeps a single part's file name if the full parse files the part as
    /// a non-inline attachment ([`filed`]).
    fn keep_name(&mut self, items: &[Value], disposition: Option<&[Value]>, place: Place) {
        if self.names.len() >= MAX_ATTACHMENT_NAMES || place.protocol {
            return;
        }
        let kind = Disposition::of(disposition);
        let limit = MAX_ATTACHMENT_NAME_PARAMS.saturating_add(1);
        let filename = named_params(disposition.and_then(|d| d.get(1)), "filename", limit);
        let name = named_params(items.get(2), "name", limit);
        // As the full parse: the disposition's filename when it has one,
        // else the type's name.
        let has_name = if filename.is_empty() {
            has_value(&name)
        } else {
            has_value(&filename)
        };
        if !filed(items, kind, place, has_name) {
            return;
        }
        let size =
            |p: &[(String, Vec<u8>)]| p.iter().fold(0usize, |n, (_, v)| n.saturating_add(v.len()));
        // Value bytes, parameters and key bytes: an empty value or a long key
        // costs no value bytes (#1884). `k` is already the lossy UTF-8 copy,
        // so its length is what would be kept.
        let fits = |p: &[(String, Vec<u8>)]| {
            p.len() <= MAX_ATTACHMENT_NAME_PARAMS
                && size(p) <= MAX_ATTACHMENT_NAME_BYTES
                && p.iter().all(|(k, _)| k.len() <= MAX_ATTACHMENT_KEY_BYTES)
        };
        // The name the full parse would pick is too long: leave the part
        // out rather than index another name for it.
        if !fits(if filename.is_empty() {
            &name
        } else {
            &filename
        }) {
            return;
        }
        let mut name = if fits(&name) { name } else { Vec::new() };
        let room = MAX_ATTACHMENT_PARAMS.saturating_sub(self.params);
        // Over the message's budget: the `name` fallback goes first when the
        // part has a `filename`, the one the full parse uses.
        if !filename.is_empty() && filename.len().saturating_add(name.len()) > room {
            name = Vec::new();
        }
        let params = filename.len().saturating_add(name.len());
        if params == 0 || params > room {
            return;
        }
        self.params = self.params.saturating_add(params);
        self.names.push(RawAttachmentName { filename, name });
    }
}

/// The part number of a `BODY[<part>]` key, such as `1.2`: digits and
/// dots only, no `HEADER`, `TEXT` or `MIME` (RFC 9051 §6.4.5).
fn part_number(key: &str) -> Option<String> {
    let inner = key.strip_prefix("BODY[")?.strip_suffix(']')?;
    let valid = !inner.is_empty()
        && inner
            .split('.')
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    valid.then(|| inner.to_owned())
}

/// A generic parenthesised value.
enum Value {
    Nil,
    Text(Vec<u8>),
    List(Vec<Value>),
}

impl Value {
    fn nstring(&self) -> Result<Option<Vec<u8>>, ()> {
        match self {
            Value::Nil => Ok(None),
            Value::Text(t) => Ok(Some(t.clone())),
            Value::List(_) => Err(()),
        }
    }

    fn text_is(&self, expected: &str) -> bool {
        matches!(self, Value::Text(t) if t.eq_ignore_ascii_case(expected.as_bytes()))
    }
}

fn addresses(value: &Value) -> Result<Vec<EnvelopeAddress>, ()> {
    let list = match value {
        Value::Nil => return Ok(Vec::new()),
        Value::List(list) => list,
        Value::Text(_) => return Err(()),
    };
    list.iter()
        .map(|item| match item {
            Value::List(f) if f.len() == 4 => Ok(EnvelopeAddress {
                name: f.first().ok_or(())?.nstring()?,
                mailbox: f.get(2).ok_or(())?.nstring()?,
                host: f.get(3).ok_or(())?.nstring()?,
            }),
            _ => Err(()),
        })
        .collect()
}

fn envelope(value: &Value) -> Result<Envelope, ()> {
    let Value::List(f) = value else {
        return Err(());
    };
    if f.len() != 10 {
        return Err(());
    }
    let get = |i: usize| f.get(i).ok_or(());
    Ok(Envelope {
        date: get(0)?.nstring()?,
        subject: get(1)?.nstring()?,
        from: addresses(get(2)?)?,
        to: addresses(get(5)?)?,
        cc: addresses(get(6)?)?,
        in_reply_to: get(8)?.nstring()?,
        message_id: get(9)?.nstring()?,
    })
}

/// Checks the shape of a `BODYSTRUCTURE`, notes in `found` whether any part
/// is marked `ATTACHMENT`, and collects the attachments' file names. That
/// is only header sync's guess at the paperclip: once the body is downloaded,
/// the flag becomes what the reader lists (#1405).
///
/// `section` is the part's number (RFC 9051 §6.4.5), empty for the
/// message itself; its readable text part is noted too (#2052). An
/// attached message (`message/rfc822`) isn't walked into: its text is
/// that message's, not this one's.
fn structure(
    value: &Value,
    depth: usize,
    place: Place,
    section: &str,
    found: &mut Found,
) -> Result<(), ()> {
    if depth > MAX_DEPTH {
        return Err(());
    }
    let Value::List(items) = value else {
        return Err(());
    };
    if matches!(items.first(), Some(Value::List(_))) {
        // Multipart: one or more bodies, then the subtype and extensions.
        let bodies = items
            .iter()
            .take_while(|i| matches!(i, Value::List(_)))
            .count();
        let subtype = match items.get(bodies) {
            Some(s @ Value::Text(_)) => s,
            _ => return Err(()),
        };
        let parent = if subtype.text_is("RELATED") {
            Parent::Related
        } else if subtype.text_is("ALTERNATIVE") {
            Parent::Alternative
        } else {
            Parent::Other
        };
        // RFC 1847 §2.2: whatever its protocol, its parts are ciphertext
        // and the key exchange, never text to index. It is the message
        // when it comes first, before any text; after readable text (a
        // forwarded encrypted message), that text is still what the full
        // parse shows.
        found.encrypted |= place.first && found.text.is_none() && subtype.text_is("ENCRYPTED");
        if parent == Parent::Alternative && found.alternatives.len() < MAX_ALTERNATIVES {
            found.alternatives.push(section.to_owned());
        }
        // The message's own `smime.p7m` as the only part of a mixed one (#2443).
        let protocol = if section.is_empty()
            && subtype.text_is("MIXED")
            && bodies == 1
            && items.first().is_some_and(opens_as_smime)
        {
            0..1
        } else {
            protocol_parts(items, bodies)
        };
        for (i, item) in items.iter().take(bodies).enumerate() {
            let place = Place {
                parent,
                first: i == 0,
                protocol: protocol.contains(&i),
            };
            let number = i.saturating_add(1);
            let child = if section.is_empty() {
                number.to_string()
            } else {
                format!("{section}.{number}")
            };
            structure(item, depth + 1, place, &child, found)?;
        }
        Ok(())
    } else {
        // Single part: type, subtype, parameters, id, description,
        // encoding, size, then type-specific and extension fields.
        if items.len() < 7 || !matches!(items.first(), Some(Value::Text(_))) {
            return Err(());
        }
        if !matches!(items.get(1), Some(Value::Text(_))) {
            return Err(());
        }
        let disposition = single_disposition(items);
        // The paperclip: a part marked `ATTACHMENT` there (#1681), whatever
        // the full parse files, apart from a protocol part, which the reader
        // never lists: the flag would go once the body is downloaded (#667).
        found.attached |=
            !place.protocol && Disposition::of(disposition) == Disposition::Attachment;
        found.keep_name(items, disposition, place);
        // A message of one part has only part 1 (RFC 9051 §6.4.5).
        found.note_text(
            items,
            disposition,
            place,
            if section.is_empty() { "1" } else { section },
        );
        Ok(())
    }
}

impl Cursor<'_> {
    fn node(&mut self, nodes: &mut usize) -> Result<(), ParseError> {
        *nodes += 1;
        if *nodes > MAX_NODES {
            return Err(self.err());
        }
        Ok(())
    }

    /// `NIL`, an atom or number, a quoted string, a literal or a list.
    fn value(&mut self, depth: usize, nodes: &mut usize) -> Result<Value, ParseError> {
        if depth > MAX_DEPTH {
            return Err(self.err());
        }
        self.node(nodes)?;
        match self.peek() {
            Some(b'(') => {
                self.bump();
                let mut items = Vec::new();
                loop {
                    if self.eat(b')') {
                        return Ok(Value::List(items));
                    }
                    // Items are separated by a space, except that nested lists
                    // may touch, as in `(...)(...) "MIXED"` (RFC 9051 §9
                    // `body-type-mpart`).
                    if let Some(prev) = items.last() {
                        let touching = matches!(prev, Value::List(_)) || self.peek() == Some(b'(');
                        if !self.eat(b' ') && !touching {
                            return Err(self.err());
                        }
                    }
                    items.push(self.value(depth + 1, nodes)?);
                }
            }
            Some(b'"') => Ok(Value::Text(self.quoted()?)),
            Some(b'{') => Ok(Value::Text(self.literal()?)),
            _ => {
                // Flags start with a backslash (`\Seen`).
                let backslash = self.eat(b'\\');
                let mut atom = self.atom()?;
                if backslash {
                    atom.insert(0, '\\');
                } else if atom.eq_ignore_ascii_case("NIL") {
                    return Ok(Value::Nil);
                }
                Ok(Value::Text(atom.into_bytes()))
            }
        }
    }

    fn nstring_value(&mut self) -> Result<Option<Vec<u8>>, ParseError> {
        match self.peek() {
            // Message data keeps every byte, a NUL too (#2465).
            Some(b'"') => Ok(Some(self.quoted_raw()?)),
            Some(b'{') => Ok(Some(self.literal()?)),
            _ => {
                let atom = self.atom()?;
                if atom.eq_ignore_ascii_case("NIL") {
                    Ok(None)
                } else {
                    Err(self.err())
                }
            }
        }
    }

    fn number(&mut self) -> Result<u64, ParseError> {
        let atom = self.atom()?;
        atom.parse::<u64>().map_err(|_| self.err())
    }

    /// A FETCH `uniqueid`, an `nz-number` (RFC 9051 §9) that fits a `u32`:
    /// by [`nz_number`]'s rule, the one [`find_uid`] reads by, so 0 (`00`
    /// too) is an error, not a UID (#2595).
    fn nz_uid(&mut self) -> Result<u32, ParseError> {
        let atom = self.atom()?;
        nz_number(atom.as_bytes()).ok_or_else(|| self.err())
    }

    /// The data item name, including a `[section]` and `<partial>` for `BODY`.
    pub(super) fn fetch_key(&mut self) -> Result<String, ParseError> {
        let bytes = self.take_while(|b| b != b' ' && b != b'[' && b != b'(' && b != b')');
        let mut key = String::from_utf8_lossy(bytes).to_ascii_uppercase();
        if key.is_empty() {
            return Err(self.err());
        }
        if self.eat(b'[') {
            let section = self.take_while(|b| b != b']' && b != b'\r' && b != b'\n');
            key.push('[');
            key.push_str(&String::from_utf8_lossy(section).to_ascii_uppercase());
            self.expect(b']')?;
            key.push(']');
            // A reply's origin is `"<" number ">"` (RFC 9051 §7.5.2). The
            // client only asks for origin 0, so `<0>` is the answer to its
            // own request and keyed as `BODY[...]`; any other origin stays in
            // the key (`BODY[]<500>`), matches no item and is read past, so
            // a fragment from mid-message is never taken as its start (#2278).
            if self.eat(b'<') {
                let digits = self.take_while(|b| b.is_ascii_digit());
                if digits.is_empty() {
                    return Err(self.err());
                }
                let first = digits.iter().position(|&b| b != b'0');
                if let Some(nz) = first.and_then(|i| digits.get(i..)) {
                    // At most 20 digits (a `u64`'s width) reach the key: a
                    // longer origin is non-zero all the same.
                    let kept = nz.get(..MAX_ORIGIN_DIGITS).unwrap_or(nz);
                    key.push('<');
                    key.push_str(&String::from_utf8_lossy(kept));
                    key.push('>');
                }
                self.expect(b'>')?;
            }
        }
        Ok(key)
    }

    /// `FETCH (...)` after `* n FETCH`.
    fn fetch_items(&mut self, seq: u32) -> Result<FetchData, ParseError> {
        let mut data = FetchData {
            seq,
            ..FetchData::default()
        };
        let mut nodes = 0usize;
        self.expect(b' ')?;
        self.expect(b'(')?;
        let mut first = true;
        loop {
            if self.eat(b')') {
                break;
            }
            if !first {
                self.expect(b' ')?;
            }
            first = false;
            let key = self.fetch_key()?;
            self.expect(b' ')?;
            match key.as_str() {
                "UID" => data.uid = Some(self.nz_uid()?),
                "RFC822.SIZE" => data.size = Some(self.number()?),
                "FLAGS" => {
                    let value = self.value(0, &mut nodes)?;
                    let Value::List(items) = value else {
                        return Err(self.err());
                    };
                    if items.len() > MAX_FLAGS {
                        return Err(self.err());
                    }
                    let mut flags = Vec::with_capacity(items.len());
                    for item in items {
                        match item {
                            Value::Text(t) => flags.push(String::from_utf8_lossy(&t).into_owned()),
                            _ => return Err(self.err()),
                        }
                    }
                    data.flags = Some(flags);
                }
                "INTERNALDATE" => {
                    let mut date = self.nstring_value()?.ok_or_else(|| self.err())?;
                    // A date is text, not message data: no NUL (#2465).
                    date.retain(|&b| b != 0);
                    data.internal_date = Some(String::from_utf8_lossy(&date).into_owned());
                }
                "ENVELOPE" => {
                    let value = self.value(0, &mut nodes)?;
                    data.envelope = Some(envelope(&value).map_err(|()| self.err())?);
                }
                "BODYSTRUCTURE" | "BODY" => {
                    let value = self.value(0, &mut nodes)?;
                    let mut found = Found::default();
                    let root = Place {
                        parent: Parent::Other,
                        first: true,
                        // A message that is one `smime.p7m` (#2443).
                        protocol: opens_as_smime(&value),
                    };
                    structure(&value, 0, root, "", &mut found).map_err(|()| self.err())?;
                    data.has_attachment = Some(found.attached);
                    data.text_part = Some(found.text_location());
                    data.attachment_names = Some(found.names);
                }
                "BODY[]" => data.body = self.nstring_value()?,
                // RFC 7162 §3.1.4.1 and §7: `MODSEQ (<number>)`.
                "MODSEQ" => {
                    self.expect(b'(')?;
                    // An out-of-range value is absent, as the server sent none; it
                    // never erases an earlier valid one (#2596).
                    if let Some(m) = valid_modseq(self.number()?) {
                        data.modseq = Some(m);
                    }
                    self.expect(b')')?;
                }
                k if k.starts_with("BODY[HEADER.FIELDS") && k.ends_with(']') => {
                    data.header_fields = self.nstring_value()?;
                }
                // `BODY[1.2]`: one numbered part (#2052).
                k if part_number(k).is_some() => {
                    let body = self.nstring_value()?;
                    data.part_body = part_number(k).zip(body);
                }
                // Anything else: read past it as one value.
                _ => {
                    self.value(0, &mut nodes)?;
                }
            }
        }
        self.crlf()?;
        Ok(data)
    }

    /// `* n FETCH ...`. A response that cannot be read becomes
    /// [`Untagged::FetchMalformed`], carrying the UID if one can be found.
    /// So does one whose number is 0 or too large to read (`seq` is
    /// `None`): RFC 9051 §7.5.2 makes it an `nz-number` (#1496). Its items
    /// are still read, so a literal in them is consumed.
    pub(super) fn fetch_response(&mut self, seq: Option<u32>) -> Result<Untagged, ParseError> {
        let start = self.pos;
        match self.fetch_items(seq.unwrap_or(0)) {
            Ok(data) if seq.is_some_and(|n| n > 0) => Ok(Untagged::Fetch(Box::new(data))),
            Ok(data) => Ok(Untagged::FetchMalformed { uid: data.uid }),
            Err(ParseError::Invalid { .. }) => {
                let uid = find_uid(self.buf.get(start..).unwrap_or_default());
                self.skip_to_end();
                Ok(Untagged::FetchMalformed { uid })
            }
            Err(other) => Err(other),
        }
    }

    /// `* SEARCH 1 2 3` (RFC 9051 §7.3.2), after the keyword. Each hit is an
    /// `nz-number` (RFC 9051 §9, `mailbox-data =/ "SEARCH" *(SP nz-number)`)
    /// read by [`nz_number`]'s rule. Never an error (#2734), like
    /// [`Self::esearch_response`]: a line with a hit that isn't one (`0`,
    /// `00`, `+5`, a word, more than `u32::MAX`) is [`Untagged::Other`] as a
    /// whole. An error would poison the connection, and keeping the other
    /// hits would let a `0` stand for "older than anything asked about" and
    /// end a newest-first scan as complete.
    pub(super) fn search_response(&mut self) -> Untagged {
        self.search_items().unwrap_or_else(|| {
            self.skip_to_end();
            Untagged::Other {
                name: "SEARCH".into(),
            }
        })
    }

    fn search_items(&mut self) -> Option<Untagged> {
        let mut uids = Vec::new();
        while self.eat(b' ') {
            if self.at_eol() {
                break;
            }
            let hit = nz_number(self.take_while(is_atom_char))?;
            uids.push(hit);
        }
        self.crlf().ok()?;
        Some(Untagged::Search(uids))
    }

    /// `* ESEARCH ..` after the keyword (RFC 9051 §7.3.4 and §9,
    /// `esearch-response`; RFC 4731 §3.1). Never an error (#1753): an answer
    /// that can't be read is [`Untagged::Other`], so the command's other
    /// responses still count, and the caller sees no answer rather than an
    /// empty one.
    pub(super) fn esearch_response(&mut self) -> Untagged {
        self.esearch_items().unwrap_or_else(|| {
            self.skip_to_end();
            Untagged::Other {
                name: "ESEARCH".into(),
            }
        })
    }

    /// Spaces, at least one. Some servers send more than one.
    fn spaces(&mut self) -> bool {
        !self.take_while(|b| b == b' ').is_empty()
    }

    fn esearch_items(&mut self) -> Option<Untagged> {
        let mut tag = None;
        let mut spaced = self.spaces();
        // `search-correlator = SP "(" "TAG" SP tag-string ")"`.
        if spaced && self.eat(b'(') {
            if !self.atom().ok()?.eq_ignore_ascii_case("TAG") || !self.spaces() {
                return None;
            }
            let value = self.astring().ok()?;
            tag = Some(String::from_utf8(value).ok()?);
            self.expect(b')').ok()?;
            spaced = self.spaces();
        }
        let mut uid = false;
        let mut all = Vec::new();
        let mut seen_all = false;
        // MIN, MAX, a COUNT above 0, or MODSEQ (sent only when something
        // matched, RFC 7162 §3.1.5): something matched (RFC 4731 §3.1).
        let mut matched = false;
        let mut first = true;
        while !self.at_eol() {
            if !spaced {
                return None;
            }
            let name = self.atom().ok()?.to_ascii_uppercase();
            if first && name == "UID" {
                uid = true;
                first = false;
                spaced = self.spaces();
                continue;
            }
            first = false;
            if !self.spaces() {
                return None;
            }
            match name.as_str() {
                // A set of UIDs that exist: `*` (the highest in use) has no
                // place in it, and `parse_uid_ranges` refuses it.
                // Each return item comes once (RFC 4731 §3.1): a second
                // `ALL` is malformed, and half-reading it would drop UIDs.
                "ALL" if seen_all => return None,
                "ALL" => {
                    let set =
                        self.take_while(|b| b.is_ascii_digit() || matches!(b, b':' | b',' | b'*'));
                    all = parse_uid_ranges(set)?;
                    seen_all = true;
                }
                // Read past. `MODSEQ` is RFC 7162 §3.1.5.
                "MIN" | "MAX" | "COUNT" | "MODSEQ" => {
                    let value = self.take_while(|b| b.is_ascii_digit());
                    if value.is_empty() {
                        return None;
                    }
                    matched |= name == "MODSEQ" || value.iter().any(|&b| b != b'0');
                }
                // RFC 4466 `search-ret-data-ext`: a value of any shape, so
                // nothing after it can be told apart. An `ALL` read before
                // it stands; without one, the answer can't be read: taking
                // it as "nothing matched" would read every UID as gone.
                _ if seen_all => {
                    self.skip_to_end();
                    return Some(Untagged::Esearch { tag, uid, all });
                }
                _ => return None,
            }
            spaced = self.spaces();
        }
        // Matches counted but not listed: the UIDs are unknown, not absent.
        if matched && !seen_all {
            return None;
        }
        self.crlf().ok()?;
        Some(Untagged::Esearch { tag, uid, all })
    }
}

impl Cursor<'_> {
    /// `* VANISHED [(EARLIER)] <known-uids>` (RFC 7162 §3.2.10 and §7,
    /// `expunged-resp`), after the keyword. Never an error (#3193): a line
    /// that can't be read (a UID of 0 or over `u32`, `*`, an empty set, an
    /// unknown tag) is [`Untagged::Other`], so the connection stays usable
    /// and the caller learns that something vanished without knowing what.
    pub(super) fn vanished_response(&mut self) -> Untagged {
        self.vanished_items().unwrap_or_else(|| {
            self.skip_to_end();
            Untagged::Other {
                name: "VANISHED".into(),
            }
        })
    }

    fn vanished_items(&mut self) -> Option<Untagged> {
        if !self.eat(b' ') {
            return None;
        }
        let mut earlier = false;
        if self.eat(b'(') {
            if !self.atom().ok()?.eq_ignore_ascii_case("EARLIER") {
                return None;
            }
            if !(self.eat(b')') && self.eat(b' ')) {
                return None;
            }
            earlier = true;
        }
        let set = self.take_while(|b| b.is_ascii_digit() || b == b':' || b == b',');
        let uids = parse_uid_ranges(set)?;
        self.crlf().ok()?;
        Some(Untagged::Vanished { earlier, uids })
    }
}

/// Parses a UID set without `*` (`1:3,7,9:8`) into inclusive ranges with
/// `low <= high`. `None` if it is empty, has a zero or does not parse.
pub(crate) fn parse_uid_ranges(set: &[u8]) -> Option<Vec<(u32, u32)>> {
    let text = std::str::from_utf8(set).ok()?;
    if text.is_empty() {
        return None;
    }
    let number = |t: &str| t.parse::<u32>().ok().filter(|n| *n > 0);
    text.split(',')
        .map(|item| match item.split_once(':') {
            Some((a, b)) => {
                let (a, b) = (number(a)?, number(b)?);
                Some((a.min(b), a.max(b)))
            }
            None => number(item).map(|n| (n, n)),
        })
        .collect()
}

/// Looks for a `UID <nz-number>` item in an unreadable FETCH, before any
/// literal or string (#1994). RFC 9051 §7.5.2: `msg-att` is a parenthesised
/// list of item names, each followed by its value, so the items are read in
/// order from the start: a known name, then a value of the kind that name
/// takes. `UID` counts only where a name stands, never inside `FLAGS (...)`
/// or a `BODY[...]` section, nor as the value of an item whose list is
/// missing (`FLAGS \Seen uid 99 UID 12`, #2068 review). Its value is a
/// `uniqueid`, an `nz-number` (§9). An unknown name, a value of the wrong
/// kind, a string or a literal before the UID gives `None`, which makes the
/// caller delete nothing.
fn find_uid(bytes: &[u8]) -> Option<u32> {
    let mut scan = UidScan { bytes, pos: 0 };
    while scan.peek()? == b' ' {
        scan.step();
    }
    scan.expect(b'(')?;
    loop {
        let name = scan.word()?;
        let section = scan.peek()? == b'[';
        if section {
            scan.group()?;
            // A partial fetch's `<origin>` (RFC 9051 §7.5.2).
            if scan.peek()? == b'<' {
                scan.word()?;
            }
        }
        scan.expect(b' ')?;
        match fetch_item_kind(name, section)? {
            ItemKind::Uid => {
                let value = scan.word()?;
                return matches!(scan.peek()?, b' ' | b')')
                    .then(|| nz_number(value))
                    .flatten();
            }
            ItemKind::List => {
                if scan.peek()? != b'(' {
                    return None;
                }
                scan.group()?;
            }
            ItemKind::Word => {
                scan.word()?;
            }
        }
        // Another item after a space; `)` ends the items with no UID.
        scan.expect(b' ')?;
    }
}

/// What value a FETCH item name takes, for [`find_uid`].
enum ItemKind {
    Uid,
    /// A parenthesised list.
    List,
    /// An atom or number (`NIL` included); a string or literal stops the scan.
    Word,
}

/// The kind of value each FETCH item takes: RFC 9051 §7.5.2, RFC 7162
/// §3.1.4.1 (`MODSEQ`), RFC 8474 §5 (`EMAILID`, `THREADID`), RFC 8514 §4
/// (`SAVEDATE`), RFC 8970 §3 (`PREVIEW`) and Gmail's `X-GM-*`. An unknown
/// name gives `None`.
fn fetch_item_kind(name: &[u8], section: bool) -> Option<ItemKind> {
    let is = |n: &str| name.eq_ignore_ascii_case(n.as_bytes());
    if section {
        // `BODY[...]`, `BINARY[...]`, `BINARY.SIZE[...]`:
        // an nstring, or a number for `BINARY.SIZE`.
        return ["BODY", "BINARY", "BINARY.SIZE"]
            .iter()
            .any(|n| is(n))
            .then_some(ItemKind::Word);
    }
    if is("UID") {
        Some(ItemKind::Uid)
    } else if ["FLAGS", "ENVELOPE", "BODYSTRUCTURE", "BODY", "MODSEQ"]
        .iter()
        .chain(&["EMAILID", "THREADID", "X-GM-LABELS"])
        .any(|n| is(n))
    {
        Some(ItemKind::List)
    } else if [
        "RFC822.SIZE",
        "INTERNALDATE",
        "RFC822",
        "RFC822.HEADER",
        "RFC822.TEXT",
        "SAVEDATE",
        "PREVIEW",
        "X-GM-MSGID",
        "X-GM-THRID",
    ]
    .iter()
    .any(|n| is(n))
    {
        Some(ItemKind::Word)
    } else {
        None
    }
}

/// A cursor over an unreadable FETCH for [`find_uid`]. Every step returns
/// `None` at a string, a literal, the line's end or the end of the bytes.
struct UidScan<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> UidScan<'a> {
    fn step(&mut self) {
        self.pos = self.pos.saturating_add(1);
    }

    fn peek(&self) -> Option<u8> {
        match self.bytes.get(self.pos).copied()? {
            b'"' | b'{' | b'\r' | b'\n' => None,
            b => Some(b),
        }
    }

    fn expect(&mut self, want: u8) -> Option<()> {
        if self.peek()? != want {
            return None;
        }
        self.step();
        Some(())
    }

    /// A non-empty run of bytes up to a space, bracket, string or literal.
    fn word(&mut self) -> Option<&'a [u8]> {
        let start = self.pos;
        while !matches!(self.peek()?, b' ' | b'(' | b')' | b'[' | b']') {
            self.step();
        }
        self.bytes.get(start..self.pos).filter(|w| !w.is_empty())
    }

    /// A `(...)` or `[...]` group, nested ones included, up to its close.
    /// Each closer must match its opener: `(a]` is unreadable, not a group
    /// (#2068 self-review), so a stray `]` can't end a list early and put a
    /// keyword where an item name stands.
    fn group(&mut self) -> Option<()> {
        let mut open = Vec::new();
        loop {
            match self.peek()? {
                b'(' => open.push(b')'),
                b'[' => open.push(b']'),
                close @ (b')' | b']') => {
                    open.pop().filter(|want| *want == close)?;
                }
                _ => {}
            }
            self.step();
            if open.is_empty() {
                return Some(());
            }
        }
    }
}

/// RFC 7162 §7: a `mod-sequence-value` is a positive 63-bit integer, 1 to
/// 9223372036854775807; zero and anything larger are not values (#2596).
pub(crate) fn valid_modseq(n: u64) -> Option<u64> {
    (n > 0 && i64::try_from(n).is_ok()).then_some(n)
}

/// An `nz-number` (RFC 9051 §9) that fits a `u32`: digits only, not 0.
fn nz_number(word: &[u8]) -> Option<u32> {
    if word.is_empty() || !word.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(word)
        .ok()?
        .parse::<u32>()
        .ok()
        .filter(|n| *n > 0)
}
