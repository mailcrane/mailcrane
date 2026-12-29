//! Initial sync of a folder: headers for the newest messages first, older
//! ones on demand, bodies when a message is opened.
//!
//! Every batch of headers is written in one store transaction, so a failure
//! leaves every finished batch stored and no partial one. Running the sync
//! again fetches only what is missing.

use super::convert::header_row;
use super::incremental::{log_skipped, Strategy};
use crate::events::{AccountId, CoreEvent, EventListener, FolderId, SyncErrorKind};
use mailcrane_imap::{ImapError, SelectInfo, Session, MAX_UID_WINDOWS, SEARCH_WINDOW};
use mailcrane_mime::Disposition;
use mailcrane_store::{
    BodyFiles, BodyState, FetchedBody, MessageId, NewAttachment, RowIdentity, Store, StoreError,
};
use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

/// The most `UID FETCH` windows [`FolderSyncer::fetched_newest`] sends: as
/// many as the newest-first UID scan's four rounds of [`MAX_UID_WINDOWS`]
/// (#1932).
const MAX_FETCH_WINDOWS: u32 = MAX_UID_WINDOWS * 4;

/// How much to fetch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncConfig {
    /// Headers fetched on the first sync of a folder. Default 200.
    pub initial_count: usize,
    /// Headers fetched and stored per batch. Default 50.
    pub batch_size: usize,
    /// How far ahead of the system clock the reconcile judges whether a keeping session has
    /// ended (#1129): tests move time past the server's autologout with it. Default zero.
    pub session_clock_ahead: std::time::Duration,
    /// How long a message whose headers couldn't be read on a retry waits
    /// before the next one (#3214, #3219 review), so syncs run back to back
    /// can't use up its attempts within a minute of a passing fault. The
    /// first retry is on the next sync. Default 15 minutes; tests set zero
    /// to retry on every sync.
    pub header_retry_gap: std::time::Duration,
    /// The header parser's revision (#3222): on the first sync under a new
    /// one, every placeholder row is read again. Default
    /// [`mailcrane_imap::HEADER_PARSER_REVISION`]; tests raise it to stand
    /// for an app update.
    pub header_parser_revision: u32,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            initial_count: 200,
            batch_size: 50,
            session_clock_ahead: std::time::Duration::ZERO,
            header_retry_gap: std::time::Duration::from_secs(15 * 60),
            header_parser_revision: mailcrane_imap::HEADER_PARSER_REVISION,
        }
    }
}

/// Why a sync step failed. None of the messages include server text.
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    /// Talking to the server failed.
    #[error("IMAP error: {0}")]
    Imap(#[from] ImapError),
    /// Talking to a JMAP server failed (M3-04).
    #[error("JMAP error: {0}")]
    Jmap(#[from] mailcrane_jmap::JmapError),
    /// The local database failed.
    #[error("store error: {0}")]
    Store(#[from] StoreError),
    /// The folder is not in the database.
    #[error("unknown folder")]
    UnknownFolder,
    /// The message is not in the database.
    #[error("unknown message")]
    UnknownMessage,
    /// The server no longer has the message.
    #[error("the message is gone from the server")]
    MessageGone,
    /// The server renumbered the folder since the message list was fetched.
    /// Sync the folder again.
    #[error("the folder was renumbered by the server")]
    FolderReset,
    /// A push verification names a subscription this app doesn't have
    /// (M4-27).
    #[error("unknown push subscription")]
    UnknownPushSubscription,
    /// The system's random number source failed.
    #[error("no random numbers")]
    Random,
    /// The session doesn't have the folder being synced selected (another one, or none), so
    /// nothing it fetched is written as that folder's (#1129). The names are kept for tests and
    /// never logged.
    #[error("another folder is selected")]
    WrongFolder {
        /// The folder being synced, by its raw name.
        expected: String,
        /// The folder the session has selected, if any.
        selected: Option<String>,
    },
    /// The server didn't answer a `UID SEARCH` it had to answer (RFC 9051
    /// §6.4.4), so what it would have found is unknown (#1923, #1924). The
    /// connection is fine: the FFI pool keeps the session, and the work is
    /// tried again later.
    #[error("the server didn't answer a search")]
    SearchUnanswered,
}

impl SyncError {
    /// The variant behind the kind, e.g. `"CommandFailed"` or
    /// `"UnknownFolder"`. Safe to log: a fixed string, never server text,
    /// message content or store details.
    pub fn detail(&self) -> &'static str {
        match self {
            SyncError::Imap(e) => e.name(),
            SyncError::Jmap(_) => "Jmap",
            SyncError::Store(_) => "Store",
            SyncError::UnknownFolder => "UnknownFolder",
            SyncError::UnknownMessage => "UnknownMessage",
            SyncError::MessageGone => "MessageGone",
            SyncError::FolderReset => "FolderReset",
            SyncError::UnknownPushSubscription => "UnknownPushSubscription",
            SyncError::Random => "Random",
            SyncError::WrongFolder { .. } => "WrongFolder",
            SyncError::SearchUnanswered => "SearchUnanswered",
        }
    }

    /// The local database error behind this one, if any.
    pub fn store_error(&self) -> Option<&StoreError> {
        match self {
            SyncError::Store(e) | SyncError::Imap(ImapError::Store(e)) => Some(e),
            _ => None,
        }
    }

    /// The kind reported in [`CoreEvent::SyncError`].
    pub fn kind(&self) -> SyncErrorKind {
        match self {
            SyncError::Store(e) | SyncError::Imap(ImapError::Store(e)) if e.is_busy() => {
                SyncErrorKind::Busy
            }
            SyncError::Imap(e) => match e {
                ImapError::CannotConnect | ImapError::ConnectionClosed | ImapError::ServerBye => {
                    SyncErrorKind::Network
                }
                ImapError::TlsFailure | ImapError::StartTlsNotOffered => SyncErrorKind::Tls,
                // Only an explicit rejection asks to sign in again (#766,
                // RFC 5530 §3).
                ImapError::AuthFailed => SyncErrorKind::SignInAgain,
                // A bare NO proves nothing alone (#766).
                ImapError::AuthRejected => SyncErrorKind::Auth,
                ImapError::LoginUnavailable => SyncErrorKind::Network,
                ImapError::LoginDisabled => SyncErrorKind::LoginDisabled,
                ImapError::AccountRefused => SyncErrorKind::AccountRefused,
                ImapError::Timeout => SyncErrorKind::Timeout,
                // Its own kind (#2478): the message is there and the
                // connection is fine, so never `MessageGone`, and not a
                // timeout either: the server answered, without the body.
                ImapError::NoBody => SyncErrorKind::NoBody,
                ImapError::Store(_) => SyncErrorKind::Storage,
                _ => SyncErrorKind::Protocol,
            },
            SyncError::Jmap(e) => {
                use mailcrane_jmap::JmapError as J;
                match e {
                    J::Network => SyncErrorKind::Network,
                    J::Tls => SyncErrorKind::Tls,
                    // HTTP 401: the credentials were rejected (#766), also
                    // a password where the server now wants a token (#1194).
                    J::Unauthorized | J::TokenRequired => SyncErrorKind::SignInAgain,
                    // HTTP 403: known, but not allowed in.
                    J::Forbidden => SyncErrorKind::AccountRefused,
                    // One blob refused: that message, not the account (#814).
                    J::BlobForbidden => SyncErrorKind::DownloadRefused,
                    J::Timeout => SyncErrorKind::Timeout,
                    _ => SyncErrorKind::Protocol,
                }
            }
            SyncError::Store(_) => SyncErrorKind::Storage,
            SyncError::UnknownFolder => SyncErrorKind::NotFound,
            // A message, not its folder (#748).
            SyncError::UnknownMessage | SyncError::MessageGone => SyncErrorKind::MessageGone,
            SyncError::FolderReset => SyncErrorKind::FolderReset,
            // Neither a folder nor a message: the server didn't know the push
            // subscription it was asked about (#748, rule 72).
            SyncError::UnknownPushSubscription => SyncErrorKind::Protocol,
            SyncError::Random => SyncErrorKind::Protocol,
            // This app lost track of its own selection: a retry selects again.
            SyncError::WrongFolder { .. } => SyncErrorKind::Protocol,
            // A retry-later kind (#1933 review): the server finished the
            // command without the answer, and a later try asks again. Not
            // a broken connection, so the pool keeps the session. The
            // closest existing kind; a kind of its own needs app text.
            SyncError::SearchUnanswered => SyncErrorKind::Timeout,
        }
    }
}

/// What [`log_failure`] logs. Every field is a `&'static str`, a fieldless
/// enum or a number, so no server text, message content, stored value or
/// credential can get in (AGENTS.md §4.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailureLog {
    /// Where it failed, e.g. `"sync"` or `"connect"`.
    pub stage: &'static str,
    /// The kind the app is told.
    pub kind: SyncErrorKind,
    /// The variant behind the kind, see [`SyncError::detail`].
    pub error: &'static str,
    /// The last IMAP command sent, e.g. `"SELECT"` or `"UID FETCH"`, or
    /// `"none"`.
    pub command: &'static str,
    /// For a local database failure, the [`StoreError`] variant, e.g.
    /// `"Sqlite"`; otherwise `"none"`.
    pub store: &'static str,
    /// The column or field a `Corrupt` or `Invalid` store error names, or
    /// `"none"`.
    pub field: &'static str,
    /// The SQLite extended result code's name (e.g.
    /// `"SQLITE_CONSTRAINT_UNIQUE"`) or the rusqlite error kind, or
    /// `"none"`.
    pub sqlite: &'static str,
    /// The SQLite extended result code as a number, or 0.
    pub sqlite_code: i32,
}

