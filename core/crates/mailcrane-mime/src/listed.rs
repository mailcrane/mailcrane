//! Which of a message's files the reader lists (#1405, #1609): the one rule
//! for the reader's list, the paperclip stored when a body is downloaded and
//! the files a forward takes along. Every part is listed except an inline
//! image the body shows: one of a type the reader serves
//! ([`SHOWN_IMAGE_TYPES`]), with a Content-ID, that the HTML shows by its
//! `cid:` URL, the folded quote included: folding is only how the reader
//! shows it, so the logo in an Outlook reply chain's quoted signature is
//! neither listed nor forwarded as a file (#1702). Of parts that share a
//! Content-ID only the first is shown, so the others stay listed. An iPhone
//! photo beside a plain body, an image the HTML never shows, and an SVG or
//! HEIC image stay listed, so they can be saved. An invite's own nameless
//! `text/calendar` part isn't listed either: the reader shows it as the
//! invite card ([`card_part`], #2043), and a forward still takes it along.

use std::collections::HashSet;

use crate::{sanitize_html, ParsedMessage, SanitizeOptions, UnsanitisedHtml};

/// What a `cid:` reference becomes in the shown HTML: this prefix plus the
/// percent-encoded Content-ID, e.g. `mailcrane-cid://part/logo%40example.org`.
pub const CID_URL_PREFIX: &str = "mailcrane-cid://part/";

/// Image types the reader shows inline (and `get_inline_part` serves). SVG
/// and HEIC are not among them.
pub const SHOWN_IMAGE_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/jpg",
    "image/gif",
    "image/webp",
];

/// The URL the sanitiser gives a `cid:` reference to `content_id`.
#[must_use]
pub fn cid_url(content_id: &str) -> String {
    format!("{CID_URL_PREFIX}{}", percent_encode(content_id))
}

/// Percent-encodes everything except RFC 3986 unreserved characters, so a
/// Content-ID is one safe path segment.
fn percent_encode(text: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(b >> 4)]));
            out.push(char::from(HEX[usize::from(b & 0x0f)]));
        }
    }
    out
}

/// The Content-ID a part could be shown by: inline, with a non-empty
/// Content-ID, of a type the reader shows. `None` for any other part.
fn shown_candidate<'a>(
    inline: bool,
    content_id: Option<&'a str>,
    mime_type: &str,
) -> Option<&'a str> {
    let id = content_id.filter(|id| !id.is_empty())?;
    (inline && SHOWN_IMAGE_TYPES.contains(&mime_type)).then_some(id)
}

/// Whether the reader lists a part, taken alone (see [`listed_in_order`] for
/// parts that share a Content-ID). `shown_html` is the sanitised HTML the
/// reader shows, its folded quote included, with `cid:` URLs made by
/// [`cid_url`] (the reader's own rendering, or [`shown_html`]); `None` for a
/// body that shows no HTML. `mime_type` is lower case, as the parser gives it.
#[must_use]
pub fn is_listed(
    inline: bool,
    content_id: Option<&str>,
    mime_type: &str,
    shown_html: Option<&str>,
) -> bool {
    match (shown_candidate(inline, content_id, mime_type), shown_html) {
        // The whole attribute value, so `cid:img1` isn't shown by `cid:img10`.
        (Some(id), Some(html)) => !html.contains(&format!("\"{}\"", cid_url(id))),
        _ => true,
    }
}

/// The HTML the reader shows of `parsed`, for [`is_listed`]: the HTML (or a
/// plain part holding HTML, #1246), its folded quote included, sanitised as
/// the reader does. `None` when there is no HTML or no part it could show, so
/// the sanitiser only runs for a message with an inline image to look for.
#[must_use]
pub fn shown_html(parsed: &ParsedMessage) -> Option<String> {
    let candidate = parsed.attachments.iter().any(|a| {
        shown_candidate(
            a.disposition == crate::Disposition::Inline,
            a.content_id.as_deref(),
            &a.mime_type,
        )
        .is_some()
    });
    if !candidate {
        return None;
    }
    parsed.html_or_plain_html().map(|html| sanitised(&html))
}

