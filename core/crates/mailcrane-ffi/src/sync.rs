//! Syncing, as the apps call it: `sync_folder`, `load_older`, `fetch_body`,
//! live updates while the app is open (`start_live_updates`,
//! `stop_live_updates`), and a listener that receives events instead of the
//! apps polling.

use std::collections::HashMap;
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

pub(crate) use deadline::Deadline;

use mailcrane_core::account::stored;
use mailcrane_core::actions::MAX_BULK;
use mailcrane_core::events::{self, EventListener};
use mailcrane_core::secrets::SecretKey;
use mailcrane_core::sync::follow::Located;
use mailcrane_core::sync::{
    live_stop, log_failure, run_live_updates, FolderSyncer, ImapLogin, LiveAccount, LiveConfig,
    LiveStop, SyncConfig, SyncError as CoreSyncError,
};
use mailcrane_imap::{ImapError, Session};
#[cfg(test)]
use mailcrane_store::Security;
use mailcrane_store::{AccountId, FolderId, FolderRole, MessageId, Store};

/// Why a sync failed. Never carries server text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SyncErrorKind {
    /// The server could not be reached, or the connection dropped.
    Network,
    /// TLS failed, including an untrusted certificate.
    Tls,
    /// The server refused the credentials.
    Auth,
    /// The provider no longer accepts the account's sign-in (an OAuth
    /// refresh token expired or was revoked): show "Sign in again" and run
    /// the sign-in for the same account (#663). Not retried.
    SignInAgain,
    /// The server doesn't allow logging in this way (`LOGINDISABLED`): a
    /// server policy, not the password (#766).
    LoginDisabled,
    /// The server won't let this account in; the provider has to fix it
    /// (#766).
    AccountRefused,
    /// The server sent something unexpected, or refused a command.
    Protocol,
    /// The server took too long.
    Timeout,
    /// The local database failed.
    Storage,
    /// The folder, or the account, does not exist (any more).
    NotFound,
    /// The message was moved or deleted on the server, or is no longer
    /// stored here (#748): say so, and look for where it went.
    MessageGone,
    /// It moved to another folder but can't be opened from there yet (#979):
    /// `FollowedBody::moved_to` names the folder, and the app offers to go
    /// there. Only from `fetch_body_following`.
    MessageMoved,
    /// It's in Trash (#979): named in `FollowedBody::moved_to`, never opened
    /// there, where Delete removes it for good. Only from
    /// `fetch_body_following`.
    MessageInTrash,
    /// It's in Spam (#979): named in `FollowedBody::moved_to`, never opened
    /// there. Only from `fetch_body_following`.
    MessageInSpam,
    /// The server refused to hand over this message's content (#814). Shown
    /// on that message.
    DownloadRefused,
    /// The server answered for this message without its content (#2478),
    /// as a server with a damaged mail file does every time: say the server
    /// didn't send it, not that it took too long. Shown on that message.
    NoBody,
    /// The folder's `UIDVALIDITY` changed; sync the folder again. For an
    /// action that failed: its folder was refreshed from the server, so the
    /// change was dropped.
    FolderReset,
    /// For an action that failed only (#541): a move or delete was partly
    /// done when its folder was refreshed from the server, and couldn't be
    /// finished. A moved message may now be in both folders.
    FolderResetUnfinished,
    /// Another sync was writing to the local database and kept it busy.
    /// Local and passing: nothing is wrong with the server or the account,
    /// and the next sync works. Apps shouldn't show it as an error.
    Busy,
}

impl From<events::SyncErrorKind> for SyncErrorKind {
    fn from(kind: events::SyncErrorKind) -> Self {
        match kind {
            events::SyncErrorKind::Network => Self::Network,
            events::SyncErrorKind::Tls => Self::Tls,
            events::SyncErrorKind::Auth => Self::Auth,
            events::SyncErrorKind::SignInAgain => Self::SignInAgain,
            events::SyncErrorKind::LoginDisabled => Self::LoginDisabled,
            events::SyncErrorKind::AccountRefused => Self::AccountRefused,
            events::SyncErrorKind::Protocol => Self::Protocol,
            events::SyncErrorKind::Timeout => Self::Timeout,
            events::SyncErrorKind::Storage => Self::Storage,
            events::SyncErrorKind::NotFound => Self::NotFound,
            events::SyncErrorKind::MessageGone => Self::MessageGone,
            events::SyncErrorKind::DownloadRefused => Self::DownloadRefused,
            events::SyncErrorKind::NoBody => Self::NoBody,
            events::SyncErrorKind::FolderReset => Self::FolderReset,
            events::SyncErrorKind::FolderResetUnfinished => Self::FolderResetUnfinished,
            events::SyncErrorKind::Busy => Self::Busy,
        }
    }
}

/// Something changed. Re-read the data from the core.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CoreEvent {
    /// The folder itself changed (for example its cache was cleared).
    FolderChanged {
        /// Row id of the folder.
        folder_id: i64,
    },
    /// Messages in the folder were added or changed.
    MessagesChanged {
        /// Row id of the folder.
        folder_id: i64,
    },
    /// A sync failed. What finished before the failure is kept.
    SyncError {
        /// Row id of the account.
        account_id: i64,
        /// What kind of failure.
        kind: SyncErrorKind,
    },
    /// A queued message action won't be carried out; tell the user. Either
    /// the server refused it for good (its local change was undone, and a
    /// `MessagesChanged` event comes with it), or its folder was refreshed
    /// from the server (`reason` `FolderReset`, or `FolderResetUnfinished`
    /// for a move or delete left partly done, #541).
    ActionFailed {
        /// Row id of the account.
        account_id: i64,
        /// What was refused.
        action: crate::actions::ActionKind,
        /// Row ids of the messages it was applied to.
        message_ids: Vec<i64>,
        /// Why, without server text.
        reason: SyncErrorKind,
    },
    /// The account's server can't store colour flags, so they're kept on
    /// this device only (#262). Sent once per account: say so once.
    ColourFlagsLocalOnly {
        /// Row id of the account.
        account_id: i64,
    },
    /// The account's background download ended (#2052): bodies and text
    /// parts, for now, are indexed as far as this run went, so
    /// `SyncEngine::downloading_in_background` is false for it until the
    /// next run starts. Sent once per run, however it ended.
    BackgroundDownloadEnded {
        /// Row id of the account.
        account_id: i64,
    },
}

/// `folders` in first-seen order, each once.
fn dedup(folders: Vec<i64>) -> Vec<i64> {
    let mut seen = Vec::with_capacity(folders.len());
    for f in folders {
        if !seen.contains(&f) {
            seen.push(f);
        }
    }
    seen
}

/// How long [`SyncEngine::fetch_body_following`] searches the server for a
/// moved message before saying "moved or deleted" (#979, proposed by the
/// fleet). Connecting comes on top, and so does the found folder's sync
/// (bounded by its first-sync size), which a pull-to-refresh would run too.
const SERVER_LOOKUP_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);

/// How many stored copies [`SyncEngine::fetch_body_following`] tries.
const MAX_FOLLOW_TRIES: usize = 5;

/// How many shown notifications [`SyncEngine::no_longer_new`] looks at
/// (#1454): Android shows about 50 per app, so this is never reached in
/// practice. Those past it are kept, never withdrawn on a guess.
const MAX_STILL_NEW: usize = 500;

/// A new-mail notification the app shows, named by its account and the key
/// [`NewMailNotification::key`] gave it (#1454, #1548): stable when the
/// message's row changes, as it does when its folder is downloaded again.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShownNotification {
    pub account_id: i64,
    pub key: String,
}

/// What [`SyncEngine::fetch_body_following`] opened (#986).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FollowedBody {
    /// The message to show: the one opened, or the copy it moved to.
    pub message_id: i64,
    /// Set when it couldn't be shown: `MessageGone` when neither it nor a
    /// stored copy is on the server; otherwise the copy was found but its
    /// body didn't download (offline, sign-in, a refusal), and Retry loads
    /// `message_id`, the copy, not the gone original.
    pub failure: Option<SyncErrorKind>,
    /// Folders holding a row the server said is gone (the opened message, and
    /// copies tried): the app has them synced in the background, which confirms
    /// that and removes the rows (#1026). Opening itself never writes.
    pub stale_folders: Vec<i64>,
    /// With `MessageMoved`, `MessageInTrash` or `MessageInSpam`: the folder
    /// it's in now (#979).
    pub moved_to: Option<i64>,
}

impl SyncEngine {
    /// The stored copies of the gone row `snapshot`, best first
    /// ([`Store::copies_like`]); none when it wasn't stored.
    fn copies_of(
        &self,
        snapshot: Option<&mailcrane_store::MessageHeader>,
    ) -> Result<Vec<MessageId>, SyncFailure> {
        let Some(snapshot) = snapshot else {
            return Ok(Vec::new());
        };
        self.open_store()?
            .copies_like(snapshot)
            .map_err(|_| failed(events::SyncErrorKind::Storage))
    }

