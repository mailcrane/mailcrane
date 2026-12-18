//! Building a new plain-text message (RFC 5322, MIME RFC 2045–2047).
//!
//! [`build_message`] turns an [`OutgoingMessage`] into bytes ready for SMTP:
//! CRLF line endings, no line over 998 octets, folded headers, encoded words
//! for non-ASCII text, and never a `Bcc:` header. Header injection is not
//! possible: line breaks in the subject and names are replaced, and
//! addresses containing them are rejected.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::address::{check_addr_spec, AddressProblem};
use crate::model::Address;

/// Largest body accepted, in bytes. Quoted-printable can triple it, which
/// still fits in [`crate::limits::MAX_INPUT_BYTES`].
pub const MAX_BODY_BYTES: usize = 10 * 1024 * 1024;

/// Most recipients (To, Cc and Bcc together) in one message.
pub const MAX_RECIPIENTS: usize = 500;

/// RFC 5322 §2.1.1: lines SHOULD be at most 78 characters.
const FOLD_AT: usize = 78;
/// RFC 2045 §6.7 rule 5: encoded lines at most 76 characters.
const QP_LINE: usize = 76;
/// RFC 5322 §2.1.1: lines MUST be at most 998 characters.
const MAX_LINE: usize = 998;
/// Longest word kept as plain text in a header before switching to encoded
/// words, so a folded line can never pass [`MAX_LINE`].
const MAX_PLAIN_WORD: usize = 900;
/// Raw bytes per RFC 2047 encoded word: 45 bytes is 60 base64 chars, plus
/// `=?UTF-8?B?` and `?=` makes 72, under the limit of 75 (§2).
const WORD_BYTES: usize = 45;

/// How the body is encoded for transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TransferEncoding {
    /// Quoted-printable (RFC 2045 §6.7): 7-bit safe, works with any server.
    #[default]
    QuotedPrintable,
    /// Raw UTF-8 (`8bit`). Only for servers that announce `8BITMIME`
    /// (RFC 6152). Falls back to quoted-printable when a line is too long
    /// for 8bit or the text contains NUL.
    EightBit,
}

/// A new message to build.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OutgoingMessage {
    /// The sender. Its domain is used in the Message-ID.
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    /// Recipients that get the message but are never written into it.
    pub bcc: Vec<Address>,
    /// Where replies go (RFC 5322 §3.6.2), such as a JMAP identity's
    /// `replyTo` (#1661). An address that isn't a valid addr-spec is left
    /// out; empty writes no Reply-To.
    pub reply_to: Vec<Address>,
    pub subject: String,
    /// The plain-text body. Any line endings; they become CRLF.
    pub body_text: String,
    pub encoding: TransferEncoding,
    /// The Message-ID this replies to, without angle brackets
    /// (RFC 5322 §3.6.4). Written as `In-Reply-To` if it is a valid id.
    pub in_reply_to: Option<String>,
    /// The thread's Message-IDs, oldest first, without angle brackets.
    /// Written as `References`; invalid ids are left out.
    pub references: Vec<String>,
    /// A fixed Message-ID (without angle brackets) instead of a random one,
    /// for a draft that keeps its id across versions. Ignored if invalid.
    pub message_id: Option<String>,
    /// A draft: may have no recipients yet.
    pub is_draft: bool,
    /// Files to attach (M2-04). With any, the message is `multipart/mixed`.
    pub attachments: Vec<OutgoingAttachment>,
    /// Rich text (M2-09). With it, the body is `multipart/alternative`: the
    /// plain-text version (from this, not `body_text`), then the HTML.
    pub rich: Option<crate::richtext::RichDoc>,
    /// The priority to mark it with (#264): High writes `X-Priority: 1
    /// (Highest)` and `Importance: high`, Low `X-Priority: 5 (Lowest)` and
    /// `Importance: low`; Normal writes nothing.
    pub priority: crate::Priority,
    /// A calendar object to send as iMIP (RFC 6047 §2.4), such as an invite
    /// reply (#263). With it, the body is `multipart/alternative` with the
    /// `text/calendar` part last (RFC 2046 §5.1.4: the richest version).
    pub calendar: Option<CalendarPart>,
    /// A complete `Autocrypt` header field (#528, Autocrypt Level 1 "The Autocrypt Header"), as
    /// `mailcrane_pgp::format_autocrypt` writes it: `Autocrypt: …`, folded, ending in CRLF. Written
    /// among the outer headers, so a signed or encrypted message carries it too. A value that
    /// isn't a well-formed `Autocrypt` field ([`is_autocrypt_field`]) is left out.
    pub autocrypt: Option<String>,
    /// Ask for a read receipt (#264): writes `Disposition-Notification-To`
    /// naming [`Self::from`]'s address (RFC 8098 §2.1). Never written on a
    /// read receipt itself ([`Self::report`]).
    pub request_read_receipt: bool,
    /// Make this a read receipt (#264): the body is `multipart/report` with
    /// [`Self::body_text`] as its text and the report after it (RFC 8098
    /// §3, RFC 6522). [`Self::rich`] and [`Self::calendar`] are not written.
    pub report: Option<DispositionReport>,
}

