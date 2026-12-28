//! Search for the apps (M4-03): local results at once with
//! `search_messages`, then `SyncEngine::search_server`, which stores
//! matches that were never downloaded and returns every match the server
//! found (#1339); after it, search locally again and show both.

use std::collections::HashMap;

use crate::drafts::{summary, DraftSummary};
use crate::messages::{marker_color, marker_colors, MessageSummary};
use crate::sync::{failed, SyncEngine, SyncFailure};
use mailcrane_core::events;
use mailcrane_core::search::{
    dropped_count, format_day, label_key, local_search_all_from, local_search_from, parse_query,
    unsearched_count, with_filter, Filter,
};
use mailcrane_core::sync::{drop_other_copies, server_match_keeps, server_search_would_ask};
use mailcrane_store::{AccountId, ColourLabel, FolderId, MessageId, Protocol, Store, StoreError};

/// Most results returned at once: the cap on one page, not on a search
/// (#2135), whose further pages an `offset` reaches.
const MAX_RESULTS: u32 = 500;

/// Searches the stored mail of `account_id` (or of one folder) for `query`
/// (words, `"phrases"`, `from:`, `to:`, `subject:`, `has:attachment`,
/// `is:unread`, `is:flagged`, `before:`/`after:YYYY-MM-DD`, `in:folder`).
/// `in:` matches a folder whose name contains the value, or whose role it
/// names (the whole value, any case: `inbox`, `drafts`/`draft`, `sent`,
/// `archive`, `spam`/`junk`, `trash`/`bin`/`deleted`, `all`/`all mail`/
/// `allmail`; core `role_for_keyword`, #1404), so the drawer's English name
/// for a standard folder works whatever the server calls it. A translated
/// drawer name matches only by the folder's name.
/// Newest first, the matches from the `offset`th on, at most `limit`
/// (capped at 500) of them: a page of the search (#2135). A page shorter
/// than `limit` is the last one; an `offset` past the last match gives an
/// empty page. Works offline; reads only the database.
#[uniffi::export]
pub fn search_messages(
    db_path: String,
    account_id: i64,
    folder_id: Option<i64>,
    query: String,
    limit: u32,
    offset: u32,
) -> Result<Vec<MessageSummary>, SyncFailure> {
    let storage = |_| failed(events::SyncErrorKind::Storage);
    let store = Store::open(&db_path).map_err(storage)?;
    let found = local_search_from(
        &store,
        AccountId(account_id),
        folder_id.map(FolderId),
        &parse_query(&query),
        limit.min(MAX_RESULTS),
        offset,
    )
    .map_err(storage)?;
    Ok(found.into_iter().map(MessageSummary::from).collect())
}

/// How many messages a search for `query` looks at without their text
/// (#2052): neither the body nor its text part was downloaded, so a word
/// only in their text can't find them yet. The messages are those
/// `search_messages` searches (`account_id`, or one folder), or with
/// `account_id` `None` those `search_all_accounts` searches, narrowed by
/// `in:`, `account:` and the query's other filters as the search narrows
/// them; a message stored in several of those folders counts once. 0 when
/// the query has no word or phrase, and 0 if the database can't be read
/// (the count is a hint, never an error). Reads only the database.
#[uniffi::export]
pub fn search_unsearched_count(
    db_path: String,
    account_id: Option<i64>,
    folder_id: Option<i64>,
    query: String,
) -> u32 {
    let Ok(store) = Store::open(&db_path) else {
        return 0;
    };
    unsearched_count(
        &store,
        account_id.map(AccountId),
        folder_id.map(FolderId),
        &parse_query(&query),
    )
    .map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX))
}

/// The part of [`search_unsearched_count`] (same arguments, same messages)
/// whose text was dropped for the account's budget (#2890): older mail whose
/// search text isn't kept on the phone (a downloaded body stays), so a
/// background download won't index it,
/// and only the server's search looks into it. The rest of that count is the
/// text still to come. 0 if the database can't be read (a hint, never an
/// error). Reads only the database.
#[uniffi::export]
pub fn search_budget_dropped_count(
    db_path: String,
    account_id: Option<i64>,
    folder_id: Option<i64>,
    query: String,
) -> u32 {
    let Ok(store) = Store::open(&db_path) else {
        return 0;
    };
    dropped_count(
        &store,
        account_id.map(AccountId),
        folder_id.map(FolderId),
        &parse_query(&query),
    )
    .map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX))
}

#[uniffi::export]
impl SyncEngine {
    /// Asks the server for messages in `folder_id` matching `query`,
    /// stores the headers of any not stored yet (at most 200), and returns
    /// how many it stored with the rows of the folder's messages the server
    /// matched (#1339): already stored or just stored, newest first, at
    /// most 200, filtered as `search_messages` filters. A word only in a
    /// body that was never downloaded finds its message here, not in
    /// `search_messages`, so show both. Blocking. Fails like any sync with
    /// no connection. An IMAP account asks with `SEARCH`, a JMAP account
    /// with `Email/query` (#1572); a local account isn't asked.
    pub fn search_server(
        &self,
        folder_id: i64,
        query: String,
    ) -> Result<ServerSearchResult, SyncFailure> {
        let parsed = parse_query(&query);
        let account = self.folder_account(FolderId(folder_id))?;
        // A local account has no server to ask: not asked, not a failure
        // (#1339 review), so the app neither says "no matches on the server"
        // nor shows an error for it.
        let searchable = server_searchable(&self.open_store()?, account)
            .map_err(|_| failed(events::SyncErrorKind::Storage))?;
        if !searchable {
            return Ok(ServerSearchResult {
                asked: false,
                stored: 0,
                matches: Vec::new(),
                incomplete: false,
                refreshed_partly: false,
            });
        }
        // A JMAP account under its writer lock, as a sync: it stores up to
        // 200 headers (#1572). `run_jmap_within` takes the lock itself, and
        // gives up on a silent server as an open does (#2340).
        let found = match self.run_jmap_within(account, |s| {
            let parsed = parsed.clone();
            Box::pin(async move { s.search_server(FolderId(folder_id), &parsed).await })
        }) {
            Some(found) => found?,
            None => self.search_imap(account, folder_id, &parsed)?,
        };
        // Read again: a sync may have removed a match since.
        let matches = self
            .open_store()?
            .headers_by_ids(account, &found.matches)
            .map_err(|_| failed(events::SyncErrorKind::Storage))?;
        Ok(ServerSearchResult {
            asked: found.asked,
            stored: u32::try_from(found.stored).unwrap_or(u32::MAX),
            matches: matches.into_iter().map(MessageSummary::from).collect(),
            incomplete: found.incomplete,
            refreshed_partly: found.refreshed_partly,
        })
    }
}