    /// Tries `candidates` not yet in `tried`, in order, at most
    /// [`MAX_FOLLOW_TRIES`] of them in this pass. One gone too (a stale row,
    /// such as the original when following from its copy, #1030 review)
    /// gives way to the next, and its folder joins `stale`. Any other failure
    /// stops here, with that copy, so Retry loads it (#980 self-review, #986):
    /// trying further would open a less certain copy just because the right
    /// one is offline (#1058 review). `None` when none opened or failed
    /// another way.
    fn try_candidates(
        &self,
        candidates: Vec<MessageId>,
        stale: &mut Vec<i64>,
        tried: &mut Vec<i64>,
    ) -> Result<Option<FollowedBody>, SyncFailure> {
        // Read up front, so the store isn't held open across the downloads.
        let copies: Vec<(i64, Option<i64>)> = {
            let store = self.open_store()?;
            candidates
                .into_iter()
                .filter(|c| !tried.contains(&c.0))
                .take(MAX_FOLLOW_TRIES)
                .map(|c| {
                    let folder = store
                        .get_message_header(c)
                        .ok()
                        .flatten()
                        .map(|h| h.details.folder_id.0);
                    (c.0, folder)
                })
                .collect()
        };
        for (copy, folder) in copies {
            tried.push(copy);
            match self.fetch_body(copy) {
                Ok(()) => {
                    return Ok(Some(FollowedBody {
                        message_id: copy,
                        failure: None,
                        stale_folders: dedup(std::mem::take(stale)),
                        moved_to: None,
                    }))
                }
                Err(SyncFailure::Failed {
                    kind: SyncErrorKind::MessageGone,
                }) => stale.extend(folder),
                Err(SyncFailure::Failed { kind }) => {
                    return Ok(Some(FollowedBody {
                        message_id: copy,
                        failure: Some(kind),
                        stale_folders: dedup(std::mem::take(stale)),
                        moved_to: None,
                    }))
                }
            }
        }
        Ok(None)
    }

    /// Where the server holds `message_id`'s message (#979), within
    /// [`SERVER_LOOKUP_LIMIT`]. Offline, a failure, a timeout or a local-only
    /// account all give [`Located::NotFound`]: the open then says "moved or
    /// deleted", as before, never a new error, and no `SyncError` event or
    /// sign-out is recorded for it (#1107 review): it's a guess on the side of
    /// an open, not the account's sync.
    fn locate_on_server(&self, message_id: i64) -> Located {
        let Ok(Some(header)) = self.open_store().and_then(|s| {
            s.get_message_header(MessageId(message_id))
                .map_err(|_| failed(events::SyncErrorKind::Storage))
        }) else {
            return Located::NotFound;
        };
        let Ok(account) = self.folder_account(header.details.folder_id) else {
            return Located::NotFound;
        };
        if !matches!(self.is_local(account), Ok(false)) {
            return Located::NotFound;
        }
        let gone = MessageId(message_id);
        if let Some(found) = self.run_jmap_lookup(account, |s| {
            Box::pin(async move {
                // An abandoned HTTP request leaves nothing behind.
                tokio::time::timeout(SERVER_LOOKUP_LIMIT, s.find_moved(gone))
                    .await
                    .unwrap_or(Ok(Located::NotFound))
            })
        }) {
            return found.unwrap_or(Located::NotFound);
        }
        let config = self.config;
        // Never retried: a second run would double the wait.
        self.pooled_quietly(account, Retry::Never, |store, session, listener| {
            Box::pin(async move {
                let mut syncer = FolderSyncer::new(store, session, listener, account, config);
                match tokio::time::timeout(SERVER_LOOKUP_LIMIT, syncer.find_moved(gone)).await {
                    Ok(found) => found,
                    // Dropped mid-command, a reply may still be due on this
                    // connection: a Timeout error makes the pool drop it
                    // rather than hand it to the next job (#1107 review).
                    Err(_) => Err(CoreSyncError::Imap(ImapError::Timeout)),
                }
            })
        })
        .unwrap_or(Located::NotFound)
    }
}

/// A new message to notify about (M4-05). Holds only what a notification
/// shows; the app decides whether to show sender and subject at all.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NewMailNotification {
    pub message_id: i64,
    pub account_id: i64,
    /// The account's address, to name its notification channel.
    pub account_email: String,
    /// The sender's display name, else their address, else empty.
    pub sender: String,
    pub subject: String,
    /// When it arrived on the server, unix seconds UTC.
    pub received_at: i64,
    /// What [`SyncEngine::ack_new_mail`] acknowledges it by: the key its
    /// account remembers it by, not the row, which may be gone or replaced
    /// by the time it is acknowledged (#1350). Opaque to the app.
    pub key: String,
}

impl NewMailNotification {
    pub(crate) fn from_store(
        m: mailcrane_store::NewMail,
        account: &mailcrane_store::Account,
    ) -> Self {
        // A look-alike name shows as the real address (#1466).
        let sender = crate::sender::sender_label(m.from_name.as_deref(), m.from_addr.as_deref());
        Self {
            message_id: m.message_id.0,
            account_id: account.id.0,
            account_email: account.details.email.clone(),
            sender,
            subject: crate::messages::display_line(&m.subject),
            received_at: m.internal_date,
            key: m.key,
        }
    }
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Receives events, implemented in Kotlin and Swift. It may be called from
/// any thread and must not block.
#[uniffi::export(with_foreign)]
pub trait CoreEventListener: Send + Sync {
    /// Called for every event.
    fn on_event(&self, event: CoreEvent);
}

pub(crate) struct ListenerAdapter(pub(crate) Arc<dyn CoreEventListener>);

impl EventListener for ListenerAdapter {
    fn on_event(&self, event: events::CoreEvent) {
        self.0.on_event(event.into());
    }
}

/// A sync call failed. The message never includes server text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum SyncFailure {
    /// The sync failed; `kind` says how.
    #[error("sync failed: {kind:?}")]
    Failed {
        /// What kind of failure.
        kind: SyncErrorKind,
    },
}

pub(crate) fn failed(kind: events::SyncErrorKind) -> SyncFailure {
    SyncFailure::Failed { kind: kind.into() }
}

impl From<CoreSyncError> for SyncFailure {
    fn from(error: CoreSyncError) -> Self {
        failed(error.kind())
    }
}

/// A running live-updates thread for one account.
struct LiveThread {
    stop: LiveStop,
    /// Receives once the thread's loop has returned.
    done: mpsc::Receiver<()>,
    thread: JoinHandle<()>,
    /// A stop was asked for but the thread had not finished in time. It is
    /// kept here so a new start waits for it instead of opening a second
    /// connection beside it.
    stopping: bool,
}

/// The time the Undo hold is measured on (#1389): the wall clock, read
/// afresh on each call, unless a test set [`SyncEngine::set_clock_ms`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct Clock {
    #[cfg(test)]
    ms: Option<i64>,
}

impl Clock {
    /// Unix milliseconds now.
    pub(crate) fn now_ms(self) -> i64 {
        #[cfg(test)]
        if let Some(ms) = self.ms {
            return ms;
        }
        crate::actions::now_ms()
    }

    /// Unix seconds now.
    pub(crate) fn now(self) -> i64 {
        #[cfg(test)]
        if let Some(ms) = self.ms {
            return ms.div_euclid(1000);
        }
        crate::actions::now()
    }
}

/// Syncs folders of the accounts in one database. Calls are blocking: call
/// them from a background thread or dispatcher. Calls for one account run
/// one at a time; different accounts run side by side, so a slow or hung
/// account doesn't hold up the others (M4-01). Live updates run on threads
/// of their own, with their own connections, and never wait for these calls.
#[derive(uniffi::Object)]
pub struct SyncEngine {
    db_path: String,
    pub(crate) listener: Arc<dyn CoreEventListener>,
    pub(crate) config: SyncConfig,
    live_config: LiveConfig,
    /// One lock per account, serialising that account's calls. Shared
    /// with live-update threads, which start background downloads.
    busy: Arc<Mutex<HashMap<i64, Arc<AccountGate>>>>,
    /// Background body downloads (M4-25).
    pub(crate) prefetch: Arc<Prefetcher>,
    /// One reused connection per account for opens and actions (#294).
    pub(crate) pool: Arc<ConnectionPool>,
    /// Live updates, by account id.
    live: Mutex<HashMap<i64, LiveThread>>,
    /// The platform's resolver, for the `_sieve._tcp` SRV record (M4-23).
    dns: Mutex<Option<Arc<dyn crate::autoconfig::PlatformDns>>>,
    #[cfg(test)]
    extra_root_cert: Mutex<Option<Vec<u8>>>,
    /// For each pooled attempt of an IMAP open, whether its job thread was
    /// marked urgent when the job started (#473: it mustn't be).
    #[cfg(test)]
    pub(crate) urgent_at_open: Mutex<Vec<bool>>,
    /// Makes every account job act as if its thread couldn't start, so tests
    /// can check the entry points really go through [`Self::account_job`]
    /// (#490).
    #[cfg(test)]
    pub(crate) job_threads_fail: std::sync::atomic::AtomicBool,
    /// The time the Undo hold is measured on, in Unix ms, when a test sets
    /// it ([`Self::set_clock_ms`], #1389); `None` reads the wall clock.
    #[cfg(test)]
    clock_ms: Mutex<Option<i64>>,
}