/// The `message/disposition-notification` part of a read receipt (RFC 8098
/// §3.2): the user displayed the message and chose to send the receipt.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DispositionReport {
    /// The Message-ID of the message read, without angle brackets. Written
    /// as `Original-Message-ID` (§3.2.5) if it is a valid id.
    pub original_message_id: Option<String>,
}

/// Whether `field` is one well-formed `Autocrypt` header field to write as it is: the name, then
/// printable ASCII, each line break a CRLF followed by a space or tab (a fold, RFC 5322 §2.2.3),
/// no line over 998 characters (§2.1.1), and a final CRLF. So nothing given here can end the
/// header block or add another field (AGENTS.md §4.6).
pub fn is_autocrypt_field(field: &str) -> bool {
    let Some(body) = field.strip_suffix("\r\n") else {
        return false;
    };
    let named = body
        .get(..10)
        .is_some_and(|name| name.eq_ignore_ascii_case("Autocrypt:"));
    named
        && body.split("\r\n").enumerate().all(|(i, line)| {
            line.len() <= 998
                && (i == 0 || line.starts_with([' ', '\t']))
                && !line.trim().is_empty()
                && line
                    .bytes()
                    .all(|b| b == b'\t' || (b' '..=b'~').contains(&b))
        })
}

/// An iMIP calendar part (RFC 6047 §2.4).
#[derive(Clone, PartialEq, Eq, Default)]
pub struct CalendarPart {
    /// The iTIP method, written as the part's `method` parameter; it must
    /// be the calendar object's METHOD. Letters only.
    pub method: String,
    /// The calendar object, CRLF line breaks.
    pub ics: String,
}

impl std::fmt::Debug for CalendarPart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Invites hold names, addresses and places; keep them out of logs.
        f.debug_struct("CalendarPart")
            .field("method", &self.method)
            .finish_non_exhaustive()
    }
}

/// A file attached to a new message.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct OutgoingAttachment {
    /// The file name shown to the recipient. Encoded per RFC 2231 when it
    /// isn't plain ASCII; line breaks and quotes are removed.
    pub filename: String,
    /// `type/subtype`; anything malformed becomes `application/octet-stream`.
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

impl std::fmt::Debug for OutgoingAttachment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // File contents and names are user data; keep them out of logs.
        f.debug_struct("OutgoingAttachment")
            .field("bytes", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

/// Largest total size of attachments, in bytes. Base64 adds a third, which
/// keeps a message under about 47 MB; many providers refuse over 25 MB, and
/// the apps warn about that.
pub const MAX_ATTACHMENT_BYTES: usize = 35 * 1024 * 1024;

/// Which address header a problem is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AddressField {
    From,
    To,
    Cc,
    Bcc,
}

/// Why a message could not be built. Carries no message content, so it is
/// safe to log.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BuildError {
    /// An address is not valid; `index` counts from 0 within `field`.
    #[error("invalid address in {field:?} at {index}: {problem:?}")]
    InvalidAddress {
        field: AddressField,
        index: usize,
        problem: AddressProblem,
    },
    /// To, Cc and Bcc are all empty.
    #[error("no recipients")]
    NoRecipients,
    /// More than [`MAX_RECIPIENTS`] recipients.
    #[error("more than {MAX_RECIPIENTS} recipients")]
    TooManyRecipients,
    /// The body is larger than [`MAX_BODY_BYTES`].
    #[error("body is larger than {MAX_BODY_BYTES} bytes")]
    TooLarge,
    /// The system's random number source failed.
    #[error("no random numbers available")]
    Random,
    /// The calendar part's method is empty or not letters only.
    #[error("invalid calendar method")]
    InvalidCalendarMethod,
}

/// Builds the message, with the current time as `Date` and a new random
/// `Message-ID` at the sender's domain.
pub fn build_message(draft: &OutgoingMessage) -> Result<Vec<u8>, BuildError> {
    let date = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|_| BuildError::Random)?;
    build_with(draft, date, &random)
}

/// [`build_message`] with a fixed date (Unix seconds, UTC) and Message-ID
/// randomness, for tests.
pub(crate) fn build_with(
    draft: &OutgoingMessage,
    date: i64,
    random: &[u8; 16],
) -> Result<Vec<u8>, BuildError> {
    let parts = build_parts_with(draft, date, random, BodyEncoding::Draft(draft.encoding))?;
    let mut out = parts.headers;
    out.extend_from_slice(&parts.entity);
    Ok(out)
}

/// A message split for OpenPGP (RFC 3156): the outer RFC 5322 headers, and
/// the MIME entity that gets signed or encrypted.
#[derive(Clone, PartialEq, Eq)]
pub struct MessageParts {
    /// Date, From, To, Cc, Subject, Message-ID, In-Reply-To, References, the
    /// priority headers and `MIME-Version`, each line ending in CRLF; no
    /// Content-Type and no blank line after them.
    pub headers: Vec<u8>,
    /// The body entity: its own Content-Type and transfer encoding, a blank
    /// line, then the body, CRLF line ends throughout, ending in CRLF.
    pub entity: Vec<u8>,
    /// Hex from the Message-ID randomness, for boundaries.
    id: String,
}

impl std::fmt::Debug for MessageParts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Message content stays out of logs: sizes only.
        f.debug_struct("MessageParts")
            .field("headers", &self.headers.len())
            .field("entity", &self.entity.len())
            .finish()
    }
}

