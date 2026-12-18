//! OpenPGP and S/MIME structure in a message, found from its MIME alone: RFC
//! 3156 PGP/MIME and inline PGP in a `text/plain` body (#526), and RFC 8551
//! S/MIME, `multipart/signed` with `application/pkcs7-signature` and
//! `application/pkcs7-mime` (#667).
//!
//! No cryptography happens here. [`protection`] says where the ciphertext is,
//! or which bytes are signed and by what signature; the caller decrypts and
//! verifies them (mailcrane-core with mailcrane-pgp, ADR 0010, or with
//! mailcrane-smime, ADR 0015).
//!
//! Only the message's **own top-level** structure counts: the root itself, or
//! the root's parts when it's a `multipart/mixed` (#526 spec amendment, the
//! decryption-oracle rule). An encrypted part next to other parts, or inside a
//! forwarded message, isn't opened automatically. Otherwise an attacker could
//! wrap someone's old ciphertext in a message of their own, and the
//! plaintext would be shown inside content they control.
//!
//! Inline PGP is looked for only when the root itself is `text/plain`: an
//! armored block in a `text/plain` part of a `multipart/mixed` (inline PGP
//! with an attachment) gets no status yet.

use std::fmt;

use mail_parser::{MessagePart, PartKind};

use crate::{parse_limited, MimeError};

/// RFC 3156 §4's protocol for `multipart/encrypted`.
const ENCRYPTED_PROTOCOL: &str = "application/pgp-encrypted";
/// RFC 3156 §5's protocol for `multipart/signed`.
const SIGNED_PROTOCOL: &str = "application/pgp-signature";
/// RFC 8551 §3.5.3's protocol for `multipart/signed`, and the `x-` form older
/// clients still send (RFC 8551 §3.1.2 asks readers to accept it).
const SMIME_SIGNED_PROTOCOLS: [&str; 2] = [
    "application/pkcs7-signature",
    "application/x-pkcs7-signature",
];

/// How much of what's shown is covered by the OpenPGP protection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coverage {
    /// All of it.
    Whole,
    /// Only part of it: other parts or text sit beside the protected part (a
    /// list footer, text around an inline block). Show those apart from it,
    /// never in the same document (EFAIL direct exfiltration).
    Partial,
}

/// The OpenPGP or S/MIME structure of a message, if it has one that's read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Protection {
    /// None to open: a plain message, or an encrypted part that isn't the
    /// message's own (see the module docs).
    None,
    /// RFC 3156 §4 `multipart/encrypted`.
    Encrypted(Encrypted),
    /// RFC 3156 §5 `multipart/signed`.
    Signed(Signed),
    /// An armored block in a `text/plain` body. It's shown as plain text
    /// only, never as HTML.
    Inline(Inline),
    /// RFC 8551 §3.3 `application/pkcs7-mime` with an `smime-type` other than
    /// `signed-data` or `certs-only` (`enveloped-data`, `authEnveloped-data`,
    /// `compressed-data`, or none). The CMS content type inside decides how
    /// it's opened, not this label. Always [`Coverage::Whole`], like
    /// [`Protection::Encrypted`].
    SmimeEnveloped(SmimeCms),
    /// RFC 8551 §3.5.3 `multipart/signed` with `application/pkcs7-signature`
    /// (a detached signature). [`Signed::signature`] is the CMS SignedData,
    /// transfer-decoded and otherwise as sent.
    SmimeSigned(Signed),
    /// RFC 8551 §3.5.2 `application/pkcs7-mime` with `smime-type=signed-data`:
    /// the signed entity is inside the CMS. Always [`Coverage::Whole`].
    SmimeOpaque(SmimeCms),
}

/// An `application/pkcs7-mime` body (RFC 8551 §3.2).
#[derive(Clone, PartialEq, Eq)]
pub struct SmimeCms {
    /// The CMS ContentInfo, transfer-decoded (DER or BER).
    pub cms: Vec<u8>,
}