#[uniffi::export]
impl SyncEngine {
    /// An engine for the database at `db_path`. Events go to `listener`.
    #[uniffi::constructor]
    pub fn new(db_path: String, listener: Arc<dyn CoreEventListener>) -> Arc<Self> {
        Arc::new(Self {
            db_path,
            listener,
            config: SyncConfig::default(),
            live_config: LiveConfig::default(),
            busy: Arc::new(Mutex::new(HashMap::new())),
            prefetch: Prefetcher::new(),
            pool: ConnectionPool::new(),
            live: Mutex::new(HashMap::new()),
            dns: Mutex::new(None),
            #[cfg(test)]
            extra_root_cert: Mutex::new(None),
            #[cfg(test)]
            urgent_at_open: Mutex::new(Vec::new()),
            #[cfg(test)]
            job_threads_fail: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            clock_ms: Mutex::new(None),
        })
    }

    /// Gives the engine the platform's DNS resolver, used to find the
    /// account's ManageSieve server through its `_sieve._tcp` SRV record
    /// (server-side rules, M4-23). Without one, only the IMAP host on port
    /// 4190 is tried.
    pub fn set_platform_dns(&self, dns: Option<Arc<dyn crate::autoconfig::PlatformDns>>) {
        *self.dns.lock().unwrap_or_else(|p| p.into_inner()) = dns;
    }

    /// Brings the folder up to date with the server, as a pull-to-refresh
    /// does (#612): stores new messages (200 at first, in batches of 50,
    /// newest first), deletes those moved or deleted elsewhere, and applies
    /// flags changed elsewhere. Returns how many new messages were stored. Queued
    /// message actions of the account due by now are replayed first, so the
    /// server's flags already include them. After a successful sync of an
    /// inbox, its recent bodies are downloaded in the background when the
    /// device conditions allow it (M4-25, see `set_device_conditions`).
    ///
    /// First, a batch of snippets synced before #1244 that still hold HTML
    /// tags is repaired (#1246); its failure never stops the sync.
    pub fn sync_folder(&self, folder_id: i64) -> Result<u32, SyncFailure> {
        self.sync_folder_with(folder_id, true)
    }

    /// [`Self::sync_folder`] for a sync nobody waits for: the folder
    /// worker's and the sign-in's catch-up. Its wait for the account's
    /// write lock is never given up on (#2386 review): a Timeout banner
    /// would tell the user of a refresh they didn't ask for, and the stale
    /// row would stay.
    pub fn sync_folder_in_background(&self, folder_id: i64) -> Result<u32, SyncFailure> {
        self.sync_folder_with(folder_id, false)
    }

    /// [`Self::sync_folder`]; `user` says whether a person waits for it, so
    /// its wait for the write lock is bounded (#2386). The background check
    /// passes false: nobody is told of a wait that runs long.
    fn sync_folder_with(&self, folder_id: i64, user: bool) -> Result<u32, SyncFailure> {
        self.repair_snippets();
        let result = self.sync_folder_as(folder_id, user);
        if result.is_ok() {
            self.prefetch_after_sync(FolderId(folder_id));
        }
        result
    }

    /// Fetches the next `count` messages older than the oldest stored one.
    /// Returns how many were stored, or for JMAP how many the server listed
    /// (one that left the folder meanwhile isn't stored): 0 means none older.
    pub fn load_older(&self, folder_id: i64, count: u32) -> Result<u32, SyncFailure> {
        let account = self.folder_account(FolderId(folder_id))?;
        if self.is_local(account)? {
            return Ok(0);
        }
        let wanted = usize::try_from(count).unwrap_or(usize::MAX);
        // A list's footer waits for it and shows a failure (#2386).
        if let Some(r) = self.run_jmap_user(account, |s| {
            Box::pin(async move { s.load_older(FolderId(folder_id), wanted).await })
        }) {
            return r.map(|n| u32::try_from(n).unwrap_or(u32::MAX));
        }
        let stored = self.run_user(FolderId(folder_id), |syncer| {
            Box::pin(async move {
                syncer
                    .load_older(
                        FolderId(folder_id),
                        usize::try_from(count).unwrap_or(usize::MAX),
                    )
                    .await
            })
        })?;
        Ok(u32::try_from(stored).unwrap_or(u32::MAX))
    }

    /// [`SyncEngine::fetch_body`], following a move (#748): when the message is
    /// gone from the server but [`Store::moved_copy`] finds a copy (same
    /// account, Message-ID, From, Date and size, never in Trash or Spam), that
    /// copy's body is fetched and its id returned, for the app to show. The
    /// copy is looked up before anything can refresh the folder (#962 review:
    /// a refresh deletes the stale row the lookup reads). The open path never
    /// deletes the gone row: the folders of rows the server said are gone
    /// come back in `stale_folders`, for the app to have synced in the
    /// background, which confirms it and removes them (#1026; one missing
    /// fetch, such as a JMAP replica's 404, isn't proof enough, #986
    /// self-review).
    ///
    /// With no stored copy, the server is searched (#979, [`Located`]). When
    /// a folder's normal sync would bring the message in, that sync runs
    /// through the engine's usual path and the copy opens; otherwise the
    /// folder is named (`MessageMoved`, `MessageInTrash`, `MessageInSpam`).
    ///
    /// Stored copies are tried best first ([`Store::moved_copies`]), up to
    /// five; one that's gone too gives way to the next (#1030 review). One
    /// that fails another way (offline, sign-in) stops the search and comes
    /// back with that failure, so Retry loads it (#986, #1058 review). With
    /// nothing left, the opened id comes back with `failure: MessageGone`.
    /// `Err` is for storage errors and failures on the opened message itself.
    pub fn fetch_body_following(&self, message_id: i64) -> Result<FollowedBody, SyncFailure> {
        match self.fetch_body(message_id) {
            Ok(()) => {
                return Ok(FollowedBody {
                    message_id,
                    failure: None,
                    stale_folders: Vec::new(),
                    moved_to: None,
                })
            }
            Err(SyncFailure::Failed {
                kind: SyncErrorKind::MessageGone,
            }) => {}
            Err(other) => return Err(other),
        }
        // A snapshot of the gone row, so its copies can be found by the same
        // rules even after a sync deletes it (#979 self-review).
        let snapshot = self
            .open_store()?
            .get_message_header(MessageId(message_id))
            .map_err(|_| failed(events::SyncErrorKind::Storage))?;
        let mut stale: Vec<i64> = snapshot.iter().map(|h| h.details.folder_id.0).collect();
        let mut tried: Vec<i64> = Vec::new();
        let candidates = self.copies_of(snapshot.as_ref())?;
        if let Some(done) = self.try_candidates(candidates, &mut stale, &mut tried)? {
            return Ok(done);
        }
        // No stored copy opened: look on the server (#979), within a time
        // limit, then say where it went if it can't be opened.
        let (failure, moved_to) = match self.locate_on_server(message_id) {
            Located::Syncable(folder) => {
                // That folder's normal sync (writer lock, queued actions,
                // threading, rules) brings it in, then it's opened like any
                // stored copy. A failed sync is reported as a pull-to-refresh
                // would report it; the open still names the folder. While
                // another sync holds the account (a long first sync), the
                // open doesn't wait behind it: it names the folder now
                // (#1107 review), and that sync's folder pass brings it in.
                let busy = self
                    .folder_account(folder)
                    .map(|account| self.account_lock(account).write_lock().try_lock().is_err())
                    .unwrap_or(true);
                if busy {
                    return Ok(FollowedBody {
                        message_id,
                        failure: Some(SyncErrorKind::MessageMoved),
                        stale_folders: dedup(stale),
                        moved_to: Some(folder.0),
                    });
                }
                let _ = self.sync_folder_now(folder.0);
                let candidates = self.copies_of(snapshot.as_ref())?;
                if let Some(done) = self.try_candidates(candidates, &mut stale, &mut tried)? {
                    return Ok(done);
                }
                // A first sync that didn't reach it (older than its newest
                // messages): it's there, but not stored yet.
                (SyncErrorKind::MessageMoved, Some(folder.0))
            }
            Located::Elsewhere(folder) => (SyncErrorKind::MessageMoved, Some(folder.0)),
            Located::Bin(folder, FolderRole::Spam) => {
                (SyncErrorKind::MessageInSpam, Some(folder.0))
            }
            Located::Bin(folder, _) => (SyncErrorKind::MessageInTrash, Some(folder.0)),
            Located::NotFound => (SyncErrorKind::MessageGone, None),
        };
        Ok(FollowedBody {
            message_id,
            failure: Some(failure),
            stale_folders: dedup(stale),
            moved_to,
        })
    }

