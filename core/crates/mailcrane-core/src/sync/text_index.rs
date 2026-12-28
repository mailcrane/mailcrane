//! Indexing the text of messages that were never downloaded (#2052).
//!
//! The background body download ([`super::prefetch`]) keeps to recent,
//! small messages, so a search found nothing in the text of anything
//! older or larger. This pass reads only each message's text part, as its
//! `BODYSTRUCTURE` names it (RFC 9051 §7.5.2), with a partial
//! `BODY.PEEK[<part>]<0.n>` (RFC 9051 §6.4.5): no attachment is downloaded,
//! no `\Seen` flag is set, and the body stays not downloaded. At most
//! [`mailcrane_imap::TEXT_PART_MAX_OCTETS`] of a part are read; a longer one
//! is left to the body download, as is a message with more than one text
//! part shown: the full parse checks all of its text for armour (#526),
//! which one part, or the start of one, can't stand for. An encrypted message (RFC 1847 `multipart/encrypted`, S/MIME
//! `application/pkcs7-mime`) has no text to index: its rows are marked so,
//! and so is a message with no text part a reader shows.
//!
//! A JMAP account gets the same through `Email/get` with its `textBody`
//! values (RFC 8621 §4.2, [`jmap_text`] and
//! [`super::JmapSyncer::text_batch`]): no blob is downloaded.
//!
//! The text kept for search has a byte budget per account (#2124):
//! [`BODY_TEXT_BUDGET_BYTES`]. Newest first: [`budget_gate`] leaves a
//! candidate out, with no fetch, when the account's text is full and the
//! candidate is older than all of it, and while the account is over the
//! budget the job runs [`mailcrane_store::Store::enforce_text_budget_chunk`]
//! before its next batch, one chunk a pass under the account's lock, which
//! blanks the text of the oldest messages past the budget.
//! A dropped message keeps its sender, recipients, subject and attachment
//! names in the index and its downloaded body; `messages.text_dropped` says
//! its text is missing, and it counts as searched without its text. A body fetched for a message (on opening it, when it is not stored yet)
//! indexes its whole text again at once, and the next run's enforcement may drop it again if it is old: a
//! full-body save never waits on a drop. Nothing is indexed again behind the
//! user's back to fill room freed by a deletion: a dropped row stays dropped
//! until its body is fetched again or its bodies are forgotten.
//!
//! Each row is written in one store transaction, only while it still holds
//! the message asked for (#503), so a cancelled run leaves no half-indexed
//! row and the next run carries on with the rest.

use super::initial::{is_encrypted, parse_body, SyncError, ARMOR_MESSAGE};
use super::prefetch::{BatchOutcome, Candidate};
use crate::events::FolderId;
use mailcrane_imap::{PartText, Session, TextLocation, TextPart};
use mailcrane_store::{AccountId, MessageId, RowIdentity, Store, TextState};
use std::collections::HashSet;

/// At most this many messages of a folder are indexed in one run, newest
/// first.
pub const MAX_PER_RUN: u32 = 1000;

/// The most bytes of body text kept in the search index per account (#2124):
/// the UTF-8 bytes of `messages_fts.body_text` over all its folders, from
/// downloaded bodies and text parts alike. Past it the oldest messages by
/// `internal_date` keep only their headers in the index. The figure comes
/// from the measurement in `docs/search-index-size.md`.
pub const BODY_TEXT_BUDGET_BYTES: u64 = 200 * 1024 * 1024;

/// What to do with a text candidate (#2124).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    /// Fetch its text: there is room, or it will push out an older message.
    Take,
    /// Leave it out: the account's text is full of newer mail.
    Skip,
}

/// Whether a message with `candidate_date` (`internal_date`) may have its
/// text indexed while `account` holds at most `budget` bytes of text:
/// [`Gate::Take`] when there is room for a worst-case text part
/// ([`mailcrane_imap::TEXT_PART_MAX_OCTETS`]), or when the candidate is newer
/// than the oldest message indexed (it will evict an older one, newest
/// first); otherwise [`Gate::Skip`].
pub fn budget_gate(
    store: &Store,
    account: AccountId,
    budget: u64,
    candidate_date: i64,
) -> Result<Gate, SyncError> {
    let indexed = store.indexed_text_bytes(account)?;
    let worst = u64::from(mailcrane_imap::TEXT_PART_MAX_OCTETS);
    if indexed.saturating_add(worst) <= budget {
        return Ok(Gate::Take);
    }
    Ok(match store.oldest_indexed_date(account)? {
        Some(oldest) if candidate_date <= oldest => Gate::Skip,
        _ => Gate::Take,
    })
}