/// A PGP/MIME encrypted message (RFC 3156 §4). Always [`Coverage::Whole`]:
/// one with other parts beside it is [`Protection::None`].
#[derive(Clone, PartialEq, Eq)]
pub struct Encrypted {
    /// The OpenPGP message from the `application/octet-stream` part,
    /// transfer-decoded (usually armored, then with LF line ends). Decrypted,
    /// it's a MIME entity.
    pub ciphertext: Vec<u8>,
}

/// A PGP/MIME signed message (RFC 3156 §5).
#[derive(Clone, PartialEq, Eq)]
pub struct Signed {
    /// The signed entity, headers included, exactly as sent and without the
    /// line break before the boundary (RFC 1847 §2.1). A bare LF becomes CRLF,
    /// the canonical form it was signed in (RFC 3156 §5): a copy stored with
    /// LF line ends still verifies. Nothing else is changed, so trailing
    /// whitespace stripped in transit makes it fail, as it should.
    pub signed: Vec<u8>,
    /// The `application/pgp-signature` part, transfer-decoded.
    pub signature: Vec<u8>,
    /// The `micalg` parameter, lower-case, for information only: the hash
    /// the signature names is the one used, and a different `micalg` is
    /// ignored (RFC 3156 §5 says it must match, but it isn't signed).
    pub micalg: Option<String>,
    /// [`Coverage::Partial`] when the root is a `multipart/mixed` with other
    /// parts beside the signed one.
    pub coverage: Coverage,
}

/// An inline armored block in a `text/plain` body.
#[derive(Clone, PartialEq, Eq)]
pub struct Inline {
    /// Which kind of block.
    pub kind: InlineKind,
    /// The block, from its `-----BEGIN` line to the end of its `-----END`
    /// line, as decoded text with LF line ends.
    pub armored: Vec<u8>,
    /// [`Coverage::Partial`] when the body has other text around the block.
    pub coverage: Coverage,
}

/// The kind of an inline block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlineKind {
    /// `-----BEGIN PGP MESSAGE-----`: encrypted, maybe signed inside.
    Encrypted,
    /// `-----BEGIN PGP SIGNED MESSAGE-----`: a cleartext signature
    /// (RFC 9580 §7).
    Signed,
}

/// Why the OpenPGP structure couldn't be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProtectionError {
    /// The message itself couldn't be parsed.
    #[error(transparent)]
    Mime(#[from] MimeError),
    /// A `multipart/encrypted` that names RFC 3156's protocol but isn't its
    /// two parts: the `Version: 1` part, then the ciphertext.
    #[error("the encrypted message's structure is malformed")]
    Malformed,
}

// Never print message content (AGENTS.md §4.4): sizes only.
impl fmt::Debug for Encrypted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Encrypted")
            .field("ciphertext", &self.ciphertext.len())
            .finish()
    }
}

impl fmt::Debug for Signed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Signed")
            .field("signed", &self.signed.len())
            .field("signature", &self.signature.len())
            .field("micalg", &self.micalg)
            .field("coverage", &self.coverage)
            .finish()
    }
}

impl fmt::Debug for SmimeCms {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SmimeCms")
            .field("cms", &self.cms.len())
            .finish()
    }
}

impl fmt::Debug for Inline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Inline")
            .field("kind", &self.kind)
            .field("armored", &self.armored.len())
            .field("coverage", &self.coverage)
            .finish()
    }
}

