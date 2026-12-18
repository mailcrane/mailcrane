//! Searching a JMAP server (#1572): IMAP's server search (`sync/search.rs`,
//! #1339) over `Email/query` with a `text` filter (RFC 8621 §4.4.1). It finds
//! messages whose body was never downloaded, stores the headers of the ones
//! not stored yet and returns the same [`ServerSearch`].

use std::collections::{BTreeSet, HashMap, HashSet};

use mailcrane_jmap::JmapSearch;
use mailcrane_store::{FolderId, MessageHeader, MessageId};

use super::{JmapSyncer, SyncError, EMAIL};
use crate::events::CoreEvent;
use crate::search::SearchQuery;
use crate::sync::search::{in_scope, MAX_NEW};
use crate::sync::{server_match_keeps, ServerSearch};

/// Ids asked for per `Email/query` call.
const PAGE: u32 = 250;

/// `Email/query` pages per search, so a server that keeps answering can't
/// loop us: at most this many times [`PAGE`] ids are looked at.
const MAX_PAGES: usize = 20;

/// Emails looked up per round while filling the results.
const LOOKUP_CHUNK: usize = 500;

/// What `query` asks the server, as IMAP's search asks it: words and
/// phrases word by word, as the server matches words anywhere, leaving out
/// ones with no letter or digit (`!!!`); the `from:`, `to:` and `subject:`
/// values; `is:unread`, `is:flagged` and the colour labels' keywords (#262);
/// and, to narrow those, `has:attachment`, which the server reports as the
/// row's own `hasAttachment` (#1572 review). Dates are checked here only:
/// the server filters by `receivedAt` (RFC 8621 §4.4.1), a row is dated by
/// `sentAt`, and imported mail has the two years apart, so a `before:` sent
/// would leave out mail the local search finds (#2319). `in:` and
/// `account:` are not the server's to ask.
fn jmap_search(query: &SearchQuery) -> JmapSearch {
    JmapSearch {
        words: query
            .words
            .iter()
            .chain(&query.phrases)
            .flat_map(|t| t.split_whitespace())
            .filter(|w| w.chars().any(char::is_alphanumeric))
            .map(str::to_owned)
            .collect(),
        from: query.from.clone(),
        to: query.to.clone(),
        subject: query.subject.clone(),
        unread: query.unread,
        flagged: query.flagged,
        keywords: query
            .labels
            .iter()
            .map(|l| l.keyword().to_owned())
            .collect(),
        has_attachment: query.has_attachment,
    }
}

