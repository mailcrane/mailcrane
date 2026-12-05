//! Searching the server (M4-03): finds messages that were never downloaded
//! and stores their headers, and returns every stored message the server
//! matched (#1339), so a word only in a body that was never downloaded
//! still finds its message.

use mailcrane_imap::SearchKey;
use mailcrane_store::{colour_bit, colour_mask, FolderId, MessageHeader, MessageId};

use super::initial::{FolderSyncer, SyncError};
use crate::search::SearchQuery;

/// At most this many new messages are fetched, and this many matches
/// returned, per server search.
const MAX_NEW: usize = 200;

/// Stored matches looked up per round while filling the results.
const LOOKUP_CHUNK: usize = 500;

/// What a server search found (#1339).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerSearch {
    /// How many headers it stored that weren't stored before.
    pub stored: usize,
    /// The newest (at most 200) messages of the folder the server matched
    /// that are stored now, already known or just stored, and that the
    /// query's filters the server can't do (dates, attachments) keep.
    /// Newest first, as the local search orders them.
    pub matches: Vec<MessageId>,
}

impl FolderSyncer<'_> {
    /// Asks the server for messages in `folder` matching `query`, stores
    /// the headers of the ones not stored yet (newest first, at most 200),
    /// and returns those plus the stored ones it matched. Filters the
    /// server can't do (dates, attachments) are applied to the matches
    /// here; a query made only of them asks nothing and matches nothing.
    pub async fn search_server(
        &mut self,
        folder: FolderId,
        query: &SearchQuery,
    ) -> Result<ServerSearch, SyncError> {
        let mut keys: Vec<SearchKey> = Vec::new();
        // The server matches words anywhere, so phrases are sent word by word.
        for word in query
            .words
            .iter()
            .chain(&query.phrases)
            .flat_map(|t| t.split_whitespace())
            .filter(|w| w.chars().any(char::is_alphanumeric))
        {
            keys.push(SearchKey::Text(word.to_owned()));
        }
        keys.extend(query.from.iter().map(|v| SearchKey::From(v.clone())));
        keys.extend(query.to.iter().map(|v| SearchKey::To(v.clone())));
        keys.extend(query.subject.iter().map(|v| SearchKey::Subject(v.clone())));
        if query.unread {
            keys.push(SearchKey::Unseen);
        }
        if query.flagged {
            keys.push(SearchKey::Flagged);
        }
        // Colour flags the server stores (#262); ones kept on this device only
        // are found by the local search.
        keys.extend(query.labels.iter().map(|l| SearchKey::Keyword(l.keyword())));
        if keys.is_empty() || !self.in_scope(folder, query)? {
            return Ok(ServerSearch::default());
        }
        // A colour, unread or flagged state changed elsewhere since the last flag sync: the
        // stored messages the server finds get their flags read again first (#1059).
        let refresh = !query.labels.is_empty() || query.unread || query.flagged;
        let result = self
            .search_server_inner(folder, &keys, query, refresh)
            .await;
        self.report(result)
    }

    async fn search_server_inner(
        &mut self,
        folder: FolderId,
        keys: &[SearchKey],
        query: &SearchQuery,
        refresh: bool,
    ) -> Result<ServerSearch, SyncError> {
        if !self.selectable(folder)? {
            return Ok(ServerSearch::default());
        }
        let (_, info, _) = self.select(folder).await?;
        let known: std::collections::HashSet<u32> =
            self.store.list_uids(folder)?.into_iter().collect();
        // Among the newest MAX_NEW + known matches there are MAX_NEW not
        // stored yet, if there are that many at all.
        let want = MAX_NEW.saturating_add(known.len());
        let mut found = self
            .session
            .uid_search_newest(info.exists, 1, u32::MAX, keys, want)
            .await?;
        // Newest first: higher UIDs are newer.
        found.sort_unstable_by(|a, b| b.cmp(a));
        found.dedup();
        if refresh {
            // The newest MAX_NEW stored matches, as many as the results show (#1117 review), not
            // every match in a large folder. A failure ends the search as any session error
            // does: the session may still be waiting for that command's response.
            let mut stored: Vec<u32> = found
                .iter()
                .copied()
                .filter(|uid| known.contains(uid))
                .collect();
            stored.truncate(MAX_NEW);
            self.refresh_flags_of(folder, &stored).await?;
        }
        let mut missing: Vec<u32> = found
            .iter()
            .copied()
            .filter(|uid| !known.contains(uid))
            .collect();
        missing.truncate(MAX_NEW);
        let stored = self.fetch_batches(folder, &missing).await?;
        let matches = self.stored_matches(folder, &found, query)?;
        Ok(ServerSearch { stored, matches })
    }

    /// The newest MAX_NEW of `found` (UIDs, newest first) that have a row
    /// in `folder` now and that `query`'s local filters keep. Chosen by UID
    /// (a just-stored older message has a higher row id), then returned in
    /// the local search's order: by date, newest first.
    fn stored_matches(
        &self,
        folder: FolderId,
        found: &[u32],
        query: &SearchQuery,
    ) -> Result<Vec<MessageId>, SyncError> {
        let mut kept: Vec<MessageHeader> = Vec::new();
        for chunk in found.chunks(LOOKUP_CHUNK) {
            let pairs = self.store.message_ids_for_uids(folder, chunk)?;
            let ids: Vec<MessageId> = pairs.iter().map(|(_, id)| *id).collect();
            let mut headers: std::collections::HashMap<MessageId, MessageHeader> = self
                .store
                .headers_by_ids(self.account, &ids)?
                .into_iter()
                .filter(|h| h.details.folder_id == folder && server_match_keeps(query, h))
                .map(|h| (h.id, h))
                .collect();
            // In UID order, newest first, up to the cap.
            for (_, id) in pairs {
                if kept.len() >= MAX_NEW {
                    break;
                }
                if let Some(h) = headers.remove(&id) {
                    kept.push(h);
                }
            }
            if kept.len() >= MAX_NEW {
                break;
            }
        }
        kept.sort_by(|a, b| (b.details.date, b.id.0).cmp(&(a.details.date, a.id.0)));
        Ok(kept.into_iter().map(|h| h.id).collect())
    }
}

