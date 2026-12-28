//! The reader's Share and Print (#1407): `share_text` gives the subject and
//! the shown text, as plain text, for the Android share sheet, and `print_document` the reader's
//! own sanitised document with a header block, for the print framework.
//! Both read the stored message only.

use mailcrane_core::secret_at_rest::KeyWrap;
use mailcrane_mime::parse_message;
use mailcrane_store::{BodyState, MessageId, Store};
use std::sync::Arc;

use crate::messages::{
    display_line, html_document, read_message, MessageAddress, MessageBody, MessageDetail,
    PrintAddresses, Protected, ProtectedBody,
};
use crate::sync::{SyncErrorKind, SyncFailure};

/// The most text one share sends, in UTF-16 code units (Java's string
/// length, 2 bytes each in a parcel). Android copies `EXTRA_TEXT` into the
/// chooser's and the target's `ClipData` too, so the text crosses Binder
/// about three times in one transaction of about 1 MB: 50 000 units keep it
/// near 300 KB (#1407 review), clear of `TransactionTooLargeException`.
pub const MAX_SHARE_UTF16: usize = 50_000;

/// The most subject a share sends, in UTF-16 code units (#1833): a hostile sender's
/// subject goes through the same Binder transaction as the text, so a huge one made
/// the whole share fail quietly. Cut like the text, never splitting a character.
pub const MAX_SHARE_SUBJECT_UTF16: usize = 1_000;

/// What the reader's Share sends (#1407).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShareText {
    /// The subject as the reader shows it; empty when the message has none.
    pub subject: String,
    /// The text the reader shows: the HTML part's visible lines, or the
    /// plain text when there is no HTML part or it has no text,
    /// without control characters other than newline and tab, without bidi
    /// controls, and at most [`MAX_SHARE_UTF16`] UTF-16 units. Empty for a message
    /// with no text.
    pub text: String,
}

/// The subject and the text the reader shows of message `message_id`, for
/// the share sheet: the HTML part's visible text whenever the message has
/// one, as the reader shows that part (#1277), else its plain text. `None`
/// when its body isn't downloaded, or the message is gone. An OpenPGP
/// message shares its decrypted text when it can be opened, never the
/// unprotected parts beside it. It is decrypted through the opened copy the
/// reader's open keeps (`opened_cache`), but records no gossip keys: the
/// reader's open, which Share is offered from, did that (#1407 review).
/// Unwrapping a secret key may block, so call this off the main thread.
#[uniffi::export]
pub fn share_text(db_path: String, message_id: i64) -> Result<Option<ShareText>, SyncFailure> {
    let kw = crate::key_wrap::key_wrap().ok();
    share_text_with(&db_path, message_id, kw.as_ref())
}

fn share_text_with(
    db_path: &str,
    message_id: i64,
    kw: Option<&Arc<dyn KeyWrap>>,
) -> Result<Option<ShareText>, SyncFailure> {
    let store = Store::open(db_path).map_err(|_| storage())?;
    let id = MessageId(message_id);
    let Some(header) = store.get_message_header(id).map_err(|_| storage())? else {
        return Ok(None);
    };
    if header.body_state != BodyState::Fetched {
        return Ok(None);
    }
    let Some(raw) = store.get_body(id).map_err(|_| storage())? else {
        return Ok(None);
    };
    let d = &header.details;
    let opened = crate::opened_cache::open(
        &store,
        kw,
        id,
        &raw,
        d.from_addr.as_deref().unwrap_or_default(),
    );
    let protected = Protected::of(opened.as_deref());
    let lossy = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    // The text of the part the reader shows: the decrypted part alone for an encrypted message.
    let text = match (protected.body, protected.entity) {
        (ProtectedBody::Unprotected, _) => match parse_message(&raw) {
            Ok(parsed) => parsed.shown_text().unwrap_or_default(),
            // As the reader shows a body it can't parse: its source, as text.
            Err(_) => lossy(&raw),
        },
        (ProtectedBody::Entity(_), Some(inner)) => inner.shown_text().unwrap_or_default(),
        (ProtectedBody::Entity(bytes) | ProtectedBody::Text(bytes), _) => lossy(bytes),
    };
    Ok(Some(ShareText {
        subject: cap_utf16(&display_line(&d.subject), MAX_SHARE_SUBJECT_UTF16),
        text: share_clean(&text),
    }))
}