impl SyncEngine {
    /// [`SyncEngine::search_server`] for an IMAP account.
    fn search_imap(
        &self,
        account: AccountId,
        folder_id: i64,
        parsed: &mailcrane_core::search::SearchQuery,
    ) -> Result<mailcrane_core::sync::ServerSearch, SyncFailure> {
        // On the reused connection (#294). It stores up to 200 headers, so
        // it holds the writer lock like a sync does. Lock order: WriteLock,
        // then the pooled connection. The user waits for it, so it gives up
        // on a silent server as an open does (#2340), the wait for the lock
        // included: started before the lock, and again once it has it, so
        // its own server gets the whole limit (#2363).
        let mut deadline = crate::sync::Deadline::start(self.pool.open_limit());
        let lock = self.account_lock(account);
        let waiter = crate::sync::runtime().map_err(|kind| self.report(account, kind))?;
        let Some(_guard) =
            lock.lock_within(&waiter, &mut deadline, || self.pool.holder_heard(account))
        else {
            tracing::debug!("a server search heard nothing from the write lock's holder");
            return Err(self.report(account, events::SyncErrorKind::Timeout));
        };
        // A search queued behind this one counts the pooled connection's
        // bytes as this one's, as for `with_session` (#2363 review).
        lock.show_pooled();
        drop(waiter);
        let config = self.config;
        self.pooled_within_from(
            account,
            crate::sync::Retry::Idempotent,
            deadline,
            |store, session, listener| {
                let parsed = parsed.clone();
                Box::pin(async move {
                    mailcrane_core::sync::FolderSyncer::new(
                        store, session, listener, account, config,
                    )
                    .search_server(FolderId(folder_id), &parsed)
                    .await
                })
            },
        )
    }
}

/// What `SyncEngine::search_server` found (#1339).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ServerSearchResult {
    /// Whether the folder was asked at all: false for a query with nothing
    /// the server can search (`has:attachment` alone), one whose `in:` or
    /// `account:` leaves the folder out, a folder that can't be selected or
    /// has no JMAP mailbox, or a local account. Say "no matches on the server" only when
    /// true (#1339 review).
    pub asked: bool,
    /// How many headers it stored that weren't stored before.
    pub stored: u32,
    /// The folder's messages the server matched, newest first.
    pub matches: Vec<MessageSummary>,
    /// Whether only the folder's newer messages were searched (#2699): the
    /// search stopped at its cap on round trips, or at a part the server
    /// didn't answer. `matches` are real, but the app mustn't say the
    /// server has no (more) matches.
    #[uniffi(default = false)]
    pub incomplete: bool,
    /// Whether a query with a flag term (`is:unread`, `is:flagged`, `label:`) read the flags of
    /// only the newest 1,000 stored messages again first (#1124): a folder without CONDSTORE
    /// with more candidates than that. An older message changed elsewhere may still show its
    /// old flags until the folder's next flag sync. An app may ignore it.
    #[uniffi(default = false)]
    pub refreshed_partly: bool,
}

/// Whether `account` has a server search to ask: an IMAP account, or a JMAP
/// account (#1572) once a sync has kept its Email state (a search before
/// that isn't asked, so the app offers none); not a local one (#1339
/// review). A store error is passed on, never taken for "nothing to ask".
fn server_searchable(store: &Store, account: AccountId) -> Result<bool, StoreError> {
    if store.is_local_account(account)? {
        return Ok(false);
    }
    match store.account_protocol(account)? {
        Some(Protocol::Jmap { .. }) => Ok(store.jmap_state(account, "Email")?.is_some()),
        _ => Ok(true),
    }
}

/// Whether Search the server can ask anything for `folder_id` (#1339
/// review): its account is an IMAP or JMAP account (#1572). False for a
/// local account, a folder that doesn't exist, or a JMAP folder whose first
/// sync hasn't run, as its search isn't asked then (#1572 self-review).
/// Reads only the database.
#[uniffi::export]
pub fn can_search_server(db_path: String, folder_id: i64) -> bool {
    let Ok(store) = Store::open(&db_path) else {
        return false;
    };
    match store.get_folder(FolderId(folder_id)) {
        Ok(Some(folder)) => {
            let jmap = matches!(
                store.account_protocol(folder.details.account_id),
                Ok(Some(Protocol::Jmap { .. }))
            );
            (!jmap || folder.details.uidvalidity.is_some())
                && server_searchable(&store, folder.details.account_id).unwrap_or(false)
        }
        _ => false,
    }
}

/// The rows of `message_ids` (the server's matches for `query` from
/// `SyncEngine::search_server`) as they are stored now in `account_id`,
/// newest first (#1339): a match a sync removed since is left out, and so is
/// one `query`'s filters no longer keep (read with `is:unread`, say); the
/// others show their current flags. A match that is another copy of a
/// message in `shown_ids` (the local results) is left out too, as the local
/// search keeps one copy of each message (#1339 review). At most 500
/// matches; every shown id counts, up to `MAX_SHOWN_IDS`, as the app reads
/// the local results a page at a time past 500 (#2135). Reads only the
/// database.
#[uniffi::export]
pub fn search_matches_now(
    db_path: String,
    account_id: i64,
    query: String,
    message_ids: Vec<i64>,
    shown_ids: Vec<i64>,
) -> Result<Vec<MessageSummary>, SyncFailure> {
    let query = parse_query(&query);
    let storage = |_| failed(events::SyncErrorKind::Storage);
    let store = Store::open(&db_path).map_err(storage)?;
    let cap = usize::try_from(MAX_RESULTS).unwrap_or(usize::MAX);
    let ids = |raw: Vec<i64>, cap: usize| -> Vec<MessageId> {
        raw.into_iter().take(cap).map(MessageId).collect()
    };
    let account = AccountId(account_id);
    let found: Vec<_> = store
        .headers_by_ids(account, &ids(message_ids, cap))
        .map_err(storage)?
        .into_iter()
        .filter(|h| server_match_keeps(&query, h))
        .collect();
    let shown = store
        .headers_by_ids(account, &ids(shown_ids, MAX_SHOWN_IDS))
        .map_err(storage)?;
    Ok(drop_other_copies(found, &shown)
        .into_iter()
        .map(MessageSummary::from)
        .collect())
}

/// Whether `search_server` asks `folder_id`'s server about `query` once it
/// can (#1573 review): the query's `in:` and `account:` keep the folder, and
/// it has something that server searches. Search from All inboxes counts an
/// Inbox it didn't ask (`asked` false) as searched only when this is false;
/// otherwise the Inbox wasn't searched (a JMAP account or folder not synced
/// yet). True when it can't tell, so a search is never said to be complete
/// when it may not be. Reads only the database.
#[uniffi::export]
pub fn search_server_would_ask(db_path: String, query: String, folder_id: i64) -> bool {
    let Ok(store) = Store::open(&db_path) else {
        return true;
    };
    server_search_would_ask(&store, FolderId(folder_id), &parse_query(&query)).unwrap_or(true)
}