impl FailureLog {
    /// The fields for a failed step.
    pub fn new(stage: &'static str, error: &SyncError, command: Option<&'static str>) -> Self {
        let store = error.store_error();
        Self {
            stage,
            kind: error.kind(),
            error: error.detail(),
            command: command.unwrap_or("none"),
            store: store.map_or("none", StoreError::name),
            field: store.and_then(StoreError::field).unwrap_or("none"),
            sqlite: store.and_then(StoreError::sqlite_detail).unwrap_or("none"),
            sqlite_code: store.and_then(StoreError::sqlite_code).unwrap_or(0),
        }
    }
}

/// Logs a failed sync step: where it failed (`stage`), the kind, the
/// variant behind it and the last IMAP command sent. See [`FailureLog`].
pub fn log_failure(stage: &'static str, error: &SyncError, command: Option<&'static str>) {
    let log = FailureLog::new(stage, error, command);
    #[cfg(test)]
    LOGGED.with(|logged| logged.borrow_mut().push(log));
    tracing::warn!(
        stage = log.stage,
        kind = ?log.kind,
        error = log.error,
        command = log.command,
        store = log.store,
        field = log.field,
        sqlite = log.sqlite,
        sqlite_code = log.sqlite_code,
        "sync failed"
    );
}

#[cfg(test)]
thread_local! {
    /// Tests only: every [`FailureLog`] [`log_failure`] logged on this
    /// thread, so a test checks what was really logged.
    pub(crate) static LOGGED: std::cell::RefCell<Vec<FailureLog>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// What one header fetch read ([`FolderSyncer::fetch_header_batch`], #3214).
pub(super) struct HeaderRead {
    /// UIDs whose rows were stored.
    pub(super) stored: Vec<u32>,
    /// UIDs the server answered for, read or not.
    pub(super) answered: HashSet<u32>,
    /// Whether every answer carried its UID: without one, a UID missing from
    /// `answered` may still be on the server.
    pub(super) complete: bool,
    /// UIDs never asked for ([`mailcrane_imap::FetchedHeaders::unasked`]):
    /// neither answered nor gone.
    pub(super) unasked: HashSet<u32>,
}

/// Syncs the folders of one account over one connection. Holding the
/// session mutably means only one folder syncs at a time.
pub struct FolderSyncer<'a> {
    pub(super) store: &'a Store,
    pub(super) session: &'a mut Session,
    pub(super) listener: &'a dyn EventListener,
    pub(super) account: AccountId,
    pub(super) config: SyncConfig,
}

impl<'a> FolderSyncer<'a> {
    /// A syncer for `account`, using its logged-in `session`.
    pub fn new(
        store: &'a Store,
        session: &'a mut Session,
        listener: &'a dyn EventListener,
        account: AccountId,
        config: SyncConfig,
    ) -> Self {
        Self {
            store,
            session,
            listener,
            account,
            config,
        }
    }

