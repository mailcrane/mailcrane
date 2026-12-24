//! Searching the server (M4-03): finds messages that were never downloaded
//! and stores their headers, and returns every stored message the server
//! matched (#1339), so a word only in a body that was never downloaded
//! still finds its message.

use mailcrane_imap::SearchKey;
use mailcrane_store::{
    colour_bit, colour_mask, AccountId, FolderId, MessageHeader, MessageId, Store,
};

use super::initial::{FolderSyncer, SyncError};
use crate::search::{role_for_keyword, SearchQuery};

/// At most this many new messages are fetched, and this many matches
/// returned, per server search.
pub(super) const MAX_NEW: usize = 200;

/// Stored matches looked up per round while filling the results.
const LOOKUP_CHUNK: usize = 500;

/// What a server search found (#1339).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerSearch {
    /// Whether the folder was asked at all (#1339 review): false when the
    /// query has nothing to ask (`has:attachment` alone), when its `in:` or
    /// `account:` leaves this folder out, or when the folder can't be
    /// selected. For JMAP (#1572), also when the folder has no mailbox or
    /// the account no Email state yet. Only when true may an app say the
    /// server has no matches.
    pub asked: bool,
    /// How many headers it stored that weren't stored before.
    pub stored: usize,
    /// The newest (at most 200) messages of the folder the server matched
    /// that are stored now, already known or just stored, and that the
    /// query's filters the server can't do (dates, attachments) keep.
    /// Newest first, as the local search orders them.
    pub matches: Vec<MessageId>,
    /// Whether the server's answer covers only the folder's newer messages
    /// (#2699): the search stopped at its cap on round trips (a folder far
    /// larger than this phone holds, or a hostile message count), or at a
    /// window the server didn't answer below what it found. `matches` are
    /// real, but older messages weren't searched, so an app mustn't say the
    /// server has nothing more.
    pub incomplete: bool,
}

impl ServerSearch {
    /// The folder was asked and nothing matched.
    pub(super) fn asked_nothing_found() -> Self {
        Self {
            asked: true,
            ..Self::default()
        }
    }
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
        if keys.is_empty() {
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
        if !self.in_scope(folder, query)? || !self.selectable(folder)? {
            return Ok(ServerSearch::default());
        }
        let (_, info, _) = self.select(folder).await?;
        let stored_uids = self.store.list_uids(folder)?;
        let span = super::initial::uid_span(&stored_uids);
        let known: std::collections::HashSet<u32> = stored_uids.into_iter().collect();
        // Among the newest MAX_NEW + known matches there are MAX_NEW not
        // stored yet, if there are that many at all.
        let want = MAX_NEW.saturating_add(known.len());
        // No UID at or above UIDNEXT exists (RFC 9051 §2.3.1.1), so the UID
        // scan for a folder with no usable message count starts below it
        // (#1506). A folder that never held mail sends no command.
        // With a count, the search is by sequence number and a match
        // delivered after SELECT is still wanted, so no bound applies.
        if info.is_empty() {
            return Ok(ServerSearch::asked_nothing_found());
        }
        let high = if info.exists_known {
            u32::MAX
        } else {
            info.uidnext.saturating_sub(1)
        };
        if high == 0 {
            return Ok(ServerSearch::asked_nothing_found());
        }
        // At most the cap's round trips, plus a window per SEARCH_WINDOW
        // UIDs the stored mail spans, so a folder this phone holds is
        // searched to its end and a hostile `EXISTS` costs no million round
        // trips (#2699). Past it the answer covers newer messages only.
        let scan = self
            .session
            .uid_search_newest_scan_held(info.exists, 1, high, keys, want, span)
            .await?;
        // A window with no answer and nothing found: the server may have
        // matches, so this is an error, never "asked, nothing found"
        // (#1923). What was found above such a window is still shown, as
        // incomplete. A scan stopped at its round or window cap was
        // answered: nothing found among the newer messages, also incomplete
        // (#2699).
        if scan.unanswered && !scan.capped && scan.uids.is_empty() {
            tracing::warn!("server search got no answer");
            return Err(SyncError::SearchUnanswered);
        }
        let incomplete = scan.unanswered;
        let mut found = scan.uids;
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
        Ok(ServerSearch {
            asked: true,
            stored,
            matches,
            incomplete,
        })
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
        kept.sort_by_key(|h| std::cmp::Reverse((h.details.date, h.id.0)));
        Ok(kept.into_iter().map(|h| h.id).collect())
    }
}