/// Builds the message as [`build_message`] does, split into its outer
/// headers and its body entity, for signing or encrypting (RFC 3156).
///
/// The entity is 7-bit whatever [`OutgoingMessage::encoding`] says, as
/// RFC 3156 §3 and §5 require of signed data: text is quoted-printable
/// (trailing whitespace, and a `.` or `From ` starting a line, encoded so no
/// relay changes them), attachments base64, lines within 76 characters,
/// CRLF line ends.
pub fn build_parts(draft: &OutgoingMessage) -> Result<MessageParts, BuildError> {
    let date = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|_| BuildError::Random)?;
    build_parts_with(draft, date, &random, BodyEncoding::SevenBit)
}

/// [`build_parts`] with a fixed date and randomness, for tests.
#[cfg(test)]
pub(crate) fn build_parts_fixed(
    draft: &OutgoingMessage,
    date: i64,
    random: &[u8; 16],
) -> Result<MessageParts, BuildError> {
    build_parts_with(draft, date, random, BodyEncoding::SevenBit)
}

/// The `multipart/signed` message (RFC 3156 §5): `parts`' outer headers,
/// its entity exactly as signed, then `signature` (armored, a detached
/// signature over [`MessageParts::entity`]) as `application/pgp-signature`.
/// `micalg` is the hash's name as RFC 3156 §5 gives it, such as `pgp-sha256`.
pub fn pgp_signed_message(parts: &MessageParts, micalg: &str, signature: &str) -> Vec<u8> {
    let boundary = format!("=_mcs_{}", parts.id);
    let micalg: String = micalg
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(32)
        .collect();
    // An empty `micalg=` is invalid (RFC 3156 §5); SHA-256 is what we sign with.
    let micalg = if micalg.is_empty() {
        "pgp-sha256".to_owned()
    } else {
        micalg
    };
    let mut out =
        Vec::with_capacity(parts.headers.len() + parts.entity.len() + signature.len() + 512);
    out.extend_from_slice(&parts.headers);
    header(
        &mut out,
        "Content-Type",
        &[
            "multipart/signed;".to_owned(),
            format!("micalg={micalg};"),
            "protocol=\"application/pgp-signature\";".to_owned(),
            format!("boundary=\"{boundary}\""),
        ],
    );
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    // The entity ends in CRLF and the CRLF before the next boundary belongs
    // to the boundary (RFC 2046 §5.1.1), so the signed bytes are the
    // entity's, with its last CRLF.
    out.extend_from_slice(&parts.entity);
    out.extend_from_slice(format!("\r\n--{boundary}\r\n").as_bytes());
    header(
        &mut out,
        "Content-Type",
        &[
            "application/pgp-signature;".to_owned(),
            "name=\"signature.asc\"".to_owned(),
        ],
    );
    header(
        &mut out,
        "Content-Disposition",
        &[
            "attachment;".to_owned(),
            "filename=\"signature.asc\"".to_owned(),
        ],
    );
    out.extend_from_slice(b"\r\n");
    push_crlf_lines(&mut out, signature);
    out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    out
}

/// The `multipart/encrypted` message (RFC 3156 §4): `parts`' outer headers,
/// the `application/pgp-encrypted` part saying `Version: 1`, then `armored`
/// (the OpenPGP message holding [`MessageParts::entity`]) as
/// `application/octet-stream`. The entity itself is not written.
pub fn pgp_encrypted_message(parts: &MessageParts, armored: &str) -> Vec<u8> {
    let boundary = format!("=_mce_{}", parts.id);
    let mut out = Vec::with_capacity(parts.headers.len() + armored.len() + 512);
    out.extend_from_slice(&parts.headers);
    header(
        &mut out,
        "Content-Type",
        &[
            "multipart/encrypted;".to_owned(),
            "protocol=\"application/pgp-encrypted\";".to_owned(),
            format!("boundary=\"{boundary}\""),
        ],
    );
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(b"This is an OpenPGP/MIME encrypted message (RFC 3156).\r\n");
    out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    header(
        &mut out,
        "Content-Type",
        &["application/pgp-encrypted".to_owned()],
    );
    header(
        &mut out,
        "Content-Description",
        &["PGP/MIME version identification".to_owned()],
    );
    out.extend_from_slice(b"\r\nVersion: 1\r\n");
    out.extend_from_slice(format!("\r\n--{boundary}\r\n").as_bytes());
    header(
        &mut out,
        "Content-Type",
        &[
            "application/octet-stream;".to_owned(),
            "name=\"encrypted.asc\"".to_owned(),
        ],
    );
    header(
        &mut out,
        "Content-Disposition",
        &[
            "inline;".to_owned(),
            "filename=\"encrypted.asc\"".to_owned(),
        ],
    );
    out.extend_from_slice(b"\r\n");
    push_crlf_lines(&mut out, armored);
    out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    out
}