/// `html`, its folded quote included, sanitised with the reader's `cid:`
/// URLs. The reader sanitises the new text and the quote apart; neither
/// split moves a `cid:` reference out of an `<img>`. Remote content stays
/// off: it changes no `cid:` image.
fn sanitised(html: &UnsanitisedHtml) -> String {
    let opts = SanitizeOptions {
        allow_remote_content: false,
        cid_url,
    };
    sanitize_html(html, &opts).html
}

/// For each part, given in message order as `(inline, content_id,
/// mime_type)`, whether the reader lists it: [`is_listed`], except that a
/// part whose Content-ID an earlier part already has is always listed. A
/// `cid:` URL shows only the first part with that id
/// ([`crate::inline_part`]), so a second image with the same id would
/// otherwise be neither shown nor listed (#1702).
#[must_use]
pub fn listed_in_order<'a, I>(parts: I, shown_html: Option<&str>) -> Vec<bool>
where
    I: IntoIterator<Item = (bool, Option<&'a str>, &'a str)>,
{
    let mut seen = HashSet::new();
    parts
        .into_iter()
        .map(|(inline, content_id, mime_type)| {
            let first = content_id
                .filter(|id| !id.is_empty())
                .is_none_or(|id| seen.insert(id));
            !first || is_listed(inline, content_id, mime_type, shown_html)
        })
        .collect()
}

/// The part the reader shows as the invite card rather than as a file
/// (#2043): the part [`ParsedMessage::invite`] was read from, when it's a
/// `text/calendar` part with no filename, such as the calendar alternative
/// of an iMIP invite (RFC 6047 §2.4). A named `.ics` file stays a file, and
/// a calendar part that couldn't be read has no card, so it stays listed:
/// a sender can only hide a part the user already sees as the card.
#[must_use]
pub fn card_part(parsed: &ParsedMessage) -> Option<&str> {
    parsed.invite.as_ref()?;
    let id = parsed.invite_part.as_deref()?;
    parsed
        .attachments
        .iter()
        .find(|a| a.part_id == id && a.filename.is_none() && a.mime_type == "text/calendar")
        .map(|a| a.part_id.as_str())
}

/// For each of `parsed.attachments`, in order, whether the reader lists it
/// ([`listed_in_order`]), less the invite card's part ([`card_part`]).
#[must_use]
pub fn listed(parsed: &ParsedMessage) -> Vec<bool> {
    let shown = shown_html(parsed);
    let card = card_part(parsed);
    let mut listed = listed_in_order(
        parsed.attachments.iter().map(|a| {
            (
                a.disposition == crate::Disposition::Inline,
                a.content_id.as_deref(),
                a.mime_type.as_str(),
            )
        }),
        shown.as_deref(),
    );
    for (a, listed) in parsed.attachments.iter().zip(listed.iter_mut()) {
        if Some(a.part_id.as_str()) == card {
            *listed = false;
        }
    }
    listed
}

/// Whether `raw` says "pgp" anywhere, in any case. Every PGP/MIME content
/// type and every armor line does, so a message without it needs no second
/// parse to look for protection.
#[must_use]
pub fn mentions_pgp(raw: &[u8]) -> bool {
    raw.windows(3).any(|w| w.eq_ignore_ascii_case(b"pgp"))
}

/// Whether `raw` says "pkcs7" anywhere, in any case. Every S/MIME content type
/// does (RFC 8551 §3.2: `application/pkcs7-mime`, `application/pkcs7-signature`
/// and their `x-` forms), so a message without it needs no second parse to look
/// for S/MIME (#667).
#[must_use]
pub fn mentions_smime(raw: &[u8]) -> bool {
    raw.windows(5).any(|w| w.eq_ignore_ascii_case(b"pkcs7"))
}

/// The part ids of `raw`'s PGP/MIME and S/MIME protocol parts
/// ([`crate::protected::protocol_part_ids`]), which are never the user's
/// files (#1427): no attachment rows are stored for them and the reader never
/// lists them. Parses `raw` again only when it says "pgp" or "pkcs7"
/// somewhere, as every PGP/MIME and S/MIME content type does.
#[must_use]
pub fn protocol_parts(raw: &[u8]) -> Vec<String> {
    if mentions_pgp(raw) || mentions_smime(raw) {
        crate::protected::protocol_part_ids(raw)
    } else {
        Vec::new()
    }
}