    /// Syncs a folder, as a pull-to-refresh does: brings it up to date with
    /// the server (new messages stored, messages moved or deleted elsewhere
    /// deleted, flags changed elsewhere applied, through
    /// [`Self::sync_changes`]), then fetches headers for any of the newest
    /// `initial_count` messages still missing, newest batch first. The first
    /// sync of a folder records `UIDVALIDITY` and `UIDNEXT`; if
    /// `UIDVALIDITY` changed, the folder's cached messages are deleted first
    /// (RFC 9051 §2.3.1.1). Returns how many new messages were stored. On
    /// failure a `SyncError` event is sent.
    ///
    /// A folder the server refuses to select and no longer lists is removed,
    /// and the sync fails with [`SyncError::UnknownFolder`] (`NotFound`,
    /// #1447; [`Self::unless_gone`]).
    pub async fn sync_folder(&mut self, folder: FolderId) -> Result<usize, SyncError> {
        // The reconcile of kept colours ran once already, in `sync_changes_inner` (#1129 nit 5).
        let result = self.sync_folder_inner(folder).await;
        let failed_at = self.session.last_command();
        let result = self.unless_gone(folder, result).await;
        self.report_at(failed_at, result)
    }

    /// Fetches headers for the next `count` messages older than the oldest
    /// stored one, newest batch first. Returns how many were stored. A folder
    /// gone from the server is removed, as for [`Self::sync_folder`].
    pub async fn load_older(&mut self, folder: FolderId, count: usize) -> Result<usize, SyncError> {
        let result = self.load_older_inner(folder, count).await;
        let failed_at = self.session.last_command();
        let result = self.unless_gone(folder, result).await;
        self.report_at(failed_at, result)
    }

    /// `result` unchanged, unless it is a refused `SELECT` of `folder` and
    /// a new folder list no longer holds it
    /// ([`crate::account::stored::gone_after_refused_select`]): then the
    /// folder is removed (with its messages, and `FolderChanged` is sent) and
    /// the answer is [`SyncError::UnknownFolder`] (#1447). The folder list
    /// read changes [`Session::last_command`], so callers take the failed
    /// command for the log before.
    async fn unless_gone<T>(
        &mut self,
        folder: FolderId,
        result: Result<T, SyncError>,
    ) -> Result<T, SyncError> {
        if !self.refused_select(&result) {
            return result;
        }
        let gone = crate::account::stored::gone_after_refused_select(
            self.store,
            self.session,
            self.account,
            self.listener,
            folder,
        )
        .await?;
        if gone {
            Err(SyncError::UnknownFolder)
        } else {
            result
        }
    }

    /// After the server refused to select `message`'s folder: whether a
    /// folder list read now no longer holds that folder. Nothing is saved or
    /// removed (opening writes nothing but the body, #294, #1026). `false`
    /// when the list can't be read, for the Inbox (always there, RFC 9051
    /// §5.1) and for a folder or message no longer stored.
    async fn unlisted_after_refused_select(&mut self, message: MessageId) -> bool {
        let Ok(Some(header)) = self.store.get_message_header(message) else {
            return false;
        };
        let Ok(Some(row)) = self.store.get_folder(header.details.folder_id) else {
            return false;
        };
        let name = row.details.remote_name;
        if name.eq_ignore_ascii_case("INBOX") {
            return false;
        }
        match self.session.list_folders().await {
            // The same rules as `save_folder_list`, which a later sync applies:
            // an empty list proves nothing, and a standard or virtual folder
            // whose role a newly listed folder has was renamed, not deleted.
            // Unsure means not gone: the error stays retryable.
            Ok(list) => {
                if list.is_empty()
                    || list.skipped.contains(&name)
                    || list.iter().any(|f| f.raw_name == name)
                {
                    return false;
                }
                let Ok(stored) = self.store.list_folders(row.details.account_id) else {
                    return false;
                };
                let new = |l: &&mailcrane_imap::ImapFolder| {
                    !stored.iter().any(|s| s.details.remote_name == l.raw_name)
                };
                let renamed = match (row.details.role, row.details.virtual_role) {
                    (Some(role), _) => list.iter().filter(new).any(|l| l.role == Some(role)),
                    (None, Some(kind)) => list
                        .iter()
                        .filter(new)
                        .any(|l| l.role.is_none() && l.virtual_role == Some(kind)),
                    (None, None) => false,
                };
                !renamed
            }
            Err(e) => {
                log_failure(
                    "list folders",
                    &SyncError::from(e),
                    self.session.last_command(),
                );
                false
            }
        }
    }

    /// Whether `result` is the server's `NO` to the last `SELECT` or
    /// `EXAMINE`.
    fn refused_select<T>(&self, result: &Result<T, SyncError>) -> bool {
        matches!(result, Err(SyncError::Imap(ImapError::CommandFailed)))
            && matches!(self.session.last_command(), Some("SELECT" | "EXAMINE"))
    }

    /// Downloads the whole message once and keeps it for offline reading:
    /// stores the raw bytes, the snippet and the attachment list. Uses
    /// `BODY.PEEK`, so the message is not marked `\Seen` on the server. A
    /// message already fetched is not downloaded again.
    ///
    /// When the server refuses to select its folder and a folder list read
    /// then no longer holds it (deleted or renamed on the server, #1447),
    /// the message can't be reached there: the refusal is logged and the
    /// answer is [`SyncError::MessageGone`], so the app looks for it
    /// elsewhere and syncs the folder in the background. That sync removes
    /// the folder. A refusal for a folder still listed (a temporary
    /// `[UNAVAILABLE]` or `[INUSE]`, an ACL) keeps its own retryable error.
    /// Opening writes nothing else (#294, #1026): the list read saves
    /// nothing.
    pub async fn fetch_body(&mut self, message: MessageId) -> Result<(), SyncError> {
        let result = self.fetch_body_inner(message).await;
        let failed_at = self.session.last_command();
        let gone =
            self.refused_select(&result) && self.unlisted_after_refused_select(message).await;
        let result = self.report_at(failed_at, result);
        if gone {
            return Err(SyncError::MessageGone);
        }
        result
    }

    pub(super) fn report<T>(&self, result: Result<T, SyncError>) -> Result<T, SyncError> {
        self.report_at(self.session.last_command(), result)
    }

    /// [`Self::report`], logging `command` as the one that failed.
    fn report_at<T>(
        &self,
        command: Option<&'static str>,
        result: Result<T, SyncError>,
    ) -> Result<T, SyncError> {
        if let Err(error) = &result {
            log_failure("sync", error, command);
            self.listener.on_event(CoreEvent::SyncError {
                account_id: self.account,
                kind: error.kind(),
            });
        }
        result
    }