/// `text` cut to at most `max` UTF-16 units, never splitting a character.
fn cap_utf16(text: &str, max: usize) -> String {
    let mut units = 0;
    text.chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= max
        })
        .collect()
}

/// `text` for another app: line ends as `\n`, no control characters but
/// newline and tab, no bidi controls (an override can't reverse what the
/// other app shows), at most [`MAX_SHARE_UTF16`] UTF-16 units, never
/// splitting a character.
fn share_clean(text: &str) -> String {
    let mut units = 0;
    mailcrane_mime::strip_bidi(&text.replace("\r\n", "\n"))
        .chars()
        .map(|c| if c == '\r' { '\n' } else { c })
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .take_while(|c| {
            units += c.len_utf16();
            units <= MAX_SHARE_UTF16
        })
        .collect()
}

/// The print header's words, in the app's language, and the message's date
/// as the app shows it (#1407 review: in the user's time zone and locale).
/// Shown as text: every field is escaped.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PrintLabels {
    pub subject: String,
    pub from: String,
    pub to: String,
    pub cc: String,
    pub date: String,
    /// The message's date, formatted; empty for no Date row.
    pub date_text: String,
}

/// Message `message_id` as one HTML document to print: the document the
/// reader shows (`get_message`'s, built the same way: the same sanitiser,
/// Content-Security-Policy and `cid:` rewrite, and remote images only when
/// `allow_remote` or the sender is trusted), with its folded quote unfolded
/// and a header block at the top: Subject, From, To, Cc and Date, labelled
/// and dated by `labels`, escaped. A name the reader's banner would flag
/// is left out, From's (#2676) and each recipient's (#2718), and each
/// address is the one the reader shows (#2722). A plain-text message is its
/// escaped text in a `<pre>`. `None` when the body isn't downloaded, or the message is
/// gone. It opens the message as the reader does, with the same store
/// writes. Unwrapping a secret key may block, so call this off the main thread.
#[uniffi::export]
pub fn print_document(
    db_path: String,
    message_id: i64,
    allow_remote: bool,
    labels: PrintLabels,
) -> Result<Option<String>, SyncFailure> {
    let kw = crate::key_wrap::key_wrap().ok();
    print_document_with(&db_path, message_id, allow_remote, &labels, kw.as_ref())
}

pub(crate) fn print_document_with(
    db_path: &str,
    message_id: i64,
    allow_remote: bool,
    labels: &PrintLabels,
    kw: Option<&Arc<dyn KeyWrap>>,
) -> Result<Option<String>, SyncFailure> {
    let (detail, stored) = match read_message(db_path, message_id, allow_remote, kw, false) {
        Ok(read) => read,
        Err(SyncFailure::Failed {
            kind: SyncErrorKind::MessageGone,
        }) => return Ok(None),
        Err(e) => return Err(e),
    };
    let header = print_header(&detail, &stored, labels);
    // The reader's rule (`get_message`): a trusted sender's images load as a one-off load's do.
    let allow_remote = allow_remote || detail.images_allowed;
    Ok(match detail.body {
        MessageBody::NotDownloaded => None,
        MessageBody::Html {
            html, quoted_html, ..
        } => Some(with_header(&html, &header, quoted_html.as_deref())),
        MessageBody::Plain { text, quoted } => {
            let mut all = text;
            if let Some(quoted) = quoted {
                if !all.is_empty() && !all.ends_with('\n') {
                    all.push('\n');
                }
                all.push_str(&quoted);
            }
            let pre = if all.is_empty() {
                String::new()
            } else {
                // `dir="auto"`: a right-to-left message prints from the right (#1407 review).
                format!("<pre dir=\"auto\">{}</pre>", escape_html(&all))
            };
            Some(html_document(&format!("{header}{pre}"), None, allow_remote))
        }
    })
}