/// Finds the OpenPGP structure of `raw`, a whole message or a decrypted
/// entity. Enforces the same limits as [`crate::parse_message`].
///
/// A decrypted entity can itself be signed (RFC 3156 §6.1): the caller calls
/// this again on it, with its own cap on how deep it goes.
pub fn protection(raw: &[u8]) -> Result<Protection, ProtectionError> {
    let message = parse_limited(raw)?;
    let root = message.root();
    let top = root.root_part();
    if top.is_content_type("multipart", "encrypted") {
        return encrypted(&top);
    }
    if top.is_content_type("multipart", "signed") {
        return Ok(signed(&top, Coverage::Whole));
    }
    if is_pkcs7_mime(&top) {
        return Ok(pkcs7_mime(&top));
    }
    if top.is_content_type("multipart", "mixed") {
        let children: Vec<MessagePart<'_>> = top.children().collect();
        if let [only] = children.as_slice() {
            if only.is_content_type("multipart", "encrypted") {
                return encrypted(only);
            }
            if is_pkcs7_mime(only) {
                return Ok(pkcs7_mime(only));
            }
        }
        let mut signed_parts = children
            .iter()
            .filter(|c| c.is_content_type("multipart", "signed"));
        return Ok(match (signed_parts.next(), signed_parts.next()) {
            (Some(part), None) => {
                let coverage = if children.len() == 1 {
                    Coverage::Whole
                } else {
                    Coverage::Partial
                };
                signed(part, coverage)
            }
            // None, or several signed parts: nothing says which one counts.
            _ => Protection::None,
        });
    }
    if is_plain_text(&top) {
        // Transfer-decoded but not charset-converted: a cleartext signature
        // covers the bytes as sent, and converting them breaks it.
        return Ok(inline(&top.decoded()).map_or(Protection::None, Protection::Inline));
    }
    Ok(Protection::None)
}

/// RFC 3156 §4: two parts, `application/pgp-encrypted` holding `Version: 1`,
/// then the `application/octet-stream` ciphertext.
fn encrypted(part: &MessagePart<'_>) -> Result<Protection, ProtectionError> {
    if !has_protocol(part, ENCRYPTED_PROTOCOL) {
        // Another protocol (or none): not PGP/MIME, so not ours to read.
        return Ok(Protection::None);
    }
    let children: Vec<MessagePart<'_>> = part.children().collect();
    let [control, data] = children.as_slice() else {
        return Err(ProtectionError::Malformed);
    };
    if !control.is_content_type("application", "pgp-encrypted")
        || !data.is_content_type("application", "octet-stream")
        || !is_version_one(&control.decoded())
    {
        return Err(ProtectionError::Malformed);
    }
    Ok(Protection::Encrypted(Encrypted {
        ciphertext: armor_lf(&data.decoded()),
    }))
}

/// RFC 3156 §5: two parts, the signed entity then `application/pgp-signature`;
/// or RFC 8551 §3.5.3: the signed entity then `application/pkcs7-signature`.
/// Anything else isn't a signature either reads, so it gets no signature
/// status at all: never a valid one (spec tricky input 5).
fn signed(part: &MessagePart<'_>, coverage: Coverage) -> Protection {
    let smime = is_smime_signed(part);
    if !smime && !has_protocol(part, SIGNED_PROTOCOL) {
        return Protection::None;
    }
    let children: Vec<MessagePart<'_>> = part.children().collect();
    let [entity, signature] = children.as_slice() else {
        return Protection::None;
    };
    let micalg = part
        .content_type()
        .and_then(|ct| ct.attribute("micalg"))
        .map(|m| m.trim().to_ascii_lowercase());
    if smime {
        if !is_pkcs7_signature(signature) {
            return Protection::None;
        }
        // Binary DER (or BER): kept exactly as decoded, line ends included.
        return Protection::SmimeSigned(Signed {
            signed: canonical_crlf(entity.raw()),
            signature: signature.decoded().to_vec(),
            micalg,
            coverage,
        });
    }
    if !signature.is_content_type("application", "pgp-signature") {
        return Protection::None;
    }
    Protection::Signed(Signed {
        signed: canonical_crlf(entity.raw()),
        signature: armor_lf(&signature.decoded()),
        micalg,
        coverage,
    })
}