    /// Selects the folder and clears its cache if `UIDVALIDITY` changed.
    /// Errs with [`SyncError::WrongFolder`] unless the session has `folder` selected: every
    /// step that writes rows for `folder` from what the session fetched checks it first, so no
    /// message is ever stored as another folder's (#1129).
    pub(super) fn check_selected(&self, folder: FolderId) -> Result<(), SyncError> {
        let row = self
            .store
            .get_folder(folder)?
            .ok_or(SyncError::UnknownFolder)?;
        let selected = self.session.selected_folder();
        if selected == Some(row.details.remote_name.as_str()) {
            return Ok(());
        }
        Err(SyncError::WrongFolder {
            expected: row.details.remote_name,
            selected: selected.map(str::to_owned),
        })
    }

    pub(super) async fn select(
        &mut self,
        folder: FolderId,
    ) -> Result<(String, SelectInfo, bool), SyncError> {
        let row = self
            .store
            .get_folder(folder)?
            .ok_or(SyncError::UnknownFolder)?;
        let info = self.session.select(&row.details.remote_name).await?;
        let changed = self
            .reset_if_renumbered(folder, row.details.uidvalidity, &info)
            .await?;
        Ok((row.details.remote_name, info, changed))
    }

    /// Clears the folder's cache if the server's `UIDVALIDITY` is not the
    /// stored one (RFC 9051 §2.3.1.1). Returns whether it did. The folder
    /// must be selected: half-done actions queued there are finished in it
    /// first (#541).
    pub(super) async fn reset_if_renumbered(
        &mut self,
        folder: FolderId,
        stored: Option<i64>,
        info: &SelectInfo,
    ) -> Result<bool, SyncError> {
        let changed = stored != Some(i64::from(info.uidvalidity));
        if changed && stored.is_some() {
            // Half-done moves and deletes first, in the selected folder; on
            // a failure the folder isn't reset, so the next sync tries
            // again (#541), until a step-0 move's destination has had its
            // tries (#2204 review).
            match crate::actions::finish_half_done(self.store, self.session, folder).await {
                Ok(_) => {}
                Err(mailcrane_imap::ChangeError::Imap(e)) => return Err(SyncError::Imap(e)),
                Err(mailcrane_imap::ChangeError::Refused { .. }) => {
                    return Err(SyncError::Imap(ImapError::Protocol))
                }
            }
        }
        if changed {
            if stored.is_some() {
                tracing::info!(
                    folder = folder.0,
                    "UIDVALIDITY changed, clearing the folder"
                );
            }
            let dropped = self
                .store
                .reset_folder_reporting(
                    folder,
                    i64::from(info.uidvalidity),
                    i64::from(info.uidnext),
                )?
                .unwrap_or_default();
            // With no stored UIDVALIDITY (first sync) no action can be queued
            // for the folder: actions need its messages, which need a sync.
            crate::actions::report_folder_reset(self.listener, self.account, folder, dropped);
        }
        Ok(changed)
    }

    /// Whether the folder can be opened. A `\Noselect` folder only holds
    /// other folders: syncing it stores nothing and sends nothing.
    pub(super) fn selectable(&self, folder: FolderId) -> Result<bool, SyncError> {
        let row = self
            .store
            .get_folder(folder)?
            .ok_or(SyncError::UnknownFolder)?;
        Ok(row.details.selectable)
    }

    /// A refresh brings the folder fully up to date: new messages, and also
    /// messages moved or deleted elsewhere and flags changed elsewhere
    /// (#612), through [`Self::sync_changes`]'s best strategy. Before #612 it
    /// only fetched new messages, so a pull-to-refresh never noticed a move,
    /// and the list stayed wrong until the app restarted. A folder with
    /// nothing stored, or renumbered, still gets a first sync there; a
    /// `\Noselect` folder still does nothing.
    ///
    /// The incremental strategies only look above and within what is
    /// stored, so the refresh then also fills in any of the newest
    /// [`SyncConfig::initial_count`] that are missing, with one windowed
    /// `UID SEARCH` (#282), as every refresh did before #612: a first sync
    /// cut short, a window shrunk by deletions, or a message whose headers
    /// couldn't be read last time.
    async fn sync_folder_inner(&mut self, folder: FolderId) -> Result<usize, SyncError> {
        let report = self.sync_changes_inner(folder).await?;
        if matches!(report.strategy, Strategy::NotSelectable | Strategy::Initial) {
            // Nothing to do, or the first sync just filled the newest.
            return Ok(report.new);
        }
        let Some(info) = self.session.selected_info() else {
            return Ok(report.new);
        };
        self.check_selected(folder)?;
        let filled = self.fill_newest(folder, &info).await?;
        Ok(report.new.saturating_add(filled))
    }

    /// With the folder selected: fetches the newest `initial_count`
    /// messages that are not stored yet.
    pub(super) async fn fill_newest(
        &mut self,
        folder: FolderId,
        info: &SelectInfo,
    ) -> Result<usize, SyncError> {
        let newest = self
            .newest_uids(
                info,
                info.uidnext.saturating_sub(1),
                self.config.initial_count,
                0,
                0,
            )
            .await?;
        let stored: HashSet<u32> = self.store.list_uids(folder)?.into_iter().collect();
        // A UID owed a header read is read by the sync's retry, which counts
        // its attempts (#3214); read here too, it would be read twice a sync.
        let owed: HashSet<u32> = self
            .store
            .headers_owed(folder, usize::MAX)?
            .into_iter()
            .map(|o| o.uid)
            .collect();
        let wanted: Vec<u32> = newest
            .into_iter()
            .filter(|uid| !stored.contains(uid) && !owed.contains(uid))
            .collect();
        self.fetch_batches(folder, &wanted).await
    }