    /// Downloads the message body once and keeps it for offline reading.
    /// Does not mark the message as read on the server.
    pub fn fetch_body(&self, message_id: i64) -> Result<(), SyncFailure> {
        let store = self.open_store()?;
        let header = store
            .get_message_header(MessageId(message_id))
            .map_err(|_| failed(events::SyncErrorKind::Storage))?
            .ok_or_else(|| failed(events::SyncErrorKind::MessageGone))?;
        drop(store);
        // Already downloaded (opened before, or in the background, M4-25):
        // no connection at all.
        if header.body_state == mailcrane_store::BodyState::Fetched {
            return Ok(());
        }
        let folder = header.details.folder_id;
        let account = self.folder_account(folder)?;
        // Local-only messages are stored whole when they are imported.
        if self.is_local(account)? {
            return Ok(());
        }
        // From here on a background download gives way (M4-25).
        let gate = self.account_lock(account);
        let _waiting = gate.announce();
        // Opening never waits for a sync: it takes no writer lock, on IMAP
        // (issue #294) and JMAP alike (#472). Its only writes are the body's
        // own short transactions, which the core marks urgent just around the
        // save (`save_opened_body`), so they take the next turn for SQLite's
        // write lock without holding it up while connecting or downloading
        // (#473).
        if let Some(r) = self.run_jmap_open(account, |s| {
            Box::pin(async move { s.fetch_body(MessageId(message_id)).await })
        }) {
            return r;
        }
        // On the account's reused connection, within the open's limit
        // (#2340).
        let config = self.config;
        self.pooled_within(account, Retry::Idempotent, |store, session, listener| {
            // Tests: whether the thread starting the job (after waiting for
            // the connection, before downloading) was marked urgent; it
            // mustn't be (#473).
            #[cfg(test)]
            self.urgent_at_open
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(mailcrane_store::urgent_here(&self.db_path));
            Box::pin(async move {
                FolderSyncer::new(store, session, listener, account, config)
                    .fetch_body(MessageId(message_id))
                    .await
            })
        })
    }

    /// Marks the message as read, locally at once and queued for the
    /// server (M1-14); sends `MessagesChanged` for its folder when something
    /// changed. Doesn't wait for a running sync. The queue is replayed by
    /// `replay_actions` or the next sync.
    pub fn mark_read(&self, message_id: i64) -> Result<(), SyncFailure> {
        match self.apply_action(vec![message_id], crate::actions::MessageAction::MarkRead) {
            Ok(_) => Ok(()),
            // The message, not a folder (#748).
            Err(crate::actions::ActionFailure::NotFound) => {
                Err(failed(events::SyncErrorKind::MessageGone))
            }
            Err(_) => Err(failed(events::SyncErrorKind::Storage)),
        }
    }

    /// Lists the account's folders on the server and saves them, keeping
    /// each folder's sync state. Returns the inbox's folder id, or `None` if
    /// the server has no inbox. On failure the saved folders are unchanged.
    pub fn refresh_folders(&self, account_id: i64) -> Result<Option<i64>, SyncFailure> {
        self.refresh_folders_with(account_id, true)
    }

    /// [`Self::refresh_folders`] for a refresh nobody waits for: the
    /// sign-in's catch-up. Its wait for the write lock is never given up on
    /// (#2386 review).
    pub fn refresh_folders_in_background(
        &self,
        account_id: i64,
    ) -> Result<Option<i64>, SyncFailure> {
        self.refresh_folders_with(account_id, false)
    }
}

impl SyncEngine {
    /// [`Self::refresh_folders`]; `user` as for [`Self::sync_folder_with`].
    fn refresh_folders_with(
        &self,
        account_id: i64,
        user: bool,
    ) -> Result<Option<i64>, SyncFailure> {
        // A local-only account never connects (#289): answered here, before
        // any job thread, so it can't get a `Network` error either.
        let account = AccountId(account_id);
        if self.is_local(account)? {
            let store = self.open_store()?;
            return Ok(inbox_of(&store, account)?.map(|f| f.0));
        }
        // Never on the caller's stack (#462).
        self.account_job(account, || self.refresh_folders_here(account_id, user))
    }
}

impl SyncEngine {
    /// [`Self::refresh_folders`], on the current thread. Its only caller has
    /// already answered a local-only account (#289), so this never sees one.
    fn refresh_folders_here(
        &self,
        account_id: i64,
        user: bool,
    ) -> Result<Option<i64>, SyncFailure> {
        let account = AccountId(account_id);
        let jmap = if user {
            self.run_jmap_user(account, |s| {
                Box::pin(async move { s.refresh_mailboxes().await })
            })
        } else {
            self.run_jmap(account, |s| {
                Box::pin(async move { s.refresh_mailboxes().await })
            })
        };
        if let Some(r) = jmap {
            return r.map(|inbox| inbox.map(|f| f.0));
        }
        let lock = self.account_lock(account);
        let report = |kind| self.report(account, kind);
        let runtime = runtime().map_err(report)?;
        // The drawer's refresh and a sign-in wait on it (#2386).
        let Some(_guard) = self.lock_for_user(account, &lock, &runtime, user) else {
            return Err(report(events::SyncErrorKind::Timeout));
        };
        let store = self.open_store()?;
        let listener = ListenerAdapter(self.listener.clone());
        runtime.block_on(async {
            // Connecting and logging in show no count (#2386 review).
            lock.show_busy();
            let mut session = self.connect(&store, account).await.map_err(report)?;
            // A search queued behind this waits while the server answers
            // (#2363).
            lock.show_heard(session.received_bytes());
            let refreshed = stored::refresh_folders(&store, &mut session, account, &listener).await;
            session.logout().await;
            refreshed.map_err(|e| report(e.kind()))
        })?;
        // As before #520: a failed lookup here is `Storage`, with no event.
        Ok(inbox_of(&store, account)?.map(|f| f.0))
    }
}

#[uniffi::export]
impl SyncEngine {
    /// The ids of every account in the database, for starting and stopping
    /// live updates.
    pub fn account_ids(&self) -> Result<Vec<i64>, SyncFailure> {
        let store = self.open_store()?;
        let accounts = store
            .list_accounts()
            .map_err(|_| failed(events::SyncErrorKind::Storage))?;
        Ok(accounts.into_iter().map(|a| a.id.0).collect())
    }

    /// Starts keeping the account's inbox up to date while the app is open:
    /// IMAP IDLE on a connection of its own, or polling every 5 minutes if
    /// the server has no IDLE. Changes arrive as `MessagesChanged` events;
    /// failures as `SyncError` events, retried with back-off. Returns at
    /// once. Calling it again while it runs does nothing.
    pub fn start_live_updates(&self, account_id: i64) -> Result<(), SyncFailure> {
        // JMAP push (EventSource) is a later issue; JMAP accounts are kept
        // up to date by the app's syncs and the periodic check until then.
        if self.is_jmap(AccountId(account_id)) || self.is_local(AccountId(account_id))? {
            return Ok(());
        }
        let mut live = self.live.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(running) = live.get(&account_id) {
            if !running.thread.is_finished() {
                if !running.stopping {
                    return Ok(());
                }
                // A stop that ran over its limit: let that thread finish
                // first, so the account never has two connections.
                if let Err(mpsc::RecvTimeoutError::Timeout) =
                    running.done.recv_timeout(self.stop_limit())
                {
                    return Err(failed(events::SyncErrorKind::Timeout));
                }
            }
        }
        let store = self.open_store()?;
        let account = AccountId(account_id);
        store
            .get_account(account)
            .map_err(|_| failed(events::SyncErrorKind::Storage))?
            .ok_or_else(|| failed(events::SyncErrorKind::NotFound))?;
        drop(store);

        let (stop, signal) = live_stop();
        let (done_tx, done) = mpsc::channel();
        let db_path = self.db_path.clone();
        // Inbox changes found by live updates start background downloads.
        let listener = PrefetchOnChange {
            inner: ListenerAdapter(self.listener.clone()),
            prefetcher: self.prefetch.clone(),
            locks: self.busy.clone(),
            pool: self.pool.clone(),
            db_path: self.db_path.clone(),
            extra_root_cert: self.extra_root_cert(),
            account,
            sync_config: self.config,
        };
        let (sync_config, live_config) = (self.config, self.live_config);
        let extra_root_cert = self.extra_root_cert();
        let write_lock = self.account_lock(account).write_lock();
        let thread = crate::worker::job_thread(format!("mailcrane-live-{account_id}"), move || {
            let report = |kind| {
                listener.on_event(events::CoreEvent::SyncError {
                    account_id: account,
                    kind,
                })
            };
            let runtime = match runtime() {
                Ok(runtime) => runtime,
                Err(kind) => return report(kind),
            };
            let store = match Store::open(&db_path) {
                Ok(store) => store,
                Err(_) => return report(events::SyncErrorKind::Storage),
            };
            let login = || imap_login(&store, account, extra_root_cert.as_deref());
            runtime.block_on(run_live_updates(
                &store,
                LiveAccount {
                    id: account,
                    write_lock,
                },
                &listener,
                login,
                sync_config,
                live_config,
                signal,
            ));
            let _ = done_tx.send(());
        })
        .map_err(|_| failed(events::SyncErrorKind::Network))?;
        // A finished thread for this account (it could not open the
        // database, say) is replaced.
        live.insert(
            account_id,
            LiveThread {
                stop,
                done,
                thread,
                stopping: false,
            },
        );
        Ok(())
    }