/// The part ids of the files the reader lists for `raw`, parsed as `parsed`,
/// in order: the [`listed`] parts, less the protocol parts
/// ([`protocol_parts`]). Their number decides the paperclip; a forward takes
/// these files along.
#[must_use]
pub fn listed_part_ids(raw: &[u8], parsed: &ParsedMessage) -> Vec<String> {
    part_ids(raw, parsed, None)
}

/// The part ids of the files a forward of `raw`, parsed as `parsed`, takes
/// along, in order: the [`listed_part_ids`], and the invite card's part
/// ([`card_part`]), so a forwarded invite still carries its calendar data
/// (#2043).
#[must_use]
pub fn forwarded_part_ids(raw: &[u8], parsed: &ParsedMessage) -> Vec<String> {
    part_ids(raw, parsed, card_part(parsed))
}

/// The [`listed`] parts' ids and `also`'s, less the protocol parts.
fn part_ids(raw: &[u8], parsed: &ParsedMessage, also: Option<&str>) -> Vec<String> {
    let listed = listed(parsed);
    if !listed.contains(&true) && also.is_none() {
        return Vec::new();
    }
    let protocol = protocol_parts(raw);
    parsed
        .attachments
        .iter()
        .zip(listed)
        .filter(|(a, listed)| {
            (*listed || Some(a.part_id.as_str()) == also) && !protocol.contains(&a.part_id)
        })
        .map(|(a, _)| a.part_id.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_shown_inline_image_of_a_served_type_is_unlisted() {
        let html = format!("<img src=\"{}\">", cid_url("a@example.org"));
        let shown = Some(html.as_str());
        let id = Some("a@example.org");
        assert!(!is_listed(true, id, "image/png", shown));
        // Not inline, another type, no or another Content-ID, no HTML.
        assert!(is_listed(false, id, "image/png", shown));
        assert!(is_listed(true, id, "image/svg+xml", shown));
        assert!(is_listed(true, id, "image/heic", shown));
        assert!(is_listed(true, id, "application/pdf", shown));
        assert!(is_listed(true, None, "image/png", shown));
        assert!(is_listed(true, Some(""), "image/png", shown));
        assert!(is_listed(true, Some("b@example.org"), "image/png", shown));
        assert!(is_listed(true, id, "image/png", None));
    }

    #[test]
    fn of_parts_sharing_a_content_id_only_the_first_can_be_shown() {
        let html = format!("<img src=\"{}\">", cid_url("a"));
        let parts = [
            (true, Some("a"), "image/png"),
            (true, Some("a"), "image/png"),
            (true, Some("b"), "image/png"),
        ];
        assert_eq!(
            listed_in_order(parts, Some(&html)),
            [false, true, true],
            "the second `a` is reachable only from the list"
        );
        // The first part with the id is the one shown, even when it's of a
        // type the reader doesn't serve: then neither is unlisted.
        let parts = [
            (true, Some("a"), "image/svg+xml"),
            (true, Some("a"), "image/png"),
        ];
        assert_eq!(listed_in_order(parts, Some(&html)), [true, true]);
        // Parts without an id don't count as sharing one.
        let parts = [(true, None, "image/png"), (true, Some(""), "image/png")];
        assert_eq!(listed_in_order(parts, Some(&html)), [true, true]);
    }

    #[test]
    fn percent_encoding_keeps_one_safe_segment() {
        assert_eq!(percent_encode("a.b-c_d~e"), "a.b-c_d~e");
        assert_eq!(
            percent_encode("x@y/z?#\"<> %"),
            "x%40y%2Fz%3F%23%22%3C%3E%20%25"
        );
        assert_eq!(percent_encode("é"), "%C3%A9");
        assert_eq!(cid_url("a@x"), "mailcrane-cid://part/a%40x");
    }
}