impl FolderSyncer<'_> {
    /// Whether `folder` is one `query`'s `in:` and `account:` filters keep,
    /// as the local search narrows by them (store `search_messages`: the
    /// value anywhere in the name, ignoring case). The server isn't told
    /// about them, so a folder they leave out has no matches (#1339 review).
    fn in_scope(&self, folder: FolderId, query: &SearchQuery) -> Result<bool, SyncError> {
        let has = |text: &str, part: &str| text.to_lowercase().contains(&part.to_lowercase());
        if let Some(name) = &query.folder {
            let named = self
                .store
                .get_folder(folder)?
                .is_some_and(|f| has(&f.details.display_name, name));
            if !named {
                return Ok(false);
            }
        }
        if let Some(name) = &query.account {
            let named = self
                .store
                .get_account(self.account)?
                .is_some_and(|a| has(&a.details.email, name) || has(&a.details.display_name, name));
            if !named {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// Whether `header` passes the filters of `query` the local search applies
/// besides the words, as `local_search` would (store `search_messages`):
/// the server doesn't do dates or attachments, and its unread, flagged and
/// colour state may lag a change made here. The apps apply it again when
/// they read the matches again after a change (#1339 review).
pub fn server_match_keeps(query: &SearchQuery, header: &MessageHeader) -> bool {
    let d = &header.details;
    if query.unread && d.flags.seen {
        return false;
    }
    if query.flagged && !d.flags.flagged {
        return false;
    }
    if query.has_attachment && !d.has_attachments {
        return false;
    }
    if query.after.is_some_and(|after| d.date < after) {
        return false;
    }
    if query.before.is_some_and(|before| d.date >= before) {
        return false;
    }
    let colours = colour_mask(d.keywords_json.as_bytes())
        | colour_mask(header.local_keywords_json.as_bytes());
    query
        .labels
        .iter()
        .all(|label| colours & colour_bit(*label) != 0)
}