    /// Stops live updates for the account: ends IDLE and logs out, within
    /// about 2 seconds. Does nothing if they are not running.
    pub fn stop_live_updates(&self, account_id: i64) {
        // The lock is held while waiting, so a start for this account can't
        // slip in beside a thread that is still closing its connection.
        let mut live = self.live.lock().unwrap_or_else(|p| p.into_inner());
        let Some(running) = live.get_mut(&account_id) else {
            return;
        };
        running.stop.stop();
        running.stopping = true;
        // The loop gives DONE and LOGOUT `stop_within`; allow a little more
        // for the thread to finish, but never block forever.
        let waited = running.done.recv_timeout(self.stop_limit());
        if let Err(mpsc::RecvTimeoutError::Timeout) = waited {
            // Kept, marked as stopping: the next start waits for it.
            return;
        }
        if let Some(finished) = live.remove(&account_id) {
            let _ = finished.thread.join();
        }
    }

    /// Removes an account (M4-01) and everything this engine runs for it
    /// (#1452): stops its live updates, then removes its secrets and stored
    /// data as `remove_account_with` does, then stops its background
    /// download, closes its reused connection and forgets its per-account
    /// state. A start that races the removal ends at its next connect, which
    /// finds no account. Blocks for up to about 2 seconds while live updates
    /// stop, then for the removal, then up to about 2 seconds while the
    /// download stops.
    ///
    /// On an error, nothing was removed from the database (the secrets may
    /// already be gone), and live updates stay stopped: the app starts them
    /// again for the accounts it still has, at its next foreground.
    pub fn remove_account(
        &self,
        account_id: i64,
    ) -> Result<(), crate::account::RemoveAccountFailure> {
        use crate::account::RemoveAccountFailure;
        let secrets = crate::secrets::secret_store_at(&self.db_path)
            .map_err(|_| RemoveAccountFailure::Storage)?;
        self.remove_account_using(secrets.as_ref(), account_id)
    }

    /// Tells every running live update to drop its connection and connect
    /// again now, skipping any back-off wait (M4-05). Call it when the
    /// device's default network changes or comes back: an IDLE connection
    /// on the old network would otherwise sit unnoticed until it is
    /// re-issued. Returns at once; does nothing for accounts without live
    /// updates or ones being stopped.
    pub fn reconnect_live_updates(&self) {
        let live = self.live.lock().unwrap_or_else(|p| p.into_inner());
        for running in live.values() {
            if !running.stopping && !running.thread.is_finished() {
                running.stop.reconnect();
            }
        }
    }

    /// New mail to notify about (M4-05), from what is stored now; no network.
    /// Each message is returned until it is acknowledged with
    /// [`Self::ack_new_mail`] (#1350), while it is still new (unread, in the
    /// inbox), at most 3 times; once acknowledged, never again, also across
    /// resyncs. The first call for an account returns nothing and only
    /// records what is already in its inbox.
    pub fn take_new_mail(&self) -> Result<Vec<NewMailNotification>, SyncFailure> {
        let store = self.open_store()?;
        let accounts = store
            .list_accounts()
            .map_err(|_| failed(events::SyncErrorKind::Storage))?;
        let now = unix_now();
        let mut out = Vec::new();
        let mut failed_any = false;
        // A local-only account gets no notifications: its mail is imported,
        // not new. One account failing doesn't drop what the others' takes
        // already counted as delivered (#1350): it is returned all the same,
        // and the failure goes to the listener so it isn't lost.
        for account in &accounts {
            let found = match store.is_local_account(account.id) {
                Ok(true) => continue,
                Ok(false) => mailcrane_core::notify::take_new_mail(&store, account, now),
                Err(e) => Err(e),
            };
            match found {
                Ok(found) => out.extend(
                    found
                        .into_iter()
                        .map(|m| NewMailNotification::from_store(m, account)),
                ),
                Err(_) => {
                    failed_any = true;
                    let _ = self.report(account.id, events::SyncErrorKind::Storage);
                }
            }
        }
        if failed_any && out.is_empty() {
            return Err(failed(events::SyncErrorKind::Storage));
        }
        Ok(out)
    }

    /// Acknowledges new mail from [`Self::take_new_mail`] once it is notified, or deliberately not
    /// notified (the app is on screen, notifications are off) (#1350): no
    /// take returns this mail again, even if its row was deleted or replaced
    /// since the take. Pass back what the take returned. Unknown mail is
    /// ignored. Only the first [`MAX_BULK`] entries are acknowledged, in one
    /// write transaction, so no list holds the database's one writer for
    /// long; the mail past it is returned again by the next take, and the app
    /// acknowledges it then (#2843).
    pub fn ack_new_mail(&self, mail: Vec<NewMailNotification>) -> Result<(), SyncFailure> {
        let store = self.open_store()?;
        mailcrane_core::notify::ack_new_mail(
            &store,
            mail.iter()
                .take(MAX_BULK)
                .map(|m| (mailcrane_store::AccountId(m.account_id), m.key.as_str())),
        )
        .map_err(|_| failed(events::SyncErrorKind::Storage))
    }

    /// Of the new-mail notifications the app shows, the ones whose message
    /// is known to be no longer new (#1454), in the order given: every stored
    /// copy in its account is read, deleted, hidden, a draft, snoozed or out
    /// of the inbox. The app withdraws these. A key with no stored copy is
    /// never returned (#1548: its folder may be downloaded again), and only
    /// the first [`MAX_STILL_NEW`] are looked at, so nothing is withdrawn on
    /// a guess. Reads only the local database.
    pub fn no_longer_new(
        &self,
        shown: Vec<ShownNotification>,
    ) -> Result<Vec<ShownNotification>, SyncFailure> {
        let looked: Vec<&ShownNotification> = shown.iter().take(MAX_STILL_NEW).collect();
        let keys: Vec<(mailcrane_store::AccountId, &str)> = looked
            .iter()
            .map(|n| (mailcrane_store::AccountId(n.account_id), n.key.as_str()))
            .collect();
        let store = self.open_store()?;
        let gone = mailcrane_core::notify::no_longer_new(&store, &keys)
            .map_err(|_| failed(events::SyncErrorKind::Storage))?;
        Ok(gone
            .into_iter()
            .filter_map(|i| looked.get(i).map(|n| (*n).clone()))
            .collect())
    }

    /// Syncs every account's inbox, stopping before `deadline_seconds` have
    /// passed. For the background checks, which then call
    /// [`Self::take_new_mail`]: the take is a separate call so the app can
    /// serialise its takes without holding them up for the whole sync
    /// (#1350). An account that fails is skipped (its error goes to the
    /// listener as usual); the others still sync. Blocking.
    pub fn background_sync(&self, deadline_seconds: u32) -> Result<(), SyncFailure> {
        let started = std::time::Instant::now();
        let deadline = Duration::from_secs(u64::from(deadline_seconds));
        let store = self.open_store()?;
        let accounts = store
            .list_accounts()
            .map_err(|_| failed(events::SyncErrorKind::Storage))?;
        for account in &accounts {
            if started.elapsed() >= deadline {
                break;
            }
            match store.is_local_account(account.id) {
                Ok(false) => {}
                Ok(true) => continue,
                // Never connect without knowing; report it like any other
                // account failure and carry on with the others.
                Err(_) => {
                    let _ = self.report(account.id, events::SyncErrorKind::Storage);
                    continue;
                }
            }
            let inbox = match inbox_of(&store, account.id) {
                Ok(Some(folder)) => Some(folder.0),
                _ => self
                    .refresh_folders_with(account.id.0, false)
                    .ok()
                    .flatten(),
            };
            if let Some(folder) = inbox {
                // Errors are reported to the listener; carry on with the others.
                let _ = self.sync_folder_with(folder, false);
            }
        }
        drop(store);
        // Give the background downloads the syncs started a little time, so
        // a message opened from a notification is already there (M4-25).
        let left = deadline.saturating_sub(started.elapsed());
        self.prefetch.wait(left.min(BACKGROUND_PREFETCH_WAIT));
        Ok(())
    }

    /// How long a stop waits for the live thread to finish.
    fn stop_limit(&self) -> Duration {
        self.live_config.stop_within + Duration::from_millis(500)
    }
}

impl Drop for SyncEngine {
    fn drop(&mut self) {
        // Dropping each `LiveStop` tells its thread to stop.
        self.live.lock().unwrap_or_else(|p| p.into_inner()).clear();
        // Background downloads stop after their current batch.
        self.prefetch.stop();
        // Reused connections are dropped with the engine.
        self.pool.shut_down();
    }
}