/// The S/MIME `multipart/signed` entity (RFC 8551 §3.5.3, RFC 1847 §2.1): its Content-Type,
/// a blank line, `parts`' entity exactly as signed, then `signature` (a DER CMS SignedData
/// detached over [`MessageParts::entity`]) as an `application/pkcs7-signature` part named
/// `smime.p7s`, base64. No outer headers: [`smime_signed_message`] puts them on, and a message
/// signed then encrypted encrypts this entity as it is (RFC 8551 §3.7). `micalg` is `sha-256`
/// or `sha-384` (§3.5.3.2).
pub fn smime_signed_entity(parts: &MessageParts, micalg: &str, signature: &[u8]) -> Vec<u8> {
    let boundary = format!("=_mcss_{}", parts.id);
    let micalg: String = micalg
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(32)
        .collect::<String>()
        .to_ascii_lowercase();
    // An empty `micalg=` is invalid; SHA-256 is what RSA and P-256 keys sign with.
    let micalg = if micalg.is_empty() {
        "sha-256".to_owned()
    } else {
        micalg
    };
    let mut out = Vec::with_capacity(
        parts
            .entity
            .len()
            .saturating_add(signature.len().saturating_mul(4) / 3)
            .saturating_add(1024),
    );
    header(
        &mut out,
        "Content-Type",
        &[
            "multipart/signed;".to_owned(),
            "protocol=\"application/pkcs7-signature\";".to_owned(),
            format!("micalg={micalg};"),
            format!("boundary=\"{boundary}\""),
        ],
    );
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(b"This is an S/MIME signed message (RFC 8551).\r\n");
    out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    // The entity ends in CRLF and the CRLF before the next boundary belongs to the boundary
    // (RFC 2046 §5.1.1), so the signed bytes are the entity's, with its last CRLF.
    out.extend_from_slice(&parts.entity);
    out.extend_from_slice(format!("\r\n--{boundary}\r\n").as_bytes());
    header(
        &mut out,
        "Content-Type",
        &[
            "application/pkcs7-signature;".to_owned(),
            "name=\"smime.p7s\"".to_owned(),
        ],
    );
    header(
        &mut out,
        "Content-Transfer-Encoding",
        &["base64".to_owned()],
    );
    header(
        &mut out,
        "Content-Disposition",
        &[
            "attachment;".to_owned(),
            "filename=\"smime.p7s\"".to_owned(),
        ],
    );
    out.extend_from_slice(b"\r\n");
    push_base64_lines(&mut out, signature);
    out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    out
}

/// The S/MIME signed message: `parts`' outer headers, then [`smime_signed_entity`].
pub fn smime_signed_message(parts: &MessageParts, micalg: &str, signature: &[u8]) -> Vec<u8> {
    let entity = smime_signed_entity(parts, micalg, signature);
    let mut out = Vec::with_capacity(parts.headers.len().saturating_add(entity.len()));
    out.extend_from_slice(&parts.headers);
    out.extend_from_slice(&entity);
    out
}

/// The S/MIME encrypted message (RFC 8551 §3.3): `parts`' outer headers, then `cms` (a DER
/// ContentInfo holding the encrypted entity) as `application/pkcs7-mime` named `smime.p7m`,
/// base64. `smime-type` is `authEnveloped-data` when `authenticated` (an AuthEnvelopedData,
/// RFC 8551 §3.3), else `enveloped-data`. [`MessageParts::entity`] isn't written: the caller
/// encrypted it (or the signed entity holding it) into `cms`.
pub fn smime_enveloped_message(parts: &MessageParts, cms: &[u8], authenticated: bool) -> Vec<u8> {
    let smime_type = if authenticated {
        "authEnveloped-data"
    } else {
        "enveloped-data"
    };
    let mut out = Vec::with_capacity(
        parts
            .headers
            .len()
            .saturating_add(cms.len().saturating_mul(4) / 3)
            .saturating_add(cms.len() / 38)
            .saturating_add(512),
    );
    out.extend_from_slice(&parts.headers);
    header(
        &mut out,
        "Content-Type",
        &[
            "application/pkcs7-mime;".to_owned(),
            format!("smime-type={smime_type};"),
            "name=\"smime.p7m\"".to_owned(),
        ],
    );
    header(
        &mut out,
        "Content-Transfer-Encoding",
        &["base64".to_owned()],
    );
    header(
        &mut out,
        "Content-Disposition",
        &[
            "attachment;".to_owned(),
            "filename=\"smime.p7m\"".to_owned(),
        ],
    );
    out.extend_from_slice(b"\r\n");
    push_base64_lines(&mut out, cms);
    out
}

/// `bytes` as base64 in 76-character lines, each ending in CRLF (RFC 2045 §6.8).
fn push_base64_lines(out: &mut Vec<u8>, bytes: &[u8]) {
    // 57 bytes make one 76-character line: no whole-input copy of the encoding.
    for chunk in bytes.chunks(57) {
        out.extend_from_slice(base64(chunk).as_bytes());
        out.extend_from_slice(b"\r\n");
    }
}