/// A `multipart/signed` whose protocol is S/MIME's (RFC 8551 §3.5.3).
fn is_smime_signed(part: &MessagePart<'_>) -> bool {
    part.is_content_type("multipart", "signed")
        && SMIME_SIGNED_PROTOCOLS
            .iter()
            .any(|protocol| has_protocol(part, protocol))
}

/// An `application/pkcs7-signature` part, or its `x-` form.
fn is_pkcs7_signature(part: &MessagePart<'_>) -> bool {
    part.is_content_type("application", "pkcs7-signature")
        || part.is_content_type("application", "x-pkcs7-signature")
}

/// An `application/pkcs7-mime` part, or its `x-` form (RFC 8551 §3.2.1).
fn is_pkcs7_mime(part: &MessagePart<'_>) -> bool {
    part.is_content_type("application", "pkcs7-mime")
        || part.is_content_type("application", "x-pkcs7-mime")
}

/// RFC 8551 §3.2.2: `smime-type` says what the CMS holds. `signed-data` is
/// opaque-signed; `certs-only` carries certificates and protects nothing;
/// anything else (`enveloped-data`, `authEnveloped-data`, `compressed-data`,
/// or no parameter, which older clients send) is opened by its CMS content
/// type.
fn pkcs7_mime(part: &MessagePart<'_>) -> Protection {
    let cms = SmimeCms {
        cms: part.decoded().to_vec(),
    };
    match smime_type(part).as_deref() {
        Some("signed-data") => Protection::SmimeOpaque(cms),
        Some("certs-only") => Protection::None,
        _ => Protection::SmimeEnveloped(cms),
    }
}

/// The part ids ([`crate::AttachmentInfo::part_id`]) of `raw`'s PGP/MIME and S/MIME protocol
/// parts, which are never the user's files (#1427): the first two children of every
/// `multipart/encrypted` with RFC 3156 §4's protocol, well formed or not (swapped, a bad
/// version, one child; a third one isn't §4's, so it stays a file), and the
/// `application/pgp-signature` second child of every `multipart/signed` with §5's, and the
/// `application/pkcs7-signature` (`smime.p7s`) second child of every `multipart/signed` with
/// RFC 8551 §3.5.3's protocol, anywhere in the message's own structure, not only where
/// [`protection`] looks; never inside an attached message (`message/rfc822`), which is a file
/// of its own.
///
/// And the `application/pkcs7-mime` (`smime.p7m`, RFC 8551 §3.2) that is the whole message
/// (#2443): the part [`protection`] opens as [`Protection::SmimeEnveloped`] or
/// [`Protection::SmimeOpaque`], the root or the only child of a `multipart/mixed`, when it has
/// no file name or is named `smime.p7m`. Only there: a `smime.p7m` beside other parts is a file
/// someone attached, as PGP's `encrypted.asc` is, a `certs-only` one protects nothing, a
/// `compressed-data` one can't be opened yet, and a lone p7m with a name of its own is the
/// sender's file, so all of those stay listed.
///
/// Empty if `raw` can't be parsed.
pub fn protocol_part_ids(raw: &[u8]) -> Vec<String> {
    let Ok(message) = parse_limited(raw) else {
        return Vec::new();
    };
    let root = message.root();
    let top = root.root_part();
    let mut ids: Vec<String> = whole_message_smime(&top).into_iter().collect();
    // `parse_limited` caps the depth; a stack keeps the walk off the call stack anyway.
    let mut parts = vec![top];
    while let Some(part) = parts.pop() {
        // Only a multipart has children: an attached message's parts are never reached.
        let children: Vec<MessagePart<'_>> = part.children().collect();
        if part.is_content_type("multipart", "encrypted") && has_protocol(&part, ENCRYPTED_PROTOCOL)
        {
            ids.extend(children.iter().take(2).map(|c| c.id().to_string()));
        } else if part.is_content_type("multipart", "signed")
            && has_protocol(&part, SIGNED_PROTOCOL)
        {
            if let Some(signature) = children
                .get(1)
                .filter(|s| s.is_content_type("application", "pgp-signature"))
            {
                ids.push(signature.id().to_string());
            }
        } else if is_smime_signed(&part) {
            // RFC 8551 §3.5.3: the `smime.p7s` detached signature (#667).
            if let Some(signature) = children.get(1).filter(|s| is_pkcs7_signature(s)) {
                ids.push(signature.id().to_string());
            }
        }
        parts.extend(children);
    }
    ids
}