    async fn load_older_inner(
        &mut self,
        folder: FolderId,
        count: usize,
    ) -> Result<usize, SyncError> {
        if !self.selectable(folder)? {
            return Ok(0);
        }
        let (_, info, reset) = self.select(folder).await?;
        if reset {
            // The cache was just cleared: start again from the newest.
            return self.sync_folder_inner(folder).await;
        }
        // Below the oldest mail loaded in its own turn: an old match a server
        // search stored doesn't move it, or the mail between would be skipped
        // for good (#3116).
        let below = match self.store.paging_floor_uid(folder)? {
            Some(oldest) => oldest.saturating_sub(1),
            None => info.uidnext.saturating_sub(1),
        };
        // The scan passes over the stored mail above `below` first, so the
        // window cap grows by the UIDs it spans (#2681, #2694 review).
        let stored_uids = self.store.list_uids(folder)?;
        let span = uid_span(&stored_uids);
        // The stored mail above the floor is part of `EXISTS`, so it is
        // taken off what the FETCH fallback can find below it (#1932 review).
        let above = stored_uids.iter().filter(|uid| **uid > below).count();
        let mut wanted = self.newest_uids(&info, below, count, span, above).await?;
        // Below the floor, a stored row is one a server search stored. It is
        // taken off the search's list, not fetched again: a fetch would write
        // over flags a queued change holds back and drop its thread (#3116
        // review). It counts as loaded, so a page of only such rows doesn't
        // read as the end of the folder.
        // Their flags are read again the way a sync reads them, so a change
        // queued here is held back. They're taken off the list only once the
        // page has come down: taken off first, a failed fetch would leave the
        // floor below the mail it missed, skipped for good (AGENTS.md §3).
        let stored = self.store.message_ids_for_uids(folder, &wanted)?;
        let have: Vec<u32> = stored.iter().map(|(uid, _)| *uid).collect();
        wanted.retain(|uid| !have.contains(uid));
        let ids: Vec<MessageId> = stored.into_iter().map(|(_, id)| id).collect();
        // Best effort, as before a search: a refused flag read mustn't fail
        // every page that reaches these rows. They're owed a re-read instead.
        if let Err(e) = self.refresh_flags_of(folder, &have).await {
            tracing::warn!(folder = folder.0, error = %e, "flags of search rows not refreshed");
            self.store.owe_flags(&ids)?;
        }
        let fetched = self.fetch_batches(folder, &wanted).await?;
        self.store.unmark_imap_search_rows(&ids)?;
        Ok(fetched.saturating_add(ids.len()))
    }

    /// The newest `want` UIDs from `high` down to 1 that exist, newest
    /// first. Searched in windows, so a big folder never sends one
    /// over-long answer (issue #282). `span` is how many UIDs the stored
    /// mail the scan passes over above `high` spans ([`uid_span`], #2681),
    /// and `above` how many stored messages lie above `high`.
    async fn newest_uids(
        &mut self,
        info: &SelectInfo,
        high: u32,
        want: usize,
        span: usize,
        above: usize,
    ) -> Result<Vec<u32>, SyncError> {
        // `* 0 EXISTS` is an empty folder: nothing to search (#1506).
        if info.is_empty() {
            return Ok(Vec::new());
        }
        let scan = self
            .session
            .uid_search_newest_scan_held(info.exists, 1, high, &[], want, span)
            .await?;
        // A window with no answer stops the scan (#1923): what it found is
        // all above the gap, and `load_older` pages below the oldest stored
        // UID, so the gap is read later and nothing is skipped. With nothing
        // found there is no progress: an error, so the sync is tried again.
        // A scan stopped at its round cap was answered: nothing is there. One
        // stopped at the sequence window cap wasn't (#2694 review).
        // So the UIDs are read with `UID FETCH` instead (#1932): a server that
        // never answers the search (an IMAP4rev2 one that leaves out an empty
        // `* ESEARCH`) would otherwise never get a first sync.
        if scan.unanswered && !scan.capped && scan.uids.is_empty() {
            return self.fetched_newest(info, high, want, above).await;
        }
        Ok(scan.uids)
    }

    /// The newest `want` UIDs from `high` down to 1, newest first, read with
    /// `UID FETCH <a:b> (UID FLAGS)` (RFC 9051 §6.4.5) after the search of
    /// them got no answer (#1932). An OK `UID FETCH` reply is authoritative
    /// (RFC 9051 §6.4.9): a UID it does not list is not on the server. The
    /// windows are the UID scan's, [`SEARCH_WINDOW`] UIDs each from `high`
    /// down, so no reply is over-long (#282), and at most
    /// [`MAX_FETCH_WINDOWS`] of them, so a hostile `UIDNEXT` can't buy a
    /// million round trips. A UID outside the window asked is dropped. As
    /// in the new-mail fallback ([`Self::fetched_uids`]), a response that
    /// could not be read but has its UID counts, and one without a UID fails
    /// the sync, as a FETCH that fails does, so the sync is tried again.
    ///
    /// With a known `EXISTS` (#1932 review), at most `EXISTS` less the
    /// `above` stored messages above `high` can be at or below it: once that
    /// many are found the rest holds none, so the walk stops there instead
    /// of going on down to UID 1 on every refresh of a sparse folder. And
    /// at the window cap with nothing found while some can still be there,
    /// the mail is below the cap: that is no answer (`SearchUnanswered`),
    /// never an empty folder that a first sync would mark synced.
    async fn fetched_newest(
        &mut self,
        info: &SelectInfo,
        high: u32,
        want: usize,
        above: usize,
    ) -> Result<Vec<u32>, SyncError> {
        tracing::warn!("newest-mail search got no answer; reading the UIDs with FETCH");
        // How many can be at or below `high`, when SELECT said; a stored row
        // the server expunged since only makes this lower, which stops a
        // `load_older` page early, and the next page goes on below it.
        let held = info
            .exists_known
            .then(|| usize::try_from(info.exists).unwrap_or(usize::MAX))
            .map(|exists| exists.saturating_sub(above))
            .filter(|held| *held > 0);
        let mut found: Vec<u32> = Vec::new();
        let mut top = high;
        let mut windows = 0u32;
        while top > 0 && found.len() < want {
            if held.is_some_and(|held| found.len() >= held) {
                break;
            }
            if windows >= MAX_FETCH_WINDOWS {
                tracing::warn!(windows, "stopped the newest-mail FETCH at the window cap");
                if found.is_empty() && held.is_some() {
                    return Err(SyncError::SearchUnanswered);
                }
                // Every window was answered: with no count, nothing is
                // there among the newer UIDs, as for the UID scan stopped at
                // its round cap.
                break;
            }
            windows += 1;
            let bottom = top.saturating_sub(SEARCH_WINDOW.saturating_sub(1)).max(1);
            let fetched = self.session.uid_fetch_flags(bottom, top, None).await?;
            log_skipped(&fetched);
            if fetched.skipped.contains(&None) {
                return Err(SyncError::SearchUnanswered);
            }
            let mut window: Vec<u32> = fetched
                .updates
                .iter()
                .map(|u| u.uid)
                .chain(fetched.skipped.iter().flatten().copied())
                .filter(|uid| (bottom..=top).contains(uid))
                .collect();
            // Out of order or repeated in the reply: newest first, once.
            window.sort_unstable_by(|a, b| b.cmp(a));
            window.dedup();
            // The windows go down without overlapping, so `found` stays
            // newest first.
            found.extend(window);
            top = bottom.saturating_sub(1);
        }
        found.truncate(want);
        Ok(found)
    }