/// Applies [`budget_gate`] to `batch` of `folder`: the candidates to fetch,
/// and how many were left out. A left-out message is marked
/// (`Store::mark_text_over_budget`, so no run tries it again) and returned in
/// the second list, to count as tried in this run.
pub fn within_budget(
    store: &Store,
    account: AccountId,
    folder: FolderId,
    budget: u64,
    batch: &[Candidate],
) -> Result<(Vec<Candidate>, Vec<MessageId>), SyncError> {
    let ids: Vec<MessageId> = batch.iter().map(|c| c.id).collect();
    let dates: std::collections::HashMap<MessageId, i64> =
        store.internal_dates(&ids)?.into_iter().collect();
    let mut take = Vec::new();
    let mut skip = Vec::new();
    for candidate in batch {
        // A row gone meanwhile has no date: let the batch find it missing.
        let Some(date) = dates.get(&candidate.id) else {
            take.push(*candidate);
            continue;
        };
        match budget_gate(store, account, budget, *date)? {
            Gate::Take => take.push(*candidate),
            Gate::Skip => skip.push(candidate.id),
        }
    }
    store.mark_text_over_budget(folder, &skip)?;
    Ok((take, skip))
}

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
/// no text). Every message of the batch is written, so none is taken up
/// again by a later run, except those the server refused for now
/// ([`PartText::Later`]) and, when the call fails, all of them. A message
/// the server doesn't describe, or whose text part it doesn't return, is
/// marked as having no text to index: its text is found once its body is
/// downloaded.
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
    let mut none: Vec<u32> = Vec::new();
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
            // Several text parts: the full parse checks them all for
            // armour (#526), so one part alone can't be indexed.
            TextLocation::Encrypted | TextLocation::NoText | TextLocation::Several => {
                none.push(uid)
            }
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
    // Every message but those asked for again later gets a row state.
    let mut left: HashSet<u32> = uids.iter().copied().collect();
    for uid in none {
        left.remove(&uid);
        write(uid, "", "", TextState::NoText)?;
    }
    let fetched = if wanted.is_empty() {
        Vec::new()
    } else {
        session.uid_fetch_text_parts(&wanted).await?
    };
    for (uid, fetched) in fetched {
        let Some((_, part)) = parts.iter().find(|(u, _)| *u == uid) else {
            continue;
        };
        left.remove(&uid);
        let (text, snippet) = match fetched {
            // What lies past the cut is unknown: armour there hides the
            // whole text in the full parse (#526), so none is indexed.
            PartText::Text { cut: true, .. } | PartText::Refused => (String::new(), String::new()),
            PartText::Text { bytes, cut: false } => decode(part, &bytes),
            PartText::Later => continue,
        };
        if text.trim().is_empty() {
            write(uid, "", "", TextState::NoText)?;
        } else {
            write(uid, &text, &snippet, TextState::TextPart)?;
        }
    }
    // Not described, no text part, or its part not returned (`NIL`).
    for uid in left {
        write(uid, "", "", TextState::NoText)?;
    }
    Ok(outcome)
}

/// The text, snippet and state to store for a JMAP email's text values
/// (#2052, [`mailcrane_jmap::get_text_bodies`]). Every text value goes
/// through the same parser as a downloaded body, so an HTML value gives its
/// visible words. Under the same rules as an IMAP text part, nothing is
/// indexed ([`TextState::NoText`]) for an encrypted email, armour in any of
/// its text values (#526), a value the server cut at the cap (what lies past
/// it is unknown), some text not read, or no text at all: such an email's
/// text is found once its body is downloaded.
pub fn jmap_text(email: &mailcrane_jmap::EmailText) -> (String, String, TextState) {
    let none = || (String::new(), String::new(), TextState::NoText);
    let unreadable = email.encrypted
        || email.incomplete
        || email
            .parts
            .iter()
            .any(|p| p.truncated || p.value.contains(ARMOR_MESSAGE));
    if unreadable {
        return none();
    }
    let mut texts: Vec<String> = Vec::new();
    let mut snippet = String::new();
    for part in &email.parts {
        // The server decoded the value (RFC 8621 §4.1.4): UTF-8, and one
        // part, so no boundary in the value can end it early.
        let mut raw = format!(
            "MIME-Version: 1.0\r\nContent-Type: text/{}; charset=\"utf-8\"\r\n\
             Content-Transfer-Encoding: 8bit\r\n\r\n",
            if part.html { "html" } else { "plain" }
        )
        .into_bytes();
        raw.extend_from_slice(part.value.as_bytes());
        if is_encrypted(&raw) {
            return none();
        }
        let (text, part_snippet) = parse_body(MessageId(0), &raw).into_text();
        if snippet.is_empty() {
            snippet = part_snippet;
        }
        if !text.trim().is_empty() {
            texts.push(text);
        }
    }
    if texts.is_empty() {
        return none();
    }
    (texts.join("\n"), snippet, TextState::TextPart)
}

/// The text, snippet and state of a whole downloaded message (#2454): for
/// an email whose text part was too large to ask the server for. Nothing is
/// indexed ([`TextState::NoText`]) for an encrypted message, armour in the
/// text, or no text; the same rules as [`jmap_text`].
pub fn raw_text(raw: &[u8]) -> (String, String, TextState) {
    let none = || (String::new(), String::new(), TextState::NoText);
    if is_encrypted(raw) {
        return none();
    }
    let (text, snippet) = parse_body(MessageId(0), raw).into_text();
    if text.trim().is_empty() || text.contains(ARMOR_MESSAGE) {
        return none();
    }
    (text, snippet, TextState::TextPart)
}

/// The readable text and snippet of a whole text part's content, decoded
/// as its transfer encoding and charset say (RFC 2045), through the same
/// parser as a downloaded body, so an HTML part gives its visible words and
/// armour gives nothing.
fn decode(part: &TextPart, bytes: &[u8]) -> (String, String) {
    let encoding = part.encoding.as_deref().unwrap_or("7bit");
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
    raw.extend_from_slice(bytes);
    parse_body(MessageId(0), &raw).into_text()
}

#[cfg(test)]
#[path = "text_index_tests.rs"]
mod tests;