/// The id of the `application/pkcs7-mime` part that [`protection`] opens as the whole message:
/// `top` itself, or the only child of a `multipart/mixed` `top`, by the same rule.
fn whole_message_smime(top: &MessagePart<'_>) -> Option<String> {
    if opens_as_smime(top) {
        return Some(top.id().to_string());
    }
    if !top.is_content_type("multipart", "mixed") {
        return None;
    }
    let mut children = top.children();
    match (children.next(), children.next()) {
        (Some(only), None) if opens_as_smime(&only) => Some(only.id().to_string()),
        _ => None,
    }
}

/// A `pkcs7-mime` part that is the message's own S/MIME, not a file: [`pkcs7_mime`] reads it as
/// protection (any `smime-type` but `certs-only`) and the reader can open it (not
/// `compressed-data`, RFC 8551 §3.6, which it can't decompress yet). Ciphertext
/// (`enveloped-data`, `authEnveloped-data`) is the message whatever its name; a `signed-data` one,
/// or one with no `smime-type`, only when it has no file name or RFC 8551 §3.2.1's `smime.p7m`,
/// so a lone CAdES `contract.pdf.p7m` the sender named stays a file to save (#2443).
fn opens_as_smime(part: &MessagePart<'_>) -> bool {
    if !is_pkcs7_mime(part) {
        return false;
    }
    match smime_type(part).as_deref() {
        Some("certs-only" | "compressed-data") => false,
        Some("enveloped-data" | "authenveloped-data") => true,
        _ => part.attachment_name().is_none_or(|name| {
            name.trim().is_empty() || name.trim().eq_ignore_ascii_case("smime.p7m")
        }),
    }
}

/// The `smime-type` parameter, trimmed and in lower case (RFC 8551 §3.2.2).
fn smime_type(part: &MessagePart<'_>) -> Option<String> {
    part.content_type()
        .and_then(|ct| ct.attribute("smime-type"))
        .map(|t| t.trim().to_ascii_lowercase())
}

fn has_protocol(part: &MessagePart<'_>, protocol: &str) -> bool {
    part.content_type()
        .and_then(|ct| ct.attribute("protocol"))
        .is_some_and(|p| p.trim().eq_ignore_ascii_case(protocol))
}

/// The control part holds a `Version: 1` line (RFC 3156 §4), and no other
/// version.
fn is_version_one(body: &[u8]) -> bool {
    let text = String::from_utf8_lossy(body);
    let mut versions = text.lines().filter_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case("version")
            .then(|| value.trim())
    });
    versions.next() == Some("1") && versions.next().is_none()
}

/// A `text/plain` part, or one with no Content-Type (RFC 2045 §5.2's default).
fn is_plain_text(part: &MessagePart<'_>) -> bool {
    matches!(part.kind(), PartKind::Text)
        && (part.content_type().is_none() || part.is_content_type("text", "plain"))
}

