//! Searching the server (M4-03): finds messages that were never downloaded
//! and stores their headers, so the local search finds them too.

use mailcrane_imap::SearchKey;
use mailcrane_store::FolderId;

use super::initial::{FolderSyncer, SyncError};
use crate::search::SearchQuery;

/// At most this many new messages are fetched per server search.
const MAX_NEW: usize = 200;

impl FolderSyncer<'_> {
    /// Asks the server for messages in `folder` matching `query` and stores
    /// the headers of the ones not stored yet (newest first, at most 200).
    /// Returns how many were stored. Filters the server can't do (dates,
    /// attachments) are left to the local search that follows.
    pub async fn search_server(
        &mut self,
        folder: FolderId,
        query: &SearchQuery,
    ) -> Result<usize, SyncError> {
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
        if keys.is_empty() {
            return Ok(0);
        }
        // A colour, unread or flagged state changed elsewhere since the last flag sync: the
        // stored messages the server finds get their flags read again first (#1059).
        let refresh = !query.labels.is_empty() || query.unread || query.flagged;
        let result = self.search_server_inner(folder, &keys, refresh).await;
        self.report(result)
    }

    async fn search_server_inner(
        &mut self,
        folder: FolderId,
        keys: &[SearchKey],
        refresh: bool,
    ) -> Result<usize, SyncError> {
        if !self.selectable(folder)? {
            return Ok(0);
        }
        let (_, info, _) = self.select(folder).await?;
        let known: std::collections::HashSet<u32> =
            self.store.list_uids(folder)?.into_iter().collect();
        // Among the newest MAX_NEW + known matches there are MAX_NEW not
        // stored yet, if there are that many at all.
        let want = MAX_NEW.saturating_add(known.len());
        // No UID at or above UIDNEXT exists (RFC 9051 §2.3.1.1), so the UID
        // scan for a folder with no usable message count starts below it
        // (#1506). A folder that never held mail sends no command.
        // With a count, the search is by sequence number and a match
        // delivered after SELECT is still wanted, so no bound applies.
        if info.is_empty() {
            return Ok(0);
        }
        let high = if info.exists_known {
            u32::MAX
        } else {
            info.uidnext.saturating_sub(1)
        };
        if high == 0 {
            return Ok(0);
        }
        let found = self
            .session
            .uid_search_newest(info.exists, 1, high, keys, want)
            .await?;
        if refresh {
            // The newest MAX_NEW stored matches, as many as the results show (#1117 review), not
            // every match in a large folder. A failure ends the search as any session error
            // does: the session may still be waiting for that command's response.
            let mut stored: Vec<u32> = found
                .iter()
                .copied()
                .filter(|uid| known.contains(uid))
                .collect();
            stored.sort_unstable_by(|a, b| b.cmp(a));
            stored.truncate(MAX_NEW);
            self.refresh_flags_of(folder, &stored).await?;
        }
        let mut missing: Vec<u32> = found
            .into_iter()
            .filter(|uid| !known.contains(uid))
            .collect();
        // Newest first: higher UIDs are newer.
        missing.sort_unstable_by(|a, b| b.cmp(a));
        missing.truncate(MAX_NEW);
        self.fetch_batches(folder, &missing).await
    }
}
