//! Parsing messages into a safe, simple structure, and building new ones.
//!
//! [`parse_message`] turns raw message bytes into a [`ParsedMessage`]. It
//! never panics and enforces the limits in [`limits`]. [`build_message`]
//! builds a new plain-text message, and [`parse_address_list`] parses the
//! recipient lists people type.

#![forbid(unsafe_code)]

pub mod address;
pub mod auth;
pub mod autocrypt;
pub mod bidi;
pub mod build;
pub mod calendar;
mod dots;
pub mod filename;
mod headers;
pub mod image_meta;
mod invisible;
pub mod joiner;
pub mod limits;
pub mod listed;
mod marks;
mod model;
pub mod org;
pub mod protected;
mod psl;
mod quote;
pub mod richtext;
mod sanitize;
mod snippet;
mod text_chars;
mod trackers;
pub mod unsubscribe;

use mail_parser::{MessageParser, PartFlags, PartKind};

pub use address::{
    address_chars, address_chars_cut, check_addr_spec, hidden_in_address, idn_joiners_kept,
    is_idn_joiner, parse_address_list, reads_as_dot, split_address_list, AddressEntry,
    AddressProblem, InvalidAddress, SplitList, DOT_LOOKALIKES, IDNA_DOTS,
};
pub use bidi::{
    is_bidi_control, is_bidi_override, is_right_to_left_letter, name_is_blank, name_reorders,
    shown_name, strip_bidi, strip_name_reordering,
};
pub use build::{
    build_message, build_parts, format_date, is_autocrypt_field, new_message_id,
    pgp_encrypted_message, pgp_signed_message, smime_enveloped_message, smime_signed_entity,
    smime_signed_message, AddressField, BuildError, CalendarPart, DispositionReport, MessageParts,
    OutgoingAttachment, OutgoingMessage, TransferEncoding, MAX_ATTACHMENT_BYTES,
};
pub use dots::{digit_full_stop, holds_a_dot, map_dots, map_dots_as, reorders_text};
pub use filename::safe_filename;
pub use image_meta::{photo_details_status, strip_photo_details, PhotoDetails, Stripped};
pub use invisible::{is_default_ignorable, is_invisible};
pub use joiner::{is_kept_joiner, is_kept_variation_selector, joiner_in_word};
pub use listed::{
    card_part, cid_url, forwarded_part_ids, is_listed, listed, listed_in_order, listed_part_ids,
    mentions_pgp, mentions_smime, protocol_parts, shown_html, CID_URL_PREFIX, SHOWN_IMAGE_TYPES,
};
pub use marks::is_non_spacing_mark;
pub use model::{Address, AttachmentInfo, Disposition, ParsedMessage, Priority, UnsanitisedHtml};
pub use quote::{forward_marker_start, split_html_quote, split_plain_quote};
pub use snippet::{html_snippet, looks_like_html};
pub use text_chars::{
    draft_chars, line_chars, line_shows_nothing, own_chars, own_line_chars, shown_chars,
};

/// The priority given by `X-Priority`, `Importance` and `Priority` header
/// values (#264): for clients that get the header values on their own, as
/// JMAP's `header:…:asText` does.
pub fn priority_of(
    x_priority: Option<&str>,
    importance: Option<&str>,
    priority: Option<&str>,
) -> Priority {
    headers::priority(x_priority, importance, priority)
}
pub use sanitize::{
    blank_in_link_text, invisible_in_link_text, sanitize_html, LinkText, SanitizeOptions,
    SanitizedHtml, LINK_TEXT_CUT, LINK_TEXT_PARTS, MAX_LINKS, MAX_LINK_TEXT_CHARS,
};
pub use trackers::{TrackerHit, TrackerKind};

/// The name of this crate.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

/// Why a message could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MimeError {
    /// The input is larger than [`limits::MAX_INPUT_BYTES`].
    #[error("message is larger than {} bytes", limits::MAX_INPUT_BYTES)]
    TooLarge,
    /// MIME parts nest deeper than [`limits::MAX_DEPTH`].
    #[error("message nests deeper than {} levels", limits::MAX_DEPTH)]
    TooDeep,
    /// The message has more than [`limits::MAX_PARTS`] parts.
    #[error("message has more than {} parts", limits::MAX_PARTS)]
    TooManyParts,
    /// The parser found no message in the input (for example, it is empty).
    #[error("no message found in input")]
    Empty,
}

