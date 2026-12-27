//! Local search over the FTS5 index.

use mailcrane_store::{
    AccountId, Draft, FolderId, FolderRole, MessageHeader, MessageId, SearchFilter, Store,
    StoreError,
};

use super::query::{role_for_keyword, SearchQuery};

/// `term` as an FTS5 string: in double quotes, with quotes doubled. Inside
/// quotes, FTS5 reads nothing as syntax. `None` for a term with no letters
/// or digits, which would be an empty phrase.
fn quoted(term: &str) -> Option<String> {
    if !term.chars().any(char::is_alphanumeric) {
        return None;
    }
    Some(format!("\"{}\"", term.replace('"', "\"\"")))
}

/// The FTS5 `MATCH` expression for `q`, or `None` if it has no text terms.
/// Terms are ANDed; the last free word matches as a prefix (search as you
/// type).
pub fn fts_expression(q: &SearchQuery) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    let last = q.words.len().checked_sub(1);
    for (i, word) in q.words.iter().enumerate() {
        if let Some(t) = quoted(word) {
            parts.push(if Some(i) == last { format!("{t} *") } else { t });
        }
    }
    parts.extend(q.phrases.iter().filter_map(|p| quoted(p)));
    parts.extend(header_parts(q));
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" "))
    }
}

/// The `from:`, `to:` and `subject:` terms of `q` as FTS5 column filters:
/// the part of [`fts_expression`] that only the headers can match.
fn header_parts(q: &SearchQuery) -> Vec<String> {
    let mut parts = Vec::new();
    for (column, values) in [
        ("from_text", &q.from),
        ("to_text", &q.to),
        ("subject", &q.subject),
    ] {
        parts.extend(
            values
                .iter()
                .filter_map(|v| quoted(v))
                .map(|t| format!("{column} : {t}")),
        );
    }
    parts
}

/// Searches the stored messages of `account` (or of one `folder`), newest
/// first. Works offline.
pub fn local_search(
    store: &Store,
    account: AccountId,
    folder: Option<FolderId>,
    q: &SearchQuery,
    limit: u32,
) -> Result<Vec<MessageHeader>, StoreError> {
    search(store, Some(account), folder, q, limit, 0)
}

/// [`local_search`]'s matches from the `offset`th on, at most `limit` of
/// them (#2135): the next page of the same order.
pub fn local_search_from(
    store: &Store,
    account: AccountId,
    folder: Option<FolderId>,
    q: &SearchQuery,
    limit: u32,
    offset: u32,
) -> Result<Vec<MessageHeader>, StoreError> {
    search(store, Some(account), folder, q, limit, offset)
}

/// Searches the stored messages of every account (M4-21), newest first;
/// `account:` in `q` narrows it. Works offline.
pub fn local_search_all(
    store: &Store,
    q: &SearchQuery,
    limit: u32,
) -> Result<Vec<MessageHeader>, StoreError> {
    search(store, None, None, q, limit, 0)
}

/// [`local_search_all`]'s matches from the `offset`th on, at most `limit`
/// of them (#2135).
pub fn local_search_all_from(
    store: &Store,
    q: &SearchQuery,
    limit: u32,
    offset: u32,
) -> Result<Vec<MessageHeader>, StoreError> {
    search(store, None, None, q, limit, offset)
}

/// How many of the messages a search for `q` looks at (those of `account`,
/// or of one `folder`, or of every account for `None`, narrowed by `q` as
/// [`local_search`] narrows them) it searches without their text, because
/// none of it was downloaded or indexed (#2052), or it was dropped for the
/// account's budget (#2124). 0 when `q` has no text term (a word or a
/// phrase): the text plays no part in such a search.
pub fn unsearched_count(
    store: &Store,
    account: Option<AccountId>,
    folder: Option<FolderId>,
    q: &SearchQuery,
) -> Result<u64, StoreError> {
    count(store, account, folder, q, false)
}

/// The part of [`unsearched_count`] whose text was dropped for the account's
/// budget (#2890): those messages stay unsearched by their text while the
/// budget is full, so a background download won't bring it. The rest of
/// that count is the text still to come.
pub fn dropped_count(
    store: &Store,
    account: Option<AccountId>,
    folder: Option<FolderId>,
    q: &SearchQuery,
) -> Result<u64, StoreError> {
    count(store, account, folder, q, true)
}

fn count(
    store: &Store,
    account: Option<AccountId>,
    folder: Option<FolderId>,
    q: &SearchQuery,
    dropped: bool,
) -> Result<u64, StoreError> {
    let Some(filter) = count_filter(account, folder, q) else {
        return Ok(0);
    };
    if dropped {
        store.count_dropped_text(&filter)
    } else {
        store.count_unsearched_text(&filter)
    }
}