/// [`search_matches_now`] for the server matches of every account's Inbox,
/// as search from All inboxes asks them (#1573): each account's
/// `message_ids` as stored now, without the ones `query`'s filters no longer
/// keep, nor another copy of a message in `shown_ids` of the same account.
/// The same message in two accounts is two messages, so both stay. Each row
/// names its account and marker colour, as [`search_all_accounts`]' rows
/// do. Newest first, the higher id first on the same date, as the app
/// merges them. At most 500 matches. Reads only the database.
#[uniffi::export]
pub fn search_matches_now_every_account(
    db_path: String,
    query: String,
    message_ids: Vec<i64>,
    shown_ids: Vec<i64>,
) -> Result<Vec<MessageSummary>, SyncFailure> {
    let query = parse_query(&query);
    let storage = |_| failed(events::SyncErrorKind::Storage);
    let store = Store::open(&db_path).map_err(storage)?;
    let cap = usize::try_from(MAX_RESULTS).unwrap_or(usize::MAX);
    let ids = |raw: Vec<i64>, cap: usize| -> Vec<MessageId> {
        raw.into_iter().take(cap).map(MessageId).collect()
    };
    let wanted = ids(message_ids, cap);
    let shown_ids = ids(shown_ids, MAX_SHOWN_IDS);
    let colors = marker_colors(&store).map_err(storage)?;
    let mut rows = Vec::new();
    for account in store.list_accounts().map_err(storage)? {
        let found: Vec<_> = store
            .headers_by_ids(account.id, &wanted)
            .map_err(storage)?
            .into_iter()
            .filter(|h| server_match_keeps(&query, h))
            .collect();
        if found.is_empty() {
            continue;
        }
        let shown = store
            .headers_by_ids(account.id, &shown_ids)
            .map_err(storage)?;
        rows.extend(drop_other_copies(found, &shown).into_iter().map(|h| {
            let mut summary = MessageSummary::from(h);
            summary.account_id = account.id.0;
            summary.account_color = marker_color(&colors, account.id.0);
            summary
        }));
    }
    rows.sort_by(|a, b| b.date.cmp(&a.date).then(b.id.cmp(&a.id)));
    Ok(rows)
}

/// Searches the stored mail of every account (M4-21) for `query`, which
/// may use `account:` to narrow it to accounts whose address or name
/// contains the value. Each row names its account and marker colour.
/// Newest first, a page of at most `limit` (capped at 500) from the
/// `offset`th match on, as [`search_messages`] pages (#2135). Reads only
/// the database.
#[uniffi::export]
pub fn search_all_accounts(
    db_path: String,
    query: String,
    limit: u32,
    offset: u32,
) -> Result<Vec<MessageSummary>, SyncFailure> {
    let storage = |_| failed(events::SyncErrorKind::Storage);
    let store = Store::open(&db_path).map_err(storage)?;
    let found = local_search_all_from(&store, &parse_query(&query), limit.min(MAX_RESULTS), offset)
        .map_err(storage)?;
    let colors = marker_colors(&store).map_err(storage)?;
    // Which account each folder belongs to.
    let mut owner: HashMap<i64, i64> = HashMap::new();
    for account in store.list_accounts().map_err(storage)? {
        for folder in store.list_folders(account.id).map_err(storage)? {
            owner.insert(folder.id.0, account.id.0);
        }
    }
    Ok(found
        .into_iter()
        .map(|header| {
            let account = owner.get(&header.details.folder_id.0).copied().unwrap_or(0);
            let mut summary = MessageSummary::from(header);
            summary.account_id = account;
            summary.account_color = marker_color(&colors, account);
            summary
        })
        .collect())
}

/// Most shown ids [`search_drafts`] and [`search_matches_now`] read (#1300,
/// #2135): far more than a search lists (its local results, read a page at
/// a time, and the server's matches), so every id shown counts, but
/// bounded, as the app's input is.
const MAX_SHOWN_IDS: usize = 10_000;

/// A draft saved on this device that a search found (#1300).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DraftSearchResult {
    /// As Local drafts lists it.
    pub draft: DraftSummary,
    pub account_id: i64,
    /// The address of the draft's account, for the all-accounts search.
    pub account_email: String,
}

/// Searches the drafts saved on this device for `query` (#1300): those of
/// `account_id`, or of every account for `None` (`account:` narrows it).
/// Words, phrases, `from:`, `to:` and `subject:` match as in
/// `search_messages` (`from:` on the name and address the draft goes out
/// with); `in:` keeps drafts when it names the Drafts role or part of that
/// folder's name, and `has:attachment` those with files; a query with a
/// filter a draft can't meet (another `in:`, `is:`, `label:`, `before:`,
/// `after:`) finds no drafts. A draft
/// whose stored server copy is one of `shown_message_ids` (the message
/// results already on screen) is left out, so it isn't listed twice; so is
/// one going with a queued delete, as in `list_drafts`. Most recently
/// changed first, at most `limit` (capped at 50). Reads only the database.
#[uniffi::export]
pub fn search_drafts(
    db_path: String,
    account_id: Option<i64>,
    query: String,
    shown_message_ids: Vec<i64>,
    limit: u32,
) -> Result<Vec<DraftSearchResult>, SyncFailure> {
    let storage = |_| failed(events::SyncErrorKind::Storage);
    let store = Store::open(&db_path).map_err(storage)?;
    // Every shown id counts, up to a bound no screen reaches: one left out
    // would list its draft twice (#1300 self-review).
    let shown: Vec<MessageId> = shown_message_ids
        .into_iter()
        .take(MAX_SHOWN_IDS)
        .map(MessageId)
        .collect();
    let found = mailcrane_core::search::search_drafts(
        &store,
        account_id.map(AccountId),
        &parse_query(&query),
        &shown,
        limit,
    )
    .map_err(storage)?;
    let emails: HashMap<i64, String> = store
        .list_accounts()
        .map_err(storage)?
        .into_iter()
        .map(|a| (a.id.0, a.details.email))
        .collect();
    Ok(found
        .iter()
        .map(|d| DraftSearchResult {
            draft: summary(d),
            account_id: d.account_id.0,
            account_email: emails.get(&d.account_id.0).cloned().unwrap_or_default(),
        })
        .collect())
}