/// Parses `raw` with the limits in [`limits`] enforced.
fn parse_limited(raw: &[u8]) -> Result<mail_parser::Message<'_>, MimeError> {
    if raw.len() > limits::MAX_INPUT_BYTES {
        return Err(MimeError::TooLarge);
    }
    // The parser counts the top-level message as one level and stops at its
    // limit, so ask for one more than we allow and detect the stop. The part
    // limit works the same way.
    let parser = MessageParser::new()
        .max_depth(limits::MAX_DEPTH.saturating_add(1))
        .max_parts(limits::MAX_PARTS.saturating_add(1));
    let message = parser.parse(raw).ok_or(MimeError::Empty)?;

    if message.parts().len() > limits::MAX_PARTS {
        return Err(MimeError::TooManyParts);
    }
    // A container left unopened at the depth limit is flagged.
    if message
        .parts()
        .any(|p| p.flags().contains(PartFlags::LIMIT_REACHED))
    {
        return Err(MimeError::TooDeep);
    }
    Ok(message)
}

/// Lower-case `type/subtype` of a part, `application/octet-stream` if missing.
fn mime_type_of(part: &mail_parser::MessagePart<'_>) -> String {
    part.content_type()
        .map(|ct| match ct.subtype() {
            Some(sub) => format!("{}/{}", ct.ctype(), sub),
            None => ct.ctype().to_owned(),
        })
        .map(|s| headers::clean(&s).to_ascii_lowercase())
        .unwrap_or_else(|| "application/octet-stream".to_owned())
}

/// The id part of a List-Id value (RFC 2919 §3): inside the angle
/// brackets if there are any, lower-case; `None` if it isn't plausible.
fn list_id_of(value: &str) -> Option<String> {
    let id = match (value.rfind('<'), value.rfind('>')) {
        (Some(a), Some(b)) if a < b => value.get(a + 1..b).unwrap_or(value),
        _ => value,
    };
    let id = id.trim().to_ascii_lowercase();
    let ok = !id.is_empty()
        && id.len() <= 255
        && id.contains('.')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+' | '='));
    ok.then_some(id)
}

