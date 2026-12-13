//! Indexing the text of messages that were never downloaded (#2052).
//!
//! The background body download ([`super::prefetch`]) keeps to recent,
//! small messages, so a search found nothing in the text of anything
//! older or larger. This pass reads only each message's text part, as its
//! `BODYSTRUCTURE` names it (RFC 9051 §7.5.2), with a partial
//! `BODY.PEEK[<part>]<0.n>` (RFC 9051 §6.4.5): no attachment is downloaded,
//! no `\Seen` flag is set, and the body stays not downloaded. At most
//! [`mailcrane_imap::TEXT_PART_MAX_OCTETS`] of a part are read; a longer one is indexed from
//! its start. An encrypted message (RFC 1847 `multipart/encrypted`, S/MIME
//! `application/pkcs7-mime`) has no text to index: its rows are marked so,
//! and so is a message with no text part a reader shows.
//!
//! Each row is written in one store transaction, only while it still holds
//! the message asked for (#503), so a cancelled run leaves no half-indexed
//! row and the next run carries on with the rest.

use super::initial::{parse_body, SyncError};
use super::prefetch::{BatchOutcome, Candidate};
use crate::events::FolderId;
use mailcrane_imap::{PartText, Session, TextLocation, TextPart};
use mailcrane_store::{MessageId, RowIdentity, Store, TextState};
use std::collections::HashSet;

/// At most this many messages of a folder are indexed in one run, newest
/// first.
pub const MAX_PER_RUN: u32 = 1000;

/// Up to `limit` messages of `folder` whose text was never searched, newest
/// first, leaving out those in `skip` (already tried in this run).
pub fn candidates(
    store: &Store,
    folder: FolderId,
    limit: u32,
    skip: &HashSet<MessageId>,
) -> Result<Vec<Candidate>, SyncError> {
    // Ask for the skipped ones too, so `limit` new ones can still come back.
    let wanted = limit.saturating_add(u32::try_from(skip.len()).unwrap_or(u32::MAX));
    Ok(store
        .text_candidates(folder, wanted)?
        .into_iter()
        .filter(|(id, _)| !skip.contains(id))
        .take(usize::try_from(limit).unwrap_or(usize::MAX))
        .map(|(id, uid)| Candidate { id, uid })
        .collect())
}

/// Indexes one batch over an IMAP session that has the batch's `folder`
/// selected with `uidvalidity`. `saved` counts the rows written (text or
/// no text). A message the server doesn't describe or doesn't return is
/// left as it was, for a later run.
pub async fn imap_text_batch(
    store: &Store,
    session: &mut Session,
    folder: FolderId,
    uidvalidity: u32,
    batch: &[Candidate],
) -> Result<BatchOutcome, SyncError> {
    let mut outcome = BatchOutcome {
        saved: 0,
        tried: batch.iter().map(|c| c.id).collect(),
    };
    let uids: Vec<u32> = batch.iter().map(|c| c.uid).collect();
    let described = session.uid_fetch_headers(&uids).await?;
    let mut wanted: Vec<(u32, String)> = Vec::new();
    let mut parts: Vec<(u32, TextPart)> = Vec::new();
    // A message whose description can't be read has no text this app can
    // find either: not asked for again.
    let mut none: Vec<u32> = described
        .skipped
        .into_iter()
        .flatten()
        .filter(|uid| uids.contains(uid))
        .collect();
    for message in described.messages {
        let (Some(uid), Some(location)) = (message.uid, message.text_part) else {
            continue;
        };
        if !uids.contains(&uid) {
            continue;
        }
        match location {
            TextLocation::Part(part) => {
                wanted.push((uid, part.section.clone()));
                parts.push((uid, part));
            }
            TextLocation::Encrypted | TextLocation::NoText => none.push(uid),
        }
    }
    let identity = |uid| RowIdentity::Imap {
        folder,
        uidvalidity: i64::from(uidvalidity),
        uid,
    };
    let mut write = |uid: u32, text: &str, snippet: &str, state: TextState| {
        let Some(candidate) = batch.iter().find(|c| c.uid == uid) else {
            return Ok::<(), SyncError>(());
        };
        if store.index_text_part_for(candidate.id, identity(uid), text, snippet, state)? {
            outcome.saved = outcome.saved.saturating_add(1);
        }
        Ok(())
    };
    for uid in none {
        write(uid, "", "", TextState::NoText)?;
    }
    if wanted.is_empty() {
        return Ok(outcome);
    }
    for (uid, fetched) in session.uid_fetch_text_parts(&wanted).await? {
        let Some((_, part)) = parts.iter().find(|(u, _)| *u == uid) else {
            continue;
        };
        let (text, snippet) = match fetched {
            PartText::Text { bytes, cut } => decode(part, &bytes, cut),
            PartText::Refused => (String::new(), String::new()),
        };
        if text.trim().is_empty() {
            write(uid, "", "", TextState::NoText)?;
        } else {
            write(uid, &text, &snippet, TextState::TextPart)?;
        }
    }
    Ok(outcome)
}

/// The readable text and snippet of a text part's content, decoded as its
/// transfer encoding and charset say (RFC 2045), through the same parser
/// as a downloaded body, so an HTML part gives its visible words and armour
/// gives nothing. A `cut` part is decoded only up to its last whole word.
fn decode(part: &TextPart, bytes: &[u8], cut: bool) -> (String, String) {
    let encoding = part.encoding.as_deref().unwrap_or("7bit");
    let content = if cut {
        whole_groups(bytes, encoding)
    } else {
        bytes
    };
    // The labels are checked by the parser (letters, digits and `-_.:+`
    // only), so they can't end the header line or add a parameter.
    let mut raw = format!(
        "MIME-Version: 1.0\r\nContent-Type: text/{}",
        if part.html { "html" } else { "plain" }
    );
    if let Some(charset) = &part.charset {
        raw.push_str(&format!("; charset=\"{charset}\""));
    }
    raw.push_str(&format!(
        "\r\nContent-Transfer-Encoding: {encoding}\r\n\r\n"
    ));
    let mut raw = raw.into_bytes();
    raw.extend_from_slice(content);
    let (mut text, snippet) = parse_body(MessageId(0), &raw).into_text();
    if cut {
        // The last word may be half of one, or half a character.
        match text.rfind(char::is_whitespace) {
            Some(end) => text.truncate(end),
            None => text.clear(),
        }
    }
    (text, snippet)
}

/// `bytes` cut back so a transfer encoding decodes them whole: base64 to
/// whole groups of four characters, quoted-printable without a half escape
/// at the end (RFC 2045 §6.7, §6.8).
fn whole_groups<'a>(bytes: &'a [u8], encoding: &str) -> &'a [u8] {
    if encoding.eq_ignore_ascii_case("base64") {
        let mut count: usize = 0;
        let mut end: usize = 0;
        for (i, b) in bytes.iter().enumerate() {
            if b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=') {
                count = count.saturating_add(1);
                if count % 4 == 0 {
                    end = i.saturating_add(1);
                }
            }
        }
        bytes.get(..end).unwrap_or_default()
    } else if encoding.eq_ignore_ascii_case("quoted-printable") {
        let tail = bytes.len().saturating_sub(2);
        match bytes.iter().rposition(|b| *b == b'=') {
            Some(at) if at >= tail => bytes.get(..at).unwrap_or_default(),
            _ => bytes,
        }
    } else {
        bytes
    }
}

#[cfg(test)]
#[path = "text_index_tests.rs"]
mod tests;