    /// Fetches and stores `uids` one batch at a time, in the order given.
    pub(super) async fn fetch_batches(
        &mut self,
        folder: FolderId,
        uids: &[u32],
    ) -> Result<usize, SyncError> {
        self.fetch_batches_as(folder, uids, false).await
    }

    /// [`Self::fetch_batches`] for a server search's matches: they are stored
    /// as search rows, which loading older mail doesn't page below (#3116).
    pub(super) async fn fetch_search_batches(
        &mut self,
        folder: FolderId,
        uids: &[u32],
    ) -> Result<usize, SyncError> {
        self.fetch_batches_as(folder, uids, true).await
    }

    async fn fetch_batches_as(
        &mut self,
        folder: FolderId,
        uids: &[u32],
        by_search: bool,
    ) -> Result<usize, SyncError> {
        self.check_selected(folder)?;
        let mut total = 0usize;
        for batch in uids.chunks(self.config.batch_size.max(1)) {
            let read = self.fetch_header_batch(folder, batch, by_search).await?;
            total = total.saturating_add(read.stored.len());
            // A completed read that gave no row: the UID is owed another
            // read on the next syncs (#3214), or the message, below the
            // folder's UIDNEXT by now, would never be listed.
            let stored: HashSet<u32> = read.stored.iter().copied().collect();
            let owed: Vec<u32> = batch
                .iter()
                .copied()
                .filter(|uid| !stored.contains(uid))
                .collect();
            // The first retry is due at once (the next sync), as before
            // #3214 (#1401 item 1); only later ones wait.
            self.store
                .owe_headers(folder, &owed, by_search, super::incremental::unix_now())?;
        }
        Ok(total)
    }

    /// Fetches the headers of `batch` (one batch) and stores the rows that
    /// could be read. An `Err` is the read failing as a whole; anything the
    /// server answered is in the [`HeaderRead`].
    pub(super) async fn fetch_header_batch(
        &mut self,
        folder: FolderId,
        batch: &[u32],
        by_search: bool,
    ) -> Result<HeaderRead, SyncError> {
        let fetched = self.session.uid_fetch_headers(batch).await?;
        let unasked: HashSet<u32> = fetched.unasked.iter().copied().collect();
        let mut answered: HashSet<u32> = HashSet::new();
        let mut complete = true;
        for uid in &fetched.skipped {
            match uid {
                // Never asked for: nothing was read (#3219 review).
                Some(uid) if unasked.contains(uid) => {}
                Some(uid) => {
                    // Only the UID is logged, never what the server sent.
                    tracing::warn!(
                        uid,
                        "skipped a message with an unreadable envelope or structure"
                    );
                    answered.insert(*uid);
                }
                None => {
                    tracing::warn!("skipped a message with an unreadable envelope or structure");
                    complete = false;
                }
            }
        }
        let mut rows = Vec::with_capacity(fetched.messages.len());
        for data in &fetched.messages {
            match data.uid {
                Some(uid) => {
                    answered.insert(uid);
                }
                // An answer without its UID may be for any UID asked for, so
                // none of them can be taken as gone (#3214 self-review).
                None => complete = false,
            }
            match header_row(folder, data) {
                Some(row) => rows.push(row),
                None => {
                    tracing::warn!(
                        uid = ?data.uid,
                        "skipped a message with missing fields; the next syncs read it again"
                    )
                }
            }
        }
        // Oldest first within the batch, so that of two messages with the
        // same date the newer one gets the higher row id and sorts first.
        rows.sort_by_key(|r| r.uid);
        let stored: Vec<u32> = rows.iter().map(|r| r.uid).collect();
        if rows.is_empty() {
            return Ok(HeaderRead {
                stored,
                answered,
                complete,
                unasked,
            });
        }
        // List-Id, for rules (M4-09), and the sender's priority (#264), from the header
        // lines fetched with the list: each block parsed once. Written with the rows in
        // one transaction (#1326): a row stored without its List-Id would never be
        // fetched again, and a List-Id rule would miss it for good.
        let mut list_ids: Vec<(u32, String)> = Vec::new();
        let mut priorities: Vec<(u32, mailcrane_store::Priority)> = Vec::new();
        for d in &fetched.messages {
            let Some(uid) = d.uid else { continue };
            let Some(parsed) = d
                .header_fields
                .as_deref()
                .and_then(|h| mailcrane_mime::parse_message(h).ok())
            else {
                continue;
            };
            if let Some(l) = parsed.list_id {
                list_ids.push((uid, l));
            }
            match crate::convert_priority(parsed.priority) {
                mailcrane_store::Priority::Normal => {}
                p => priorities.push((uid, p)),
            }
        }
        if by_search {
            self.store
                .store_search_header_batch(folder, &rows, &list_ids, &priorities)?;
        } else {
            self.store
                .store_header_batch(folder, &rows, &list_ids, &priorities)?;
        }
        self.listener
            .on_event(CoreEvent::MessagesChanged { folder_id: folder });
        Ok(HeaderRead {
            stored,
            answered,
            complete,
            unasked,
        })
    }

    async fn fetch_body_inner(&mut self, message: MessageId) -> Result<(), SyncError> {
        let header = self
            .store
            .get_message_header(message)?
            .ok_or(SyncError::UnknownMessage)?;
        if header.body_state == BodyState::Fetched {
            return Ok(());
        }
        let folder = header.details.folder_id;
        let row = self
            .store
            .get_folder(folder)?
            .ok_or(SyncError::UnknownFolder)?;
        // A reused connection (#294) that has this folder selected already
        // doesn't select it again.
        let info = self
            .session
            .select_reusing(&row.details.remote_name)
            .await?;
        if row.details.uidvalidity != Some(i64::from(info.uidvalidity)) {
            // The UID may now mean another message: store nothing.
            return Err(SyncError::FolderReset);
        }
        let raw = self
            .session
            .uid_fetch_body(header.details.uid)
            .await?
            .ok_or(SyncError::MessageGone)?;
        let identity = RowIdentity::Imap {
            folder,
            uidvalidity: i64::from(info.uidvalidity),
            uid: header.details.uid,
        };
        save_opened_body(self.store, message, identity, &raw)?;
        self.listener
            .on_event(CoreEvent::MessagesChanged { folder_id: folder });
        Ok(())
    }
}

/// How many UIDs `uids` span: the highest minus the lowest, plus one, or 0
/// for none. What a sequence scan over them passes, however sparse they
/// are (#2694 review).
pub(super) fn uid_span(uids: &[u32]) -> usize {
    match (uids.iter().min(), uids.iter().max()) {
        (Some(&low), Some(&high)) => {
            usize::try_from(high.saturating_sub(low)).map_or(usize::MAX, |n| n.saturating_add(1))
        }
        _ => 0,
    }
}