/// Parses raw message bytes.
pub fn parse_message(raw: &[u8]) -> Result<ParsedMessage, MimeError> {
    let message = parse_limited(raw)?;

    let root = message.root();

    // RFC 8621 §4.1.4: each body list holds, in reading order, the parts
    // of its own kind, parts of the other kind standing in for a missing
    // version, and inline media (the media are files, below). Every text
    // part is read (#1610), one after the other with a break between
    // them, as the CRLF before a boundary belongs to the boundary
    // (RFC 2046 §5.1.1, #1611).
    let mut text_plain: Option<String> = None;
    for part in root.text_body() {
        // Invalid charsets fall back to lossy UTF-8 inside `text()`.
        let text = match part.kind() {
            PartKind::Text => part.text().map(|t| t.into_owned()),
            PartKind::Html => part.html_utf8().map(|h| snippet::html_to_lines(&h)),
            _ => None,
        };
        // An empty text/plain part is still an (empty) text body, as before
        // #1611; an empty HTML part adds nothing to the text.
        let keep = |t: &String| !t.is_empty() || matches!(part.kind(), PartKind::Text);
        if let Some(t) = text.filter(keep) {
            let all = text_plain.get_or_insert_with(String::new);
            if !all.is_empty() && !t.is_empty() && !all.ends_with('\n') {
                all.push('\n');
            }
            all.push_str(&t);
        }
    }
    // A plain-only message stays plain: its text part is in the HTML list
    // too, standing in for the HTML it doesn't have.
    let has_html_part = root
        .html_body()
        .any(|part| matches!(part.kind(), PartKind::Html));
    let mut html: Option<String> = None;
    if has_html_part {
        for part in root.html_body() {
            let piece = match part.kind() {
                PartKind::Html => part.html_utf8().map(|h| h.into_owned()),
                // Escaped: a text part never becomes markup, even when it
                // holds some (a list footer, a second note: #1610). No
                // html/body wrapper: it follows another part's markup.
                PartKind::Text => part.text().map(|t| {
                    let mut out = String::with_capacity(t.len());
                    richtext::escape(&t, &mut out);
                    out
                }),
                _ => None,
            };
            // An empty HTML part is still an (empty) HTML body, as before
            // #1610; only the separator skips it.
            if let Some(p) = piece {
                let all = html.get_or_insert_with(String::new);
                if !all.is_empty() && !p.is_empty() {
                    all.push_str("<br>");
                }
                all.push_str(&p);
            }
        }
    }
    // A `text/plain` part that holds an HTML document previews as its text,
    // like a `text/html` part (#1232). Only the snippet: `text_plain` keeps
    // what the sender wrote, so the reader keeps its URLs and a draft that
    // starts with `<html>` reopens as written.
    let plain_holds_html = text_plain.as_deref().is_some_and(snippet::looks_like_html);
    // One line per block, so adjacent blocks don't run together in the
    // text (a draft's body, the reply quote) or the snippet (#391, #446).
    let html_lines = html.as_deref().map(snippet::html_to_lines);
    // The reader shows the HTML part whenever there is one, so the snippet
    // comes from it too: a `text/plain` alternative that says something
    // else, such as an unfilled `{{MailBody}}` placeholder, never reaches
    // the list (#1277). An HTML part with no text (one image) falls back
    // to the plain part below. Like an HTML-only message's, the snippet
    // holds text the sanitiser hides (`display:none`, so a preheader):
    // `html_to_lines` drops only head, style, script and template content.
    let from_html = html_lines
        .as_deref()
        .map(snippet::snippet)
        .filter(|s| !s.is_empty());
    if text_plain.is_none() {
        text_plain = html_lines;
    }

    let attachments = file_parts(&root)
        .into_iter()
        .map(|FilePart { part, inline }| {
            let mime_type = mime_type_of(&part);
            let disposition = if inline {
                Disposition::Inline
            } else {
                Disposition::Attachment
            };
            AttachmentInfo {
                part_id: part.id().to_string(),
                filename: headers::clean_opt(part.attachment_name()),
                mime_type,
                size: part.decoded_len(),
                content_id: headers::clean_opt(part.content_id()),
                disposition,
            }
        })
        .collect();

    let (invite_part, invite) = invite_of(&root).unzip();

    let hdrs = root.headers();
    let raw_header = |name: &str| {
        hdrs.get(name)
            .and_then(|h| headers::raw_value(h.raw_value()))
    };
    // Every non-empty line, joined with `, ` in header order, and how many
    // there are: `get` gives only the last one, and a sender may split its
    // unsubscribe ways over several (#3160).
    let all_lines = |name: &str| {
        let lines: Vec<String> = hdrs
            .all(name)
            .filter_map(|h| headers::raw_value(h.raw_value()))
            .collect();
        ((!lines.is_empty()).then(|| lines.join(", ")), lines.len())
    };
    let (list_unsubscribe, list_unsubscribe_lines) = all_lines("List-Unsubscribe");

    let snippet = from_html.unwrap_or_else(|| match text_plain.as_deref() {
        Some(t) if plain_holds_html => snippet::html_snippet(t),
        t => snippet::snippet(t.unwrap_or("")),
    });

    Ok(ParsedMessage {
        subject: headers::clean_opt(root.subject()),
        from: headers::addresses(root.from()),
        sender: headers::addresses(root.sender()),
        reply_to: headers::addresses(root.reply_to()),
        to: headers::addresses(root.to()),
        cc: headers::addresses(root.cc()),
        bcc: headers::addresses(root.bcc()),
        date: root.date().map(|d| d.to_timestamp()),
        message_id: headers::clean_opt(root.message_id()),
        in_reply_to: root
            .in_reply_to()
            .map(|l| headers::clean_list(l.iter()))
            .unwrap_or_default(),
        references: root
            .references()
            .map(|l| headers::clean_list(l.iter()))
            .unwrap_or_default(),
        list_unsubscribe,
        list_unsubscribe_post: all_lines("List-Unsubscribe-Post").0,
        list_unsubscribe_lines,
        list_id: raw_header("List-Id").and_then(|v| list_id_of(&v)),
        priority: headers::priority(
            raw_header("X-Priority").as_deref(),
            raw_header("Importance").as_deref(),
            raw_header("Priority").as_deref(),
        ),
        disposition_notification_to: disposition_notification_to(hdrs.iter()),
        return_path: raw_header("Return-Path").and_then(|v| one_address(&v)),
        trace: hdrs
            .iter()
            .filter_map(|h| {
                let name = h.name();
                let kind = if name.as_str().eq_ignore_ascii_case("Received") {
                    auth::TraceHeader::Received
                } else if name.as_str().eq_ignore_ascii_case("Authentication-Results") {
                    auth::TraceHeader::AuthenticationResults
                } else {
                    return None;
                };
                headers::raw_value(h.raw_value()).map(kind)
            })
            .take(limits::MAX_TRACE_HEADERS)
            .collect(),
        text_plain,
        text_html: html.map(UnsanitisedHtml::new),
        attachments,
        snippet,
        invite,
        invite_part,
    })
}