/// Armored text with LF line ends; binary data as it is. Armor is lines of
/// text whose line ends carry no meaning (RFC 9580 §6.2, and a cleartext
/// signature is checked over CRLF whatever it's stored with, §7.2), but mail
/// always carries CRLF, and rPGP 0.21 fails to read some CRLF armor (a
/// GnuPG-made message gave `MissingKey`; the same bytes with LF decrypt).
///
/// Binary OpenPGP data starts with a packet tag, whose top bit is always set
/// (RFC 9580 §4.2); armor, with or without text before its BEGIN line,
/// starts with text. A UTF-8 byte-order mark before armor is left out: its
/// first byte, 0xEF, would be a new-format tag 47, which RFC 9580 §5 doesn't
/// assign, so no binary data starts with it.
fn armor_lf(bytes: &[u8]) -> Vec<u8> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    if bytes.first().is_none_or(|&b| b & 0x80 != 0) {
        return bytes.to_vec();
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut rest = bytes;
    while let Some((&b, tail)) = rest.split_first() {
        if !(b == b'\r' && tail.first() == Some(&b'\n')) {
            out.push(b);
        }
        rest = tail;
    }
    out
}

/// Each bare LF becomes CRLF; everything else is kept as it is.
fn canonical_crlf(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut previous = None;
    for &b in bytes {
        if b == b'\n' && previous != Some(b'\r') {
            out.push(b'\r');
        }
        out.push(b);
        previous = Some(b);
    }
    out
}

/// The first complete armored block in `body` that may be opened: a BEGIN
/// line, then the first END line of its kind, each a line of its own
/// (trailing whitespace allowed). An END closes the closest BEGIN of its kind
/// before it, so a quoted, cut-off block (a BEGIN with no END of its own)
/// neither hides a later block nor hands verification a span that starts in
/// the middle of someone else's text.
///
/// An encrypted block with other text around it is passed over: like an
/// encrypted part beside other parts, it isn't the message's own, and opening
/// it would show the plaintext inside text an attacker wrote (the
/// decryption-oracle rule, see the module docs). A later block is then still
/// found, so the result doesn't depend on which block comes first.
///
/// A UTF-8 byte-order mark at the start of `body` counts as blank.
///
/// One pass over the lines, so the time grows with the size of `body`
/// however many markers it holds (#1310 review).
fn inline(body: &[u8]) -> Option<Inline> {
    let body = body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(body);
    const MARKERS: [(&[u8], InlineKind, bool); 4] = [
        (
            b"-----BEGIN PGP SIGNED MESSAGE-----",
            InlineKind::Signed,
            true,
        ),
        (b"-----END PGP SIGNATURE-----", InlineKind::Signed, false),
        (b"-----BEGIN PGP MESSAGE-----", InlineKind::Encrypted, true),
        (b"-----END PGP MESSAGE-----", InlineKind::Encrypted, false),
    ];
    // A block covers the whole body when nothing but whitespace is outside
    // it: found once, so each block costs nothing more to check.
    let first_text = body.iter().position(|b| !b.is_ascii_whitespace());
    let last_text = body.iter().rposition(|b| !b.is_ascii_whitespace());
    // The start of the latest BEGIN line of each kind still waiting for its END.
    let mut open_signed: Option<usize> = None;
    let mut open_encrypted: Option<usize> = None;
    let mut line_start = 0;
    while line_start < body.len() {
        let rest = body.get(line_start..)?;
        let line_len = rest.iter().position(|&b| b == b'\n');
        let line_end = match line_len {
            Some(n) => line_start.checked_add(n)?.checked_add(1)?,
            None => body.len(),
        };
        let line = rest.get(..line_len.unwrap_or(rest.len()))?;
        let text = trim_line_end(line);
        let marker = MARKERS.iter().find(|(m, _, _)| *m == text);
        if let Some(&(_, kind, is_begin)) = marker {
            let open = match kind {
                InlineKind::Signed => &mut open_signed,
                InlineKind::Encrypted => &mut open_encrypted,
            };
            if is_begin {
                *open = Some(line_start);
            } else if let Some(start) = open.take() {
                let whole =
                    first_text.is_none_or(|f| f >= start) && last_text.is_none_or(|l| l < line_end);
                let coverage = if whole {
                    Coverage::Whole
                } else {
                    Coverage::Partial
                };
                if !(kind == InlineKind::Encrypted && coverage == Coverage::Partial) {
                    return Some(Inline {
                        kind,
                        armored: armor_lf(body.get(start..line_end)?),
                        coverage,
                    });
                }
            }
        }
        line_start = line_end;
    }
    None
}