#[cfg(test)]
thread_local! {
    /// Tests: for each [`save_opened_body`] on this thread, whether its save
    /// ran with the store's urgent mark.
    pub(crate) static OPENED_SAVES: std::cell::RefCell<Vec<bool>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// [`save_body`] for a message the user opened (#294, #472, #473). The body
/// is parsed first; only its writes run under the store's urgent mark, made
/// on this thread, so other writers give it the next turn for SQLite's write
/// lock, but not while the opener waits for a connection, downloads or
/// parses (#473, #488 review). It writes only the body and its parts, never
/// the flags, folder or state columns a sync owns, so it can run beside a
/// sync. A message the sync removed meanwhile, or a row that holds another
/// message than `identity` now (row ids are reused), is dropped quietly:
/// nothing is written (#472, #488, #503).
pub(crate) fn save_opened_body(
    store: &Store,
    message: MessageId,
    identity: RowIdentity<'_>,
    raw: &[u8],
) -> Result<(), SyncError> {
    let parsed = parse_body(message, raw);
    let saved = store.urgent(|| {
        #[cfg(test)]
        OPENED_SAVES.with(|s| s.borrow_mut().push(store.urgent_here()));
        store_body_parts(store, message, Some(identity), raw, &parsed)
    });
    if saved.is_ok() {
        // After the urgent mark: key parsing and the peer write never hold up other writers.
        autocrypt_intake(store, message, raw);
    }
    match saved {
        Err(SyncError::UnknownMessage) => {
            tracing::debug!(
                message = message.0,
                "an opened message was removed or replaced before its body was saved"
            );
            Ok(())
        }
        other => other,
    }
}

/// A downloaded message parsed for storing.
pub(crate) struct ParsedBody {
    snippet: String,
    /// `None` if the message couldn't be parsed: its list is unknown.
    attachments: Option<Vec<NewAttachment>>,
    /// Whether the reader lists one of `attachments` (`mailcrane_mime::listed`): the
    /// paperclip (#1405). An inline image the body shows isn't listed.
    listed: bool,
    /// Plain text, or text derived from the HTML: indexed for search.
    body_text: String,
}

impl ParsedBody {
    /// Its search text and snippet, for a text part indexed alone (#2052).
    pub(crate) fn into_text(self) -> (String, String) {
        (self.body_text, self.snippet)
    }

    /// The files to store, with the paperclip; `None` when the message couldn't be parsed.
    fn files(&self) -> Option<BodyFiles<'_>> {
        self.attachments.as_deref().map(|parts| BodyFiles {
            parts,
            listed: self.listed,
        })
    }
}

/// Parses `raw` for storing. A message that can't be parsed is still kept
/// (as source), with no snippet, parts or text. CPU work, no writes.
///
/// An OpenPGP-encrypted message gets no snippet and no search text (#526):
/// its text is ciphertext or armor, and what it says is only ever decrypted
/// in memory when it's opened ([`crate::pgp::open_protected`]), never here.
/// That includes an encrypted block anywhere in its text, even one it can't
/// be opened for (text around it, or beside an HTML part).
///
/// The paperclip counts the files the reader lists of the message as stored
/// (#1726). An inline block is opened only when it is the whole message's own
/// `text/plain` root (#526, the decryption-oracle rule), and such a message has
/// no other part. A block in an HTML part, or beside other parts, is never
/// decrypted, with a key or without: the reader shows the outer HTML, so a
/// `cid:` image that HTML shows is not listed, here as there.
pub(crate) fn parse_body(message: MessageId, raw: &[u8]) -> ParsedBody {
    match mailcrane_mime::parse_message(raw) {
        Ok(parsed) => {
            let encrypted = is_encrypted(raw)
                || parsed.snippet.contains(ARMOR_MESSAGE)
                || parsed
                    .text_plain
                    .as_deref()
                    .is_some_and(|t| t.contains(ARMOR_MESSAGE));
            // A plain part holding an HTML document is indexed by its
            // visible text, not its tags (#1246).
            let readable = parsed.readable_text();
            // PGP/MIME's own parts (the control part and the ciphertext, a signature) are no
            // files of the user's (#1427): a paperclip for them would show on every encrypted
            // or signed message. What's inside the encryption is never stored, so an encrypted
            // message's own attachments are listed only when it's opened.
            let protocol = mailcrane_mime::protocol_parts(raw);
            // The paperclip is what the reader lists, by the reader's own rule (#1405).
            let listed = mailcrane_mime::listed(&parsed);
            let mut any_listed = false;
            let attachments = parsed
                .attachments
                .into_iter()
                .zip(listed)
                .filter(|(a, _)| !protocol.contains(&a.part_id))
                .map(|(a, listed)| {
                    any_listed |= listed;
                    NewAttachment {
                        part_id: a.part_id,
                        filename: a.filename,
                        mime_type: a.mime_type,
                        size: i64::try_from(a.size).unwrap_or(i64::MAX),
                        content_id: a.content_id,
                        is_inline: a.disposition == Disposition::Inline,
                    }
                })
                .collect();
            ParsedBody {
                attachments: Some(attachments),
                listed: any_listed,
                snippet: if encrypted {
                    String::new()
                } else {
                    parsed.snippet
                },
                body_text: if encrypted {
                    String::new()
                } else {
                    readable.unwrap_or_default()
                },
            }
        }
        Err(error) => {
            tracing::warn!(message = message.0, %error, "message could not be parsed");
            ParsedBody {
                snippet: String::new(),
                attachments: None,
                listed: false,
                body_text: String::new(),
            }
        }
    }
}

/// Repairs up to `limit` snippets left as an HTML document's tags by syncs
/// before #1244 (#1246; queued by store migration 0051). A row with a stored
/// body gets the snippet and search text a sync would store today. A row
/// without one (a JMAP preview stored raw) gets the old snippet's visible
/// text, if it is HTML and has any, and keeps its search text. Each row
/// leaves the queue either way: one whose repair fails is logged by id and
/// dequeued unchanged, so it can't hold up the rows after it. Returns how
/// many rows were taken; an error only when the queue itself can't be read
/// or a failed row can't be dequeued.
pub fn repair_snippets(store: &Store, limit: u32) -> Result<usize, SyncError> {
    let batch = store.snippet_repair_batch(limit)?;
    for &id in &batch {
        if let Err(error) = repair_snippet(store, id) {
            tracing::warn!(message = id.0, %error, "snippet repair failed; row dequeued");
            store.finish_snippet_repair(id, None, None)?;
        }
    }
    if !batch.is_empty() {
        tracing::info!(count = batch.len(), "snippets repaired");
    }
    Ok(batch.len())
}