/// Armored text, each line ending in CRLF (armor is ASCII, RFC 9580 §6).
fn push_crlf_lines(out: &mut Vec<u8>, text: &str) {
    for line in body_lines(text.trim_end_matches(['\r', '\n'])) {
        out.extend_from_slice(line.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
}

/// How body text is written.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BodyEncoding {
    /// As the draft asks.
    Draft(TransferEncoding),
    /// Quoted-printable that survives any relay unchanged, for an entity
    /// that's signed or encrypted (RFC 3156 §3).
    SevenBit,
}

/// The message as outer headers and body entity, its text in `encoding`.
fn build_parts_with(
    draft: &OutgoingMessage,
    date: i64,
    random: &[u8; 16],
    encoding: BodyEncoding,
) -> Result<MessageParts, BuildError> {
    check_addresses(draft)?;
    if let Some(calendar) = &draft.calendar {
        let m = &calendar.method;
        if m.is_empty() || m.len() > 32 || !m.bytes().all(|b| b.is_ascii_alphabetic()) {
            return Err(BuildError::InvalidCalendarMethod);
        }
    }
    let calendar_len = draft.calendar.as_ref().map_or(0, |c| c.ics.len());
    if draft.body_text.len() > MAX_BODY_BYTES
        || calendar_len > MAX_BODY_BYTES
        || draft
            .attachments
            .iter()
            .map(|a| a.bytes.len())
            .sum::<usize>()
            > MAX_ATTACHMENT_BYTES
    {
        return Err(BuildError::TooLarge);
    }
    let domain = draft
        .from
        .email
        .rsplit_once('@')
        .map(|(_, d)| d)
        .unwrap_or_default();
    let id: String = random.iter().map(|b| format!("{b:02x}")).collect();

    let mut out = Vec::with_capacity(1024);
    header(&mut out, "Date", &[format_date(date)]);
    header(
        &mut out,
        "From",
        &address_units(std::slice::from_ref(&draft.from)),
    );
    if !draft.to.is_empty() {
        header(&mut out, "To", &address_units(&draft.to));
    }
    if !draft.cc.is_empty() {
        header(&mut out, "Cc", &address_units(&draft.cc));
    }
    let reply_to: Vec<Address> = draft
        .reply_to
        .iter()
        .filter(|a| check_addr_spec(&a.email).is_ok())
        .take(MAX_RECIPIENTS)
        .cloned()
        .collect();
    if !reply_to.is_empty() {
        header(&mut out, "Reply-To", &address_units(&reply_to));
    }
    // Bcc is deliberately never written (RFC 5322 §3.6.3 allows leaving it out).
    header(&mut out, "Subject", &unstructured_units(&draft.subject));
    let message_id = match draft.message_id.as_deref().filter(|i| is_msg_id(i)) {
        Some(fixed) => format!("<{fixed}>"),
        None => format!("<{id}@{domain}>"),
    };
    header(&mut out, "Message-ID", &[message_id]);
    if let Some(parent) = draft.in_reply_to.as_deref().filter(|i| is_msg_id(i)) {
        header(&mut out, "In-Reply-To", &[format!("<{parent}>")]);
    }
    let references: Vec<String> = draft
        .references
        .iter()
        .filter(|i| is_msg_id(i))
        .map(|i| format!("<{i}>"))
        .collect();
    if !references.is_empty() {
        header(&mut out, "References", &references);
    }
    match draft.priority {
        crate::Priority::High => {
            header(&mut out, "X-Priority", &["1 (Highest)".to_owned()]);
            header(&mut out, "Importance", &["high".to_owned()]);
        }
        crate::Priority::Low => {
            header(&mut out, "X-Priority", &["5 (Lowest)".to_owned()]);
            header(&mut out, "Importance", &["low".to_owned()]);
        }
        crate::Priority::Normal => {}
    }
    // RFC 8098 §2.1; a receipt never asks for a receipt (§3). From is a valid
    // addr-spec (check_addresses), so it holds no CR, LF or NUL.
    if draft.request_read_receipt && draft.report.is_none() {
        header(
            &mut out,
            "Disposition-Notification-To",
            &[format!("<{}>", draft.from.email)],
        );
    }
    if let Some(field) = draft.autocrypt.as_deref().filter(|f| is_autocrypt_field(f)) {
        out.extend_from_slice(field.as_bytes());
    }
    header(&mut out, "MIME-Version", &["1.0".to_owned()]);
    let headers = out;

    let mut out = Vec::with_capacity(draft.body_text.len() + 1024);
    if draft.attachments.is_empty() {
        write_body(&mut out, draft, &id, encoding);
        return Ok(MessageParts {
            headers,
            entity: out,
            id,
        });
    }
    // RFC 2046 §5.1.1. `=_` can't occur in quoted-printable or base64
    // output, so the boundary never appears inside a part.
    let boundary = format!("=_mc_{id}");
    header(
        &mut out,
        "Content-Type",
        &[
            "multipart/mixed;".to_owned(),
            format!("boundary=\"{boundary}\""),
        ],
    );
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    write_body(&mut out, draft, &id, encoding);
    for attachment in &draft.attachments {
        out.extend_from_slice(format!("\r\n--{boundary}\r\n").as_bytes());
        write_attachment(&mut out, attachment);
    }
    out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    Ok(MessageParts {
        headers,
        entity: out,
        id,
    })
}

/// One attached file: its headers, then base64 in 76-character lines
/// (RFC 2045 §6.8).
fn write_attachment(out: &mut Vec<u8>, a: &OutgoingAttachment) {
    let name = clean_filename(&a.filename);
    header(
        out,
        "Content-Type",
        &[
            format!("{};", safe_mime_type(&a.mime_type)),
            param("name", &name),
        ],
    );
    header(
        out,
        "Content-Disposition",
        &["attachment;".to_owned(), param("filename", &name)],
    );
    header(out, "Content-Transfer-Encoding", &["base64".to_owned()]);
    out.extend_from_slice(b"\r\n");
    let encoded = base64(&a.bytes);
    for chunk in encoded.as_bytes().chunks(76) {
        out.extend_from_slice(chunk);
        out.extend_from_slice(b"\r\n");
    }
}

/// A file name fit for a header parameter: the same rules as a received
/// attachment's ([`crate::safe_filename`]: no control or bidi characters, the
/// last path component only, at most 255 bytes, never empty), which also
/// leaves no quote or backslash to break the quoted parameter (#711). Every
/// outgoing name comes through here, a forwarded original's included.
fn clean_filename(name: &str) -> String {
    crate::safe_filename(name)
}

/// `type/subtype` made of token characters (RFC 2045 §5.1), lower-case;
/// otherwise `application/octet-stream`.
fn safe_mime_type(mime: &str) -> String {
    let m = mime.trim().to_ascii_lowercase();
    let token = |s: &str| {
        !s.is_empty()
            && s.len() <= 127
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$&-^_.+".contains(&b))
    };
    match m.split_once('/') {
        Some((t, s)) if token(t) && token(s) => m,
        _ => "application/octet-stream".to_owned(),
    }
}

/// `name="value"` for plain ASCII, otherwise `name*=UTF-8''percent-encoded`
/// (RFC 2231 §4).
fn param(name: &str, value: &str) -> String {
    if value.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        return format!("{name}=\"{value}\"");
    }
    let mut encoded = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
            encoded.push(char::from(b));
        } else {
            encoded.push_str(&format!("%{b:02X}"));
        }
    }
    format!("{name}*=UTF-8''{encoded}")
}