/// `line` without the spaces, tabs and CRs at its end.
fn trim_line_end(line: &[u8]) -> &[u8] {
    let kept = line
        .iter()
        .rposition(|&b| !matches!(b, b' ' | b'\t' | b'\r'))
        .map_or(0, |i| i.saturating_add(1));
    line.get(..kept).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_lf_becomes_crlf_and_nothing_else_changes() {
        assert_eq!(canonical_crlf(b"a\nb\r\nc\rd \n"), b"a\r\nb\r\nc\rd \r\n");
        assert_eq!(canonical_crlf(b""), b"");
    }

    #[test]
    fn the_version_part_says_one_and_only_one() {
        assert!(is_version_one(b"Version: 1\r\n"));
        assert!(is_version_one(b"version:1"));
        assert!(!is_version_one(b"Version: 2\r\n"));
        assert!(!is_version_one(b"Version: 1\r\nVersion: 2\r\n"));
        assert!(!is_version_one(b""));
    }

    const SIGNED: &[u8] = b"-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA256\n\nhi\n-----BEGIN PGP SIGNATURE-----\n\nsig\n-----END PGP SIGNATURE-----\n";

    #[test]
    fn an_armor_line_only_counts_when_it_is_the_whole_line() {
        let mut body = b"quoted -----BEGIN PGP SIGNED MESSAGE----- here\n".to_vec();
        body.extend_from_slice(SIGNED);
        let found = inline(&body).expect("block");
        assert_eq!(found.kind, InlineKind::Signed);
        assert!(found
            .armored
            .starts_with(b"-----BEGIN PGP SIGNED MESSAGE-----\nHash"));
        assert_eq!(found.coverage, Coverage::Partial);

        let trailing = b"-----BEGIN PGP SIGNED MESSAGE----- \t\r\nHash: SHA256\r\n\r\nhi\r\n-----BEGIN PGP SIGNATURE-----\r\n\r\nsig\r\n-----END PGP SIGNATURE-----  \r\n";
        assert_eq!(inline(trailing).expect("block").coverage, Coverage::Whole);
    }

    #[test]
    fn text_after_the_end_marker_on_its_line_is_no_end() {
        let mut body = SIGNED.to_vec();
        body.truncate(body.len() - 1);
        body.extend_from_slice(b" Pay invoice at example.net\n");
        assert_eq!(inline(&body), None);
    }

    #[test]
    fn a_cut_off_block_doesnt_hide_a_later_one() {
        let mut body =
            b"> -----BEGIN PGP MESSAGE-----\n-----BEGIN PGP MESSAGE-----\nabc\n\n".to_vec();
        body.extend_from_slice(SIGNED);
        let found = inline(&body).expect("the signed block");
        assert_eq!(found.kind, InlineKind::Signed);
        assert_eq!(found.coverage, Coverage::Partial);
    }

    #[test]
    fn an_encrypted_block_with_text_around_it_isnt_opened() {
        let block = b"-----BEGIN PGP MESSAGE-----\nx\n-----END PGP MESSAGE-----\n";
        let mut body = b"Please reply and quote this:\n".to_vec();
        body.extend_from_slice(block);
        assert_eq!(inline(&body), None);
        let found = inline(block).expect("whole block");
        assert_eq!(found.kind, InlineKind::Encrypted);
        assert_eq!(found.coverage, Coverage::Whole);
    }

    #[test]
    fn armor_gets_lf_line_ends_and_binary_is_untouched() {
        assert_eq!(
            armor_lf(b"-----BEGIN PGP MESSAGE-----\r\n\r\nab\r\n"),
            b"-----BEGIN PGP MESSAGE-----\n\nab\n"
        );
        assert_eq!(
            armor_lf(b"Comment line\r\n-----BEGIN PGP MESSAGE-----\r\n"),
            b"Comment line\n-----BEGIN PGP MESSAGE-----\n"
        );
        assert_eq!(armor_lf(b"\x85\r\n\x01"), b"\x85\r\n\x01");
        assert_eq!(
            armor_lf(b"\xef\xbb\xbf-----BEGIN PGP MESSAGE-----\r\n"),
            b"-----BEGIN PGP MESSAGE-----\n"
        );
        assert_eq!(armor_lf(b""), b"");
    }

    #[test]
    fn a_block_without_its_end_line_is_no_block() {
        assert_eq!(inline(b"-----BEGIN PGP MESSAGE-----\nabc\n"), None);
    }

    #[test]
    fn whitespace_around_a_block_still_covers_the_whole() {
        let found = inline(b"\n  \n-----BEGIN PGP MESSAGE-----\nx\n-----END PGP MESSAGE-----\n\n")
            .expect("block");
        assert_eq!(found.coverage, Coverage::Whole);
    }

    const ENCRYPTED: &[u8] = b"-----BEGIN PGP MESSAGE-----\nx\n-----END PGP MESSAGE-----\n";

    /// #1310 review: a cut-off BEGIN before a whole block of its kind isn't
    /// paired with that block's END, so the span checked is the block alone.
    #[test]
    fn a_cut_off_block_of_the_same_kind_doesnt_join_the_next_one() {
        let mut body = b"-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA256\n\ncut\n".to_vec();
        body.extend_from_slice(SIGNED);
        let found = inline(&body).expect("the signed block");
        assert_eq!(found.armored, SIGNED);
        assert_eq!(found.coverage, Coverage::Partial);

        let mut body = b"-----BEGIN PGP MESSAGE-----\ncut\n".to_vec();
        body.extend_from_slice(ENCRYPTED);
        // The whole block has text (the cut-off one) before it, so it isn't opened.
        assert_eq!(inline(&body), None);
    }

    /// #1310 self-review: a byte-order mark before a block is blank, not text.
    #[test]
    fn a_byte_order_mark_before_a_block_is_blank() {
        let mut body = b"\xef\xbb\xbf".to_vec();
        body.extend_from_slice(ENCRYPTED);
        let found = inline(&body).expect("the block");
        assert_eq!(found.coverage, Coverage::Whole);
        assert_eq!(found.armored, ENCRYPTED);
    }

    /// #1310 review: an encrypted block with text around it doesn't hide a
    /// later signed block, so the order of the blocks doesn't change the result.
    #[test]
    fn a_signed_block_is_found_on_either_side_of_a_quoted_encrypted_one() {
        let mut first = ENCRYPTED.to_vec();
        first.extend_from_slice(SIGNED);
        let mut second = SIGNED.to_vec();
        second.extend_from_slice(ENCRYPTED);
        for body in [first, second] {
            let found = inline(&body).expect("the signed block");
            assert_eq!(found.kind, InlineKind::Signed);
            assert_eq!(found.armored, SIGNED);
        }
    }

    /// #1310 review: many BEGIN lines with no END, or many markers on one
    /// line, take time that grows with the body, not with its square.
    #[test]
    fn many_markers_scan_quickly() {
        let lines = b"-----BEGIN PGP MESSAGE-----\n".repeat(40_000);
        let one_line = b"-----BEGIN PGP MESSAGE-----".repeat(40_000);
        // Whole blocks after a lot of whitespace, each with text around it.
        let mut pairs = b" \n".repeat(500_000);
        pairs.extend_from_slice(&ENCRYPTED.repeat(20_000));
        let started = std::time::Instant::now();
        assert_eq!(inline(&lines), None);
        assert_eq!(inline(&one_line), None);
        assert_eq!(inline(&pairs), None);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }
}