/// The filters in a search query, for the search chips (M4-21).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SearchFilters {
    /// `from:` values.
    pub from: Vec<String>,
    pub has_attachment: bool,
    pub unread: bool,
    pub flagged: bool,
    /// `after:`, as days since 1970-01-01 (inclusive).
    pub after_day: Option<i64>,
    /// `before:`, as days since 1970-01-01 (exclusive).
    pub before_day: Option<i64>,
    /// `account:`.
    pub account: Option<String>,
    /// The first `label:` colour flag (#262): the first of `labels`.
    #[uniffi(default = None)]
    pub label: Option<crate::actions::ColourFlag>,
    /// How many `label:` colours the query has (#1059): the chip shows the
    /// count for more than one, and picking from its menu replaces them all.
    #[uniffi(default = 0)]
    pub label_count: u32,
    /// The `after:`/`before:` values that aren't a readable date (#1406), at
    /// most 3, each cut to 40 characters and without control or invisible
    /// characters, so the search can say the date wasn't understood.
    #[uniffi(default = [])]
    pub unreadable_dates: Vec<String>,
    /// Every `label:` colour flag in the query, in query order, each once
    /// (#1126): the chip shows a dot for each and TalkBack names them all.
    /// Last, with a default, so positional Kotlin callers stay as they are.
    #[uniffi(default = [])]
    pub labels: Vec<crate::actions::ColourFlag>,
}

/// The filters `query` uses. Never fails.
#[uniffi::export]
pub fn search_filters(query: String) -> SearchFilters {
    let q = parse_query(&query);
    SearchFilters {
        from: q.from,
        has_attachment: q.has_attachment,
        unread: q.unread,
        flagged: q.flagged,
        after_day: q.after.map(|s| s.div_euclid(86_400)),
        before_day: q.before.map(|s| s.div_euclid(86_400)),
        account: q.account,
        label: q
            .labels
            .first()
            .copied()
            .map(crate::actions::ColourFlag::from),
        label_count: u32::try_from(q.labels.len()).unwrap_or(u32::MAX),
        unreadable_dates: q.unreadable_dates,
        // The parser keeps each colour once, in query order.
        labels: q
            .labels
            .iter()
            .copied()
            .map(crate::actions::ColourFlag::from)
            .collect(),
    }
}

/// An on/off search filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SearchFlag {
    HasAttachment,
    Unread,
    Flagged,
}

/// `query` with `flag` turned on or off; the rest is kept.
#[uniffi::export]
pub fn search_with_flag(query: String, flag: SearchFlag, on: bool) -> String {
    let filter = match flag {
        SearchFlag::HasAttachment => Filter::HasAttachment,
        SearchFlag::Unread => Filter::Unread,
        SearchFlag::Flagged => Filter::Flagged,
    };
    with_filter(&query, filter, on.then_some(""))
}

/// `query` without any `from:` terms.
#[uniffi::export]
pub fn search_without_from(query: String) -> String {
    with_filter(&query, Filter::From, None)
}

/// `query` limited to dates from `after_day` (inclusive) to `before_day`
/// (exclusive), both days since 1970-01-01; `None` removes that end. A day
/// outside years 1–9999 removes that end too.
#[uniffi::export]
pub fn search_with_dates(query: String, after_day: Option<i64>, before_day: Option<i64>) -> String {
    let after = after_day.and_then(format_day);
    let before = before_day.and_then(format_day);
    let query = with_filter(&query, Filter::After, after.as_deref());
    with_filter(&query, Filter::Before, before.as_deref())
}

/// `query` limited to accounts matching `account` (an address or name), or
/// to every account with `None`.
#[uniffi::export]
pub fn search_with_account(query: String, account: Option<String>) -> String {
    with_filter(&query, Filter::Account, account.as_deref())
}