/// Where `html_document` opens the body, up to its `>`: the body may carry
/// the message's `dir` (#1861). Nothing before it is the message's, and the
/// sanitiser leaves no `<body>` tag in what is.
const BODY_OPEN: &str = "</head><body";
const BODY_CLOSE: &str = "</body></html>";

/// Where the body's content starts in a document `html_document` built.
fn body_start(doc: &str) -> Option<usize> {
    let open = doc.find(BODY_OPEN)? + BODY_OPEN.len();
    Some(open + doc.get(open..)?.find('>')? + 1)
}

/// The reader's document `doc` with `header` first in its body and the body
/// of the `quoted` document (built with the same policy) after it.
fn with_header(doc: &str, header: &str, quoted: Option<&str>) -> String {
    let mut out = doc.to_owned();
    if let Some(start) = body_start(&out) {
        out.insert_str(start, header);
    }
    let quoted_body = quoted.and_then(|q| q.get(body_start(q)?..q.rfind(BODY_CLOSE)?));
    if let (Some(body), Some(end)) = (quoted_body, out.rfind(BODY_CLOSE)) {
        out.insert_str(end, body);
    }
    out
}

/// The header block: one row per header the message has, every label and
/// value escaped. The table takes its direction from its first label, in the
/// app's language, so a right-to-left app prints the labels on the right; each
/// value takes its own.
///
/// A printout has no banner and leaves the app, so its addresses are the
/// ones the reader shows, hidden characters marked: only the real domain,
/// or no address, for one that claims another organisation by itself
/// (#2722, #2718). Every name is the rows' (#2676, #2718): one that claims
/// another organisation is left out, and the address shows alone.
fn print_header(d: &MessageDetail, stored: &PrintAddresses, labels: &PrintLabels) -> String {
    let mut rows = String::new();
    let mut row = |label: &str, value: &str| {
        if !value.is_empty() {
            rows.push_str(&format!(
                "<tr><th style=\"text-align:start;vertical-align:top;\
                 padding-block:0 2px;padding-inline:0 12px\">{}</th>\
                 <td dir=\"auto\" style=\"padding-block:0 2px\">{}</td></tr>",
                escape_html(label),
                escape_html(value)
            ));
        }
    };
    row(&labels.subject, &d.subject);
    let from = MessageAddress {
        name: stored.from_name.clone(),
        email: stored.from.clone(),
    };
    row(&labels.from, &address_text(&from));
    row(&labels.to, &address_list(&stored.to));
    row(&labels.cc, &address_list(&stored.cc));
    row(&labels.date, &labels.date_text);
    format!(
        "<table dir=\"auto\" style=\"border-collapse:collapse;margin:0 0 8px 0\">{rows}</table>\
         <hr style=\"border:0;border-top:1px solid #ccc;margin:0 0 16px 0\">"
    )
}

/// `Name <address>`, or the bare address when it has no name.
fn address_text(a: &MessageAddress) -> String {
    match (a.name.is_empty(), a.email.is_empty()) {
        (_, true) => a.name.clone(),
        (true, false) => a.email.clone(),
        (false, false) => format!("{} <{}>", a.name, a.email),
    }
}

fn address_list(list: &[MessageAddress]) -> String {
    list.iter()
        .map(address_text)
        .filter(|a| !a.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

/// `text` safe as HTML element content and attribute values.
fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

fn storage() -> SyncFailure {
    SyncFailure::Failed {
        kind: SyncErrorKind::Storage,
    }
}

#[cfg(test)]
#[path = "share_print_tests.rs"]
mod tests;