/// [`unsearched_count`] for a search of `account` (or every account), counting
/// only the rows stored in `folder` (#2144): the part of the count a download
/// of that folder can bring down, its dropped rows (#2890) left out, as a
/// download doesn't index them while the budget is full. The copy check keeps
/// the search's own scope, so a message whose copy in another folder is
/// searched is left out, as it is from the search's count.
pub fn unsearched_count_in_folder(
    store: &Store,
    account: Option<AccountId>,
    folder: FolderId,
    q: &SearchQuery,
) -> Result<u64, StoreError> {
    let Some(filter) = count_filter(account, None, q) else {
        return Ok(0);
    };
    let all = store.count_unsearched_text_in(&filter, folder)?;
    let dropped = store.count_dropped_text_in(&filter, folder)?;
    Ok(all.saturating_sub(dropped))
}

/// The filter of an unsearched count for `q`: `None` when `q` has no text
/// term (a word or a phrase), as there is nothing to count. The headers of
/// every message are indexed, so `from:`, `to:` and `subject:` narrow the
/// count; the words and phrases can't.
fn count_filter(
    account: Option<AccountId>,
    folder: Option<FolderId>,
    q: &SearchQuery,
) -> Option<SearchFilter> {
    if !q
        .words
        .iter()
        .chain(&q.phrases)
        .any(|t| quoted(t).is_some())
    {
        return None;
    }
    let headers = header_parts(q);
    Some(SearchFilter {
        fts: (!headers.is_empty()).then(|| headers.join(" ")),
        ..filter(account, folder, q, 0)
    })
}

fn search(
    store: &Store,
    account: Option<AccountId>,
    folder: Option<FolderId>,
    q: &SearchQuery,
    limit: u32,
    offset: u32,
) -> Result<Vec<MessageHeader>, StoreError> {
    if q.is_empty() {
        return Ok(Vec::new());
    }
    store.search_messages_from(&filter(account, folder, q, limit), offset)
}

/// The store's filter for a search for `q`.
fn filter(
    account: Option<AccountId>,
    folder: Option<FolderId>,
    q: &SearchQuery,
    limit: u32,
) -> SearchFilter {
    SearchFilter {
        account,
        account_name: q.account.clone(),
        folder,
        folder_name: q.folder.clone(),
        folder_role: q.folder.as_deref().and_then(role_for_keyword),
        fts: fts_expression(q),
        unread: q.unread,
        flagged: q.flagged,
        has_attachment: q.has_attachment,
        labels: q.labels.clone(),
        after: q.after,
        before: q.before,
        limit,
    }
}

/// Most drafts [`search_drafts`] returns.
pub const MAX_DRAFT_RESULTS: u32 = 50;

/// Searches the drafts saved on this device (#1300): `account`'s, or every
/// account's for `None`, most recently changed first, at most `limit` (capped
/// at [`MAX_DRAFT_RESULTS`]). Words, phrases, `to:` and `subject:` match as
/// in [`local_search`] (the same FTS5 expression and tokenizer), and so does
/// `from:`, on the name and address the draft goes out with (#1740 review);
/// `account:` narrows by account, and `has:attachment` keeps drafts with
/// files. A draft counts as in its account's Drafts folder, so `in:` keeps
/// it when it names that role (`in:drafts`) or is part of that folder's name
/// (`in:Entwürfe`), as it keeps the messages there. A draft has no flags or
/// date to filter on, so a query with `is:`, `label:`, `before:` or
/// `after:` finds no drafts, and neither does one with no text terms, or a
/// `from:`, `to:` or `subject:` with no letters or digits (which can't be
/// read, so it can't narrow). A draft whose stored server copy is one of
/// `shown` (already in the message results) is left out. Works offline.
pub fn search_drafts(
    store: &Store,
    account: Option<AccountId>,
    q: &SearchQuery,
    shown: &[MessageId],
    limit: u32,
) -> Result<Vec<Draft>, StoreError> {
    if !drafts_can_match(q) {
        return Ok(Vec::new());
    }
    let Some(fts) = fts_expression(q) else {
        return Ok(Vec::new());
    };
    store.search_drafts(
        account,
        q.account.as_deref(),
        q.folder
            .as_deref()
            .map(|f| (f, role_for_keyword(f) == Some(FolderRole::Drafts))),
        &fts,
        q.has_attachment,
        shown,
        limit.min(MAX_DRAFT_RESULTS),
    )
}

/// Whether a draft can meet every filter in `q`. Every field is named, so a
/// new filter can't be left out of the decision.
fn drafts_can_match(q: &SearchQuery) -> bool {
    let SearchQuery {
        words: _,
        phrases: _,
        // On `from_text`, as for messages (#1740 review), when it can be read.
        from,
        to,
        subject,
        // The store reads it.
        has_attachment: _,
        unread,
        flagged,
        after,
        before,
        // The store reads `in:` (#1300 self-review).
        folder: _,
        account: _,
        labels,
        unreadable_dates: _,
    } = q;
    // A field value `fts_expression` drops would widen the list (#1740
    // self-review).
    let read = |v: &Vec<String>| v.iter().all(|t| quoted(t).is_some());
    read(from)
        && read(to)
        && read(subject)
        && !unread
        && !flagged
        && after.is_none()
        && before.is_none()
        && labels.is_empty()
}

#[cfg(test)]
mod draft_tests;
#[cfg(test)]
mod tests;