pub(crate) type SyncFuture<'a, T> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<T, CoreSyncError>> + 'a>>;

impl SyncEngine {
    /// Whether the account is local-only (#289): it never syncs and never
    /// connects. A marker that can't be read is a storage failure, returned
    /// to the caller, so it neither connects nor hides the error.
    pub(crate) fn is_local(&self, account: AccountId) -> Result<bool, SyncFailure> {
        self.open_store()?
            .is_local_account(account)
            .map_err(|_| failed(events::SyncErrorKind::Storage))
    }

    /// Sets the time the Undo hold is measured on (#1389), in Unix ms, so a
    /// test doesn't depend on how slow its runner is; `None` goes back to
    /// the wall clock. Per engine, so tests running in parallel don't share it.
    #[cfg(test)]
    pub(crate) fn set_clock_ms(&self, ms: Option<i64>) {
        *self.clock_ms.lock().unwrap_or_else(|p| p.into_inner()) = ms;
    }

    /// The clock the Undo hold is measured on: the wall clock, or the
    /// test's ([`Self::set_clock_ms`], #1389). [`Clock`] is `Copy`, so a job
    /// can take it along and still read the time when each step starts.
    pub(crate) fn clock(&self) -> Clock {
        Clock {
            #[cfg(test)]
            ms: *self.clock_ms.lock().unwrap_or_else(|p| p.into_inner()),
        }
    }

    /// Unix milliseconds now, on [`Self::clock`].
    pub(crate) fn now_ms(&self) -> i64 {
        self.clock().now_ms()
    }

    /// Unix seconds now, on [`Self::clock`]: what queued actions' due times
    /// are compared with.
    pub(crate) fn now(&self) -> i64 {
        self.clock().now()
    }

    /// Repairs up to 500 old HTML snippets (#1246). Never fails: an error
    /// is logged and the rest waits for the next sync. With nothing queued
    /// it costs one query.
    fn repair_snippets(&self) {
        let Ok(store) = self.open_store() else {
            return;
        };
        if let Err(error) = mailcrane_core::sync::repair_snippets(&store, 500) {
            tracing::warn!(%error, "snippet repair failed");
        }
    }

    /// [`SyncEngine::sync_folder`] without the background downloads.
    fn sync_folder_now(&self, folder_id: i64) -> Result<u32, SyncFailure> {
        self.sync_folder_as(folder_id, false)
    }

    /// [`Self::sync_folder_now`]; with `user`, its wait for the write lock
    /// gives up on a silent holder (#2386), as the user's pull-to-refresh
    /// has no other way out of it.
    fn sync_folder_as(&self, folder_id: i64, user: bool) -> Result<u32, SyncFailure> {
        let account = self.folder_account(FolderId(folder_id))?;
        // A local-only account (#289) has no server: nothing to fetch.
        if self.is_local(account)? {
            return Ok(0);
        }
        let clock = self.clock();
        // Queued actions first, so the server's flags already include them.
        let jmap = if user {
            self.run_jmap_user(account, |s| {
                Box::pin(async move {
                    let _ = s.replay_actions(clock.now()).await;
                    let synced = s.sync_folder(FolderId(folder_id)).await;
                    s.run_block_list(clock.now()).await;
                    synced
                })
            })
        } else {
            self.run_jmap(account, |s| {
                Box::pin(async move {
                    let _ = s.replay_actions(clock.now()).await;
                    let synced = s.sync_folder(FolderId(folder_id)).await;
                    s.run_block_list(clock.now()).await;
                    synced
                })
            })
        };
        if let Some(r) = jmap {
            return r.map(|n| u32::try_from(n).unwrap_or(u32::MAX));
        }
        let stored = self.run_replaying(account, true, user, |syncer| {
            Box::pin(async move { syncer.sync_folder(FolderId(folder_id)).await })
        })?;
        Ok(u32::try_from(stored).unwrap_or(u32::MAX))
    }

    /// Starts background downloads (M4-25) if `folder` is its account's
    /// inbox. Never fails: anything that goes wrong only means no download.
    fn prefetch_after_sync(&self, folder: FolderId) {
        let Ok(store) = self.open_store() else {
            return;
        };
        let Ok(Some(row)) = store.get_folder(folder) else {
            return;
        };
        let account = row.details.account_id;
        // A local-only account (#289) has nothing to download.
        if !matches!(store.is_local_account(account), Ok(false)) {
            return;
        }
        if inbox_of(&store, account).ok().flatten() != Some(folder) {
            return;
        }
        drop(store);
        self.prefetch.start(PrefetchJob {
            db_path: self.db_path.clone(),
            listener: self.listener.clone(),
            extra_root_cert: self.extra_root_cert(),
            gate: self.account_lock(account),
            pool: self.pool.clone(),
            account,
            folder,
            sync_config: self.config,
        });
    }