/// A read receipt's body (RFC 8098 §3, RFC 6522 §3): `multipart/report`
/// of the human-readable text, then the `message/disposition-notification`
/// part. The report is 7-bit ASCII: From, its `rfc822` Final-Recipient
/// (§3.2.4), is an ASCII addr-spec ([`check_addresses`]), and the
/// Message-ID is checked by [`is_msg_id`].
fn write_report(
    out: &mut Vec<u8>,
    draft: &OutgoingMessage,
    report: &DispositionReport,
    id: &str,
    encoding: BodyEncoding,
) {
    let boundary = format!("=_mcr_{id}");
    header(
        out,
        "Content-Type",
        &[
            "multipart/report;".to_owned(),
            "report-type=disposition-notification;".to_owned(),
            format!("boundary=\"{boundary}\""),
        ],
    );
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    write_text(out, "plain", &draft.body_text, encoding);
    out.extend_from_slice(format!("\r\n--{boundary}\r\n").as_bytes());
    header(
        out,
        "Content-Type",
        &["message/disposition-notification".to_owned()],
    );
    out.extend_from_slice(b"\r\n");
    // §3.2.1, §3.2.4, §3.2.5 and §3.2.6: sent because the user chose to,
    // after the message was displayed.
    let mut fields = vec![
        "Reporting-UA: Mailcrane".to_owned(),
        format!("Final-Recipient: rfc822;{}", draft.from.email),
    ];
    if let Some(original) = report
        .original_message_id
        .as_deref()
        .filter(|i| is_msg_id(i))
    {
        fields.push(format!("Original-Message-ID: <{original}>"));
    }
    fields.push("Disposition: manual-action/MDN-sent-manually; displayed".to_owned());
    for field in fields {
        out.extend_from_slice(field.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
}

/// The message body: plain text, or with [`OutgoingMessage::rich`] a
/// `multipart/alternative` of the plain text and then the HTML (RFC 2046
/// §5.1.4: the preferred, richer version last). An
/// [`OutgoingMessage::calendar`] goes last of all (RFC 6047 §2.4).
fn write_body(out: &mut Vec<u8>, draft: &OutgoingMessage, id: &str, encoding: BodyEncoding) {
    if let Some(report) = &draft.report {
        write_report(out, draft, report, id, encoding);
        return;
    }
    if draft.rich.is_none() && draft.calendar.is_none() {
        write_text(out, "plain", &draft.body_text, encoding);
        return;
    }
    let boundary = format!("=_mca_{id}");
    header(
        out,
        "Content-Type",
        &[
            "multipart/alternative;".to_owned(),
            format!("boundary=\"{boundary}\""),
        ],
    );
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    match &draft.rich {
        Some(rich) => {
            write_text(out, "plain", &crate::richtext::to_plain(rich), encoding);
            out.extend_from_slice(format!("\r\n--{boundary}\r\n").as_bytes());
            let html = format!(
                "<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\"></head><body>\n{}</body></html>",
                crate::richtext::to_html(rich)
            );
            write_text(out, "html", &html, encoding);
        }
        None => write_text(out, "plain", &draft.body_text, encoding),
    }
    if let Some(calendar) = &draft.calendar {
        out.extend_from_slice(format!("\r\n--{boundary}\r\n").as_bytes());
        // Letters only, checked in build_with.
        let method = calendar.method.to_ascii_uppercase();
        write_text_part(
            out,
            &[
                "text/calendar;".to_owned(),
                "charset=utf-8;".to_owned(),
                format!("method={method}"),
            ],
            &calendar.ics,
            encoding,
        );
    }
    out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
}

/// One `text/<subtype>` part in UTF-8: its Content-Type and transfer
/// encoding, then the text.
fn write_text(out: &mut Vec<u8>, subtype: &str, text: &str, encoding: BodyEncoding) {
    write_text_part(
        out,
        &[format!("text/{subtype};"), "charset=utf-8".to_owned()],
        text,
        encoding,
    );
}

/// A UTF-8 text part with this Content-Type (as header units): the
/// headers, then the text in 8bit or quoted-printable.
fn write_text_part(out: &mut Vec<u8>, content_type: &[String], text: &str, encoding: BodyEncoding) {
    header(out, "Content-Type", content_type);

    let lines = body_lines(text);
    let eight_bit = encoding == BodyEncoding::Draft(TransferEncoding::EightBit)
        && lines
            .iter()
            .all(|l| l.len() <= MAX_LINE && !l.contains('\0'));
    let cte = if eight_bit {
        "8bit"
    } else {
        "quoted-printable"
    };
    header(out, "Content-Transfer-Encoding", &[cte.to_owned()]);
    out.extend_from_slice(b"\r\n");
    for line in &lines {
        if eight_bit {
            out.extend_from_slice(line.as_bytes());
            out.extend_from_slice(b"\r\n");
        } else {
            quoted_printable_line(out, line.as_bytes(), encoding == BodyEncoding::SevenBit);
        }
    }
}

fn check_addresses(draft: &OutgoingMessage) -> Result<(), BuildError> {
    let fields = [
        (AddressField::From, std::slice::from_ref(&draft.from)),
        (AddressField::To, draft.to.as_slice()),
        (AddressField::Cc, draft.cc.as_slice()),
        (AddressField::Bcc, draft.bcc.as_slice()),
    ];
    for (field, list) in fields {
        for (index, a) in list.iter().enumerate() {
            check_addr_spec(&a.email).map_err(|problem| BuildError::InvalidAddress {
                field,
                index,
                problem,
            })?;
        }
    }
    let count = draft
        .to
        .len()
        .saturating_add(draft.cc.len())
        .saturating_add(draft.bcc.len());
    if count == 0 && !draft.is_draft {
        return Err(BuildError::NoRecipients);
    }
    if count > MAX_RECIPIENTS {
        return Err(BuildError::TooManyRecipients);
    }
    Ok(())
}

/// Writes `Name: unit unit …`, folding before a unit (RFC 5322 §2.2.3) when
/// the line would pass 78 characters. Units contain no CR or LF.
fn header(out: &mut Vec<u8>, name: &str, units: &[String]) {
    out.extend_from_slice(name.as_bytes());
    out.push(b':');
    let mut line_len = name.len() + 1;
    for unit in units {
        // A fold before an empty unit would leave a line of only spaces.
        if !unit.is_empty() && line_len + 1 + unit.len() > FOLD_AT && line_len > name.len() + 1 {
            out.extend_from_slice(b"\r\n");
            line_len = 0;
        }
        out.push(b' ');
        out.extend_from_slice(unit.as_bytes());
        line_len += 1 + unit.len();
    }
    out.extend_from_slice(b"\r\n");
}

/// Longest Message-ID written into `In-Reply-To` or `References`. Real ids are
/// far shorter; this keeps a hostile one from making a header line too long.
const MAX_MSG_ID: usize = 250;

/// Whether `id` (without angle brackets) can be written as a `msg-id`
/// (RFC 5322 §3.6.4): printable ASCII, no spaces, no `<` or `>`, and an `@`.
/// Ids from received mail are hostile input; anything else is left out
/// rather than repaired, so it can't break or inject headers.
fn is_msg_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_MSG_ID
        && id.contains('@')
        && id
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b'<' && b != b'>')
}

