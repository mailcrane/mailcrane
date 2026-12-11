//! Finding a moved message on the server when no stored copy matches (#979).
//!
//! The rules are [`Store::moved_copy`]'s: the same account, `Message-ID`,
//! From (case-insensitive), Date and size (0 on either side is unknown).
//! Inbox, then Archive, then All Mail are searched; Trash and Spam only to
//! say where it went, never to open or store it there (#980).
//!
//! **Nothing is stored here** (#979 self-review). Sync keys off a folder's
//! stored UID range, and storing rows outside a real sync skips the writer
//! lock, threading and rules. So this only says where the message is, and
//! whether a normal sync of that folder would bring it in:
//!
//! - a folder never synced (or synced empty): its first sync may store it;
//! - IMAP, a found UID above the newest stored: the folder's next
//!   incremental sync fetches it (a moved message always gets a new UID,
//!   above every UID the folder has given out: RFC 9051 §2.3.1.1, and
//!   RFC 6851 §3.3 for MOVE);
//! - JMAP: the folder's sync places it as `Email/changes` reports it;
//! - otherwise (IMAP, a UID inside or below the stored range, or the folder
//!   was renumbered, a new UIDVALIDITY: RFC 9051 §2.3.1.1) a sync wouldn't,
//!   so the folder is only named.
//!
//! A folder the server refuses (`NO` or `BAD`, RFC 9051 §7.1: deleted or
//! renamed there, or not selectable) is skipped, not the end of the search.
//!
//! The caller runs that sync through the engine's normal path and then looks
//! for the copy among the stored rows again.

use mailcrane_imap::{ChangeError, ImapError};
use mailcrane_store::{FolderId, FolderRole, MessageHeader, MessageId, NewMessageHeader, Store};

use super::convert::header_row;
use super::initial::{FolderSyncer, SyncError};

/// What the server holds for a gone message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Located {
    /// It's in this folder, and a normal sync of the folder brings it in:
    /// sync it, then look for the copy among the stored rows again; if it
    /// isn't there, it's in this folder but not stored yet.
    Syncable(FolderId),
    /// It's in this folder, but a sync wouldn't bring it in (inside or below
    /// the stored range, or the folder was renumbered): say where it went.
    Elsewhere(FolderId),
    /// It's in this Trash or Spam folder: say so, never open it there.
    Bin(FolderId, FolderRole),
    /// Not found anywhere it's looked for.
    NotFound,
}