    /// [`Self::remove_account`] with the secret store given, so tests needn't
    /// install the process-wide one.
    pub(crate) fn remove_account_using(
        &self,
        secrets: &dyn mailcrane_core::secrets::SecretStore,
        account_id: i64,
    ) -> Result<(), crate::account::RemoveAccountFailure> {
        use crate::account::RemoveAccountFailure;
        // A stop that runs over its limit leaves the thread marked as
        // stopping; it ends by itself at its next connect, which finds no
        // account (`NotFound` ends the loop).
        self.stop_live_updates(account_id);
        // Telling a JMAP server to stop pushing is network work: never on
        // the caller's stack (#462). A thread that can't start removed
        // nothing.
        let db_path = self.db_path.as_str();
        let removed = crate::worker::on_job_thread(|| {
            crate::account::remove_account_with(db_path, secrets, account_id)
        })
        .unwrap_or(Err(RemoveAccountFailure::Storage));
        // Not restarted here (#1489 review): the app may be in the
        // background by now, and the secrets may already be gone.
        removed?;
        let account = AccountId(account_id);
        // Before the slot closes: a download's next batch would open it
        // again. Its rows are gone, so nothing starts another.
        self.prefetch.stop_account(account, self.stop_limit());
        self.pool
            .close_account(account, pool::CloseReason::Background);
        // A finished thread is joined; one still stopping is let go (its
        // `LiveStop` is dropped, which also tells it to stop).
        let left = self
            .live
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&account_id);
        if let Some(left) = left {
            if left.thread.is_finished() {
                let _ = left.thread.join();
            }
        }
        self.busy
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&account_id);
        Ok(())
    }

    /// Whether the engine holds live updates or a per-account lock for
    /// `account_id` (tests).
    #[cfg(test)]
    pub(crate) fn holds_account(&self, account_id: i64) -> (bool, bool) {
        let live = self
            .live
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(&account_id);
        let busy = self
            .busy
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(&account_id);
        (live, busy)
    }

    /// Whether the account's live-updates thread has finished, if the
    /// engine still holds one (tests).
    #[cfg(test)]
    pub(crate) fn live_finished(&self, account_id: i64) -> Option<bool> {
        self.live
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&account_id)
            .map(|t| t.thread.is_finished())
    }

    /// `lock`, for a call on `account`. With `bounded`, the call is one the
    /// user waits for (#2386): `None`, with the lock never taken, once its
    /// holder has been silent for the pool's open limit, as for a search
    /// (#2363). `runtime` isn't the caller's own: the wait blocks on it.
    pub(crate) fn lock_for_user<'a>(
        &self,
        account: AccountId,
        lock: &'a AccountGate,
        runtime: &tokio::runtime::Runtime,
        bounded: bool,
    ) -> Option<tokio::sync::MutexGuard<'a, ()>> {
        if !bounded {
            return Some(lock.lock());
        }
        let mut deadline = Deadline::start(self.pool.open_limit());
        let guard = lock.lock_within(runtime, &mut deadline, || self.pool.holder_heard(account));
        if guard.is_none() {
            tracing::debug!("a call the user waits for heard nothing from the write lock's holder");
        }
        guard
    }

    /// The lock serialising `account`'s calls.
    pub(crate) fn account_lock(&self, account: AccountId) -> Arc<AccountGate> {
        gate_for(&self.busy, account)
    }

    pub(crate) fn open_store(&self) -> Result<Store, SyncFailure> {
        Store::open(&self.db_path).map_err(|_| failed(events::SyncErrorKind::Storage))
    }

    /// Connects for the folder's account and runs `job` with a syncer, for a
    /// call the user waits for (#2386): its wait for the write lock gives up
    /// on a silent holder.
    fn run_user<T: Send>(
        &self,
        folder: FolderId,
        job: impl for<'a> FnOnce(&'a mut FolderSyncer<'_>) -> SyncFuture<'a, T> + Send,
    ) -> Result<T, SyncFailure> {
        let account = self.folder_account(folder)?;
        self.run_replaying(account, false, true, job)
    }

    /// [`Self::run_user`] for a folder of `account`, which the caller has read
    /// once (#490); the job names the folder. Replays the account's queued
    /// actions first when `replay` is set. A replay that fails only defers
    /// the actions; the sync goes ahead. Never on the caller's stack (#462).
    /// A folder deleted between the caller's read and the job isn't checked
    /// for again: the job's own sync then fails and reports it, as a sync
    /// error rather than a quiet `NotFound`. The gap is a few milliseconds,
    /// and the same race already ran up to the account lock (#588 review).
    fn run_replaying<T: Send>(
        &self,
        account: AccountId,
        replay: bool,
        bounded: bool,
        job: impl for<'a> FnOnce(&'a mut FolderSyncer<'_>) -> SyncFuture<'a, T> + Send,
    ) -> Result<T, SyncFailure> {
        self.account_job(account, || {
            self.run_replaying_here(account, replay, bounded, job)
        })
    }

    /// [`Self::run_replaying`], on the current thread.
    fn run_replaying_here<T>(
        &self,
        account: AccountId,
        replay: bool,
        bounded: bool,
        job: impl for<'a> FnOnce(&'a mut FolderSyncer<'_>) -> SyncFuture<'a, T>,
    ) -> Result<T, SyncFailure> {
        let store = self.open_store()?;
        // A poisoned lock only means an earlier call panicked; nothing in it
        // is left half-done.
        let lock = self.account_lock(account);
        let listener = ListenerAdapter(self.listener.clone());
        let report = |kind| self.report(account, kind);
        let runtime = runtime().map_err(report)?;
        // `bounded`: a call the user waits for gives up behind a silent
        // holder (#2386); the others wait as before.
        let Some(_guard) = self.lock_for_user(account, &lock, &runtime, bounded) else {
            return Err(report(events::SyncErrorKind::Timeout));
        };
        runtime.block_on(async {
            // Connecting and logging in show no count (#2386 review).
            lock.show_busy();
            let mut session = self.connect(&store, account).await.map_err(report)?;
            // A search queued behind this waits while the server answers
            // (#2363).
            lock.show_heard(session.received_bytes());
            if replay {
                // Queued actions, drafts, sent copies, then snoozes, in the
                // order the snooze tests drive (#459). What the server
                // refuses is deferred or undone; only a local database
                // failure is an error, and the sync below reports that.
                // A Sent copy appended whose record failed is remembered
                // as the action replay's are, so neither path appends it
                // again (#1996).
                let appended = crate::outbox::Appended {
                    scope: store.cache_scope(),
                };
                mailcrane_core::sync::push_local_changes(
                    &store,
                    &mut session,
                    &listener,
                    account,
                    self.now(),
                    self.config,
                    &appended,
                )
                .await;
            }
            // The syncer borrows the session; end that borrow before logout.
            let result = {
                let mut syncer =
                    FolderSyncer::new(&store, &mut session, &listener, account, self.config);
                job(&mut syncer).await
            };
            // From here the work has no count to show: Sieve, local rules,
            // the logout and threading (#2386 review).
            lock.show_busy();
            // Server-side rules (M4-23): bring the account's ManageSieve
            // script up to date when it's time (usually it isn't, and nothing
            // connects). Before local rules run, so they skip what the server
            // runs. A failure leaves the server and the device as they were.
            if result.is_ok() && replay {
                if let Some(login) = sieve_login(&store, account, self.extra_root_cert().as_deref())
                {
                    let dns = crate::autoconfig::ForeignDns(
                        self.dns.lock().unwrap_or_else(|p| p.into_inner()).clone(),
                    );
                    let _ = mailcrane_core::rules::server::sync(
                        &store,
                        account,
                        &login,
                        &dns,
                        // Not the Undo hold: the wall clock, even under a test clock.
                        crate::actions::now(),
                    )
                    .await;
                }
            }
            // Rules on new inbox mail (M4-09), then their actions go out in
            // this session. A failure only leaves them for the next sync.
            // The rules run even when the job failed (#1930 self-review):
            // the headers it stored are threaded and shown below, so a rule
            // moving one out of the inbox must have run first. Only the
            // replay needs the session the failure may have broken; the
            // actions stay queued for the next sync.
            let now = self.now();
            let ruled = mailcrane_core::rules::apply_new(&store, account, now, &listener).is_ok();
            if result.is_ok() && ruled {
                let _ =
                    mailcrane_core::actions::replay(&store, &mut session, &listener, account, now)
                        .await;
            }
            session.logout().await;
            // New headers join their conversations (M4-02), announced once
            // threaded (#745). Even when a later step failed (#1930): the
            // headers already stored would otherwise stay out of the
            // conversation list until a sync succeeds, which a folder that
            // keeps failing never lets happen. As in live.rs.
            mailcrane_core::threading::assign_new_and_announce(&store, account, &listener);
            result.map_err(SyncFailure::from)
        })
    }

    /// Runs `job` with the store, the account's reused connection and the
    /// listener, holding the account's writer lock: for work that changes
    /// many rows (action replay, drafts, sent copies, snoozes, outbox
    /// recovery), so it never writes beside a sync. Never retried on a new
    /// connection: the jobs change things on the server and defer or undo
    /// what failed themselves.
    pub(crate) fn with_session<T: Send>(
        &self,
        account: AccountId,
        job: impl for<'a> FnOnce(&'a Store, &'a mut Session, &'a dyn EventListener) -> SyncFuture<'a, T>
            + Send,
    ) -> Result<T, SyncFailure> {
        // Lock order: WriteLock, then the pooled connection (`pooled`).
        let lock = self.account_lock(account);
        let _guard = lock.lock();
        // A search queued behind this counts the pooled connection's
        // bytes as this job's (#2363).
        lock.show_pooled();
        let mut job = Some(job);
        self.pooled(account, Retry::Never, move |store, session, listener| {
            match job.take() {
                Some(job) => job(store, session, listener),
                // Unreachable with `Retry::Never`; fail rather than panic.
                None => Box::pin(async { Err(CoreSyncError::Imap(ImapError::ConnectionClosed)) }),
            }
        })
    }

    /// Runs `job` on the account's reused connection (issue #294) with the
    /// store and a listener. `SyncError` events from inside the job are held
    /// back, since a failed attempt may be retried; the final failure is
    /// reported once. Takes no writer lock itself. Runs on a thread with a
    /// stack this crate sets (#462), never on the caller's.
    pub(crate) fn pooled<T: Send>(
        &self,
        account: AccountId,
        retry: Retry,
        job: impl for<'a> FnMut(&'a Store, &'a mut Session, &'a dyn EventListener) -> SyncFuture<'a, T>
            + Send,
    ) -> Result<T, SyncFailure> {
        self.pooled_as(account, retry, true, None, job)
    }

    /// [`Self::pooled`] for a call the user waits for (#2340): it gives up
    /// with `Timeout` once the server has been silent for the pool's
    /// `open_limit` (20 s), the wait for the connection included
    /// ([`ConnectionPool::run_as`]).
    pub(crate) fn pooled_within<T: Send>(
        &self,
        account: AccountId,
        retry: Retry,
        job: impl for<'a> FnMut(&'a Store, &'a mut Session, &'a dyn EventListener) -> SyncFuture<'a, T>
            + Send,
    ) -> Result<T, SyncFailure> {
        let deadline = Deadline::start(self.pool.open_limit());
        self.pooled_as(account, retry, true, Some(deadline), job)
    }

    /// [`Self::pooled_within`] under a `deadline` the caller started before
    /// it waited for the account's write lock, so the two waits share one
    /// limit (#2363).
    pub(crate) fn pooled_within_from<T: Send>(
        &self,
        account: AccountId,
        retry: Retry,
        deadline: Deadline,
        job: impl for<'a> FnMut(&'a Store, &'a mut Session, &'a dyn EventListener) -> SyncFuture<'a, T>
            + Send,
    ) -> Result<T, SyncFailure> {
        self.pooled_as(account, retry, true, Some(deadline), job)
    }

    /// [`Self::pooled`] for a call whose failure the app isn't told about:
    /// no `SyncError` event and no sign-out recorded (#1107 review).
    pub(crate) fn pooled_quietly<T: Send>(
        &self,
        account: AccountId,
        retry: Retry,
        job: impl for<'a> FnMut(&'a Store, &'a mut Session, &'a dyn EventListener) -> SyncFuture<'a, T>
            + Send,
    ) -> Result<T, SyncFailure> {
        self.pooled_as(account, retry, false, None, job)
    }

    fn pooled_as<T: Send>(
        &self,
        account: AccountId,
        retry: Retry,
        report: bool,
        deadline: Option<Deadline>,
        mut job: impl for<'a> FnMut(&'a Store, &'a mut Session, &'a dyn EventListener) -> SyncFuture<'a, T>
            + Send,
    ) -> Result<T, SyncFailure> {
        self.account_job(account, || {
            let ctx = (
                self.open_store()?,
                HoldErrors(ListenerAdapter(self.listener.clone())),
            );
            let extra_root_cert = self.extra_root_cert();
            // The sign-in the login reads its credential under (#1820):
            // taken in `login`, right before the read, as the pool may wait
            // for the account's slot first, and kept with the connection, as
            // a pooled one reused later still has that credential (#1872
            // review).
            let login = || {
                self.pool.note_login(account, ctx.0.sign_in_epoch(account));
                imap_login(&ctx.0, account, extra_root_cert.as_deref())
            };
            self.pool
                .run_as(
                    account,
                    login,
                    retry,
                    deadline,
                    &ctx,
                    |session, (store, listener)| job(store, session, listener),
                )
                .map_err(|e| {
                    let mut kind = e.kind();
                    if !report {
                        return failed(kind);
                    }
                    // A rejected login on the pool's path too (#867 review),
                    // unless of a credential replaced since (#1872 review).
                    // A connection always logs in before its job runs, so
                    // the epoch is there; without it nothing is recorded.
                    let recorded = || {
                        self.pool.login_epoch(account).is_some_and(|epoch| {
                            stored::record_sign_out_since(
                                &ctx.0,
                                account,
                                mailcrane_store::SignInScope::Receiving,
                                epoch,
                            )
                        })
                    };
                    if kind == events::SyncErrorKind::SignInAgain && !recorded() {
                        kind = stored::REPLACED_CREDENTIAL;
                    }
                    self.report(account, kind)
                })
        })
    }

    /// Sends a `SyncError` event and returns the matching failure.
    pub(crate) fn report(&self, account: AccountId, kind: events::SyncErrorKind) -> SyncFailure {
        self.listener.on_event(
            events::CoreEvent::SyncError {
                account_id: account,
                kind,
            }
            .into(),
        );
        failed(kind)
    }

    /// Trusts `der` as a root, for a test outside this module whose fake
    /// server signs with it (#1961).
    #[cfg(test)]
    pub(crate) fn trust_root_for_test(&self, der: &[u8]) {
        *self
            .extra_root_cert
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(der.to_vec());
    }

    /// The test root certificate, if one was set.
    fn extra_root_cert(&self) -> Option<Vec<u8>> {
        #[cfg(test)]
        {
            self.extra_root_cert
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone()
        }
        #[cfg(not(test))]
        {
            None
        }
    }

    async fn connect(
        &self,
        store: &Store,
        account: AccountId,
    ) -> Result<Session, events::SyncErrorKind> {
        // Same errors as before #520: a missing or local-only account is
        // `NotFound` even when the secret store can't be opened.
        stored::remote_account(store, account)?;
        let secrets = crate::secrets::secret_store_for_sync(store)?;
        stored::connect(
            store,
            secrets.as_ref(),
            account,
            self.extra_root_cert().as_deref(),
        )
        .await
    }
}