/// Replaces line breaks and tabs with spaces and drops other control
/// characters, so the text fits on one header line (AGENTS.md §4.6).
fn one_line(text: &str) -> String {
    text.chars()
        .filter_map(|c| match c {
            '\r' | '\n' | '\t' => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect()
}

/// Whether text can go into a header as it is, rather than as encoded words.
fn plain_ok(text: &str) -> bool {
    text.is_ascii() && !text.contains("=?") && text.split(' ').all(|w| w.len() <= MAX_PLAIN_WORD)
}

/// Units for an unstructured header such as Subject (RFC 5322 §3.2.5).
fn unstructured_units(text: &str) -> Vec<String> {
    let text = one_line(text);
    if plain_ok(&text) {
        // Splitting on single spaces keeps runs of spaces when rejoined.
        text.split(' ').map(str::to_owned).collect()
    } else {
        encoded_words(&text)
    }
}

/// RFC 2047 encoded words, base64, each under 75 characters, never
/// splitting a character. Whitespace between them is ignored when decoding
/// (§6.2), so they can be folded freely.
fn encoded_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut chunk = String::new();
    for c in text.chars() {
        if chunk.len() + c.len_utf8() > WORD_BYTES {
            words.push(format!("=?UTF-8?B?{}?=", base64(chunk.as_bytes())));
            chunk.clear();
        }
        chunk.push(c);
    }
    if !chunk.is_empty() {
        words.push(format!("=?UTF-8?B?{}?=", base64(chunk.as_bytes())));
    }
    words
}

/// Units for a list of addresses: `name <addr>,` each, the last without a
/// comma.
fn address_units(list: &[Address]) -> Vec<String> {
    let mut units = Vec::new();
    for (i, a) in list.iter().enumerate() {
        let name = a.name.as_deref().map(one_line).unwrap_or_default();
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        let last = i + 1 == list.len();
        let comma = if last { "" } else { "," };
        if name.is_empty() {
            units.push(format!("{}{comma}", a.email));
            continue;
        }
        // A quoted string is one unit, so it must fit on a line by itself.
        if !plain_ok(&name) || name.len() > MAX_PLAIN_WORD {
            units.extend(encoded_words(&name));
        } else if name.split(' ').all(|w| w.chars().all(is_atext)) {
            units.extend(name.split(' ').map(str::to_owned));
        } else {
            // RFC 5322 §3.2.4 quoted-string.
            let escaped: String = name
                .chars()
                .flat_map(|c| match c {
                    '"' | '\\' => vec!['\\', c],
                    c => vec![c],
                })
                .collect();
            units.push(format!("\"{escaped}\""));
        }
        units.push(format!("<{}>{comma}", a.email));
    }
    units
}

fn is_atext(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-/=?^_`{|}~".contains(c)
}

/// The body split into lines at CRLF, CR or LF, without the endings.
fn body_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut rest = text;
    while let Some(pos) = rest.find(['\r', '\n']) {
        lines.push(rest.get(..pos).unwrap_or_default());
        let skip = if rest.get(pos..pos + 2) == Some("\r\n") {
            2
        } else {
            1
        };
        rest = rest.get(pos + skip..).unwrap_or_default();
    }
    if !rest.is_empty() || lines.is_empty() {
        lines.push(rest);
    }
    lines
}

/// One line of quoted-printable (RFC 2045 §6.7), with soft line breaks to
/// keep each output line within 76 characters, ending in CRLF.
fn quoted_printable_line(out: &mut Vec<u8>, line: &[u8], strict: bool) {
    let mut len = 0;
    for (i, &b) in line.iter().enumerate() {
        let last = i + 1 == line.len();
        // Rule 3: whitespace at the end of a line must be encoded.
        let mut literal = matches!(b, 33..=60 | 62..=126) || (matches!(b, b' ' | b'\t') && !last);
        let mut width = if literal { 1 } else { 3 };
        // Leave room for the `=` of a soft break, unless this is the end.
        let limit = if last { QP_LINE } else { QP_LINE - 1 };
        if len + width > limit {
            out.extend_from_slice(b"=\r\n");
            len = 0;
        }
        // Strict (for signing): a `.` or `From ` at the start of an output
        // line is encoded, so no SMTP or mbox step can change the line
        // (RFC 3156 §3, RFC 2049 §3): signed text must arrive byte for byte.
        let at_start = strict
            && len == 0
            && (b == b'.' || line.get(i..).is_some_and(|rest| rest.starts_with(b"From ")));
        // At the start of a line the three bytes always fit.
        if literal && at_start {
            literal = false;
            width = 3;
        }
        if literal {
            out.push(b);
        } else {
            out.extend_from_slice(format!("={b:02X}").as_bytes());
        }
        len += width;
    }
    out.extend_from_slice(b"\r\n");
}

fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let sym = |i: u32| char::from(TABLE[(i & 63) as usize]);
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk.first().copied().unwrap_or(0));
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(sym(n >> 18));
        out.push(sym(n >> 12));
        out.push(if chunk.len() > 1 { sym(n >> 6) } else { '=' });
        out.push(if chunk.len() > 2 { sym(n) } else { '=' });
    }
    out
}

/// A new random Message-ID for `domain`, without angle brackets: 32 hex
/// characters, `@`, the domain. For drafts, which keep one id across
/// versions.
pub fn new_message_id(domain: &str) -> Result<String, BuildError> {
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|_| BuildError::Random)?;
    let id: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let domain: String = domain
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-')
        .collect();
    let domain = if domain.is_empty() {
        "localhost".to_owned()
    } else {
        domain
    };
    Ok(format!("{id}@{domain}"))
}

/// RFC 5322 §3.3 date in UTC, such as `Tue, 24 Nov 2026 21:32:00 +0000`.
pub fn format_date(secs: i64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    // Clamp to years 1970–9999 so the arithmetic can't overflow.
    let secs = secs.clamp(0, 253_402_300_799);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let weekday = DAYS
        .get(usize::try_from(days.rem_euclid(7)).unwrap_or(0))
        .copied()
        .unwrap_or("Thu");
    let month = MONTHS
        .get(usize::try_from(m - 1).unwrap_or(0))
        .copied()
        .unwrap_or("Jan");
    format!(
        "{weekday}, {d} {month} {y} {:02}:{:02}:{:02} +0000",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian
/// (Howard Hinnant's `civil_from_days`).
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

#[cfg(test)]
#[path = "build_tests.rs"]
mod tests;