/// Whether `row` is `gone`'s message by [`Store::moved_copy`]'s rules.
pub(crate) fn same_message(gone: &MessageHeader, row: &NewMessageHeader) -> bool {
    let g = &gone.details;
    let id = |v: &Option<String>| {
        v.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let lower = |v: &Option<String>| v.as_deref().unwrap_or_default().to_lowercase();
    id(&g.message_id_header).is_some()
        && id(&g.message_id_header) == id(&row.message_id_header)
        && lower(&g.from_addr) == lower(&row.from_addr)
        && g.date == row.date
        && (g.size == row.size || g.size == 0 || row.size == 0)
}

/// Whether `error` is the server refusing one folder's command (`NO` or
/// `BAD`, RFC 9051 §7.1), which leaves the connection usable: the search goes
/// on with the next folder (#1107 review).
fn refused_here(error: &SyncError) -> bool {
    matches!(error, SyncError::Imap(ImapError::CommandFailed))
}

/// Folders to search, best first, and the Trash and Spam folders with their roles.
type SearchPlan = (Vec<FolderId>, Vec<(FolderId, FolderRole)>);

/// The account's folders to search, best first, and its Trash and Spam.
fn folders_to_search(store: &Store, gone: &MessageHeader) -> Result<SearchPlan, SyncError> {
    let Some(folder) = store.get_folder(gone.details.folder_id)? else {
        return Ok((Vec::new(), Vec::new()));
    };
    let folders = store.list_folders(folder.details.account_id)?;
    let with = |role: FolderRole| {
        folders
            .iter()
            .filter(move |f| f.details.role == Some(role) && f.details.selectable)
            .map(|f| f.id)
    };
    let targets = with(FolderRole::Inbox)
        .chain(with(FolderRole::Archive))
        .chain(with(FolderRole::All))
        .filter(|f| *f != gone.details.folder_id)
        .collect();
    let bins = with(FolderRole::Trash)
        .map(|f| (f, FolderRole::Trash))
        .chain(with(FolderRole::Spam).map(|f| (f, FolderRole::Spam)))
        .collect();
    Ok((targets, bins))
}

impl FolderSyncer<'_> {
    /// Looks for `gone`'s message on the server (#979). See the module docs
    /// for what's stored. The server's Trash and Spam are searched before a
    /// stored copy there is believed (it may be stale); the stored copy names
    /// the folder only when the server's couldn't be searched (#1107 review).
    /// Never resets or clears a folder.
    pub async fn find_moved(&mut self, gone: MessageId) -> Result<Located, SyncError> {
        let Some(header) = self.store.get_message_header(gone)? else {
            return Ok(Located::NotFound);
        };
        let Some(message_id) = header
            .details
            .message_id_header
            .as_deref()
            .map(|m| {
                m.trim()
                    .trim_start_matches('<')
                    .trim_end_matches('>')
                    .to_owned()
            })
            .filter(|m| !m.is_empty())
        else {
            return Ok(Located::NotFound);
        };
        let (targets, bins) = folders_to_search(self.store, &header)?;
        for folder in targets {
            match self.search_folder(folder, &header, &message_id).await {
                Ok(Some(found)) => return Ok(found),
                Ok(None) => {}
                Err(e) if refused_here(&e) => {}
                Err(e) => return Err(e),
            }
        }
        let mut unsearched = false;
        for (folder, role) in bins {
            match self.matching_uids(folder, &header, &message_id).await {
                Ok(uids) if !uids.is_empty() => return Ok(Located::Bin(folder, role)),
                Ok(_) => {}
                Err(e) if refused_here(&e) => unsearched = true,
                // The connection broke: the stored copy is the best answer left.
                Err(e) => {
                    return match self.store.copy_in_bin(gone)? {
                        Some((folder, role)) => Ok(Located::Bin(folder, role)),
                        None => Err(e),
                    };
                }
            }
        }
        if unsearched {
            if let Some((folder, role)) = self.store.copy_in_bin(gone)? {
                return Ok(Located::Bin(folder, role));
            }
        }
        Ok(Located::NotFound)
    }

    /// Searches one folder: where the message is, and whether a sync of the
    /// folder would bring it in. Writes nothing.
    async fn search_folder(
        &mut self,
        folder: FolderId,
        gone: &MessageHeader,
        message_id: &str,
    ) -> Result<Option<Located>, SyncError> {
        let Some(row) = self.store.get_folder(folder)? else {
            return Ok(None);
        };
        let uids = self.matching_uids(folder, gone, message_id).await?;
        let Some(&uid) = uids.iter().max() else {
            return Ok(None);
        };
        let Some(info) = self.session.selected_info() else {
            return Ok(Some(Located::Elsewhere(folder)));
        };
        let same_numbering = row.details.uidvalidity == Some(i64::from(info.uidvalidity));
        let newest = self.store.newest_uid(folder)?;
        Ok(Some(match (row.details.uidvalidity, newest) {
            // Never synced, or synced empty: its first sync.
            (None, _) | (Some(_), None) => Located::Syncable(folder),
            // Above what's stored: its next incremental sync fetches it.
            (Some(_), Some(newest)) if same_numbering && uid > newest => Located::Syncable(folder),
            // Inside or below what's stored, or renumbered: only named.
            _ => Located::Elsewhere(folder),
        }))
    }

    /// The UIDs in `folder` whose header matches `gone`, by the rules above.
    /// The folder is left selected.
    async fn matching_uids(
        &mut self,
        folder: FolderId,
        gone: &MessageHeader,
        message_id: &str,
    ) -> Result<Vec<u32>, SyncError> {
        let Some(row) = self.store.get_folder(folder)? else {
            return Ok(Vec::new());
        };
        self.session
            .select_reusing(&row.details.remote_name)
            .await?;
        // SEARCH HEADER (RFC 9051 §6.4.4). The value goes as a quoted string
        // or literal, so a hostile Message-ID can't change the command.
        let uids = match self.session.uid_search_message_id(message_id).await {
            Ok(mailcrane_imap::SearchAnswer::Hits(uids)) => uids,
            // No answer: best effort, as for a refused search (#1924).
            Ok(mailcrane_imap::SearchAnswer::Unknown) => return Ok(Vec::new()),
            Err(ChangeError::Imap(e)) => return Err(SyncError::Imap(e)),
            Err(ChangeError::Refused { .. }) => return Ok(Vec::new()),
        };
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        let fetched = self.session.uid_fetch_headers(&uids).await?;
        Ok(fetched
            .messages
            .iter()
            .filter_map(|data| header_row(folder, data))
            .filter(|candidate| same_message(gone, candidate))
            .map(|candidate| candidate.uid)
            .collect())
    }
}