/// One file of a message: an attached or inline part.
struct FilePart<'m> {
    part: mail_parser::MessagePart<'m>,
    /// Shown in the body rather than offered only as a file.
    inline: bool,
}

/// The message's files, each once, in message order (#1609): the parts of
/// RFC 8621 `attachments`, and the media of the two body lists. While a
/// `multipart/mixed` still needs both bodies, an inline image, audio or
/// video part outside `alternative` and `related` goes into both body
/// lists and not into `attachments` (RFC 8621 §4.1.4). Such a part is
/// inline, whatever its Content-Disposition says (an `attachment` one
/// never reaches a body list). Every file API reads this list, so a part
/// `parse_message` lists can be found, shown and saved.
fn file_parts<'m>(root: &mail_parser::MessageRef<'m>) -> Vec<FilePart<'m>> {
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<FilePart<'m>> = Vec::new();
    // Body lists first: a part in a body list is inline even when it is in
    // `attachments` too (an image in a `mixed` under `alternative`).
    for part in root.text_body().chain(root.html_body()) {
        if !part.is_text() && seen.insert(part.id()) {
            out.push(FilePart { part, inline: true });
        }
    }
    for part in root.attachments() {
        if seen.insert(part.id()) {
            let inline = part.is_inline();
            out.push(FilePart { part, inline });
        }
    }
    out.sort_by_key(|f| f.part.id());
    out
}

/// Is this part a calendar object: `text/calendar`, `application/ics`, or
/// a file named `*.ics`?
fn is_calendar_part(part: &mail_parser::MessagePart<'_>) -> bool {
    let mime = mime_type_of(part);
    mime == "text/calendar"
        || mime == "application/ics"
        || part
            .attachment_name()
            .is_some_and(|n| n.trim().to_ascii_lowercase().ends_with(".ics"))
}

/// The iMIP `method` parameter of a `text/calendar` part (RFC 6047 §2.4).
fn imip_method_of(part: &mail_parser::MessagePart<'_>) -> Option<String> {
    if mime_type_of(part) != "text/calendar" {
        return None;
    }
    part.content_type()?
        .attribute("method")
        .map(|m| headers::clean(m).trim().to_ascii_uppercase())
}

/// The invite a message carries (#263): the `text/calendar` part with an
/// iMIP `method` (RFC 6047 §2.4) if there is one, otherwise the first
/// attached calendar file. `None` if there's none, or it can't be read.
/// Parts inside an attached message don't count: that's someone else's
/// invite. With the invite, the part id it was read from.
fn invite_of(root: &mail_parser::MessageRef<'_>) -> Option<(String, calendar::Invite)> {
    let parts: Vec<mail_parser::MessagePart<'_>> = root.attachments().collect();
    let chosen = parts
        .iter()
        .find(|p| imip_method_of(p).is_some())
        .or_else(|| parts.iter().find(|p| is_calendar_part(p)))?;
    let invite = calendar::parse_invite(&chosen.decoded()).ok()?;
    Some((chosen.id().to_string(), invite))
}

/// The iMIP method of the message's `text/calendar` part, if it has one:
/// how the outbox tells an invite reply (`REPLY`) from other mail.
pub fn imip_method(raw: &[u8]) -> Result<Option<String>, MimeError> {
    let message = parse_limited(raw)?;
    let root = message.root();
    let method = root.attachments().find_map(|p| imip_method_of(&p));
    Ok(method)
}

/// The decoded bytes of one attached or inline part.
#[derive(Clone, PartialEq, Eq)]
pub struct InlinePart {
    /// Lower-case `type/subtype`, as in [`AttachmentInfo::mime_type`].
    pub mime_type: String,
    /// The bytes after transfer decoding.
    pub bytes: Vec<u8>,
}

impl std::fmt::Debug for InlinePart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print message content (AGENTS.md §4.4).
        f.debug_struct("InlinePart")
            .field("mime_type", &self.mime_type)
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