/// One row of [`repair_snippets`]: stores its re-derived snippet (and the
/// search text, when its body is stored) and dequeues it.
fn repair_snippet(store: &Store, id: MessageId) -> Result<(), mailcrane_store::StoreError> {
    let (snippet, body_text) = match store.get_body(id)? {
        Some(raw) => {
            let parsed = parse_body(id, &raw);
            (Some(parsed.snippet), Some(parsed.body_text))
        }
        None => {
            let old = store
                .get_message_header(id)?
                .map(|h| h.details.snippet)
                .unwrap_or_default();
            let snippet = Some(old)
                .filter(|s| mailcrane_mime::looks_like_html(s))
                .map(|s| mailcrane_mime::html_snippet(&s))
                .filter(|s| !s.is_empty());
            (snippet, None)
        }
    };
    store.finish_snippet_repair(id, snippet.as_deref(), body_text.as_deref())
}

/// The armor header of an OpenPGP message (RFC 9580 §6.2).
pub(crate) const ARMOR_MESSAGE: &str = "-----BEGIN PGP MESSAGE-----";

/// Whether `raw` is an encrypted message: PGP/MIME (RFC 3156 §4), an inline
/// encrypted block, one whose PGP/MIME structure is malformed, or S/MIME
/// enveloped-data or authEnveloped-data (RFC 8551 §3.3, #667). Sync uses it:
/// an encrypted message gets no snippet or search text.
pub(crate) fn is_encrypted(raw: &[u8]) -> bool {
    encrypted(raw, true)
}

/// [`is_encrypted`] for OpenPGP only: the test drafts and replies (#527) use
/// for the OpenPGP keys, so a broken encrypted draft is never read as a plain
/// one and uploaded over in the clear. An S/MIME message is opened apart, with
/// the S/MIME keys only ([`crate::drafts::open_smime`], #2443), so neither
/// scheme's message is tried with the other one's keys.
pub(crate) fn is_pgp_encrypted(raw: &[u8]) -> bool {
    encrypted(raw, false)
}

fn encrypted(raw: &[u8], smime: bool) -> bool {
    use mailcrane_mime::protected::{protection, InlineKind, Protection, ProtectionError};
    // Every one of these says "pgp" or "pkcs7" somewhere (a content type or
    // the armor): without either, skip parsing the message a second time.
    let pgp = mailcrane_mime::mentions_pgp(raw);
    if !pgp && !(smime && mailcrane_mime::mentions_smime(raw)) {
        return false;
    }
    match protection(raw) {
        Ok(Protection::Encrypted(_)) | Err(ProtectionError::Malformed) => true,
        Ok(Protection::SmimeEnveloped(_)) => smime,
        Ok(Protection::Inline(inline)) => inline.kind == InlineKind::Encrypted,
        Ok(
            Protection::None
            | Protection::Signed(_)
            | Protection::SmimeSigned(_)
            | Protection::SmimeOpaque(_),
        )
        | Err(ProtectionError::Mime(_)) => false,
    }
}

/// Writes a parsed body: the raw bytes, snippet, parts and search text.
/// `UnknownMessage` if the row is gone or (with `identity`) holds another
/// message now (#503). Only local fixtures, which no sync can touch, pass
/// no identity.
fn store_body_parts(
    store: &Store,
    message: MessageId,
    identity: Option<RowIdentity<'_>>,
    raw: &[u8],
    parsed: &ParsedBody,
) -> Result<(), SyncError> {
    let fetched_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0);
    let stored = match identity {
        None => {
            store.store_parsed_body(message, raw, fetched_at, &parsed.snippet, parsed.files())?
                && store.index_body_text(message, &parsed.body_text)?
        }
        // One transaction, so the search text can't land on another
        // message either.
        Some(identity) => store.store_parsed_body_for(
            message,
            identity,
            &FetchedBody {
                raw,
                fetched_at,
                snippet: &parsed.snippet,
                attachments: parsed.files(),
                body_text: &parsed.body_text,
            },
        )?,
    };
    if !stored {
        return Err(SyncError::UnknownMessage);
    }
    Ok(())
}

/// Autocrypt Level 1 "Updating Autocrypt Peer State" for a body just stored (#528): the account
/// and folder role come from the message's row, and the time of receipt from its internal date
/// (never later than now). Never fails the save: peer state is a hint, and a failure is logged by
/// error code only.
fn autocrypt_intake(store: &Store, message: MessageId, raw: &[u8]) {
    let now = crate::pgp::autocrypt::unix_now();
    let row = match store.get_message_header(message) {
        Ok(Some(header)) => {
            let received = match header.details.internal_date {
                d if d > 0 => d.min(now),
                _ => now,
            };
            store
                .get_folder(header.details.folder_id)
                .map(|f| f.map(|f| (f.details, received)))
        }
        Ok(None) => return,
        Err(e) => Err(e),
    };
    let (folder, received) = match row {
        Ok(Some(row)) => row,
        Ok(None) => return,
        Err(e) => {
            tracing::debug!(error = %e, "no Autocrypt intake");
            return;
        }
    };
    // A key change is marked on the peer's row by `intake` itself (#2030), for the contacts'
    // keys list: the returned `KeyChange` is only for a caller that wants it at once.
    if let Err(e) =
        crate::pgp::autocrypt::intake(store, folder.account_id, folder.role, raw, received)
    {
        tracing::debug!(error = %e, "Autocrypt intake failed");
    }
}

/// Stores a downloaded message: the raw bytes, its snippet and attachment
/// list, and its text for search. A message that can't be parsed is still
/// kept, so it can be opened as source. Shared by IMAP and JMAP. With
/// `identity`, only while the row still holds that message (#503);
/// `UnknownMessage` otherwise. Downloads always pass one.
pub(crate) fn save_body(
    store: &Store,
    message: MessageId,
    identity: Option<RowIdentity<'_>>,
    raw: &[u8],
) -> Result<(), SyncError> {
    let parsed = parse_body(message, raw);
    store_body_parts(store, message, identity, raw, &parsed)?;
    autocrypt_intake(store, message, raw);
    Ok(())
}

#[cfg(test)]
#[path = "initial_tests.rs"]
mod tests;