impl FolderSyncer<'_> {
    fn in_scope(&self, folder: FolderId, query: &SearchQuery) -> Result<bool, SyncError> {
        in_scope(self.store, self.account, folder, query)
    }
}

/// Whether `folder` of `account` is one `query`'s `in:` and `account:`
/// filters keep, as the local search narrows by them (store
/// `search_messages`: the value anywhere in the name, ignoring case, or a
/// role keyword naming the folder's role, #1404). The server isn't told
/// about them, so a folder they leave out has no matches (#1339 review).
/// IMAP's and JMAP's server searches both use it (#1572).
pub(super) fn in_scope(
    store: &Store,
    account: AccountId,
    folder: FolderId,
    query: &SearchQuery,
) -> Result<bool, SyncError> {
    let has = |text: &str, part: &str| text.to_lowercase().contains(&part.to_lowercase());
    if let Some(name) = &query.folder {
        let role = role_for_keyword(name);
        let named = store.get_folder(folder)?.is_some_and(|f| {
            has(&f.details.display_name, name) || (role.is_some() && f.details.role == role)
        });
        if !named {
            return Ok(false);
        }
    }
    if let Some(name) = &query.account {
        // The name as the app shows it (#1831), so `account:` finds what
        // the user reads; the stored one too, as the local search's SQL
        // reads it.
        let named = store.get_account(account)?.is_some_and(|a| {
            let shown = crate::account::display_name::shown_display_name(&a.details.display_name);
            has(&a.details.email, name) || has(&shown, name) || has(&a.details.display_name, name)
        });
        if !named {
            return Ok(false);
        }
    }
    Ok(true)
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

/// What the store's `one_copy_each` treats as one message: its Message-ID
/// with its date and size. A message without a Message-ID is its own.
fn copy_key(h: &MessageHeader) -> Option<(&str, i64, i64)> {
    h.details
        .message_id_header
        .as_deref()
        .map(|id| (id, h.details.date, h.details.size))
}

/// `matches` (the server's, newest first) without another copy of a message
/// `shown` already lists, nor a second copy among themselves (#1339 review).
/// The local search keeps one copy per message (`one_copy_each`), which may
/// be in another folder than the one the server searched (a Gmail label, a
/// copy in Archive); merging by row id alone would list the message twice.
pub fn drop_other_copies(
    matches: Vec<MessageHeader>,
    shown: &[MessageHeader],
) -> Vec<MessageHeader> {
    let mut seen: std::collections::HashMap<(&str, i64, i64), MessageId> = shown
        .iter()
        .filter_map(|h| copy_key(h).map(|k| (k, h.id)))
        .collect();
    let keep: Vec<bool> = matches
        .iter()
        .map(|m| match copy_key(m) {
            None => true,
            Some(key) => *seen.entry(key).or_insert(m.id) == m.id,
        })
        .collect();
    matches
        .into_iter()
        .zip(keep)
        .filter_map(|(m, keep)| keep.then_some(m))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailcrane_store::{NewAccount, NewFolder, Security};

    /// #1831 review: `account:` finds an account by the name the app shows,
    /// a stored name with a bidi override included, and still by the stored
    /// name and the address.
    #[test]
    fn account_filter_finds_the_name_as_shown() {
        let store = Store::open_in_memory().expect("store");
        let account = store
            .insert_account(&NewAccount {
                display_name: "Ann".into(),
                email: "ann@example.org".into(),
                imap_host: "localhost".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "localhost".into(),
                smtp_port: 587,
                smtp_security: Security::Starttls,
                username: "ann".into(),
            })
            .expect("account");
        store
            .set_account_display_name(account, "Ann \u{202E}moc")
            .expect("stored as an older build did");
        let folder = store
            .upsert_folder(&NewFolder {
                account_id: account,
                remote_name: "INBOX".into(),
                display_name: "INBOX".into(),
                delimiter: Some("/".into()),
                role: None,
                uidvalidity: None,
                uidnext: None,
                highestmodseq: None,
                is_subscribed: true,
                selectable: true,
                virtual_role: None,
            })
            .expect("folder");
        let keeps = |name: &str| {
            let query = SearchQuery {
                account: Some(name.into()),
                ..SearchQuery::default()
            };
            in_scope(&store, account, folder, &query).expect("scope")
        };
        assert!(keeps("ann moc"));
        assert!(keeps("Ann \u{202E}moc"));
        assert!(keeps("example.org"));
        assert!(!keeps("Bob"));
    }
}