/// The first attached or inline part whose Content-ID is `content_id`
/// (compared without angle brackets, as [`AttachmentInfo::content_id`] holds
/// it), for showing `cid:` images (RFC 2392). `None` if no part has that id
/// or `content_id` is empty. Enforces the same limits as [`parse_message`].
pub fn inline_part(raw: &[u8], content_id: &str) -> Result<Option<InlinePart>, MimeError> {
    if content_id.is_empty() {
        return Ok(None);
    }
    let message = parse_limited(raw)?;
    let found = file_parts(&message.root())
        .into_iter()
        .find(|f| headers::clean_opt(f.part.content_id()).as_deref() == Some(content_id));
    Ok(found.map(|f| inline_data_of(&f.part)))
}

/// Every attached or inline part that has a Content-ID, decoded, keyed by
/// that id (without angle brackets, as [`inline_part`] takes it), in
/// message order. When two parts share an id only the first is kept, as
/// [`inline_part`] finds it. One parse for all the `cid:` images of a
/// message (#1377). Enforces the same limits as [`parse_message`].
pub fn inline_parts(raw: &[u8]) -> Result<Vec<(String, InlinePart)>, MimeError> {
    inline_parts_where(raw, |_| true)
}

/// [`inline_parts`], keeping only the parts whose lower-case
/// `type/subtype` passes `keep`. A part left out is never copied out of
/// the message, so a large attachment that has a Content-ID (Apple Mail
/// gives every part one) costs nothing (#1555 review). Ids are still taken
/// in message order before `keep` is asked: when two parts share an id and
/// the first is left out, so is the id, as [`inline_part`] finds only the
/// first.
pub fn inline_parts_where(
    raw: &[u8],
    keep: impl Fn(&str) -> bool,
) -> Result<Vec<(String, InlinePart)>, MimeError> {
    let parts = inline_parts_capped(raw, keep, usize::MAX, usize::MAX)?;
    Ok(parts
        .into_iter()
        .map(|p| {
            let bytes = p.bytes.unwrap_or_default();
            (
                p.content_id,
                InlinePart {
                    mime_type: p.mime_type,
                    bytes,
                },
            )
        })
        .collect())
}

/// One part found by [`inline_parts_capped`].
#[derive(Clone, PartialEq, Eq)]
pub struct CappedInlinePart {
    /// The Content-ID without angle brackets.
    pub content_id: String,
    /// Lower-case `type/subtype`.
    pub mime_type: String,
    /// The bytes after transfer decoding, or `None` for a part over a cap,
    /// which is never decoded.
    pub bytes: Option<Vec<u8>>,
}

impl std::fmt::Debug for CappedInlinePart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print message content (AGENTS.md §4.4).
        f.debug_struct("CappedInlinePart")
            .field("mime_type", &self.mime_type)
            .field("bytes", &self.bytes.as_ref().map(Vec::len))
            .finish_non_exhaustive()
    }
}

/// [`inline_parts_where`], decoding at most `part_max` bytes of any one
/// part and `total_max` in all (#1377 review: Apple Mail gives attached
/// photos Content-IDs too, so a message's "inline" images can be tens of
/// megabytes). A part's encoded size, which is never smaller than its
/// decoded size, is what's measured, so a part over either cap is never
/// decoded: it's listed with `bytes: None`, and the parts after it still
/// come, so a small logo after a large photo is decoded.
pub fn inline_parts_capped(
    raw: &[u8],
    keep: impl Fn(&str) -> bool,
    part_max: usize,
    total_max: usize,
) -> Result<Vec<CappedInlinePart>, MimeError> {
    let message = parse_limited(raw)?;
    let mut seen = std::collections::HashSet::new();
    let mut total = 0usize;
    let mut out = Vec::new();
    for FilePart { part, .. } in file_parts(&message.root()) {
        let Some(id) = headers::clean_opt(part.content_id()) else {
            continue;
        };
        if id.is_empty() || !seen.insert(id.clone()) {
            continue;
        }
        let mime_type = mime_type_of(&part);
        if !keep(&mime_type) {
            continue;
        }
        let encoded = part.raw_body().len();
        // Both caps, and the running total, count encoded bytes.
        let fits = total
            .checked_add(encoded)
            .filter(|&sum| encoded <= part_max && sum <= total_max);
        let bytes = fits.map(|sum| {
            total = sum;
            part.decoded().into_owned()
        });
        out.push(CappedInlinePart {
            content_id: id,
            mime_type,
            bytes,
        });
    }
    Ok(out)
}