impl JmapSyncer<'_> {
    /// Asks the server for emails in `folder`'s mailbox matching `query`
    /// (RFC 8621 §4.4), stores the headers of the ones not stored yet
    /// (newest first by `receivedAt`, at most 200) and returns those plus
    /// the stored ones it matched, as [`ServerSearch`] says. Dates are
    /// checked on the matches here, and so is `has:attachment`, which the
    /// server is asked too; a query made only of them asks nothing, and so does an account
    /// no sync has kept an Email state for yet. Never keeps one (#1325,
    /// #1901): the next sync's `Email/changes` starts where the last left off.
    pub async fn search_server(
        &mut self,
        folder: FolderId,
        query: &SearchQuery,
    ) -> Result<ServerSearch, SyncError> {
        let search = jmap_search(query);
        if search.is_empty() {
            return Ok(ServerSearch::default());
        }
        let result = self.search_server_inner(folder, &search, query).await;
        self.report(result)
    }

    async fn search_server_inner(
        &mut self,
        folder: FolderId,
        search: &JmapSearch,
        query: &SearchQuery,
    ) -> Result<ServerSearch, SyncError> {
        if !in_scope(self.store, self.account, folder, query)? {
            return Ok(ServerSearch::default());
        }
        let Some(mailbox) = self.store.jmap_mailbox(folder)? else {
            return Ok(ServerSearch::default());
        };
        // An account with no Email state yet isn't asked (#1572). Its first
        // sync keeps the state then (RFC 8620 §5.1), so a change to a row
        // stored now, made before that, would never come by `Email/changes`
        // (§5.2): the row would stay as it was, even once the email is gone.
        // Nor may a search keep a state (#1325, #1901). A sync comes first.
        if self.store.jmap_state(self.account, EMAIL)?.is_none() {
            return Ok(ServerSearch::default());
        }
        // Nor is a folder whose first sync hasn't run (#1572 review): rows
        // stored now would count it as holding mail before it does.
        let synced = self
            .store
            .get_folder(folder)?
            .is_some_and(|f| f.details.uidvalidity.is_some());
        if !synced {
            return Ok(ServerSearch::default());
        }
        // Newest first, each once. Paged until MAX_NEW are found, as the
        // results show at most the first MAX_NEW (#1572 review: one call for
        // a common word, not one per page under the writer lock), the
        // server lists no more, or the cap. Only a date drops many matches
        // here: a `before:` finds what the newest MAX_NEW matches hold, and
        // may find none of them; asking the server the dates is #2319.
        let mut found: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut missing: Vec<String> = Vec::new();
        let mut held: Vec<String> = Vec::new();
        let mut position = 0u64;
        for _ in 0..MAX_PAGES {
            let ids = mailcrane_jmap::query_search(
                &self.session,
                &self.auth,
                &self.config,
                &mailbox,
                search,
                position,
                PAGE,
            )
            .await?;
            if ids.is_empty() {
                break;
            }
            position = position.saturating_add(u64::try_from(ids.len()).unwrap_or(u64::MAX));
            let in_folder = self.store.jmap_ids_in_folder(folder, &ids)?;
            for id in ids {
                if !seen.insert(id.clone()) {
                    continue;
                }
                if in_folder.contains(&id) {
                    held.push(id.clone());
                } else {
                    missing.push(id.clone());
                }
                found.push(id);
            }
            if found.len() >= MAX_NEW {
                break;
            }
        }
        missing.truncate(MAX_NEW);
        // An email moved out of the mailbox since the query isn't stored
        // (`store_into`, #1325); no batch's state is kept.
        let stored = if missing.is_empty() {
            0
        } else {
            self.store_into_with(folder, &mailbox, &missing, false, true)
                .await?
                .stored
        };
        if query.unread || query.flagged || !query.labels.is_empty() {
            held.truncate(MAX_NEW);
            self.refresh_keywords(&held).await?;
        }
        let matches = self.search_matches(folder, &found, query)?;
        Ok(ServerSearch {
            asked: true,
            stored,
            matches,
        })
    }

    /// Reads the keywords and mailboxes of `ids`, stored emails the server
    /// matched, and updates their rows, as IMAP's search reads the flags of
    /// the ones it holds (#1059). Otherwise an `is:unread`, `is:flagged` or
    /// `label:` match marked elsewhere since the last sync would be dropped
    /// for its stale flags. A change held back for a queued action stays
    /// held (#708), and no state is kept (#1325, #1901): the next
    /// `Email/changes` brings the same again, which changes nothing.
    async fn refresh_keywords(&mut self, ids: &[String]) -> Result<(), SyncError> {
        if ids.is_empty() {
            return Ok(());
        }
        let emails = self.get_in_batches(ids).await?.emails;
        let mut changed: BTreeSet<FolderId> = BTreeSet::new();
        let mut held = Vec::new();
        // Taken before any row is added: a row added here would be its own
        // folder's floor otherwise.
        let mut floors: HashMap<FolderId, Option<i64>> = HashMap::new();
        for (folder, _) in self.store.jmap_mailboxes(self.account)? {
            floors.insert(folder, self.store.jmap_paged_floor(folder)?);
        }
        for e in &emails {
            let before: HashSet<MessageId> = self
                .store
                .jmap_rows(self.account, &e.id)?
                .into_iter()
                .map(|r| r.message_id)
                .collect();
            self.place(e, &mut changed, &mut held)?;
            // A row it adds in another folder, older than any that folder's
            // paging stored, is listed as a search's row, as the ones stored
            // above are (#1572 review).
            for row in self.store.jmap_rows(self.account, &e.id)? {
                if before.contains(&row.message_id) {
                    continue;
                }
                let floor = floors.get(&row.folder_id).copied().flatten();
                if floor.is_none_or(|f| e.received_at < f) {
                    self.store.mark_jmap_search_rows(&[row.message_id])?;
                }
            }
        }
        for folder in changed {
            self.listener
                .on_event(CoreEvent::MessagesChanged { folder_id: folder });
        }
        Ok(())
    }

    /// The first MAX_NEW of `found` (email ids, newest first) that have a
    /// row in `folder` now and that `query`'s local filters keep, returned
    /// in the local search's order: by date, newest first.
    fn search_matches(
        &self,
        folder: FolderId,
        found: &[String],
        query: &SearchQuery,
    ) -> Result<Vec<MessageId>, SyncError> {
        let mut kept: Vec<MessageHeader> = Vec::new();
        for chunk in found.chunks(LOOKUP_CHUNK) {
            let mut rows: Vec<MessageId> = Vec::new();
            for email in chunk {
                rows.extend(
                    self.store
                        .jmap_rows(self.account, email)?
                        .into_iter()
                        .filter(|r| r.folder_id == folder)
                        .map(|r| r.message_id),
                );
            }
            let mut headers: HashMap<MessageId, MessageHeader> = self
                .store
                .headers_by_ids(self.account, &rows)?
                .into_iter()
                .filter(|h| h.details.folder_id == folder && server_match_keeps(query, h))
                .map(|h| (h.id, h))
                .collect();
            // In the server's order, newest first, up to the cap.
            for id in rows {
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
        kept.sort_by_key(|h| std::cmp::Reverse((h.details.date, h.id.0)));
        Ok(kept.into_iter().map(|h| h.id).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::jmap_search;
    use crate::search::parse_query;

    #[test]
    fn a_query_asks_its_words_one_by_one() {
        let search = jmap_search(&parse_query("invoice \"due soon\" !!! from:ana is:unread"));
        assert_eq!(search.words, ["invoice", "due", "soon"]);
        assert_eq!(search.from, ["ana"]);
        assert!(search.unread);
        assert!(!search.flagged);
        assert!(!search.has_attachment);
        assert!(jmap_search(&parse_query("invoice has:attachment")).has_attachment);
    }

    #[test]
    fn a_query_with_nothing_to_ask_is_empty() {
        for text in ["", "!!!", "has:attachment", "after:2026-01-01", "in:inbox"] {
            assert!(jmap_search(&parse_query(text)).is_empty(), "{text}");
        }
    }
}