/// `query` limited to messages with colour flag `label` (#262), or without
/// any `label:` term with `None`. One at a time, as the chip sets it.
#[uniffi::export]
pub fn search_with_label(query: String, label: Option<crate::actions::ColourFlag>) -> String {
    with_filter(
        &query,
        Filter::Label,
        label.map(|l| label_key(ColourLabel::from(l))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #2135: pages of a search, read one after the other, hold every
    /// match once and in order, past 200 and past the 500 cap on a page.
    /// The oracle is the inserted rows sorted here by date then id, newest
    /// first. Dates tie in threes, so the id decides inside a date; every
    /// tenth message has a copy in a second folder, which must not change
    /// a page's size; a second account's matches mix in for every account.
    /// Where in `shown` the other copy of `copy` is: the row with its Message-ID.
    fn ann_first_copy_position(shown: &[i64], store: &Store, copy: i64) -> usize {
        let key = |id: i64| {
            store
                .get_message_header(MessageId(id))
                .expect("read")
                .expect("row")
                .details
                .message_id_header
        };
        let want = key(copy);
        shown.iter().position(|id| key(*id) == want).expect("shown")
    }

    #[test]
    fn pages_of_a_search_hold_every_match_once_in_order() {
        use mailcrane_store::{Flags, NewAccount, NewFolder, NewMessageHeader, Security};
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("s.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = |email: &str| {
            store
                .insert_account(&NewAccount {
                    display_name: email.into(),
                    email: email.into(),
                    imap_host: "imap.example.org".into(),
                    imap_port: 993,
                    imap_security: Security::Tls,
                    smtp_host: "smtp.example.org".into(),
                    smtp_port: 465,
                    smtp_security: Security::Tls,
                    username: email.into(),
                })
                .expect("account")
        };
        let folder = |account_id, name: &str| {
            store
                .upsert_folder(&NewFolder {
                    account_id,
                    remote_name: name.into(),
                    display_name: name.into(),
                    delimiter: Some("/".into()),
                    role: None,
                    uidvalidity: Some(1),
                    uidnext: Some(10),
                    highestmodseq: None,
                    is_subscribed: true,
                    selectable: true,
                    virtual_role: None,
                })
                .expect("folder")
        };
        let message = |folder_id, uid: u32, key: &str, date: i64| {
            store
                .upsert_message_header(&NewMessageHeader {
                    folder_id,
                    uid,
                    message_id_header: Some(format!("<{key}@example.org>")),
                    in_reply_to: None,
                    references_json: "[]".into(),
                    thread_id: None,
                    subject: format!("Paging {key}"),
                    from_name: None,
                    from_addr: Some("bob@example.net".into()),
                    to_json: "[]".into(),
                    cc_json: "[]".into(),
                    date,
                    internal_date: date,
                    size: 10,
                    flags: Flags::default(),
                    keywords_json: "[]".into(),
                    has_attachments: false,
                    snippet: String::new(),
                    attachment_names: None,
                })
                .expect("message")
                .0
        };
        let ann = account("ann@example.org");
        let ben = account("ben@example.com");
        let (inbox, work, ben_inbox) = (
            folder(ann, "INBOX"),
            folder(ann, "Work"),
            folder(ben, "INBOX"),
        );
        let date = |n: u32| 1_700_000_000 + i64::from(n / 3);
        let mut ann_rows = Vec::new();
        for uid in 1..=1000 {
            ann_rows.push((
                date(uid),
                message(inbox, uid, &format!("a{uid}"), date(uid)),
            ));
        }
        // Copies come after the originals, so the original (lower id) is
        // the copy each search shows.
        let copies: Vec<i64> = (10..=1000)
            .step_by(10)
            .map(|uid| message(work, uid, &format!("a{uid}"), date(uid)))
            .collect();
        let mut all_rows = ann_rows.clone();
        for uid in 1..=7 {
            let d = date(uid * 150);
            all_rows.push((d, message(ben_inbox, uid, &format!("b{uid}"), d)));
        }
        let newest_first = |mut rows: Vec<(i64, i64)>| {
            rows.sort_by(|x, y| y.cmp(x));
            rows.into_iter().map(|(_, id)| id).collect::<Vec<_>>()
        };
        let ids = |found: Vec<MessageSummary>| found.into_iter().map(|m| m.id).collect::<Vec<_>>();
        let page = |limit: u32, offset: u32| {
            ids(
                search_messages(path.clone(), ann.0, None, "paging".into(), limit, offset)
                    .expect("page"),
            )
        };
        let page_all = |limit: u32, offset: u32| {
            ids(search_all_accounts(path.clone(), "paging".into(), limit, offset).expect("page"))
        };
        for (want, read) in [
            (
                newest_first(ann_rows),
                &page as &dyn Fn(u32, u32) -> Vec<i64>,
            ),
            (newest_first(all_rows), &page_all),
        ] {
            let mut got = Vec::new();
            let mut asked = 0;
            loop {
                let next = read(200, u32::try_from(got.len()).expect("small"));
                asked += 1;
                let last = next.len() < 200;
                got.extend(next);
                if last {
                    break;
                }
            }
            assert_eq!(got, want, "every match once, newest first");
            // 1000 (or 1007) matches: 5 full pages and a short or empty one.
            assert_eq!(asked, 6);
            // A page asks for at most 500; the next page starts at the 501st.
            assert_eq!(read(700, 0), want[..500]);
            assert_eq!(read(700, 500), want[500..1000]);
            assert_eq!(read(200, 201), want[201..401]);
            assert_eq!(read(1, 499), want[499..500]);
            assert!(read(200, u32::try_from(want.len()).expect("small")).is_empty());
            assert!(read(200, u32::MAX).is_empty());
            assert!(read(0, 0).is_empty());
        }
        // The server matched uid 10's other copy: its original is about the
        // 990th row shown, past 500, and still counts (#2135).
        let shown = page(500, 0)
            .into_iter()
            .chain(page(500, 500))
            .collect::<Vec<_>>();
        let oldest = *copies.first().expect("copies");
        let original = ann_first_copy_position(&shown, &store, oldest);
        assert!(original > 500, "past the first 500: {original}");
        let matched = |shown: Vec<i64>| {
            ids(
                search_matches_now(path.clone(), ann.0, "paging".into(), vec![oldest], shown)
                    .expect("matches"),
            )
        };
        assert_eq!(matched(shown.clone()), Vec::<i64>::new(), "listed once");
        assert_eq!(
            matched(shown[..500].to_vec()),
            vec![oldest],
            "a copy not shown"
        );
    }

    /// #2052: the count is that of the store, for the same scope as a
    /// search: an account, a folder, `in:` and `account:`, every account;
    /// a query without a word or phrase counts nothing. The oracle is a
    /// plain `SELECT count(*)` written here.
    #[test]
    fn search_unsearched_count_matches_the_store_for_every_scope() {
        use mailcrane_store::{
            Flags, FolderRole, NewAccount, NewFolder, NewMessageHeader, SearchFilter, Security,
        };
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("s.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = |name: &str, email: &str| {
            store
                .insert_account(&NewAccount {
                    display_name: name.into(),
                    email: email.into(),
                    imap_host: "imap.example.org".into(),
                    imap_port: 993,
                    imap_security: Security::Tls,
                    smtp_host: "smtp.example.org".into(),
                    smtp_port: 465,
                    smtp_security: Security::Tls,
                    username: email.into(),
                })
                .expect("account")
        };
        let folder = |account_id, name: &str, role| {
            store
                .upsert_folder(&NewFolder {
                    account_id,
                    remote_name: name.into(),
                    display_name: name.into(),
                    delimiter: Some("/".into()),
                    role,
                    uidvalidity: Some(1),
                    uidnext: Some(10),
                    highestmodseq: None,
                    is_subscribed: true,
                    selectable: true,
                    virtual_role: None,
                })
                .expect("folder")
        };
        let message = |folder_id, uid: u32| {
            store
                .upsert_message_header(&NewMessageHeader {
                    folder_id,
                    uid,
                    message_id_header: Some(format!("<{}-{uid}@example.org>", folder_id.0)),
                    in_reply_to: None,
                    references_json: "[]".into(),
                    thread_id: None,
                    subject: "Hello".into(),
                    from_name: None,
                    from_addr: Some("bob@example.net".into()),
                    to_json: "[]".into(),
                    cc_json: "[]".into(),
                    date: 1_700_000_000,
                    internal_date: 1_700_000_000,
                    size: 10,
                    flags: Flags::default(),
                    keywords_json: "[]".into(),
                    has_attachments: false,
                    snippet: String::new(),
                    attachment_names: None,
                })
                .expect("message")
        };
        let ann = account("Ann", "ann@example.org");
        let ben = account("Ben", "ben@example.com");
        let ann_inbox = folder(ann, "INBOX", Some(FolderRole::Inbox));
        let ann_work = folder(ann, "Work", None);
        let ben_inbox = folder(ben, "INBOX", Some(FolderRole::Inbox));
        for uid in 1..=3 {
            message(ann_inbox, uid);
        }
        let read = message(ann_work, 1);
        message(ann_work, 2);
        message(ben_inbox, 1);
        assert!(store
            .store_body(read, b"Subject: x\r\n\r\nlunch\r\n", 1)
            .expect("body"));

        let plain = |sql: &str| -> u32 {
            let conn = rusqlite::Connection::open(&path).expect("open");
            let n: i64 = conn.query_row(sql, [], |r| r.get(0)).expect("count");
            u32::try_from(n).expect("u32")
        };
        let unsearched = "SELECT count(*) FROM messages m JOIN folders f ON f.id = m.folder_id \
                          WHERE m.text_state = 0 AND m.body_state = 'none'";
        let store_count = |account, folder, name: Option<&str>, account_name: Option<&str>| {
            let n = store
                .count_unsearched_text(&SearchFilter {
                    account,
                    account_name: account_name.map(Into::into),
                    folder,
                    folder_name: name.map(Into::into),
                    folder_role: None,
                    fts: None,
                    unread: false,
                    flagged: false,
                    has_attachment: false,
                    labels: Vec::new(),
                    after: None,
                    before: None,
                    limit: 0,
                })
                .expect("count");
            u32::try_from(n).expect("u32")
        };
        let count = |account: Option<AccountId>, folder: Option<FolderId>, query: &str| {
            search_unsearched_count(
                path.clone(),
                account.map(|a| a.0),
                folder.map(|f| f.0),
                query.into(),
            )
        };

        // One account.
        let expected = plain(&format!("{unsearched} AND f.account_id = {}", ann.0));
        assert_eq!(expected, 4);
        assert_eq!(count(Some(ann), None, "lunch"), expected);
        assert_eq!(store_count(Some(ann), None, None, None), expected);
        // One folder.
        let expected = plain(&format!("{unsearched} AND m.folder_id = {}", ann_work.0));
        assert_eq!(expected, 1);
        assert_eq!(count(Some(ann), Some(ann_work), "lunch"), expected);
        assert_eq!(store_count(Some(ann), Some(ann_work), None, None), expected);
        // `in:`
        assert_eq!(count(Some(ann), None, "in:work lunch"), expected);
        assert_eq!(store_count(Some(ann), None, Some("work"), None), expected);
        // Every account, and `account:`.
        let expected = plain(unsearched);
        assert_eq!(expected, 5);
        assert_eq!(count(None, None, "\"team lunch\""), expected);
        assert_eq!(store_count(None, None, None, None), expected);
        let expected = plain(&format!("{unsearched} AND f.account_id = {}", ben.0));
        assert_eq!(expected, 1);
        assert_eq!(count(None, None, "account:ben lunch"), expected);
        assert_eq!(store_count(None, None, None, Some("ben")), expected);
        // `from:`, `to:` and `subject:` narrow it, as they narrow the
        // search: the headers of every message are indexed.
        assert_eq!(count(Some(ann), None, "from:bob subject:hello lunch"), 4);
        assert_eq!(count(Some(ann), None, "from:carol lunch"), 0);
        assert_eq!(count(Some(ann), None, "subject:invoice lunch"), 0);
        assert_eq!(count(Some(ann), None, "to:ann lunch"), 0);
        // No text term: the text plays no part, so nothing is unsearched.
        for query in [
            "",
            "from:bob",
            "is:unread",
            "in:work",
            "subject:hello",
            "-- !!",
        ] {
            assert_eq!(count(Some(ann), None, query), 0, "{query}");
            assert_eq!(count(None, None, query), 0, "{query}");
        }
        // A database that can't be opened counts nothing.
        let missing = dir.path().join("no").join("such.db");
        assert_eq!(
            search_unsearched_count(
                missing.to_string_lossy().into_owned(),
                None,
                None,
                "lunch".into()
            ),
            0
        );
    }

    #[test]
    fn chips_read_and_edit_the_query_text() {
        let q = search_with_flag("lunch".into(), SearchFlag::Unread, true);
        let q = search_with_flag(q, SearchFlag::HasAttachment, true);
        let q = search_with_dates(q, Some(20_757), Some(20_788));
        let q = search_with_account(q, Some("ann@example.net".into()));
        assert_eq!(
            q,
            "lunch is:unread has:attachment after:2026-10-31 before:2026-12-01 \
             account:ann@example.net"
        );
        let f = search_filters(format!("{q} from:ana"));
        assert_eq!(
            f,
            SearchFilters {
                from: vec!["ana".into()],
                has_attachment: true,
                unread: true,
                flagged: false,
                after_day: Some(20_757),
                before_day: Some(20_788),
                account: Some("ann@example.net".into()),
                label: None,
                label_count: 0,
                unreadable_dates: vec![],
                labels: vec![],
            }
        );
        let q = search_with_flag(q, SearchFlag::Unread, false);
        let q = search_with_dates(q, None, None);
        let q = search_with_account(q, None);
        assert_eq!(q, "lunch has:attachment");
        assert_eq!(search_without_from("from:ana lunch from:".into()), "lunch");
        assert_eq!(
            search_with_dates("x".into(), Some(i64::MAX), Some(-1)),
            "x before:1969-12-31"
        );
    }

    #[test]
    fn search_filters_lists_every_label() {
        // #1126: the chip shows every colour the query has, in query order, each once.
        use crate::actions::ColourFlag;
        let f = search_filters("lunch label:work label:later".into());
        assert_eq!(f.labels, vec![ColourFlag::Work, ColourFlag::Later]);
        assert_eq!(f.label, Some(ColourFlag::Work), "label stays the first");
        assert_eq!(f.label_count, 2);
        assert_eq!(
            search_filters("label:work label:work".into()).labels,
            vec![ColourFlag::Work]
        );
        assert!(search_filters("lunch".into()).labels.is_empty());
        assert!(search_filters("lunch label:".into()).labels.is_empty());
    }

    #[test]
    fn the_colour_chip_reads_and_edits_label_terms() {
        // #262: `label:work` is read back for the chip, and the chip swaps it.
        use crate::actions::ColourFlag;
        assert_eq!(
            search_filters("lunch label:work".into()).label,
            Some(ColourFlag::Work)
        );
        let q = search_with_label("lunch label:work".into(), Some(ColourFlag::Later));
        assert_eq!(q, "lunch label:later");
        assert_eq!(search_with_label(q, None), "lunch");
        assert_eq!(search_filters("label:pony".into()).label, None);
    }

    /// #1059 item 4: the chip knows how many colours the query has, and picking one from its
    /// menu replaces them all.
    #[test]
    fn the_colour_chip_counts_and_replaces_the_colours() {
        use crate::actions::ColourFlag;
        assert_eq!(search_filters("lunch".into()).label_count, 0);
        let one = search_filters("lunch label:work".into());
        assert_eq!((one.label, one.label_count), (Some(ColourFlag::Work), 1));
        let two = search_filters("lunch label:work label:later".into());
        assert_eq!((two.label, two.label_count), (Some(ColourFlag::Work), 2));
        let replaced = search_with_label(
            "lunch label:work label:later".into(),
            Some(ColourFlag::ToDo),
        );
        assert_eq!(replaced, "lunch label:todo");
        assert_eq!(search_filters(replaced).label_count, 1);
        assert_eq!(
            search_with_label("lunch label:".into(), Some(ColourFlag::Work)),
            "lunch label:work"
        );
    }

    /// #1300: drafts saved on this device are found by their text, scoped to
    /// one account or all, without the ones already shown as a message, at
    /// most 50, and each names its account.
    #[test]
    fn search_finds_local_drafts() {
        use mailcrane_store::{
            DraftFields, Flags, FolderRole, NewAccount, NewFolder, NewMessageHeader, Security,
            ServerCopy,
        };
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("s.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = |name: &str, email: &str| {
            store
                .insert_account(&NewAccount {
                    display_name: name.into(),
                    email: email.into(),
                    imap_host: "imap.example.org".into(),
                    imap_port: 993,
                    imap_security: Security::Tls,
                    smtp_host: "smtp.example.org".into(),
                    smtp_port: 465,
                    smtp_security: Security::Tls,
                    username: email.into(),
                })
                .expect("account")
        };
        let ann = account("Ann", "ann@example.org");
        let ben = account("Ben", "ben@example.com");
        let drafts = store
            .upsert_folder(&NewFolder {
                account_id: ann,
                remote_name: "Drafts".into(),
                display_name: "Drafts".into(),
                delimiter: Some("/".into()),
                role: Some(FolderRole::Drafts),
                uidvalidity: Some(1),
                uidnext: Some(10),
                highestmodseq: None,
                is_subscribed: true,
                selectable: true,
                virtual_role: None,
            })
            .expect("folder");
        let zebra = |body: &str| DraftFields {
            to: vec!["Bob <bob@example.net>".into()],
            subject: "Zebra\u{202e}".into(),
            body: body.into(),
            ..Default::default()
        };
        let copy = store
            .upsert_message_header(&NewMessageHeader {
                folder_id: drafts,
                uid: 3,
                message_id_header: Some("c@example.org".into()),
                in_reply_to: None,
                references_json: "[]".into(),
                thread_id: None,
                subject: "Zebra".into(),
                from_name: None,
                from_addr: Some("ann@example.org".into()),
                to_json: "[]".into(),
                cc_json: "[]".into(),
                date: 1,
                internal_date: 1,
                size: 1,
                flags: Flags::default(),
                keywords_json: "[]".into(),
                has_attachments: false,
                snippet: String::new(),
                attachment_names: None,
            })
            .expect("message");
        let uploaded = store
            .import_draft(
                ann,
                &zebra("uploaded"),
                "c@example.org",
                ServerCopy {
                    folder: drafts,
                    uid: 3,
                },
                false,
                10,
            )
            .expect("import");
        let local = store
            .create_draft(ann, &zebra("local"), "l@example.org", 20)
            .expect("local");
        let other = store
            .create_draft(ben, &zebra("other"), "o@example.com", 30)
            .expect("other");
        let found = |account: Option<i64>, query: &str, shown: Vec<i64>, limit: u32| {
            search_drafts(path.clone(), account, query.into(), shown, limit)
                .expect("search")
                .into_iter()
                .map(|r| (r.draft.id, r.account_id, r.account_email))
                .collect::<Vec<_>>()
        };
        let a = |id: mailcrane_store::DraftId| (id.0, ann.0, "ann@example.org".to_owned());
        let b = (other.0, ben.0, "ben@example.com".to_owned());
        let mut wrong = Vec::new();
        for (account, query, shown, limit, want) in [
            (
                Some(ann.0),
                "zebra",
                vec![],
                50,
                vec![a(local), a(uploaded)],
            ),
            (Some(ann.0), "zebra", vec![copy.0], 50, vec![a(local)]),
            (
                None,
                "zebra",
                vec![],
                50,
                vec![b.clone(), a(local), a(uploaded)],
            ),
            (None, "zebra", vec![copy.0], 500, vec![b.clone(), a(local)]),
            // The copy after 600 other ids is still left out.
            (
                None,
                "zebra",
                (10_000..10_600).chain([copy.0]).collect(),
                50,
                vec![b.clone(), a(local)],
            ),
            // Past the bound, ids aren't read.
            (
                None,
                "zebra",
                (100_000..100_000 + 10_000).chain([copy.0]).collect(),
                50,
                vec![b.clone(), a(local), a(uploaded)],
            ),
            (None, "zebra account:ben", vec![], 50, vec![b.clone()]),
            (None, "zebra", vec![], 1, vec![b.clone()]),
            (None, "to:bob uploaded", vec![], 50, vec![a(uploaded)]),
            // `from:` reads the account's name (#1740 review).
            (None, "from:ben zebra", vec![], 50, vec![b.clone()]),
            (Some(ben.0), "local", vec![], 50, vec![]),
            (None, "\"", vec![], 50, vec![]),
        ] {
            let got = found(account, query, shown.clone(), limit);
            if got != want {
                wrong.push(format!(
                    "{account:?} {query} {shown:?} {limit}: got {got:?}, want {want:?}"
                ));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
        // The row is the Local drafts row: the bidi control is gone.
        let row = search_drafts(path.clone(), Some(ann.0), "local".into(), vec![], 50)
            .expect("search")
            .remove(0)
            .draft;
        let listed = crate::drafts::list_drafts(path.clone(), ann.0)
            .expect("list")
            .into_iter()
            .find(|d| d.id == local.0)
            .expect("listed");
        assert_eq!(row, listed);
        assert!(!row.subject.contains('\u{202e}'));
    }

    #[test]
    fn an_unreadable_date_reaches_the_app() {
        // #1406: the search still looks for the word, and the app learns the date was bad.
        let f = search_filters("lunch before:abc".into());
        assert_eq!(f.unreadable_dates, vec!["abc".to_owned()]);
        assert_eq!(f.before_day, None);
        let f = search_filters("lunch before:2026-12-01".into());
        assert!(f.unreadable_dates.is_empty());
    }

    #[test]
    fn a_jmap_folder_can_ask_the_server_and_a_local_one_cannot() {
        // #1572: a JMAP account's folder has a server search to ask (and so
        // the app asks it on submit, #2060); a local account's has none.
        use mailcrane_store::{NewAccount, NewFolder, Security};
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("s.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let new_account = |email: &str| NewAccount {
            display_name: "Ana".into(),
            email: email.into(),
            imap_host: String::new(),
            imap_port: 0,
            imap_security: Security::Tls,
            smtp_host: String::new(),
            smtp_port: 0,
            smtp_security: Security::Tls,
            username: email.into(),
        };
        let folder = |account| {
            store
                .upsert_folder(&NewFolder {
                    account_id: account,
                    remote_name: "INBOX".into(),
                    display_name: "Inbox".into(),
                    delimiter: None,
                    role: None,
                    uidvalidity: None,
                    uidnext: None,
                    highestmodseq: None,
                    is_subscribed: true,
                    selectable: true,
                    virtual_role: None,
                })
                .expect("folder")
        };
        let jmap_account = store
            .insert_jmap_account(&new_account("ana@example.org"), "https://jmap.example.org")
            .expect("jmap account");
        let local = store
            .insert_local_account(&new_account("ana@example.net"))
            .expect("local account");
        let (jmap, local) = (folder(jmap_account), folder(local));
        // Not before its first sync kept an Email state: that search isn't asked.
        assert!(!can_search_server(path.clone(), jmap.0));
        store
            .set_jmap_state(jmap_account, "Email", "s1")
            .expect("state");
        // Nor a folder whose own first sync hasn't run (#1572 self-review).
        assert!(!can_search_server(path.clone(), jmap.0));
        store.mark_folder_synced(jmap).expect("synced");
        assert!(can_search_server(path.clone(), jmap.0));
        assert!(!can_search_server(path.clone(), local.0));
        assert!(!can_search_server(path, i64::MAX), "no such folder");
    }

    /// #1573: the server matches of every account's Inbox as stored now.
    /// Each row names its account and marker colour; the same Message-ID in
    /// two accounts is two messages, both listed; a match that is another
    /// copy of a row shown in the same account is left out; newest first.
    /// The oracle is the rows inserted here, sorted by hand.
    #[test]
    fn server_matches_of_every_account_name_their_account() {
        use mailcrane_store::{
            Flags, FolderRole, NewAccount, NewFolder, NewMessageHeader, Security,
        };
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("s.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = |email: &str| {
            store
                .insert_account(&NewAccount {
                    display_name: "Ana".into(),
                    email: email.into(),
                    imap_host: "imap.example.org".into(),
                    imap_port: 993,
                    imap_security: Security::Tls,
                    smtp_host: "smtp.example.org".into(),
                    smtp_port: 465,
                    smtp_security: Security::Tls,
                    username: email.into(),
                })
                .expect("account")
        };
        let folder = |account_id, name: &str, role| {
            store
                .upsert_folder(&NewFolder {
                    account_id,
                    remote_name: name.into(),
                    display_name: name.into(),
                    delimiter: Some("/".into()),
                    role,
                    uidvalidity: Some(1),
                    uidnext: Some(10),
                    highestmodseq: None,
                    is_subscribed: true,
                    selectable: true,
                    virtual_role: None,
                })
                .expect("folder")
        };
        let message = |folder_id, uid: u32, message_id: &str, date: i64| {
            store
                .upsert_message_header(&NewMessageHeader {
                    folder_id,
                    uid,
                    message_id_header: Some(message_id.into()),
                    in_reply_to: None,
                    references_json: "[]".into(),
                    thread_id: None,
                    subject: "Lunch".into(),
                    from_name: None,
                    from_addr: Some("bob@example.net".into()),
                    to_json: "[]".into(),
                    cc_json: "[]".into(),
                    date,
                    internal_date: date,
                    size: 10,
                    flags: Flags::default(),
                    keywords_json: "[]".into(),
                    has_attachments: false,
                    snippet: String::new(),
                    attachment_names: None,
                })
                .expect("message")
                .0
        };
        let ann = account("ann@example.org");
        let ben = account("ben@example.com");
        let ann_inbox = folder(ann, "INBOX", Some(FolderRole::Inbox));
        let ann_archive = folder(ann, "Archive", Some(FolderRole::Archive));
        let ben_inbox = folder(ben, "INBOX", Some(FolderRole::Inbox));
        // The same message sent to both accounts, and one only Ben has.
        let ann_shared = message(ann_inbox, 1, "<shared@example.net>", 1_700_000_100);
        let ben_shared = message(ben_inbox, 1, "<shared@example.net>", 1_700_000_100);
        let ben_own = message(ben_inbox, 2, "<ben@example.net>", 1_700_000_300);
        // Ann's Archive copy of a message her local results already list.
        let ann_listed = message(ann_inbox, 2, "<listed@example.net>", 1_700_000_200);
        let ann_copy = message(ann_archive, 1, "<listed@example.net>", 1_700_000_200);

        let found = search_matches_now_every_account(
            path.clone(),
            "lunch".into(),
            vec![ann_shared, ben_shared, ben_own, ann_copy, i64::MAX],
            vec![ann_listed],
        )
        .expect("matches");
        let got: Vec<(i64, i64)> = found.iter().map(|m| (m.id, m.account_id)).collect();
        // Newest first; on the same date the higher id first.
        let (first, second) = if ben_shared > ann_shared {
            ((ben_shared, ben.0), (ann_shared, ann.0))
        } else {
            ((ann_shared, ann.0), (ben_shared, ben.0))
        };
        assert_eq!(got, vec![(ben_own, ben.0), first, second]);
        let colors = marker_colors(&store).expect("colors");
        for m in &found {
            assert_eq!(m.account_color, marker_color(&colors, m.account_id));
        }
        // Not shown, Ann's copy is a match of its own.
        let found = search_matches_now_every_account(path, "lunch".into(), vec![ann_copy], vec![])
            .expect("matches");
        assert_eq!(
            found.iter().map(|m| m.id).collect::<Vec<_>>(),
            vec![ann_copy]
        );
    }

    /// #1573 review: `account:` and `in:` leave an Inbox out or keep it, as
    /// the server search decides; no filter keeps every one; a query its
    /// account's server can't search leaves it out; a missing folder isn't
    /// kept; a database that can't be opened says kept.
    #[test]
    fn the_server_search_would_ask_the_folders_a_query_keeps() {
        use mailcrane_store::{FolderRole, NewAccount, NewFolder, Security};
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("k.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let inbox = |email: &str, kind: &str| {
            let new = NewAccount {
                display_name: "Ana".into(),
                email: email.into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: email.into(),
            };
            let account = match kind {
                "jmap" => store.insert_jmap_account(&new, "https://jmap.example.com/session"),
                "local" => store.insert_local_account(&new),
                _ => store.insert_account(&new),
            }
            .expect("account");
            store
                .upsert_folder(&NewFolder {
                    account_id: account,
                    remote_name: "INBOX".into(),
                    display_name: "INBOX".into(),
                    delimiter: Some("/".into()),
                    role: Some(FolderRole::Inbox),
                    uidvalidity: None,
                    uidnext: None,
                    highestmodseq: None,
                    is_subscribed: true,
                    selectable: true,
                    virtual_role: None,
                })
                .expect("folder")
                .0
        };
        let ann = inbox("ann@example.org", "imap");
        // Ben's JMAP account has had no sync: no Email state, its Inbox no
        // UIDVALIDITY, so `can_search_server` says no, yet it would be asked.
        let ben = inbox("ben@example.com", "jmap");
        let cy = inbox("cy@example.net", "local");
        assert!(!can_search_server(path.clone(), ben));
        let keeps = |q: &str, f: i64| search_server_would_ask(path.clone(), q.into(), f);
        assert!(keeps("lunch", ann) && keeps("lunch", ben));
        assert!(keeps("lunch account:ann", ann));
        assert!(!keeps("lunch account:ann", ben));
        assert!(keeps("lunch in:inbox", ben));
        assert!(!keeps("lunch in:archive", ben));
        assert!(!keeps("lunch", i64::MAX), "no such folder");
        assert!(!keeps("lunch", cy), "a local account has no server");
        // Filters only checked here ask neither server; with a word, both.
        for only_here in ["has:attachment", "before:2024-01-01"] {
            assert!(
                !keeps(only_here, ann) && !keeps(only_here, ben),
                "{only_here}"
            );
        }
        assert!(keeps("lunch has:attachment", ann) && keeps("lunch has:attachment", ben));
        let missing = dir
            .path()
            .join("no/such/dir/x.db")
            .to_string_lossy()
            .into_owned();
        assert!(search_server_would_ask(missing, "lunch".into(), ann));
    }
}