fn inline_data_of(part: &mail_parser::MessagePart<'_>) -> InlinePart {
    InlinePart {
        mime_type: mime_type_of(part),
        bytes: part.decoded().into_owned(),
    }
}

/// One attached part, decoded, with its file name (as sent; not safe to
/// use as a path, see [`safe_filename`]).
#[derive(Clone, PartialEq, Eq)]
pub struct AttachmentData {
    pub filename: Option<String>,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

impl std::fmt::Debug for AttachmentData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AttachmentData")
            .field("mime_type", &self.mime_type)
            .field("bytes", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

/// The attached or inline part with this `part_id` (as in
/// [`AttachmentInfo::part_id`]), decoded. `None` if there is none.
pub fn attachment_part(raw: &[u8], part_id: &str) -> Result<Option<AttachmentData>, MimeError> {
    let message = parse_limited(raw)?;
    let found = file_parts(&message.root())
        .into_iter()
        .find(|f| f.part.id().to_string() == part_id);
    Ok(found.map(|f| data_of(&f.part)))
}

fn data_of(part: &mail_parser::MessagePart<'_>) -> AttachmentData {
    AttachmentData {
        filename: headers::clean_opt(part.attachment_name()),
        mime_type: mime_type_of(part),
        bytes: part.decoded().into_owned(),
    }
}

/// Every attached (not inline) part, decoded, in order: for forwarding a
/// message with its attachments. One parse for all of them (#1372), with
/// the same not-inline test [`parse_message`] uses for
/// [`Disposition::Attachment`].
pub fn attachments_of(raw: &[u8]) -> Result<Vec<AttachmentData>, MimeError> {
    let message = parse_limited(raw)?;
    let out = file_parts(&message.root())
        .into_iter()
        .filter(|f| !f.inline)
        .map(|f| data_of(&f.part))
        .collect();
    Ok(out)
}

/// The files a forward takes along ([`forwarded_part_ids`]), decoded, in
/// message order (#1405): every part the reader lists, and an invite's own
/// calendar part (#2043). An inline PDF or an iPhone photo beside a plain
/// body goes; an image the body shows (its folded quote included) doesn't,
/// and neither do PGP/MIME's protocol parts, such as a signature. The
/// forward's body is plain text, so a shown image isn't sent. The nameless
/// calendar part the reader shows as the invite card goes as
/// [`INVITE_FILENAME`], so the forward still works as an invite and its
/// file has a name.
pub fn forwarded_attachments_of(raw: &[u8]) -> Result<Vec<AttachmentData>, MimeError> {
    let parsed = parse_message(raw)?;
    let ids = forwarded_part_ids(raw, &parsed);
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let card = card_part(&parsed);
    let message = parse_limited(raw)?;
    let out = file_parts(&message.root())
        .into_iter()
        .filter(|f| ids.contains(&f.part.id().to_string()))
        .map(|f| {
            let mut data = data_of(&f.part);
            if card == Some(f.part.id().to_string().as_str()) {
                data.filename = Some(INVITE_FILENAME.to_owned());
            }
            data
        })
        .collect();
    Ok(out)
}

/// The name a forward gives the invite's nameless calendar part (#2043).
pub const INVITE_FILENAME: &str = "invite.ics";

/// At most this many `Delivered-To` addresses are read from one message.
const MAX_DELIVERED_TO: usize = 16;

/// An HTML signature (a JMAP identity's, #1661) as plain text for the
/// compose body: sanitised first, with remote content off so no image is
/// ever loaded, then one line per block. Scripts, styles and images leave
/// no text.
#[must_use]
pub fn html_signature_text(html: &str) -> String {
    let safe = sanitize::sanitize_html(
        &UnsanitisedHtml::new(html.to_owned()),
        &SanitizeOptions {
            allow_remote_content: false,
            // No scheme: every `cid:` image is dropped.
            cid_url: |_| String::new(),
        },
    );
    snippet::html_to_lines(&safe.html)
}

/// The `Delivered-To` addresses the receiving servers added to `raw`'s
/// top-level header (#1661): where the message was delivered, which a
/// forwarding or alias address leaves out of To and Cc. Earliest hop first:
/// each server prepends its trace fields (RFC 5321 §4.4), so the lowest is
/// the address the message was first delivered to, before a forward.
///
/// Only the fields above the last `Received` count: the ones below it are in
/// the header the sender wrote, before any server took the message (#1675
/// review). Not above the first `Received`: a forward through an alias adds
/// one between its Delivered-To fields. With no `Received`, none count: a
/// server that delivers a message adds one (RFC 5321 §4.4), so a header
/// without any was never received. Of more than [`MAX_DELIVERED_TO`], the
/// topmost are kept: the ones the user's own server added last.
/// Only the header block is parsed; a value that isn't an address is
/// skipped. Delivered-To is a trace field some servers add (RFC 9228).
pub fn delivered_to(raw: &[u8]) -> Result<Vec<String>, MimeError> {
    let message = parse_limited(autocrypt::header_block(raw))?;
    let fields = message.root().headers();
    let Some(last_received) = fields
        .iter()
        .rposition(|h| h.name().as_str().eq_ignore_ascii_case("Received"))
    else {
        return Ok(Vec::new());
    };
    let mut out: Vec<String> = fields
        .iter()
        .take(last_received)
        .filter(|h| h.name().as_str().eq_ignore_ascii_case("Delivered-To"))
        .filter_map(|h| headers::raw_value(h.raw_value()))
        .filter_map(|v| parse_address_list(&v).ok())
        .flatten()
        .map(|a| a.email)
        .take(MAX_DELIVERED_TO)
        .collect();
    out.reverse();
    Ok(out)
}

/// The addresses of `Disposition-Notification-To` (RFC 8098 §2.1): empty
/// when there is none, more than one such field, or an address in it that
/// isn't valid. RFC 8098 §2.1 lets a client that can't tell which address is
/// meant send no receipt, so a doubtful field asks for none.
fn disposition_notification_to<'x>(
    hdrs: impl Iterator<Item = mail_parser::Header<'x>>,
) -> Vec<Address> {
    let mut fields = hdrs.filter(|h| {
        h.name()
            .as_str()
            .eq_ignore_ascii_case("Disposition-Notification-To")
    });
    let (Some(field), None) = (fields.next(), fields.next()) else {
        return Vec::new();
    };
    headers::raw_value(field.raw_value())
        .and_then(|v| parse_address_list(&v).ok())
        .unwrap_or_default()
}

/// The one address in a `Return-Path` value such as `<ann@example.org>`
/// (RFC 5322 §3.6.7); `None` for `<>` (RFC 5321 §4.5.5) or anything else.
fn one_address(value: &str) -> Option<String> {
    match parse_address_list(value).ok()?.as_slice() {
        [one] => Some(one.email.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_html_signature_becomes_safe_text() {
        let html = "<div>Ana <b>Example</b></div><script>alert(1)</script>\
                    <style>p{}</style><img src=\"https://example.com/t.png\">\
                    <p>Sales</p>";
        assert_eq!(html_signature_text(html), "Ana Example\nSales");
        assert_eq!(html_signature_text(""), "");
    }

    #[test]
    fn every_delivered_to_is_read_and_junk_skipped() -> Result<(), MimeError> {
        let raw = b"Delivered-To: Admin@Example.org\r\nDelivered-To: not an address\r\n\
            Delivered-To: <alice@example.org>\r\nReceived: from mx.example.net\r\n\
            To: bob@example.net\r\n\r\n\
            Delivered-To: body@example.org\r\n";
        assert_eq!(
            delivered_to(raw)?,
            ["alice@example.org", "Admin@Example.org"]
        );
        assert!(delivered_to(b"To: bob@example.net\r\n\r\nHi\r\n")?.is_empty());
        Ok(())
    }

    /// #1675 review: a Delivered-To the sender wrote, below every Received,
    /// doesn't count; nor does one with no Received at all.
    #[test]
    fn a_delivered_to_below_the_last_received_is_left_out() -> Result<(), MimeError> {
        let raw = b"Delivered-To: alice@example.org\r\nReceived: from a.example.net\r\n\
            Delivered-To: admin@example.org\r\nReceived: from b.example.net\r\n\
            Delivered-To: forged@example.org\r\nTo: bob@example.net\r\n\r\nHi\r\n";
        assert_eq!(
            delivered_to(raw)?,
            ["admin@example.org", "alice@example.org"]
        );
        assert!(delivered_to(b"Delivered-To: forged@example.org\r\n\r\nHi\r\n")?.is_empty());
        Ok(())
    }

    /// #1675 self-review: past the cap, the topmost fields are kept, so
    /// many lower ones can't crowd out what the user's server added.
    #[test]
    fn past_the_cap_the_topmost_delivered_to_fields_are_kept() -> Result<(), MimeError> {
        let mut raw = String::from("Delivered-To: alice@example.org\r\n");
        for i in 0..MAX_DELIVERED_TO {
            raw.push_str(&format!("Delivered-To: n{i}@example.org\r\n"));
        }
        raw.push_str("Received: from a.example.net\r\nTo: bob@example.net\r\n\r\nHi\r\n");
        let found = delivered_to(raw.as_bytes())?;
        assert_eq!(found.len(), MAX_DELIVERED_TO);
        assert_eq!(found.last().map(String::as_str), Some("alice@example.org"));
        Ok(())
    }

    #[test]
    fn attachments_round_trip() -> Result<(), Box<dyn std::error::Error>> {
        let png: Vec<u8> = (0..=255u8).cycle().take(5000).collect();
        let draft = OutgoingMessage {
            from: Address {
                name: Some("Ana".into()),
                email: "ana@example.org".into(),
            },
            to: vec![Address {
                name: None,
                email: "bob@example.net".into(),
            }],
            subject: "Photos".into(),
            body_text: "See attached.\nThanks".into(),
            attachments: vec![
                OutgoingAttachment {
                    filename: "Été à Paris – photo.png".into(),
                    mime_type: "image/png".into(),
                    bytes: png.clone(),
                },
                OutgoingAttachment {
                    filename: "notes\r\nBcc: x@evil.example.txt".into(),
                    mime_type: "text/plain\r\nX: y".into(),
                    bytes: b"hello\r\nworld".to_vec(),
                },
                OutgoingAttachment {
                    filename: String::new(),
                    mime_type: "application/pdf".into(),
                    bytes: Vec::new(),
                },
            ],
            ..OutgoingMessage::default()
        };
        let raw = build_message(&draft)?;
        let text = String::from_utf8_lossy(&raw);
        assert!(!text.contains("\nBcc:"), "no header injection");
        assert!(raw.split(|b| *b == b'\n').all(|l| l.len() <= 998));
        let parsed = parse_message(&raw)?;
        assert_eq!(
            parsed
                .text_plain
                .as_deref()
                .map(|t| t.trim_end().replace("\r\n", "\n")),
            Some("See attached.\nThanks".to_owned())
        );
        let names: Vec<Option<String>> = parsed
            .attachments
            .iter()
            .map(|a| a.filename.clone())
            .collect();
        assert_eq!(
            names,
            [
                Some("Été à Paris – photo.png".to_owned()),
                // The line break never survives; the colon goes too since #711 (the received-name
                // rules: not allowed in a Windows file name).
                Some("notesBcc x@evil.example.txt".to_owned()),
                Some("attachment".to_owned()),
            ]
        );
        let types: Vec<&str> = parsed
            .attachments
            .iter()
            .map(|a| a.mime_type.as_str())
            .collect();
        assert_eq!(
            types,
            ["image/png", "application/octet-stream", "application/pdf"]
        );
        let all = attachments_of(&raw)?;
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].bytes, png);
        assert_eq!(all[1].bytes, b"hello\r\nworld");
        assert!(all[2].bytes.is_empty());
        let first = attachment_part(&raw, &parsed.attachments[0].part_id)?.ok_or("part")?;
        assert_eq!(first.bytes, png);
        assert_eq!(attachment_part(&raw, "999")?, None);
        Ok(())
    }

    #[test]
    fn too_many_attachment_bytes_are_refused() {
        let draft = OutgoingMessage {
            from: Address {
                name: None,
                email: "ana@example.org".into(),
            },
            to: vec![Address {
                name: None,
                email: "bob@example.net".into(),
            }],
            attachments: vec![OutgoingAttachment {
                filename: "big.bin".into(),
                mime_type: "application/octet-stream".into(),
                bytes: vec![0; MAX_ATTACHMENT_BYTES + 1],
            }],
            ..OutgoingMessage::default()
        };
        assert_eq!(build_message(&draft), Err(BuildError::TooLarge));
    }

    #[test]
    fn crate_name_matches() {
        assert_eq!(CRATE_NAME, "mailcrane-mime");
    }
}