impl SyncEngine {
    /// [`on_job_thread`] for work on `account`'s behalf. A thread that
    /// couldn't start, or (in the app) work that panicked, also sends a
    /// `SyncError` event for the account, as a runtime that can't be built
    /// does, so the app's error display sees it (#468).
    pub(crate) fn account_job<T: Send>(
        &self,
        account: AccountId,
        work: impl FnOnce() -> Result<T, SyncFailure> + Send,
    ) -> Result<T, SyncFailure> {
        #[cfg(test)]
        if self
            .job_threads_fail
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return self.job_outcome(account, None);
        }
        self.job_outcome(account, crate::worker::on_job_thread(work))
    }

    /// What `account`'s job came back as; `None` (it didn't run, or it
    /// panicked) is reported as `Network`.
    fn job_outcome<T>(
        &self,
        account: AccountId,
        outcome: Option<Result<T, SyncFailure>>,
    ) -> Result<T, SyncFailure> {
        outcome.unwrap_or_else(|| Err(self.report(account, events::SyncErrorKind::Network)))
    }
}

/// Runs `work` on a thread with a stack this crate sets (#462), never on the
/// caller's, whose size the app chooses. A thread that couldn't start, or
/// work that panicked (in the app; tests let the panic through), comes back
/// as `Network`, the kind `runtime` gives too. This sends no `SyncError`
/// event: for work done for one account use [`SyncEngine::account_job`],
/// which does. `worker::on_job_thread` logs which of the two it was.
pub(crate) fn on_job_thread<T: Send>(
    work: impl FnOnce() -> Result<T, SyncFailure> + Send,
) -> Result<T, SyncFailure> {
    crate::worker::on_job_thread(work).unwrap_or(Err(failed(events::SyncErrorKind::Network)))
}

pub(crate) fn runtime() -> Result<tokio::runtime::Runtime, events::SyncErrorKind> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| events::SyncErrorKind::Network)
}

/// The account's inbox: the folder with the inbox role, otherwise the one
/// named `INBOX` in any case (RFC 9051 §5.1).
fn inbox_of(store: &Store, account: AccountId) -> Result<Option<FolderId>, SyncFailure> {
    stored::inbox_of(store, account).map_err(|_| failed(events::SyncErrorKind::Storage))
}

/// The account's IMAP server and credentials, from the store and the
/// platform's secret store. `extra_root_cert` is only ever set by tests.
fn imap_login(
    store: &Store,
    account: AccountId,
    extra_root_cert: Option<&[u8]>,
) -> Result<ImapLogin, events::SyncErrorKind> {
    // Never for a missing or local-only account (#289), whatever path got
    // here, and before the secret store is asked.
    stored::remote_account(store, account)?;
    let secrets = crate::secrets::secret_store_for_sync(store)?;
    // Outside an async runtime (the connection pool), an OAuth account's
    // token is refreshed here; inside one, the async paths did it first.
    if tokio::runtime::Handle::try_current().is_err() {
        if let Ok(rt) = runtime() {
            let _ = rt.block_on(mailcrane_core::account::credentials::refresh_if_needed(
                store,
                secrets.as_ref(),
                account,
                &[],
                stored::OAUTH_TIMEOUT,
            ));
        }
    }
    stored::imap_login(store, secrets.as_ref(), account, extra_root_cert)
}

/// How long the background check waits for background downloads before
/// returning its notifications.
const BACKGROUND_PREFETCH_WAIT: Duration = Duration::from_secs(30);

/// How to log in to the account's ManageSieve server: the IMAP username
/// and password (RFC 5804 servers normally share them). `None` for an
/// account without a stored password (OAuth), which keeps rules local.
fn sieve_login(
    store: &Store,
    account: AccountId,
    extra_root_cert: Option<&[u8]>,
) -> Option<mailcrane_core::rules::server::SieveLogin> {
    // Never for a local-only account (#289); an unreadable marker counts as
    // local, so nothing connects.
    if store.is_local_account(account).unwrap_or(true) {
        return None;
    }
    let row = store.get_account(account).ok()??;
    let password = crate::secrets::secret_store_for(store)
        .and_then(|s| s.get(&SecretKey::account_password(account.0)))
        .ok()??;
    // Copied straight into the wiping secret, with no plain `String` between (#521).
    let password = std::str::from_utf8(password.expose()).ok()?;
    let domain = row.details.email.rsplit_once('@')?.1.to_ascii_lowercase();
    Some(mailcrane_core::rules::server::SieveLogin {
        username: row.details.username,
        password: mailcrane_core::rules::server::Secret::new(password),
        imap_host: row.details.imap_host,
        email_domain: domain,
        extra_root_cert: extra_root_cert.map(<[u8]>::to_vec),
        port_override: None,
    })
}

mod deadline;
mod folder_admin;
mod import;
mod jmap;
mod pool;
mod prefetch;
mod push;
mod servers;

pub(crate) use jmap::jmap_auth;
pub use pool::CloseReason;
pub(crate) use pool::{ConnectionPool, Retry};
pub use push::{classify_push, PushBody};

/// Passes events on, except `SyncError`: inside a pooled job a failure may
/// still be retried, and the final one is reported by the caller.
pub(crate) struct HoldErrors(pub(crate) ListenerAdapter);

impl EventListener for HoldErrors {
    fn on_event(&self, event: events::CoreEvent) {
        if !matches!(event, events::CoreEvent::SyncError { .. }) {
            self.0.on_event(event);
        }
    }
}

pub(crate) use prefetch::{gate_for, AccountGate, PrefetchJob, PrefetchOnChange, Prefetcher};
pub use prefetch::{BackgroundDownload, DeviceConditions};

#[cfg(test)]
mod gone_tests;
#[cfg(test)]
mod jmap_sign_in_tests;
#[cfg(test)]
mod moved_tests;
#[cfg(test)]
mod no_store_tests;
#[cfg(test)]
mod open_deadline_tests;
#[cfg(test)]
mod outage_tests;
#[cfg(test)]
mod poison_tests;
#[cfg(test)]
mod pool_tests;
#[cfg(test)]
mod prefetch_tests;
#[cfg(test)]
mod push_tests;
#[cfg(test)]
mod refresh_tests;
#[cfg(test)]
mod remove_tests;
#[cfg(test)]
mod search_names_tests;
#[cfg(test)]
mod sent_copy_tests;
#[cfg(test)]
mod servers_changed_tests;
#[cfg(test)]
mod snooze_device_tests;
#[cfg(test)]
mod stack_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod token_gone_tests;
#[cfg(test)]
mod undo_hold_tests;
