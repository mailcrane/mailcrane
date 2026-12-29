//! Syncing a JMAP account (M3-04, RFC 8620 and RFC 8621) into the same
//! store tables IMAP uses, so the rest of the app can't tell them apart.
//!
//! - Mailboxes become folders; `Mailbox/get` refreshes them.
//! - A folder's first sync stores its newest emails (`Email/query`, newest
//!   first, then `Email/get`).
//! - After that, one `Email/changes` call per account brings every synced
//!   folder up to date (RFC 8620 §5.2): created and updated emails are
//!   (re)stored in each folder they're now in and removed from the others;
//!   destroyed ones are removed. `cannotCalculateChanges` starts over.
//! - Bodies are the email's blob, downloaded once (RFC 8620 §6.2).

use super::convert::jmap_header_row;
use super::follow::{same_message, Located};
use super::initial::{save_body, SyncConfig, SyncError};
use crate::events::{AccountId, CoreEvent, EventListener, FolderId};
use crate::folder_admin::{CreatePlan, FolderAdminError, RenamePlan};
use mailcrane_jmap::{Auth, ClientConfig, JmapEmail, JmapError, MailboxRole, Session};
use mailcrane_store::{
    BodyState, Folder, FolderRole, JmapPaging, MessageId, NewFolder, Store, TextState, VirtualRole,
};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// The `Email` data type's state key in the store.
const EMAIL: &str = "Email";
/// The `Mailbox` data type's state key in the store.
const MAILBOX: &str = "Mailbox";
/// Kept in `jmap_state` beside the data types' states: set once the account's mailboxes
/// were refreshed with escaped paths, so [`merged_by_a_slash`] runs on its first refresh
/// after the upgrade only (#1434 review). Never a JMAP data type's name.
const ESCAPED_PATHS: &str = "mailcrane:escaped-paths";
/// Kept in `jmap_state` beside the data types' states: the folders, split by
/// spaces, that were marked synced while the account had no Email state
/// (#1901). The state kept later covers mail that reached them before it,
/// which `Email/changes` then never reports, so each one's next sync queries
/// its newest emails once more ([`JmapSyncer::catch_up_listed`]). Each entry
/// is the folder id, followed, for a folder that held mail when it was listed,
/// by `:` and its [`Store::folder_mark`] then (`id:max_id:max_date`), for the
/// catch-up's gap acknowledgement (#1907 review). A folder leaves it once a
/// catch-up leaves nothing out, or after [`FIRST_SYNC_GIVE_UP`] catch-ups in a
/// row that stored nothing and left an email out or failed with a lasting
/// error (#1912, [`JmapSyncer::settle_catch_up`]). Never a JMAP data type's name.
const CATCH_UP: &str = "mailcrane:catch-up";
/// Kept in `jmap_state` beside the data types' states: the folders whose
/// catch-up ([`CATCH_UP`]) gave up after runs that ended on a lasting error, so
/// it may never have listed their mail from before the Email state, split by
/// spaces, each as `id:when` (Unix seconds). Their stamps stay as they were and
/// `Email/changes` leaves them out, as it does the listed folders, so the
/// colour hides their copies could need age only through
/// [`mailcrane_store::ORPHAN_HIDE_MAX_AGE`]. An entry leaves after that long,
/// when every hide it could keep has aged anyway, or once the folder is
/// stamped (#2522 review). Never a JMAP data type's name.
const GAVE_UP: &str = "mailcrane:catch-up-gave-up";
/// Failed first syncs in a row after which a folder that holds some mail counts as synced (#1347),
/// and catch-ups in a row with no progress after which a folder leaves the catch-up list (#1912).
const FIRST_SYNC_GIVE_UP: u32 = 3;
/// Ids per `Email/get` call.
const GET_BATCH: usize = 50;
/// How many owed rows one sync reads again (#2524): 20 `Email/get` calls of
/// [`GET_BATCH`]. A larger debt is paid across syncs.
const OWED_PER_SYNC: usize = 1_000;
/// Changes asked for per `Email/changes` call.
const MAX_CHANGES: u32 = 256;
/// `Email/changes` pages per sync, so a hostile server can't loop us.
const MAX_CHANGE_PAGES: usize = 200;
/// Deepest mailbox nesting followed when building folder paths.
const MAX_DEPTH: usize = 32;

/// Emails asked for one at a time after a text call's answer went over the
/// response cap (#2139 self-review): the rest of the chunk keeps no state
/// and waits for a later batch, so a server whose answers are all too large
/// costs at most this many more calls per chunk while the account is locked.
const TEXT_ONE_BY_ONE: usize = 4;

/// How many emails whose text answer is over the call cap even at
/// [`mailcrane_jmap::TEXT_VALUE_RETRY_BYTES`] are downloaded whole to index
/// their text, per [`JmapSyncer::text_batch`] (#2454). The others keep no
/// state in the store; the syncer remembers them, and a later batch of its
/// run downloads them with no text call (#3173).
const TEXT_BLOB_FALLBACKS: usize = 4;

/// The most emails a syncer remembers as needing the download for their
/// text ([`JmapSyncer::needs_text_download`], #3173). Its entries come only
/// from the candidates the job passes, so a hostile server marking every
/// email over the cap costs at most this many ids; past it, an email is
/// asked for again as before #3173.
const NEEDS_TEXT_DOWNLOAD_MAX: usize = 4096;

/// The largest email the background job downloads to read its text when
/// its text answer is over the call cap even at
/// [`mailcrane_jmap::TEXT_VALUE_RETRY_BYTES`] (#2454 review). Its own cap,
/// not the body download's [`super::prefetch::PrefetchLimits::max_size`]
/// (1 MiB): an email whose text alone is over the 4 MiB call cap is always
/// over that. The download itself stops at
/// [`mailcrane_jmap::MAX_RESPONSE_BYTES`] (32 MiB).
pub const TEXT_DOWNLOAD_MAX_BYTES: u32 = 16 * 1024 * 1024;

/// Refused downloads in a row after which a prefetch batch stops (#886 review).
const PREFETCH_REFUSALS_STOP: usize = 3;

/// The catch-up list ([`CATCH_UP`]): each folder with its mark when listed.
type CatchUpList = BTreeMap<FolderId, Option<(i64, i64)>>;

/// Each folder's paged floor ([`Store::jmap_paged_floor`]) as far as one
/// batch of [`JmapSync::place`] has read it, so a batch reads it once per
/// folder (#2535 review). A row deleted from a folder takes its entry out.
type Floors = BTreeMap<FolderId, Option<i64>>;

/// Reads [`CATCH_UP`]'s text. An entry it can't read is left out; a bare id
/// (as written before marks, or for a folder listed empty) has no mark.
fn parse_catch_up_list(text: &str) -> CatchUpList {
    text.split(' ')
        .filter_map(|entry| {
            let mut parts = entry.split(':');
            let folder = FolderId(parts.next()?.parse().ok()?);
            let mark = match (parts.next(), parts.next()) {
                (Some(id), Some(date)) => Some((id.parse().ok()?, date.parse().ok()?)),
                _ => None,
            };
            Some((folder, mark))
        })
        .collect()
}

fn format_catch_up_list(list: &CatchUpList) -> String {
    list.iter()
        .map(|(folder, mark)| match mark {
            Some((id, date)) => format!("{}:{id}:{date}", folder.0),
            None => folder.0.to_string(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether a failed request says something lasting about what was asked, not
/// that the server is busy or out of reach: a 500 or a refused or malformed
/// call, not a lost connection, 408, 425, 429, 502, 503 or 504, nor the method
/// errors `serverUnavailable`, `serverFail` and `rateLimit` (RFC 8620 §3.6.2).
/// An account the server refuses (401, 403) says nothing about a batch either.
fn is_lasting(error: &JmapError) -> bool {
    match error {
        JmapError::Http(status) => (500..600).contains(status) && !matches!(status, 502..=504),
        JmapError::Method(kind) => !matches!(
            kind.as_str(),
            "serverUnavailable" | "serverFail" | "serverPartialFail" | "rateLimit"
        ),
        JmapError::TooLarge | JmapError::Malformed | JmapError::BlobForbidden => true,
        _ => false,
    }
}

/// Whether a lasting failure is about the account or the method rather than the
/// folder's emails (RFC 8620 §3.6.2): a catch-up reports it, as it does a
/// refused sign-in, rather than counting it (#1912 self-review).
fn about_the_account(error: &JmapError) -> bool {
    matches!(
        error,
        JmapError::Method(kind) if matches!(
            kind.as_str(),
            "accountNotFound"
                | "accountNotSupportedByMethod"
                | "accountReadOnly"
                | "forbidden"
                | "unknownMethod"
        )
    )
}

/// What a fetch stored, and how many emails it left out because the server
/// kept failing on them with a lasting error (#1912). A count, never a list,
/// so a server failing on thousands of ids costs no memory.
#[derive(Clone, Copy, Debug, Default)]
struct Stored {
    stored: usize,
    left_out: usize,
}

impl Stored {
    fn add(self, other: Self) -> Self {
        Self {
            stored: self.stored.saturating_add(other.stored),
            left_out: self.left_out.saturating_add(other.left_out),
        }
    }
}

/// A fetch that failed after storing some emails: the error, and what the
/// batches before it stored (#1934). A catch-up measures its progress from
/// `stored`, not from the folder's row count, which a local delete or move
/// during the run can hide and another path's `Email/changes` can inflate.
/// Any error converts to it with nothing stored, so `?` works on calls that
/// store nothing.
#[derive(Debug)]
struct Cut {
    stored: Stored,
    error: SyncError,
}

impl<E: Into<SyncError>> From<E> for Cut {
    fn from(error: E) -> Self {
        Self {
            stored: Stored::default(),
            error: error.into(),
        }
    }
}

/// Syncs one JMAP account over its session.
pub struct JmapSyncer<'a> {
    store: &'a Store,
    listener: &'a dyn EventListener,
    account: AccountId,
    session: Session,
    auth: Auth,
    config: ClientConfig,
    sync: SyncConfig,
    /// The identities were refreshed in this syncer's job: one
    /// `Identity/changes` per sync, not one per step (#1661).
    identities_refreshed: bool,
    /// Emails, with the email id each row held, whose text answer was over
    /// the call cap even at [`mailcrane_jmap::TEXT_VALUE_RETRY_BYTES`] and
    /// that a text batch left for a later one past its download slots
    /// ([`TEXT_BLOB_FALLBACKS`]): a later batch of this syncer's run sends
    /// them straight to the download, with no text `Email/get` (#3173). Not
    /// stored: a new syncer asks again from scratch.
    needs_text_download: HashMap<MessageId, String>,
}

/// How one email's text went through the download path of a text batch
/// (#2454, #3173).
enum TextDownload {
    /// Indexed with this text, snippet and state.
    Read(String, String, TextState),
    /// Left for a later batch: no slot was free, or the hook ended the batch.
    Deferred,
    /// Refused, or failed for now: no state, and only this run skips it.
    Skipped,
}

/// The download slots of one text batch: downloads done to read an email's
/// text, and whether the hook ended the batch while they ran.
#[derive(Default)]
struct DownloadSlots {
    used: usize,
    hook_stopped: bool,
}

impl<'a> JmapSyncer<'a> {
    /// The store, for an import into this account (#3026).
    pub(crate) fn import_store(&self) -> &'a Store {
        self.store
    }

    /// The session, credentials and client settings, for an import's
    /// uploads (#3026).
    pub(crate) fn import_parts(&self) -> (&Session, &Auth, &ClientConfig) {
        (&self.session, &self.auth, &self.config)
    }

    /// Fetches the session (RFC 8620 §2) and returns a syncer for it.
    pub async fn connect(
        store: &'a Store,
        listener: &'a dyn EventListener,
        account: AccountId,
        session_url: &str,
        auth: Auth,
        config: ClientConfig,
        sync: SyncConfig,
    ) -> Result<JmapSyncer<'a>, SyncError> {
        let session = mailcrane_jmap::discover(session_url, &auth, &config).await?;
        Ok(Self {
            store,
            listener,
            account,
            session,
            auth,
            config,
            sync,
            identities_refreshed: false,
            needs_text_download: HashMap::new(),
        })
    }

    /// Creates the planned folder as a mailbox (M4-26), then stores it the
    /// way [`JmapSyncer::refresh_mailboxes`] would: the path as its remote
    /// name, its own name to show, and the mailbox id. `parent` is the
    /// folder it goes under. Nothing is stored if the server refuses.
    pub async fn create_folder(
        &mut self,
        plan: &CreatePlan,
        parent: Option<FolderId>,
    ) -> Result<FolderId, FolderAdminError> {
        let parent_mailbox = match parent {
            Some(p) => Some(self.mailbox_of(p)?),
            None => None,
        };
        // The path's segments are escaped (#1434); the server gets the name.
        let name = unescape_segment(leaf(&plan.remote_name));
        let id = mailcrane_jmap::create_mailbox(
            &self.session,
            &self.auth,
            &self.config,
            &name,
            parent_mailbox.as_deref(),
        )
        .await?;
        let folder = self.store.upsert_folder(&NewFolder {
            account_id: self.account,
            remote_name: plan.remote_name.clone(),
            display_name: name.into_owned(),
            delimiter: Some("/".into()),
            role: None,
            uidvalidity: None,
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })?;
        self.store.set_jmap_mailbox(folder, &id)?;
        Ok(folder)
    }

    /// Renames or moves `folder` as planned (M4-26): one `Mailbox/set`
    /// update of its name and parent, then the stored paths of it and its
    /// subfolders. Nothing is stored if the server refuses.
    pub async fn rename_folder(
        &mut self,
        folder: FolderId,
        plan: &RenamePlan,
    ) -> Result<(), FolderAdminError> {
        if plan.is_noop() {
            return Ok(());
        }
        let mailbox = self.mailbox_of(folder)?;
        let parent_mailbox = match plan.new_remote.rsplit_once('/') {
            Some((parent_path, _)) => {
                let parent = self
                    .store
                    .list_folders(self.account)?
                    .into_iter()
                    .find(|f| f.details.remote_name == parent_path)
                    .ok_or(FolderAdminError::NotFound)?;
                Some(self.mailbox_of(parent.id)?)
            }
            None => None,
        };
        mailcrane_jmap::update_mailbox(
            &self.session,
            &self.auth,
            &self.config,
            &mailbox,
            &unescape_segment(leaf(&plan.new_remote)),
            parent_mailbox.as_deref(),
        )
        .await?;
        // JMAP folders show their own name, not the path (#1434: unescaped).
        let rows: Vec<_> = plan
            .rows
            .iter()
            .map(|(id, remote, _)| {
                (
                    *id,
                    remote.clone(),
                    unescape_segment(leaf(remote)).into_owned(),
                )
            })
            .collect();
        self.store.rename_folders(&rows)?;
        Ok(())
    }

    /// Destroys the folder's mailbox (M4-26). The server refuses one that
    /// still holds emails (`HasMessages`); only then is it removed here.
    pub async fn delete_folder(&mut self, folder: &Folder) -> Result<(), FolderAdminError> {
        let mailbox = self.mailbox_of(folder.id)?;
        mailcrane_jmap::destroy_mailbox(&self.session, &self.auth, &self.config, &mailbox).await?;
        let dropped = self
            .store
            .delete_folder_reporting(folder.id)?
            .unwrap_or_default();
        // Moves queued into it are undone and reported (#1430).
        crate::actions::report_moves_dropped(self.listener, self.account, dropped);
        Ok(())
    }

    fn mailbox_of(&self, folder: FolderId) -> Result<String, FolderAdminError> {
        self.store
            .jmap_mailbox(folder)?
            .ok_or(FolderAdminError::NotFound)
    }

    /// Lists the account's mailboxes and saves them as folders, keeping each
    /// folder's sync state, then brings the identities up to date (#1661).
    /// Returns the inbox, if there is one.
    pub async fn refresh_mailboxes(&mut self) -> Result<Option<FolderId>, SyncError> {
        let result = self.refresh_inner().await;
        let result = self.report(result)?;
        // Never fails mail sync: compose keeps the identities it has.
        if let Err(error) = self.refresh_identities().await {
            tracing::warn!(kind = ?error.kind(), "JMAP identities not refreshed");
        }
        Ok(result)
    }

    /// Brings the stored identities (RFC 8621 §6) up to date (#1661): the
    /// changes since the stored state (RFC 8620 §5.2), or the whole list
    /// when there is none or the server can't say. A push naming `Identity`
    /// leads here through the inbox sync it wakes. A session without the
    /// submission capability can't send, so the account keeps none.
    pub async fn refresh_identities(&mut self) -> Result<(), SyncError> {
        self.identities_refreshed = true;
        if !self.session.submission {
            self.store.clear_jmap_identities(self.account)?;
            return Ok(());
        }
        let since = self.store.jmap_identity_state(self.account)?;
        let update = mailcrane_jmap::refresh_identities(
            &self.session,
            &self.auth,
            &self.config,
            since.as_deref(),
        )
        .await?;
        let state = update.state().to_owned();
        // Only changes can be skipped by state: a whole list is always
        // applied, since a server that gives no state (stored as "") would
        // otherwise never update it (#1680 review).
        let changes = matches!(update, mailcrane_jmap::IdentityUpdate::Changes { .. });
        if changes && since.as_deref() == Some(state.as_str()) {
            return Ok(());
        }
        let change = match update {
            mailcrane_jmap::IdentityUpdate::Full(list) => mailcrane_store::IdentityChange::Full(
                list.list.into_iter().map(stored_identity).collect(),
            ),
            mailcrane_jmap::IdentityUpdate::Changes {
                changed, destroyed, ..
            } => mailcrane_store::IdentityChange::Changes {
                changed: changed.into_iter().map(stored_identity).collect(),
                destroyed,
            },
        };
        // False for an account removed meanwhile: nothing was written.
        self.store
            .apply_jmap_identities(self.account, &change, &state)?;
        Ok(())
    }

    /// Brings the folder up to date: the account's changes since the last
    /// sync, and the newest emails if the folder was never synced or the
    /// account has no Email state yet (#1901). Returns how many rows were
    /// stored or changed.
    pub async fn sync_folder(&mut self, folder: FolderId) -> Result<usize, SyncError> {
        let result = self.sync_inner(folder).await;
        let stored = self.report(result)?;
        // A push (an `Identity` change among them) and the periodic check
        // sync the inbox, so its sync follows the identities too (#1661):
        // one `Identity/changes` call. Never fails mail sync.
        let is_inbox = self
            .store
            .get_folder(folder)
            .ok()
            .flatten()
            .is_some_and(|f| f.details.role == Some(FolderRole::Inbox));
        if is_inbox && !self.identities_refreshed {
            if let Err(error) = self.refresh_identities().await {
                tracing::warn!(kind = ?error.kind(), "JMAP identities not refreshed");
            }
        }
        Ok(stored)
    }

    /// Stores up to `count` emails older than the ones the folder has.
    /// Returns how many the server listed, so 0 only at the folder's end:
    /// one that left the folder meanwhile isn't stored, but counts.
    pub async fn load_older(&mut self, folder: FolderId, count: usize) -> Result<usize, SyncError> {
        let result = self.older_inner(folder, count).await;
        self.report(result)
    }

    /// Downloads the message once and keeps it for offline reading. JMAP
    /// downloads never change `$seen`.
    pub async fn fetch_body(&mut self, message: MessageId) -> Result<(), SyncError> {
        let result = self.body_inner(message).await;
        self.report(result)
    }

    /// Downloads one batch of bodies ahead of time (M4-25) and saves each
    /// one; see [`super::prefetch`]. Blob downloads never change `$seen`.
    /// An email the server no longer has, or one over `max_size` bytes, is
    /// left as it was. Sends no events: the caller reports the batch.
    pub async fn prefetch_batch(
        &mut self,
        batch: &[super::prefetch::Candidate],
        max_size: u32,
    ) -> Result<super::prefetch::BatchOutcome, SyncError> {
        let limit = usize::try_from(max_size).unwrap_or(usize::MAX);
        let mut outcome = super::prefetch::BatchOutcome {
            saved: 0,
            tried: batch.iter().map(|c| c.id).collect(),
        };
        // Refusals in a row: a server refusing every download stops the batch
        // and is reported once, rather than asked for each message (#886 review).
        let mut refused_in_a_row = 0usize;
        for candidate in batch {
            let Some(row) = self.store.jmap_row(candidate.id)? else {
                continue;
            };
            let raw = match mailcrane_jmap::download_blob(
                &self.session,
                &self.auth,
                &self.config,
                &row.blob_id,
            )
            .await
            {
                Ok(raw) => raw,
                Err(JmapError::Http(404)) => continue,
                // Refused for this message (#814): try the next, up to a few.
                Err(JmapError::BlobForbidden) => {
                    refused_in_a_row = refused_in_a_row.saturating_add(1);
                    if refused_in_a_row >= PREFETCH_REFUSALS_STOP {
                        return Err(JmapError::BlobForbidden.into());
                    }
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            refused_in_a_row = 0;
            if raw.len() > limit {
                continue;
            }
            let identity = mailcrane_store::RowIdentity::Jmap {
                account: self.account,
                email_id: &row.email_id,
            };
            match save_body(self.store, candidate.id, Some(identity), &raw) {
                Ok(()) => outcome.saved = outcome.saved.saturating_add(1),
                Err(SyncError::UnknownMessage) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(outcome)
    }

    /// Indexes one batch's text without downloading the emails (#2052; see
    /// [`super::text_index`]): `Email/get` with the `textBody` values, at
    /// most [`mailcrane_jmap::TEXT_VALUE_MAX_BYTES`] of each, in calls of at
    /// most the server's `maxObjectsInGet` and [`mailcrane_jmap::TEXT_BATCH`]. Each row is written only while
    /// it still holds that email (#503) and has no downloaded body. Every
    /// row asked for gets a state, so none is asked for again: one the
    /// server doesn't return, or whose answer alone is over the response
    /// cap, has no text to index. After an answer over the cap or a lasting
    /// error only the first few of its call are asked for again
    /// ([`TEXT_ONE_BY_ONE`]); the others keep no state and aren't counted as
    /// tried, so a later batch asks for them. An email that fails alone with
    /// a lasting error has no text once the server answered about another
    /// email of the batch; otherwise it keeps no state and only this run
    /// skips it (#2156 review). [`TEXT_ONE_BY_ONE`] such failures with no
    /// answer are the server's: the error is returned. When a call fails for
    /// now nothing more is written, and the rest stay for a later run. Sends
    /// no events. An email whose text is read from its download (#2454) may
    /// be of any size up to [`mailcrane_jmap::MAX_RESPONSE_BYTES`]; the
    /// background job passes the user's limit to [`Self::text_batch_between`].
    pub async fn text_batch(
        &mut self,
        batch: &[super::prefetch::Candidate],
    ) -> Result<super::prefetch::BatchOutcome, SyncError> {
        self.text_batch_between(batch, u32::MAX, &mut async || true)
            .await
    }

    /// [`Self::text_batch`] with a hook run before every `Email/get` after
    /// the first (#2458): the caller may let others take what it holds
    /// between two calls (the account's write lock, for the background
    /// download), and answers `false` to end the batch there. What was read
    /// before is written, the emails not asked for keep no state and aren't
    /// counted as tried, and no error is reported. The batch's calls share
    /// one kept connection ([`mailcrane_jmap::JmapConn`]), dropped when it
    /// ends. The hook must hold again what it released when it returns,
    /// whatever it answers, so the rows are written under it. An email over
    /// `max_size` bytes ([`TEXT_DOWNLOAD_MAX_BYTES`] for the background job)
    /// is never downloaded for its text: it has no text, as before #2454.
    /// An email an earlier batch of this syncer left past its download slots
    /// goes straight to the download, ahead of the text calls (#3173).
    pub async fn text_batch_between(
        &mut self,
        batch: &[super::prefetch::Candidate],
        max_size: u32,
        between: &mut impl AsyncFnMut() -> bool,
    ) -> Result<super::prefetch::BatchOutcome, SyncError> {
        let conn = mailcrane_jmap::JmapConn::new();
        let mut outcome = super::prefetch::BatchOutcome {
            saved: 0,
            tried: batch.iter().map(|c| c.id).collect(),
        };
        let mut rows: Vec<(MessageId, String)> = Vec::new();
        // Emails an earlier batch of this run found need the download for
        // their text (#3173): they go straight to it, with no text call.
        let mut known: Vec<(MessageId, String)> = Vec::new();
        for candidate in batch {
            let Some(row) = self.store.jmap_row(candidate.id)? else {
                // The row is gone: nothing to remember it by.
                self.needs_text_download.remove(&candidate.id);
                continue;
            };
            match self.needs_text_download.get(&candidate.id) {
                Some(email_id) if *email_id == row.email_id => {
                    known.push((candidate.id, row.email_id));
                }
                // Row ids are reused (#517): another email now holds it.
                Some(_) => {
                    self.needs_text_download.remove(&candidate.id);
                    rows.push((candidate.id, row.email_id));
                }
                None => rows.push((candidate.id, row.email_id)),
            }
        }
        let mut unasked: HashSet<MessageId> = HashSet::new();
        // Emails that failed alone with a lasting error: those the server
        // answered about another email after, so the fault is theirs; those
        // with no answer since, which may be the server's; the first error.
        let mut theirs: Vec<(MessageId, String)> = Vec::new();
        let mut in_a_row: Vec<(MessageId, String)> = Vec::new();
        let mut fault: Option<JmapError> = None;
        let size = self.text_get_batch().max(1);
        let mut slots = DownloadSlots::default();
        for (message, email_id) in &known {
            match self
                .text_by_download(*message, email_id, max_size, &mut slots, &mut *between)
                .await?
            {
                TextDownload::Read(text, snippet, state) => {
                    if self.index_text_of(*message, email_id, &text, &snippet, state)? {
                        outcome.saved = outcome.saved.saturating_add(1);
                    }
                }
                TextDownload::Deferred => {
                    unasked.insert(*message);
                }
                TextDownload::Skipped => {}
            }
        }
        if slots.hook_stopped {
            // Ended by the hook: no text call is made after it.
            unasked.extend(rows.iter().map(|(m, _)| *m));
            rows.clear();
        }
        for (n, chunk) in rows.chunks(size).enumerate() {
            if (n > 0 || !known.is_empty()) && !between().await {
                // Ended by the hook: the rest of the batch isn't asked for.
                unasked.extend(rows.iter().skip(n.saturating_mul(size)).map(|(m, _)| *m));
                break;
            }
            let ids: Vec<String> = chunk.iter().map(|(_, e)| e.clone()).collect();
            let reply = self.text_bodies(&conn, &ids, &mut *between).await?;
            if let Some(e) = reply.fault {
                fault.get_or_insert(e);
            }
            let failed: Vec<(MessageId, String)> = chunk
                .iter()
                .filter(|(_, e)| reply.failed.contains(e))
                .cloned()
                .collect();
            let (before, after) = failed.split_at(reply.followed.min(failed.len()));
            if reply.answered {
                theirs.append(&mut in_a_row);
            }
            theirs.extend_from_slice(before);
            in_a_row.extend_from_slice(after);
            // A few failures with no answer between: the server's fault, not
            // the emails' (#2139 follow-up, #2156 self-review). Nothing more
            // is written; the rest stay for a later run.
            if in_a_row.len() >= TEXT_ONE_BY_ONE {
                return Err(fault.unwrap_or(JmapError::Malformed).into());
            }
            unasked.extend(
                chunk
                    .get(reply.asked..)
                    .unwrap_or_default()
                    .iter()
                    .map(|(m, _)| *m),
            );
            for (message, email_id) in chunk.get(..reply.asked).unwrap_or(chunk) {
                if reply.failed.contains(email_id) {
                    continue;
                }
                let (text, snippet, state) = if reply.needs_download.contains(email_id) {
                    // Over the call cap whatever the size asked for (#2454):
                    // read it from the message, for a few per batch.
                    match self
                        .text_by_download(*message, email_id, max_size, &mut slots, &mut *between)
                        .await?
                    {
                        TextDownload::Read(text, snippet, state) => (text, snippet, state),
                        TextDownload::Deferred => {
                            unasked.insert(*message);
                            continue;
                        }
                        TextDownload::Skipped => continue,
                    }
                } else {
                    reply
                        .texts
                        .iter()
                        .find(|t| t.id == *email_id)
                        .map(super::text_index::jmap_text)
                        .unwrap_or((String::new(), String::new(), TextState::NoText))
                };
                if self.index_text_of(*message, email_id, &text, &snippet, state)? {
                    outcome.saved = outcome.saved.saturating_add(1);
                }
            }
            // A failure for now, or about the account, after some of the
            // chunk was read: what was read is kept, and the batch ends there
            // (#2156 self-review), so a rate limit or a rejected password is
            // reported rather than asked again.
            if let Some(e) = reply.stopped {
                return Err(e.into());
            }
            if slots.hook_stopped {
                unasked.extend(
                    rows.iter()
                        .skip(n.saturating_add(1).saturating_mul(size))
                        .map(|(m, _)| *m),
                );
                break;
            }
        }
        // A failed email the server answered about another email after has
        // no text to index: the fault is that email's. One with no answer
        // since keeps no state and is skipped for the rest of the run only,
        // so a later run asks for it again (#2156 review).
        for (message, email_id) in &theirs {
            let identity = mailcrane_store::RowIdentity::Jmap {
                account: self.account,
                email_id,
            };
            if self
                .store
                .index_text_part_for(*message, identity, "", "", TextState::NoText)?
            {
                outcome.saved = outcome.saved.saturating_add(1);
            }
        }
        // Not asked for: neither skipped for the rest of the run nor counted
        // against its cap (#2139 follow-up). Each batch asks for at least one.
        outcome.tried.retain(|id| !unasked.contains(id));
        Ok(outcome)
    }

    /// Writes the text of `message` while its row still holds `email_id`
    /// (#503): whether it was written.
    fn index_text_of(
        &self,
        message: MessageId,
        email_id: &str,
        text: &str,
        snippet: &str,
        state: TextState,
    ) -> Result<bool, SyncError> {
        let identity = mailcrane_store::RowIdentity::Jmap {
            account: self.account,
            email_id,
        };
        Ok(self
            .store
            .index_text_part_for(message, identity, text, snippet, state)?)
    }

    /// The download path of a text batch for `message`, whose text answer is
    /// over the call cap whatever the size asked for (#2454). One over
    /// `max_size` isn't downloaded and has no text, as before #2454. At most
    /// [`TEXT_BLOB_FALLBACKS`] are downloaded per batch, each after the hook;
    /// one left for a later batch is remembered in
    /// [`Self::needs_text_download`], so that batch sends it straight here
    /// (#3173). One read, or skipped for the run, is forgotten.
    async fn text_by_download(
        &mut self,
        message: MessageId,
        email_id: &str,
        max_size: u32,
        slots: &mut DownloadSlots,
        between: &mut impl AsyncFnMut() -> bool,
    ) -> Result<TextDownload, SyncError> {
        let over_size = self
            .store
            .get_message_header(message)?
            .is_some_and(|h| h.details.size > i64::from(max_size));
        if over_size {
            self.needs_text_download.remove(&message);
            return Ok(TextDownload::Read(
                String::new(),
                String::new(),
                TextState::NoText,
            ));
        }
        if !slots.hook_stopped && slots.used < TEXT_BLOB_FALLBACKS && !between().await {
            slots.hook_stopped = true;
        }
        if slots.hook_stopped || slots.used >= TEXT_BLOB_FALLBACKS {
            if self.needs_text_download.len() < NEEDS_TEXT_DOWNLOAD_MAX
                || self.needs_text_download.contains_key(&message)
            {
                self.needs_text_download
                    .insert(message, email_id.to_owned());
            }
            return Ok(TextDownload::Deferred);
        }
        let read = self.text_from_download(message, max_size).await;
        // Read, skipped for the run or an error for the batch: in each case
        // the next ask for it starts from scratch, as before #3173.
        self.needs_text_download.remove(&message);
        match read? {
            Some(read) => {
                slots.used = slots.used.saturating_add(1);
                Ok(TextDownload::Read(read.0, read.1, read.2))
            }
            // Refused, or failed for now, for this email: no state, and only
            // this run skips it. It doesn't use a slot, but ends the
            // downloads of the batch (#2454 review).
            None => {
                slots.used = TEXT_BLOB_FALLBACKS;
                Ok(TextDownload::Skipped)
            }
        }
    }

    /// The text, snippet and state of `message`, read from its downloaded
    /// message (#2454), as [`Self::prefetch_batch`] downloads it, but not
    /// stored. An email the server no longer has, one over the download cap
    /// ([`mailcrane_jmap::MAX_RESPONSE_BYTES`]) and one with no readable
    /// text have no text, as has one that turns out over `max_size` bytes
    /// once downloaded (the caller leaves out those the store already knows
    /// are). `None` when the server refuses this one download, or it fails
    /// for now (a timeout, a lost connection, a 408, 425 or 502 to 504):
    /// that email is skipped for this run, not the batch ended (#2454
    /// review). A refused account, a rate limit or a TLS failure is still
    /// reported.
    async fn text_from_download(
        &self,
        message: MessageId,
        max_size: u32,
    ) -> Result<Option<(String, String, TextState)>, SyncError> {
        let none = || Some((String::new(), String::new(), TextState::NoText));
        let Some(row) = self.store.jmap_row(message)? else {
            return Ok(none());
        };
        let limit = usize::try_from(max_size).unwrap_or(usize::MAX);
        match mailcrane_jmap::download_blob(&self.session, &self.auth, &self.config, &row.blob_id)
            .await
        {
            Ok(raw) if raw.len() > limit => Ok(none()),
            Ok(raw) => Ok(Some(super::text_index::raw_text(&raw))),
            Err(JmapError::Http(404) | JmapError::TooLarge) => Ok(none()),
            Err(JmapError::BlobForbidden) => Ok(None),
            // A lasting failure of this one download is this email's, not
            // the batch's: no state, and only this run skips it.
            Err(e) if is_lasting(&e) && !about_the_account(&e) => Ok(None),
            // A passing failure of this one download: skipped for this run
            // too, so a large email whose download keeps timing out on a slow
            // link doesn't stop the text of the rest of the inbox.
            Err(
                JmapError::Network | JmapError::Timeout | JmapError::Http(408 | 425 | 502..=504),
            ) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// [`mailcrane_jmap::get_text_bodies_on`] for `ids`, over `conn`. See
    /// [`text_bodies_between`].
    async fn text_bodies(
        &self,
        conn: &mailcrane_jmap::JmapConn,
        ids: &[String],
        between: &mut impl AsyncFnMut() -> bool,
    ) -> Result<TextReply, JmapError> {
        let (session, auth, config) = (&self.session, &self.auth, &self.config);
        text_bodies_between(
            ids,
            |ids| mailcrane_jmap::get_text_bodies_on(conn, session, auth, config, ids),
            |ids| {
                mailcrane_jmap::get_text_bodies_capped_on(
                    conn,
                    session,
                    auth,
                    config,
                    ids,
                    mailcrane_jmap::TEXT_VALUE_RETRY_BYTES,
                )
            },
            between,
        )
        .await
    }

    /// Runs the account's block list (#3017) on new inbox mail, then sends
    /// the moves it queued. Never fails: a failure leaves the mail for the
    /// next sync, and its notification waits for that.
    pub async fn run_block_list(&mut self, now: i64) {
        match crate::rules::apply_block_list(self.store, self.account, now, self.listener) {
            Ok(report) if report.blocked > 0 => {
                if self.replay_actions(now).await.is_err() {
                    tracing::warn!("the block list's moves were not sent");
                }
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "the block list did not run"),
        }
    }

    /// Carries the account's queued message actions out on the server,
    /// oldest first (RFC 8621 §4.6 `Email/set`): read and flag states as
    /// keywords, moves as `mailboxIds`, deletion for good as `destroy`. Stops
    /// at the first that fails for now; one the server refuses is undone
    /// locally. Errors only for a local database failure, like IMAP replay.
    pub async fn replay_actions(
        &mut self,
        now: i64,
    ) -> Result<crate::actions::ReplayReport, SyncError> {
        use crate::actions::{backoff_secs, ReplayReport};
        use mailcrane_jmap::EmailAction;
        use mailcrane_store::OpKind;
        let ops = self.store.pending_ops(self.account)?;
        let mut report = ReplayReport::default();
        for (index, op) in ops.iter().enumerate() {
            if op.next_attempt_at > now {
                report.remaining = ops.len().saturating_sub(index);
                break;
            }
            // Claimed before it is sent, as on IMAP (#655): undone meanwhile,
            // nothing to send; otherwise its messages as they are now.
            let Some(messages) = self.store.claim_op(op.id, op.attempts)? else {
                continue;
            };
            let op = &mailcrane_store::PendingOp {
                messages,
                ..op.clone()
            };
            // Each local row with its JMAP email, so a refusal per email can be
            // undone per message.
            let mut rows: Vec<(String, MessageId)> = Vec::new();
            for m in &op.messages {
                // Only while the row is still that message: in the action's
                // folder with its UID. Row ids are reused once a row is
                // deleted, so it could be another email now (#517).
                let same = self
                    .store
                    .get_message_header(m.message_id)?
                    .is_some_and(|h| h.details.folder_id == op.folder_id && h.details.uid == m.uid);
                if !same {
                    continue;
                }
                if let Some(row) = self.store.jmap_row(m.message_id)? {
                    rows.push((row.email_id, m.message_id));
                }
            }
            let ids: Vec<String> = rows.iter().map(|(e, _)| e.clone()).collect();
            let action = match op.kind {
                OpKind::MarkRead => Some(EmailAction::Keyword {
                    keyword: "$seen".into(),
                    on: true,
                }),
                OpKind::MarkUnread => Some(EmailAction::Keyword {
                    keyword: "$seen".into(),
                    on: false,
                }),
                OpKind::Flag => Some(EmailAction::Keyword {
                    keyword: "$flagged".into(),
                    on: true,
                }),
                // `keywords/$labelN`: true or null (#262; RFC 8621 §4.1.1).
                OpKind::AddKeyword(label) => Some(EmailAction::Keyword {
                    keyword: label.keyword().into(),
                    on: true,
                }),
                OpKind::RemoveKeyword(label) => Some(EmailAction::Keyword {
                    keyword: label.keyword().into(),
                    on: false,
                }),
                // `keywords/$mdnsent` (#264; RFC 8621 §4.1.1 lists it, lower
                // case, among the IMAP keywords JMAP carries).
                OpKind::MarkMdnSent => Some(EmailAction::Keyword {
                    keyword: mailcrane_store::MDN_SENT.to_ascii_lowercase(),
                    on: true,
                }),
                OpKind::Unflag => Some(EmailAction::Keyword {
                    keyword: "$flagged".into(),
                    on: false,
                }),
                OpKind::Expunge => Some(EmailAction::Destroy),
                // Queued only for an IMAP move's steps (#1435): a JMAP move
                // is one `Email/set`. Dropped below, unreported.
                OpKind::Undelete => {
                    tracing::warn!(op = op.id.0, "undelete queued on a JMAP account; dropped");
                    None
                }
                OpKind::Move => {
                    let from = self.store.jmap_mailbox(op.folder_id)?;
                    let to = match op.dest_folder_id {
                        Some(dest) => self.store.jmap_mailbox(dest)?,
                        None => None,
                    };
                    from.zip(to)
                        .map(|(from, to)| EmailAction::Move { from, to })
                }
            };
            let expunged = matches!(op.kind, OpKind::Move | OpKind::Expunge);
            // Ok((refused messages, unanswered emails)) when the server changed
            // at least some of them.
            type Answer = (Vec<MessageId>, Vec<String>);
            let result: Result<Answer, Option<JmapError>> = match &action {
                // The rows are gone locally (a sync removed them): nothing to do.
                _ if ids.is_empty() => Ok((Vec::new(), Vec::new())),
                None => Err(None),
                Some(action) => {
                    match mailcrane_jmap::apply(
                        &self.session,
                        &self.auth,
                        &self.config,
                        &ids,
                        action,
                    )
                    .await
                    {
                        Ok(outcome) => {
                            // Already gone counts as done (a destroy repeated after a lost
                            // reply); anything else refused is undone for those emails only.
                            // Their server state never changed, so Email/changes would never
                            // correct an optimistic local change on them.
                            let refused: Vec<MessageId> = rows
                                .iter()
                                .filter(|(email, _)| {
                                    outcome
                                        .failed
                                        .iter()
                                        .any(|(id, kind)| id == email && kind != "notFound")
                                })
                                .map(|(_, m)| *m)
                                .collect();
                            // RFC 8620 §5.3: every id must be answered, as done
                            // or not. One left out of both is unconfirmed: its
                            // server state is fetched below and applied, never
                            // guessed (#448).
                            let unanswered: Vec<String> = ids
                                .iter()
                                .filter(|id| {
                                    !outcome.done.contains(id)
                                        && !outcome.failed.iter().any(|(f, _)| f == *id)
                                })
                                .cloned()
                                .collect();
                            if !refused.is_empty() && refused.len() == rows.len() {
                                Err(None)
                            } else {
                                Ok((refused, unanswered))
                            }
                        }
                        Err(e) => Err(Some(e)),
                    }
                }
            };
            // The server state of unanswered emails, fetched before the op is
            // completed: a dropped connection here defers the op (its set or
            // destroy can be repeated safely); a refusal undoes the change for
            // those emails, since it can't be confirmed.
            //
            // An email with a later queued op is still fetched and checked,
            // so this op is never counted done for it unconfirmed (that
            // would be #448 again). Only the server's state isn't applied
            // to it, so the later op's local result survives until its own
            // replay settles it (lead's decision on #451).
            // The queue as it is now, not as `pending_ops` read it: a later op
            // undone meanwhile no longer counts, and one queued since does
            // (#875 review).
            let later: Vec<MessageId> = self
                .store
                .pending_ops(self.account)?
                .into_iter()
                .filter(|o| o.id.0 > op.id.0)
                .flat_map(|o| o.messages.into_iter().map(|m| m.message_id))
                .collect();
            let later_op = |email: &String| {
                rows.iter()
                    .filter(|(e, _)| e == email)
                    .any(|(_, m)| later.contains(m))
            };
            let result = match result {
                Ok((mut refused, unanswered)) if !unanswered.is_empty() => {
                    tracing::warn!(
                        unanswered = unanswered.len(),
                        "JMAP server left emails out of its Email/set reply; reconciling"
                    );
                    match self.get_in_batches(&unanswered).await {
                        Ok(fetched) => Ok((refused, Some((unanswered, fetched)))),
                        Err(e) if transient(&e) => Err(Some(e)),
                        Err(_) => {
                            refused.extend(
                                rows.iter()
                                    .filter(|(email, _)| unanswered.contains(email))
                                    .map(|(_, m)| *m),
                            );
                            // Nothing confirmed at all: the whole op failed.
                            if refused.len() == rows.len() {
                                Err(None)
                            } else {
                                Ok((refused, None))
                            }
                        }
                    }
                }
                Ok((refused, _)) => Ok((refused, None)),
                Err(e) => Err(e),
            };
            match result {
                Ok((mut refused, reconcile)) => {
                    // One op counts as failed at most once in the report.
                    let mut counted_failed = false;
                    // Unconfirmed emails first go back to how they were here
                    // (detached from the op, so completing it can't delete
                    // them), then take the server's state, as Email/changes
                    // would give it. Only then is the op completed. A local
                    // database failure at any point leaves the email shown,
                    // never lost (lead's decision on #451).
                    if let Some((
                        unanswered,
                        Fetched {
                            emails, too_large, ..
                        },
                    )) = &reconcile
                    {
                        let later: Vec<&String> =
                            unanswered.iter().filter(|e| later_op(e)).collect();
                        let is_applied = |email: &String| {
                            action
                                .as_ref()
                                .is_some_and(|a| applied(a, emails.iter().find(|e| &e.id == email)))
                        };
                        // An email with a later op stays in this op only when
                        // the server's state confirms the change; otherwise
                        // this op's change is undone for it too.
                        let unconfirmed: Vec<MessageId> = rows
                            .iter()
                            .filter(|(email, _)| {
                                unanswered.contains(email)
                                    && (!later.contains(&email) || !is_applied(email))
                            })
                            .map(|(_, m)| *m)
                            .collect();
                        self.store.fail_op_messages(op.id, &unconfirmed)?;
                        let mut changed: BTreeSet<FolderId> = BTreeSet::new();
                        for id in unanswered
                            .iter()
                            .filter(|id| !later.contains(id) && !too_large.contains(id))
                        {
                            if !emails.iter().any(|e| &e.id == id) {
                                for row in self.store.jmap_rows(self.account, id)? {
                                    changed.insert(row.folder_id);
                                    self.store.delete_message_rows(&[row.message_id])?;
                                }
                            }
                        }
                        // A re-read, not a step of the Email state: a hold here changes nothing saved.
                        let mut held = Vec::new();
                        let mut floors = Floors::new();
                        for e in emails.iter().filter(|e| !later.contains(&&e.id)) {
                            self.place(e, false, &mut floors, &mut changed, &mut held)?;
                        }
                        changed.insert(op.folder_id);
                        for folder in changed {
                            self.listener
                                .on_event(CoreEvent::MessagesChanged { folder_id: folder });
                        }
                        // The ones the server didn't change are a refusal the
                        // user should hear about, like any other.
                        {
                            let not_applied: Vec<MessageId> = rows
                                .iter()
                                .filter(|(email, _)| {
                                    unanswered.contains(email) && !is_applied(email)
                                })
                                .map(|(_, m)| *m)
                                .collect();
                            if !not_applied.is_empty() {
                                tracing::warn!(
                                    not_applied = not_applied.len(),
                                    "JMAP server didn't apply a change it left out of its reply"
                                );
                                report.failed = report.failed.saturating_add(1);
                                counted_failed = true;
                                if let Some(action) = crate::actions::user_action(op.kind) {
                                    self.listener.on_event(CoreEvent::ActionFailed {
                                        account_id: self.account,
                                        action,
                                        message_ids: not_applied,
                                        reason: crate::events::SyncErrorKind::Protocol,
                                    });
                                }
                            }
                        }
                        refused.retain(|m| !unconfirmed.contains(m));
                    }
                    if !refused.is_empty() {
                        let undone = self.store.fail_op_messages(op.id, &refused)?;
                        tracing::warn!(
                            refused = undone.len(),
                            "JMAP server refused part of a message action; undone for those"
                        );
                        if !counted_failed {
                            report.failed = report.failed.saturating_add(1);
                        }
                        self.listener.on_event(CoreEvent::MessagesChanged {
                            folder_id: op.folder_id,
                        });
                        if let Some(action) = crate::actions::user_action(op.kind) {
                            self.listener.on_event(CoreEvent::ActionFailed {
                                account_id: self.account,
                                action,
                                message_ids: undone,
                                reason: crate::events::SyncErrorKind::Protocol,
                            });
                        }
                    }
                    self.store.complete_op(op.id, expunged)?;
                    report.note_done(op);
                }
                Err(Some(e)) if transient(&e) => {
                    let attempts = op.attempts.saturating_add(1);
                    let next = now.saturating_add(backoff_secs(attempts));
                    self.store.defer_op(op.id, attempts, next, "network")?;
                    report.remaining = ops.len().saturating_sub(index);
                    break;
                }
                Err(e) => {
                    let reverted = self.store.fail_op(op.id)?;
                    let Some(action) = crate::actions::user_action(op.kind) else {
                        continue;
                    };
                    tracing::warn!(kind = ?op.kind, "JMAP server refused a message action; undone");
                    report.failed = report.failed.saturating_add(1);
                    self.listener.on_event(CoreEvent::MessagesChanged {
                        folder_id: op.folder_id,
                    });
                    self.listener.on_event(CoreEvent::ActionFailed {
                        account_id: self.account,
                        action,
                        message_ids: reverted,
                        reason: e.map_or(crate::events::SyncErrorKind::Protocol, |e| {
                            SyncError::from(e).kind()
                        }),
                    });
                }
            }
        }
        // Stopped early: what is queued now, not the snapshot's count, which
        // still holds ops undone meanwhile; the app schedules the next try on it
        // (#875 review).
        if report.remaining > 0 {
            report.remaining =
                usize::try_from(self.store.count_pending_ops(self.account)?).unwrap_or(usize::MAX);
        }
        Ok(report)
    }

    /// Syncs each folder of the account that a completed move went to and
    /// that hasn't synced since ([`Store::moved_into_unsynced`], #1448), then
    /// tells the apps it changed, as [`crate::actions::sync_moved_into`] does
    /// for IMAP: the moved emails are stored there, so they count, list and
    /// are found by search without the folder being opened (#1456). The list
    /// is kept in the store, so a folder whose sync failed or never ran is
    /// synced on the next replay. Stashed bodies left 7 days unadopted are
    /// pruned first (#1457). Best effort: a failure is logged (and sent as a
    /// `SyncError`, as any sync's is) and the folder stays owed. A failure of
    /// that one folder lets the next one sync, as in IMAP (a folder gone from
    /// the server is no longer owed); only a local database failure comes
    /// back, and any other ends the run, as the connection is likely gone.
    pub async fn sync_moved_into(&mut self) -> Result<(), SyncError> {
        self.store.prune_moved_bodies()?;
        for folder in self.store.moved_into_unsynced(self.account)? {
            let result = Box::pin(self.sync_folder(folder)).await;
            self.listener
                .on_event(CoreEvent::MessagesChanged { folder_id: folder });
            let Err(e) = result else {
                self.store.moved_into_synced(folder)?;
                continue;
            };
            tracing::warn!(folder = folder.0, kind = ?e.kind(), "sync after a move failed");
            match e.kind() {
                crate::events::SyncErrorKind::Storage => return Err(e),
                crate::events::SyncErrorKind::NotFound => self.store.moved_into_synced(folder)?,
                crate::events::SyncErrorKind::MessageGone
                | crate::events::SyncErrorKind::FolderReset => {}
                _ => break,
            }
        }
        Ok(())
    }

    fn report<T>(&self, result: Result<T, SyncError>) -> Result<T, SyncError> {
        if let Err(error) = &result {
            tracing::warn!(kind = ?error.kind(), "JMAP sync failed");
            self.listener.on_event(CoreEvent::SyncError {
                account_id: self.account,
                kind: error.kind(),
            });
        }
        result
    }

    async fn refresh_inner(&mut self) -> Result<Option<FolderId>, SyncError> {
        let (state, mailboxes) =
            mailcrane_jmap::get_mailboxes(&self.session, &self.auth, &self.config).await?;
        let by_id: HashMap<&str, &mailcrane_jmap::JmapMailbox> =
            mailboxes.iter().map(|m| (m.id.as_str(), m)).collect();
        let mut rows = Vec::with_capacity(mailboxes.len());
        for m in &mailboxes {
            // "Parent/Child", following parents (RFC 8621 §2: parentId). A
            // `/` or `%` in a name is escaped, so a name can't pass for a
            // path (#1434).
            let mut parts = vec![escape_segment(&m.name)];
            let mut parent = m.parent_id.as_deref();
            let mut depth = 0;
            while let Some(p) = parent.and_then(|id| by_id.get(id)) {
                depth += 1;
                if depth > MAX_DEPTH {
                    break;
                }
                parts.push(escape_segment(&p.name));
                parent = p.parent_id.as_deref();
            }
            parts.reverse();
            let role = m.role.as_ref().and_then(folder_role);
            rows.push((
                m.id.clone(),
                NewFolder {
                    account_id: self.account,
                    remote_name: parts.join("/"),
                    display_name: m.name.clone(),
                    delimiter: Some("/".into()),
                    role,
                    uidvalidity: None,
                    uidnext: None,
                    highestmodseq: None,
                    is_subscribed: true,
                    selectable: true,
                    virtual_role: m.role.as_ref().and_then(virtual_role),
                },
            ));
        }
        // A mailbox keeps its id through a rename or a move, and a deleted
        // one's id is never listed again (RFC 8621 §2): the folders follow
        // the ids, not the paths (#1431).
        let before: HashMap<FolderId, String> = self
            .store
            .list_folders(self.account)?
            .into_iter()
            .map(|f| (f.id, f.details.remote_name))
            .collect();
        // Before #1434, a mailbox named "a/b" and the child "b" of "a" could share a folder; only
        // the first refresh since can tell. Later, a new mailbox named "a/b" looks the same but
        // shared nothing: its neighbour's mail and queued actions stay (#1434 review).
        let upgrading = self
            .store
            .jmap_state(self.account, ESCAPED_PATHS)?
            .is_none();
        let applied = self.store.apply_jmap_mailboxes(self.account, &rows)?;
        if upgrading {
            for folder in merged_by_a_slash(&rows, &applied.ids, &before) {
                self.forget_and_report(folder)?;
            }
        }
        // Only once the list is saved: a failure asks for it again.
        self.store.set_jmap_state(self.account, MAILBOX, &state)?;
        if upgrading {
            self.store
                .set_jmap_state(self.account, ESCAPED_PATHS, "1")?;
        }
        for folder in applied.removed.iter().chain(&applied.renamed) {
            self.listener
                .on_event(CoreEvent::FolderChanged { folder_id: *folder });
        }
        crate::actions::report_moves_dropped(self.listener, self.account, applied.dropped);
        let inbox = rows
            .iter()
            .filter(|(_, f)| f.role == Some(FolderRole::Inbox))
            .find_map(|(id, _)| {
                applied
                    .ids
                    .iter()
                    .find(|(saved, _)| saved == id)
                    .map(|(_, folder)| *folder)
            });
        Ok(inbox)
    }

    async fn sync_inner(&mut self, folder: FolderId) -> Result<usize, SyncError> {
        let mailbox = self
            .store
            .jmap_mailbox(folder)?
            .ok_or(SyncError::UnknownFolder)?;
        let mut stored = 0usize;
        let state = self.store.jmap_state(self.account, EMAIL)?;
        if let Some(since) = state.clone() {
            stored = stored.saturating_add(self.apply_changes(since).await?);
        }
        let row = self
            .store
            .get_folder(folder)?
            .ok_or(SyncError::UnknownFolder)?;
        // With no Email state yet, `Email/changes` can't run: the first sync runs
        // again, even in a folder marked synced, and lists what arrived since. A
        // first sync of an empty folder, on a server that refuses an empty
        // `Email/get`, fetches no batch and so leaves no state (#1901); folders
        // marked synced that way before this fix are caught up too.
        //
        // A run again in a folder marked synced already is a catch-up too: what it
        // leaves out, or a lasting failure, is counted and doesn't fail the sync
        // of a folder that syncs otherwise (#1912).
        let marked = row.details.uidvalidity.is_some();
        if !marked || state.is_none() {
            let started = super::incremental::unix_now();
            let result = self.first_sync(folder, &mailbox).await;
            if marked {
                let n = self.settle_catch_up(folder, result, started)?;
                stored = stored.saturating_add(n);
            } else {
                match result {
                    Ok(run) => stored = stored.saturating_add(run.stored),
                    Err(cut) => {
                        self.count_first_sync_failure(folder, &cut);
                        return Err(cut.error);
                    }
                }
            }
        } else if let Some(mark) = self.catch_up_list()?.get(&folder).copied() {
            stored = stored.saturating_add(self.catch_up_listed(folder, &mailbox, mark).await?);
        }
        Ok(stored)
    }

    /// The folders listed for a catch-up ([`CATCH_UP`]), each with the mark it
    /// was listed with. A folder that is no JMAP mailbox any more (deleted, or
    /// dropped by a mailbox refresh) leaves the list here, so the list shrinks
    /// and a reused folder id doesn't start out listed (#1907 review).
    fn catch_up_list(&self) -> Result<CatchUpList, SyncError> {
        let Some(text) = self.store.jmap_state(self.account, CATCH_UP)? else {
            return Ok(CatchUpList::new());
        };
        let mut list = parse_catch_up_list(&text);
        let mailboxes = self.store.jmap_mailboxes(self.account)?;
        let before = list.len();
        list.retain(|f, _| mailboxes.iter().any(|(m, _)| m == f));
        if list.len() != before {
            self.write_catch_up_list(&list)?;
        }
        Ok(list)
    }

    /// Keeps the account's first Email state. Just before, every JMAP folder
    /// marked synced is listed for a catch-up (#1901): it was marked with no
    /// state, so `Email/changes` from this one won't report what reached it
    /// before (`cannotCalculateChanges` clears the marks with the state). The
    /// list is written first, so a run cut off between the two lists them
    /// again with the next state.
    ///
    /// Before both, every row the account holds is owed a re-read (#2524): it
    /// was stored with no state, in a folder marked synced, by a first sync
    /// cut off or running now, or by a server search, and the server may have
    /// changed its flags or destroyed it since. The catch-up fetches only the
    /// ids a folder lacks, and `Email/changes` from this state reports only
    /// later changes, so nothing else would correct it. [`Self::pay_owed_flags`]
    /// reads it, from the next sync on. Every caller keeps the state before
    /// it stores the batch that gave it, so an account whose first state comes
    /// before any row (the `Email/get` for no ids, or the first batch of its
    /// first sync) owes nothing. With a state kept, every sync starts with
    /// [`Self::apply_changes`], which ends with that re-read.
    fn keep_first_state(&self, state: &str) -> Result<(), SyncError> {
        let owed = self.store.owe_jmap_account_flags(self.account)?;
        if owed > 0 {
            tracing::info!(
                account = self.account.0,
                rows = owed,
                "rows stored before the first Email state are read again"
            );
        }
        let mailboxes = self.store.jmap_mailboxes(self.account)?;
        let mut list = self.catch_up_list()?;
        let before = list.clone();
        for (folder, _) in mailboxes {
            if list.contains_key(&folder) {
                continue;
            }
            if self
                .store
                .get_folder(folder)?
                .is_some_and(|f| f.details.uidvalidity.is_some())
            {
                // What it holds now: the catch-up's rows below it filled a gap.
                list.insert(folder, self.store.folder_mark(folder)?);
                // Its runs again with no state counted in the same column: the
                // catch-up gets its own tries (#1912 self-review).
                self.store.reset_first_sync_failures(folder)?;
            }
        }
        if list != before {
            self.write_catch_up_list(&list)?;
        }
        self.store.set_jmap_state(self.account, EMAIL, state)?;
        Ok(())
    }

    /// Takes `folder` off the catch-up list, if it's on it.
    fn unlist_catch_up(&self, folder: FolderId) -> Result<(), SyncError> {
        let mut list = self.catch_up_list()?;
        if list.remove(&folder).is_some() {
            self.write_catch_up_list(&list)?;
        }
        Ok(())
    }

    fn write_catch_up_list(&self, list: &CatchUpList) -> Result<(), SyncError> {
        if list.is_empty() {
            self.store.clear_jmap_state(self.account, CATCH_UP)?;
        } else {
            self.store
                .set_jmap_state(self.account, CATCH_UP, &format_catch_up_list(list))?;
        }
        Ok(())
    }

    /// A listed folder's catch-up (#1901): its newest emails, queried after the
    /// state was kept, as [`Self::catch_up`] does after a first sync. Then it
    /// leaves the list, unless it left an email out; a failure keeps it there,
    /// so the next sync tries again ([`Self::settle_catch_up`], #1912). One
    /// email at a time where a batch fails with a lasting error, so one the
    /// server chokes on doesn't fail every sync of the folder (#1347). `mark` is
    /// what the folder held when it was listed: a row stored now that is no
    /// newer than that filled a gap, such as the emails a folder that gave up
    /// its first sync (#1347) never got, so it doesn't notify (#1907 review).
    /// Mail newer than the mark, or anything in a folder listed empty, arrived
    /// after it was synced and notifies, even when a newer email reached the
    /// folder through `Email/changes` first: the mark is not taken now.
    async fn catch_up_listed(
        &mut self,
        folder: FolderId,
        mailbox: &str,
        mark: Option<(i64, i64)>,
    ) -> Result<usize, SyncError> {
        let limit = u32::try_from(self.sync.initial_count).unwrap_or(u32::MAX);
        let started = super::incremental::unix_now();
        // Only the rows this catch-up stores: one `Email/changes` stored since
        // the folder was listed, such as an old email moved in, isn't
        // acknowledged (#1907 self-review).
        let mark = match mark {
            Some((id, date)) => {
                let now = self.store.folder_mark(folder)?;
                Some((now.map_or(id, |(max, _)| max.max(id)), date))
            }
            None => None,
        };
        let result = self.catch_up(folder, mailbox, limit, true).await;
        if let Some(mark) = mark {
            // Also after a failure: the rows stored so far stay in the folder.
            let acked = self
                .store
                .ack_filled_gap(self.account, folder, mark, started);
            match (&result, acked) {
                (Err(_), Err(e)) => {
                    tracing::warn!(folder = folder.0, error = %e, "gap rows not acknowledged");
                }
                (_, Err(e)) => return Err(e.into()),
                (_, Ok(_)) => {}
            }
        }
        self.settle_catch_up(folder, result, started)
    }

    /// Ends a catch-up of `folder`, a folder marked synced: a listed folder's
    /// ([`Self::catch_up_listed`]), or a first sync run again while the account
    /// has no Email state (#1912).
    ///
    /// One that ended `Ok` and left nothing out takes the folder off the
    /// catch-up list and starts its count again. One that ended `Ok` and left
    /// an email out keeps the folder listed, so the next sync's catch-up asks
    /// for that email again: it is older than the kept state, so
    /// `Email/changes` never reports it. It always counts, whatever it stored:
    /// an `Ok` run went through the whole listing, which also stores mail that
    /// arrived since the last sync, so in a busy folder "it stored rows" would
    /// start the count again on nearly every run and the folder would stay
    /// listed for good (#1934). A lasting failure ([`is_lasting`]), such as a
    /// 500 on the query, is logged and the sync goes on: it returns what the
    /// run stored, so the rows `Email/changes` stored before it are threaded
    /// and announced. One that stored rows before it failed (the [`Cut`]'s
    /// own count, not the folder's row count, which a local delete or move
    /// can hide) made progress and starts the count again; one that didn't is
    /// counted in the folder's `first_sync_failures`, which a marked folder's
    /// first sync no longer uses (#1347). `catch_up` asks only for ids the
    /// folder doesn't hold, so what it stores is new rows, never a re-fetch. The
    /// [`FIRST_SYNC_GIVE_UP`]th counted run in a row takes the folder off the
    /// list, and the emails it left out stay out, as with #1347's give-up. A
    /// first sync run again (no state) can't stop: it keeps trying each sync,
    /// quietly after the give-up. Any other failure (a lost connection, 401,
    /// 429, 503, `serverUnavailable`, an account or method error such as
    /// `accountNotFound` or `forbidden`, the store) is returned as before, and
    /// neither counts nor starts the count again. The list and count updates
    /// are best effort.
    ///
    /// `started` is when the catch-up started. A catch-up done, or given up
    /// after a run that queried (one that left an email out), while the account
    /// has an Email state stamps the folder synced as of then
    /// ([`Self::stamp_caught_up`]): `Email/changes` leaves a listed folder's
    /// stamp alone, since its mail from before the state hadn't arrived yet
    /// (#1911). A give-up on a lasting error leaves the stamp as it was.
    fn settle_catch_up(
        &self,
        folder: FolderId,
        result: Result<Stored, Cut>,
        started: i64,
    ) -> Result<usize, SyncError> {
        let (run, error) = match result {
            Ok(run) if run.left_out == 0 => {
                self.settled(folder, "catch-up done", |s| {
                    s.unlist_catch_up(folder)?;
                    Ok(s.store.reset_first_sync_failures(folder)?)
                });
                self.stamp_caught_up(folder, started);
                return Ok(run.stored);
            }
            Ok(run) => (run, None),
            Err(Cut {
                stored,
                error: SyncError::Jmap(e),
            }) if is_lasting(&e) && !about_the_account(&e) => (stored, Some(e)),
            Err(cut) => return Err(cut.error),
        };
        // An `Ok` run that left something out never made progress (#1934).
        if error.is_some() && run.stored > 0 {
            self.settled(folder, "catch-up progress", |s| {
                Ok(s.store.reset_first_sync_failures(folder)?)
            });
            if let Some(e) = &error {
                tracing::warn!(folder = folder.0, error = %e, "catch-up failed; it runs again next sync");
            }
            return Ok(run.stored);
        }
        let failures = match self.store.bump_first_sync_failures(folder) {
            Ok(n) => n,
            Err(e) => {
                tracing::warn!(folder = folder.0, error = %e, "catch-up failure not counted");
                return Ok(run.stored);
            }
        };
        match failures.cmp(&FIRST_SYNC_GIVE_UP) {
            std::cmp::Ordering::Less => match &error {
                Some(e) => {
                    tracing::warn!(folder = folder.0, error = %e, "catch-up failed; it runs again next sync");
                }
                None => tracing::warn!(
                    folder = folder.0,
                    left_out = run.left_out,
                    "catch-up left out an email the server fails on; it runs again next sync"
                ),
            },
            std::cmp::Ordering::Equal => {
                self.settled(folder, "catch-up give-up", |s| s.unlist_catch_up(folder));
                // With no Email state the first sync runs again each sync anyway:
                // only a listed catch-up stops.
                let stops = self
                    .store
                    .jmap_state(self.account, EMAIL)
                    .ok()
                    .flatten()
                    .is_some();
                // As #1347's give-up of a first sync: what it left out loads on
                // scroll, so the folder counts as synced with what it has (#1911).
                // Only when the run queried, though: one that ended on a lasting
                // error may never have listed the folder's mail from before the
                // state, so its stamp stays as it was and the hides its copies
                // could need age through the age limit (#2522 review).
                if stops && error.is_none() {
                    self.stamp_caught_up(folder, started);
                } else if stops {
                    self.settled(folder, "catch-up give-up", |s| {
                        let mut list = s.gave_up_list()?;
                        list.insert(folder, super::incremental::unix_now());
                        s.write_gave_up_list(&list)
                    });
                }
                match (&error, stops) {
                    (Some(e), true) => tracing::warn!(
                        folder = folder.0,
                        error = %e,
                        "catch-up gave up after failing three times"
                    ),
                    (Some(e), false) => tracing::warn!(
                        folder = folder.0,
                        error = %e,
                        "first sync run again keeps failing; it goes on quietly"
                    ),
                    (None, true) => tracing::warn!(
                        folder = folder.0,
                        "catch-up gave up; an email the server fails on is left out"
                    ),
                    (None, false) => tracing::warn!(
                        folder = folder.0,
                        "first sync run again keeps leaving out an email the server fails on; it goes on quietly"
                    ),
                }
            }
            std::cmp::Ordering::Greater => {
                self.settled(folder, "catch-up give-up", |s| s.unlist_catch_up(folder));
                tracing::debug!(folder = folder.0, "catch-up still failing after giving up");
            }
        }
        Ok(run.stored)
    }

    /// Stamps `folder`, whose catch-up started at `started`, synced as of
    /// then, and ages the account's orphan colour hides from there (#1261,
    /// #1911), if the account has an Email state: a first sync run again with
    /// none leaves its stamp as it was (#1907 review). Best effort, as the
    /// other stamps are.
    fn stamp_caught_up(&self, folder: FolderId, started: i64) {
        match self.store.jmap_state(self.account, EMAIL) {
            Ok(Some(_)) => {}
            Ok(None) => return,
            Err(e) => {
                tracing::warn!(folder = folder.0, error = %e, "orphan colour hides not aged yet");
                return;
            }
        }
        if let Err(e) = self.folder_synced_at(folder, started) {
            tracing::warn!(folder = folder.0, error = %e, "orphan colour hides not aged yet");
        }
    }

    /// Stamps `folder` synced as of `now` and ages the account's orphan colour
    /// hides ([`Store::folder_synced_at`]), except the hides in the other folders
    /// still waiting for their catch-up: their mail from before the Email state
    /// hasn't arrived, so this stamp doesn't cover their copies, as
    /// `Email/changes` doesn't (#1911 self-review).
    fn folder_synced_at(&self, folder: FolderId, now: i64) -> Result<(), SyncError> {
        let mut gave_up = self.gave_up_list()?;
        if gave_up.remove(&folder).is_some() {
            // Stamped now: it waits no more (#2522 review).
            self.write_gave_up_list(&gave_up)?;
        }
        let waiting: Vec<FolderId> = self
            .waiting()?
            .into_iter()
            .filter(|f| *f != folder)
            .collect();
        Ok(self.store.folder_synced_at_except(folder, now, &waiting)?)
    }

    /// The folders `Email/changes` doesn't stamp, whose own colour hides age only
    /// through the age limit: those listed for a catch-up (#1911) and those
    /// whose catch-up gave up on a lasting error ([`GAVE_UP`], #2522 review).
    fn waiting(&self) -> Result<Vec<FolderId>, SyncError> {
        let mut waiting: Vec<FolderId> = self.catch_up_list()?.into_keys().collect();
        for folder in self.gave_up_list()?.into_keys() {
            if !waiting.contains(&folder) {
                waiting.push(folder);
            }
        }
        Ok(waiting)
    }

    /// [`GAVE_UP`]'s folders, each with when it gave up. An entry
    /// [`mailcrane_store::ORPHAN_HIDE_MAX_AGE`] old, one for a folder that is no
    /// JMAP mailbox any more, or one it can't read leaves it here.
    fn gave_up_list(&self) -> Result<BTreeMap<FolderId, i64>, SyncError> {
        let Some(text) = self.store.jmap_state(self.account, GAVE_UP)? else {
            return Ok(BTreeMap::new());
        };
        let now = super::incremental::unix_now();
        let mailboxes = self.store.jmap_mailboxes(self.account)?;
        let mut read = 0usize;
        let list: BTreeMap<FolderId, i64> = text
            .split(' ')
            .filter_map(|entry| {
                read += 1;
                let (id, when) = entry.split_once(':')?;
                Some((FolderId(id.parse().ok()?), when.parse::<i64>().ok()?))
            })
            .filter(|(f, when)| {
                now.saturating_sub(*when) < mailcrane_store::ORPHAN_HIDE_MAX_AGE
                    && mailboxes.iter().any(|(m, _)| m == f)
            })
            .collect();
        if list.len() != read {
            self.write_gave_up_list(&list)?;
        }
        Ok(list)
    }

    fn write_gave_up_list(&self, list: &BTreeMap<FolderId, i64>) -> Result<(), SyncError> {
        if list.is_empty() {
            self.store.clear_jmap_state(self.account, GAVE_UP)?;
        } else {
            let text: Vec<String> = list
                .iter()
                .map(|(folder, when)| format!("{}:{when}", folder.0))
                .collect();
            self.store
                .set_jmap_state(self.account, GAVE_UP, &text.join(" "))?;
        }
        Ok(())
    }

    /// The catch-up list and count updates of [`Self::settle_catch_up`], best
    /// effort: a store failure here costs one more catch-up, not the rows this
    /// sync stored (#1912 self-review).
    fn settled(
        &self,
        folder: FolderId,
        what: &str,
        update: impl FnOnce(&Self) -> Result<(), SyncError>,
    ) {
        if let Err(e) = update(self) {
            tracing::warn!(folder = folder.0, error = %e, what, "catch-up bookkeeping failed");
        }
    }

    /// A first sync failed with `cut`. A run that stored rows (the [`Cut`]'s
    /// own count, #1934) made progress: it resets the count. A
    /// run that stored none, in a folder that already holds mail, and failed
    /// with a lasting answer ([`is_lasting`]), is counted; the third counted
    /// failure with no progress between them counts the folder as synced
    /// with what it has, so a server that always refuses one batch doesn't
    /// leave it unsynced for good (#1347). A transient failure (a lost
    /// connection, 429, 502 to 504, `serverUnavailable`) neither counts nor
    /// resets. The error is returned by the caller either way, so this sync
    /// reports it. Best effort: a store failure here leaves the count as it
    /// was. A folder marked synced already isn't counted here: its count is
    /// its catch-ups' ([`Self::settle_catch_up`], #1912).
    fn count_first_sync_failure(&self, folder: FolderId, cut: &Cut) {
        let error = &cut.error;
        let counts = matches!(error, SyncError::Jmap(e) if is_lasting(e));
        let result = (|| -> Result<(), SyncError> {
            if cut.stored.stored > 0 {
                return Ok(self.store.reset_first_sync_failures(folder)?);
            }
            // Whether the folder holds mail, not progress.
            let now = self.store.count_folder_messages(folder)?;
            if !counts || now == 0 {
                return Ok(());
            }
            // A run again in a folder marked synced already (#1901) is settled as
            // a catch-up instead (#1912), and its orphan colour hides keep their
            // age.
            if self
                .store
                .get_folder(folder)?
                .is_some_and(|f| f.details.uidvalidity.is_some())
            {
                return Ok(());
            }
            if self.store.bump_first_sync_failures(folder)? < FIRST_SYNC_GIVE_UP {
                return Ok(());
            }
            self.store.mark_folder_synced(folder)?;
            self.folder_synced_at(folder, super::incremental::unix_now())?;
            tracing::warn!(
                folder = folder.0,
                kind = ?error.kind(),
                "first sync gave up; older mail loads on scroll"
            );
            Ok(())
        })();
        if let Err(e) = result {
            tracing::warn!(folder = folder.0, error = %e, "first sync failure not counted");
        }
    }

    /// The folder's newest emails, for its first sync. The folder counts as
    /// synced only once they're all stored, so a first sync cut off part way
    /// is run again by the next sync (#1327). In a folder marked synced already,
    /// the caller settles the run as a catch-up ([`Self::settle_catch_up`]),
    /// which also takes the folder off the catch-up list (#1912).
    async fn first_sync(&mut self, folder: FolderId, mailbox: &str) -> Result<Stored, Cut> {
        let limit = u32::try_from(self.sync.initial_count).unwrap_or(u32::MAX);
        let started = super::incremental::unix_now();
        // A run again in a folder marked synced with no state (#1901) leaves its
        // orphan colour hides' age as it was.
        let was_synced = self
            .store
            .get_folder(folder)?
            .is_some_and(|f| f.details.uidvalidity.is_some());
        // The account's first fetch: `Email/changes` starts from the state
        // before the query, so an email delivered or moved between the query
        // and the fetch is reported by the next sync (#1325).
        if self.store.jmap_state(self.account, EMAIL)?.is_none() {
            // RFC 8620 §5.1 allows `ids: []` and requires a state. A server
            // that refuses the call (a method error) or leaves the state out
            // gets the one from the first batch in `store_into`, as before
            // #1325, and a second query after it (#1834). A network or auth failure
            // ends the sync, so a passing one doesn't bring the race back.
            match mailcrane_jmap::email_state(&self.session, &self.auth, &self.config).await {
                Ok(state) if !state.is_empty() => self.keep_first_state(&state)?,
                Ok(_) => {}
                // Once per folder: a run again, while the account has no state,
                // asks again (#1907 review).
                Err(mailcrane_jmap::JmapError::Method(_)) if was_synced => {
                    tracing::debug!("Email/get for no ids refused again");
                }
                Err(mailcrane_jmap::JmapError::Method(_)) => {
                    tracing::warn!("Email/get for no ids refused; the first batch's state is used");
                }
                Err(e) => return Err(e.into()),
            }
        }
        // Still none: the first batch's state will be kept, and it is read after
        // the query, so this run queries again once it's kept (#1834).
        let fallback = self.store.jmap_state(self.account, EMAIL)?.is_none();
        let page = mailcrane_jmap::query_mailbox(
            &self.session,
            &self.auth,
            &self.config,
            mailbox,
            0,
            limit,
        )
        .await?;
        // Resume: the rows a run cut off before holds are its progress (#1347).
        let held = self.store.jmap_ids_in_folder(folder, &page.ids)?;
        self.reached(folder, &held)?;
        let missing: Vec<String> = page
            .ids
            .iter()
            .filter(|id| !held.contains(*id))
            .cloned()
            .collect();
        // What the folder held before this run: rows stored below its newest
        // message filled a gap, they didn't arrive, so they don't notify (#1347, #1348).
        let mark = self.store.folder_mark(folder)?;
        // A run again in a folder marked synced already fetches one email at a
        // time where a batch keeps failing: the give-up for first syncs (#1347)
        // doesn't count it, so one email the server chokes on would otherwise
        // fail every sync while the account has no state (#1907 self-review).
        let mut result = self.store_into(folder, mailbox, &missing, was_synced).await;
        if let (true, Ok(stored)) = (fallback, &result) {
            let stored = *stored;
            let kept = match self.store.jmap_state(self.account, EMAIL) {
                Ok(Some(_)) => Ok(true),
                // No batch, or none with a state: one the folder holds gives it (#1909).
                Ok(None) => self.state_of_held(&page.ids, &held, was_synced).await,
                // A store error ends the sync, as elsewhere (#1902).
                Err(e) => Err(e.into()),
            };
            result = match kept {
                // Before the gap acknowledgement: a row the catch-up stores below
                // the mark filled a gap too (#1834 self-review).
                Ok(true) => self
                    .catch_up(folder, mailbox, limit, was_synced)
                    .await
                    .map(|more| stored.add(more))
                    .map_err(|cut| Cut {
                        stored: stored.add(cut.stored),
                        error: cut.error,
                    }),
                // Still no state: the next sync runs the first sync again (#1901).
                Ok(false) => Ok(stored),
                // What the batches before stored is progress all the same: a
                // run that stored rows then failed here is not a run with none.
                Err(error) => Err(Cut { stored, error }),
            };
        }
        if let Some(mark) = mark {
            // Also after a failure: a give-up makes the rows stored so far notifiable.
            let acked = self
                .store
                .ack_filled_gap(self.account, folder, mark, started);
            match (&result, acked) {
                // The sync's own error is the one to report, and to count.
                (Err(_), Err(e)) => {
                    tracing::warn!(folder = folder.0, error = %e, "gap rows not acknowledged");
                }
                (_, Err(e)) => return Err(e.into()),
                (_, Ok(_)) => {}
            }
        }
        let stored = result?;
        self.store.mark_folder_synced(folder)?;
        // Its paging starts where this page ends (#2548). A run again in a
        // folder marked synced may have loaded older mail since, by row count,
        // and keeps paging that way.
        // Best effort, as the steps below are (#2554 review): without it,
        // the first load-older pages by row count and records it then.
        if !was_synced {
            match self.store.jmap_paging(folder) {
                Ok(None) => {
                    if let Err(e) = self.paged_to(folder, None, &page) {
                        tracing::warn!(folder = folder.0, error = %e, "paging not recorded");
                    }
                }
                Ok(Some(_)) => {}
                Err(e) => tracing::warn!(folder = folder.0, error = %e, "paging not read"),
            }
        }
        // Loaded now, so its orphan colour hides wait for its syncs (#1261). Best effort.
        if !was_synced {
            if let Err(e) = self.folder_synced_at(folder, started) {
                tracing::warn!(folder = folder.0, error = %e, "orphan colour hides not aged yet");
            }
        }
        // Listed when a state was kept (perhaps by this run): this run's query,
        // after that state, covers it now. Best effort, after the stamp: a folder
        // left listed only costs one more catch-up (#1907 review). A folder
        // marked already is settled by the caller, which keeps it listed if
        // this run left an email out (#1912).
        if !was_synced {
            if let Err(e) = self.unlist_catch_up(folder) {
                tracing::warn!(folder = folder.0, error = %e, "catch-up not unlisted");
            }
        }
        Ok(stored)
    }

    /// A first sync's state when neither the `Email/get` for no ids nor a batch
    /// gave one (#1909): a server that refuses the former and leaves the state
    /// out of the latter, or a folder whose listed emails it held already, so
    /// no batch was fetched. Without it, every later run holds every id, fetches
    /// nothing and keeps no state, so `Email/changes` never runs and flag changes
    /// and deletions of the stored mail never sync. This asks `Email/get` for
    /// the newest email of `listed` that the folder holds (`held`), its id alone:
    /// RFC 8620 §5.1 requires `state` in every `/get` answer, also when the email
    /// is `notFound` by then. A state it gives is kept, and the caller catches
    /// the folder up from it. Returns whether one was kept. With none held (an
    /// empty folder, #1901) there's no call. A method error or an answer with
    /// no state leaves it to the next sync, which asks once again; logged once
    /// per folder, as the `Email/get` for no ids is (#1907 review). A network,
    /// auth or store error ends the sync, as that call's does.
    async fn state_of_held(
        &mut self,
        listed: &[String],
        held: &HashSet<String>,
        was_synced: bool,
    ) -> Result<bool, SyncError> {
        let Some(id) = listed.iter().find(|id| held.contains(*id)) else {
            return Ok(false);
        };
        match mailcrane_jmap::email_state_of(&self.session, &self.auth, &self.config, id).await {
            Ok(state) if !state.is_empty() => {
                self.keep_first_state(&state)?;
                Ok(true)
            }
            Ok(_) if was_synced => {
                tracing::debug!("Email/get of a held email gave no state again");
                Ok(false)
            }
            Ok(_) => {
                tracing::warn!(
                    "Email/get of a held email gave no state; the first sync runs again"
                );
                Ok(false)
            }
            Err(JmapError::Method(_)) if was_synced => {
                tracing::debug!("Email/get of a held email refused again");
                Ok(false)
            }
            Err(JmapError::Method(_)) => {
                tracing::warn!("Email/get of a held email refused; the first sync runs again");
                Ok(false)
            }
            Err(e) => Err(e.into()),
        }
    }

    /// After a first sync that kept its first batch's state (#1834): an email
    /// delivered between the query and that batch is covered by the state, so
    /// `Email/changes` won't report it, but the query didn't list it. A second
    /// query, run after the state was kept, does; this stores the ids it lists
    /// that the folder doesn't hold. An email added below that page, such as an
    /// old one moved in, is left to `load_older`, which pages the folder by the
    /// rows it holds: storing it here would make that skip one (#1902). Anything
    /// delivered later is reported by `Email/changes` (RFC 8620 §5.2, from the
    /// kept state); one delivered after the kept state and before this query is
    /// stored here and fetched once more by the next `Email/changes` pass, which
    /// is harmless. A failure in a first sync leaves the folder unsynced, and
    /// the first sync it runs again queries after the state too; a folder
    /// marked synced before is on the catch-up list ([`CATCH_UP`]), and its
    /// next sync runs this again (#1907 review). The query is `Email/query` (RFC
    /// 8621 §4.4), as in `first_sync`. `isolate` is [`Self::store_into`]'s.
    async fn catch_up(
        &mut self,
        folder: FolderId,
        mailbox: &str,
        limit: u32,
        isolate: bool,
    ) -> Result<Stored, Cut> {
        let page = mailcrane_jmap::query_mailbox(
            &self.session,
            &self.auth,
            &self.config,
            mailbox,
            0,
            limit,
        )
        .await?;
        let held = self.store.jmap_ids_in_folder(folder, &page.ids)?;
        self.reached(folder, &held)?;
        let missing: Vec<String> = page
            .ids
            .iter()
            .filter(|id| !held.contains(*id))
            .cloned()
            .collect();
        if missing.is_empty() {
            return Ok(Stored::default());
        }
        self.store_into(folder, mailbox, &missing, isolate).await
    }

    /// The folder's own paging reached `held`, emails it holds already: a
    /// server search's rows among them come off its list (#1572 self-review).
    fn reached(&self, folder: FolderId, held: &HashSet<String>) -> Result<(), SyncError> {
        let held: Vec<String> = held.iter().cloned().collect();
        Ok(self.store.unmark_jmap_search_emails(folder, &held)?)
    }

    /// Returns how many ids the server listed, not how many were stored:
    /// a page that left the folder between the query and the fetch stores
    /// nothing, but isn't the end of the folder (#1325 review).
    async fn older_inner(&mut self, folder: FolderId, count: usize) -> Result<usize, SyncError> {
        let mailbox = self
            .store
            .jmap_mailbox(folder)?
            .ok_or(SyncError::UnknownFolder)?;
        let limit = u32::try_from(count).unwrap_or(u32::MAX);
        let paging = self.store.jmap_paging(folder)?;
        // On from the last email the paging reached, wherever the server sorts
        // it now (RFC 8620 §5.5 `anchor`), so rows another client moved in
        // above it can't push the page past mail never loaded (#2548).
        let mut refused = false;
        let anchored = match paging.as_ref().and_then(|p| p.anchor.as_deref()) {
            Some(anchor) => match mailcrane_jmap::query_mailbox_from(
                &self.session,
                &self.auth,
                &self.config,
                &mailbox,
                mailcrane_jmap::Start::After(anchor),
                limit,
            )
            .await
            {
                // It left the folder: on from the paging's date below.
                Err(JmapError::Method(kind)) if kind == "anchorNotFound" => None,
                // A server that refuses the anchor itself (RFC 8620 §5.5 makes
                // it core; #2554 review) pages by row count, as before #2548:
                // from the date, a page of rows held already would come again
                // and again. A server error (`serverUnavailable` and the like)
                // still fails the call, to be tried again.
                Err(JmapError::Method(kind))
                    if kind == "invalidArguments" || kind == "unsupportedFilter" =>
                {
                    tracing::warn!(folder = folder.0, kind = %kind, "anchored query refused");
                    refused = true;
                    None
                }
                page => Some(page?),
            },
            None => None,
        };
        let reached = paging
            .as_ref()
            .and_then(|p| p.received_at)
            .filter(|_| !refused);
        let page = match (anchored, reached) {
            (Some(page), _) => page,
            // From the oldest date the paging reached, that date included:
            // rows held already come again, but no row moved in above it can
            // push the page past mail never loaded, as a row count would.
            (None, Some(reached)) => {
                mailcrane_jmap::query_mailbox_from(
                    &self.session,
                    &self.auth,
                    &self.config,
                    &mailbox,
                    mailcrane_jmap::Start::AtOrBefore(reached),
                    limit,
                )
                .await?
            }
            (None, None) => {
                // Rows a server search stored lie outside this paging: counted, they
                // would push the position past mail never loaded (#1572 review).
                let position = self
                    .store
                    .count_folder_messages(folder)?
                    .saturating_sub(self.store.count_jmap_search_rows(folder)?);
                mailcrane_jmap::query_mailbox(
                    &self.session,
                    &self.auth,
                    &self.config,
                    &mailbox,
                    position,
                    limit,
                )
                .await?
            }
        };
        // What it leaves out stays out: the paging goes on past it (#1912 spec).
        // The rows a cut stored are dropped on purpose: paging counts no failures.
        self.store_into(folder, &mailbox, &page.ids, true)
            .await
            .map_err(|cut| cut.error)?;
        self.paged_to(folder, paging, &page)?;
        Ok(page.ids.len())
    }

    /// Notes that `folder`'s own paging reached the end of `page` (#2548):
    /// the last email of it the folder holds is where the next page starts
    /// (one that moved out before it was fetched would fail as an anchor),
    /// and the oldest `receivedAt` of those lowers the paging's, which rows
    /// leaving never raise. Whether it reached the end of the folder is the
    /// page's to say, so a later full page clears it. `paging` is where it
    /// was; with none (a folder whose first sync ran before schema v71), the
    /// oldest row it pages already is.
    fn paged_to(
        &self,
        folder: FolderId,
        paging: Option<JmapPaging>,
        page: &mailcrane_jmap::EmailPage,
    ) -> Result<(), SyncError> {
        let mut paging = match paging {
            Some(paging) => paging,
            None => JmapPaging {
                received_at: self.store.jmap_paged_floor(folder)?,
                ..JmapPaging::default()
            },
        };
        let held = self.store.jmap_ids_in_folder(folder, &page.ids)?;
        if let Some(last) = page.ids.iter().rev().find(|id| held.contains(*id)) {
            paging.anchor = Some(last.clone());
        }
        if let Some(date) = self.store.jmap_oldest_date_of(folder, &page.ids)? {
            paging.received_at = Some(paging.received_at.map_or(date, |d| d.min(date)));
        }
        let count = u64::try_from(page.ids.len()).unwrap_or(u64::MAX);
        paging.at_end = match page.total {
            Some(total) => page.position.saturating_add(count) >= total,
            None => count < page.limit,
        };
        Ok(self.store.set_jmap_paging(folder, &paging)?)
    }

    /// Fetches `ids` and stores those still in `mailbox` into `folder`. One
    /// moved out since the query is left out (#1325): `Email/changes`
    /// reports the move, and the folder it went to stores it. An account
    /// with no Email state yet takes the first batch's, for a server whose
    /// `Email/get` for no ids gave none.
    ///
    /// With `isolate`, a batch the server keeps failing with a lasting error
    /// is fetched one email at a time and the ones that still fail are left
    /// out, so one email it chokes on doesn't hide the rest of a folder that
    /// gave up its first sync (#1347). A transient error still ends the call.
    /// Returns how many it stored and how many it left out that way, which a
    /// catch-up counts (#1912). An error carries what the batches before it
    /// stored ([`Cut`], #1934).
    async fn store_into(
        &mut self,
        folder: FolderId,
        mailbox: &str,
        ids: &[String],
        isolate: bool,
    ) -> Result<Stored, Cut> {
        self.store_into_with(folder, mailbox, ids, isolate, false)
            .await
    }

    /// [`Self::store_into`]; `by_search` for a server search's matches
    /// (#1572). A server search stores emails a sync never queried: a
    /// batch's state is never kept then, even when the account has none, as
    /// it would make `Email/changes` skip mail the folders never got (#1325,
    /// #1901); and its rows older than any the folder's own paging stored
    /// are listed apart, so loading older mail, which pages by row count,
    /// doesn't skip what lies between them (#1572 review). A newer one is
    /// within that paging's range already, as new mail an `Email/changes`
    /// brings is (#1572 self-review). Stored otherwise, an email comes off
    /// that list: it is now where the folder's own paging put it.
    async fn store_into_with(
        &mut self,
        folder: FolderId,
        mailbox: &str,
        ids: &[String],
        isolate: bool,
        by_search: bool,
    ) -> Result<Stored, Cut> {
        let mut done = Stored::default();
        match self
            .store_batches(folder, mailbox, ids, isolate, by_search, &mut done)
            .await
        {
            Ok(()) => Ok(done),
            Err(error) => Err(Cut {
                stored: done,
                error,
            }),
        }
    }

    /// [`Self::store_into_with`]'s loop, adding to `done` as each batch is
    /// stored, so an error leaves what was stored before it.
    async fn store_batches(
        &mut self,
        folder: FolderId,
        mailbox: &str,
        ids: &[String],
        isolate: bool,
        by_search: bool,
        done: &mut Stored,
    ) -> Result<(), SyncError> {
        let floor = if by_search {
            self.store.jmap_paged_floor(folder)?
        } else {
            None
        };
        for batch in ids.chunks(self.get_batch()) {
            let (state, emails) = if isolate {
                let (state, emails, failed) = self.get_isolating(batch).await?;
                done.left_out = done.left_out.saturating_add(failed);
                (state, emails)
            } else {
                // Split while an answer is over the cap, so a batch of
                // honest emails with long headers doesn't fail every run
                // (#1519 self-review). One that is over it alone is left out
                // and counted, as `get_isolating` does with one it fails on.
                let fetched = self.get_splitting(batch).await?;
                if !fetched.too_large.is_empty() {
                    tracing::warn!(
                        count = fetched.too_large.len(),
                        "emails whose answer alone is over the cap are left out"
                    );
                    done.left_out = done.left_out.saturating_add(fetched.too_large.len());
                }
                (fetched.state, fetched.emails)
            };
            if !by_search
                && self.store.jmap_state(self.account, EMAIL)?.is_none()
                && !state.is_empty()
            {
                self.keep_first_state(&state)?;
            }
            let mut rows = Vec::new();
            let mut unpaged = Vec::new();
            for e in emails
                .iter()
                .filter(|e| e.mailbox_ids.iter().any(|m| m == mailbox))
            {
                let row = self.store.upsert_jmap_email(
                    &jmap_header_row(folder, e),
                    &e.id,
                    &e.blob_id,
                    jmap_priority(e),
                )?;
                if floor.is_none_or(|f| e.received_at < f) {
                    unpaged.push(row);
                }
                rows.push(row);
                done.stored = done.stored.saturating_add(1);
            }
            if by_search {
                self.store.mark_jmap_search_rows(&unpaged)?;
            } else {
                self.store.unmark_jmap_search_rows(&rows)?;
            }
            self.listener
                .on_event(CoreEvent::MessagesChanged { folder_id: folder });
        }
        Ok(())
    }

    /// `Email/get` of one batch; if it fails with a lasting error, of each
    /// email on its own, leaving out the ones that still fail that way. Also
    /// returns how many it left out (#1912). An account or method error
    /// ([`about_the_account`]) says nothing about one email: it is returned,
    /// so the sync reports it (#1929 review).
    async fn get_isolating(
        &self,
        batch: &[String],
    ) -> Result<(String, Vec<JmapEmail>, usize), JmapError> {
        let first =
            mailcrane_jmap::get_emails(&self.session, &self.auth, &self.config, batch).await;
        let err = match first {
            Err(e) if is_lasting(&e) && !about_the_account(&e) => e,
            other => return other.map(|(state, emails)| (state, emails, 0)),
        };
        if batch.len() == 1 {
            tracing::warn!(error = %err, "an email the server fails on is left out");
            return Ok((String::new(), Vec::new(), 1));
        }
        let mut state = String::new();
        let mut emails = Vec::new();
        let mut left_out = 0usize;
        for id in batch {
            match mailcrane_jmap::get_emails(
                &self.session,
                &self.auth,
                &self.config,
                std::slice::from_ref(id),
            )
            .await
            {
                Ok((s, mut found)) => {
                    state = s;
                    emails.append(&mut found);
                }
                Err(e) if is_lasting(&e) && !about_the_account(&e) => {
                    tracing::warn!(error = %e, "an email the server fails on is left out");
                    left_out = left_out.saturating_add(1);
                }
                Err(e) => return Err(e),
            }
        }
        Ok((state, emails, left_out))
    }

    /// The emails with `message_id` other than `own` (a lagging replica can
    /// still list the gone email itself), with their mailboxes.
    async fn emails_with_message_id(
        &self,
        message_id: &str,
        own: Option<&str>,
    ) -> Result<Vec<JmapEmail>, SyncError> {
        let ids: Vec<String> = mailcrane_jmap::query_by_message_id(
            &self.session,
            &self.auth,
            &self.config,
            message_id,
        )
        .await?
        .into_iter()
        .filter(|id| Some(id.as_str()) != own)
        .collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let fetched = self.get_in_batches(&ids).await?;
        // An email over the cap is on the server, so the message may be
        // there: saying it isn't would skip the fallback (#1519 self-review).
        if !fetched.too_large.is_empty() {
            return Err(JmapError::TooLarge.into());
        }
        Ok(fetched.emails)
    }

    /// Looks for `gone`'s message on the server by its `Message-ID` (#979),
    /// account-wide, by [`super::follow`]'s rules. Writes nothing: found in
    /// Inbox, Archive or All Mail, it's [`Located::Syncable`], since the
    /// folder's normal sync places it as `Email/changes` reports it (or its
    /// first sync stores it). Trash and Spam are only named.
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
        // A lagging replica can still list the gone email itself: not a copy.
        let own = self.store.jmap_row(gone)?.map(|r| r.email_id);
        // One query covers every mailbox, so its answer is the whole truth; a
        // stored copy in Trash or Spam (which may be stale) names the folder
        // only when the server can't be asked (#1107 review).
        let emails = match self
            .emails_with_message_id(&message_id, own.as_deref())
            .await
        {
            Ok(emails) => emails,
            Err(e) => {
                return match self.store.copy_in_bin(gone)? {
                    Some((folder, role)) => Ok(Located::Bin(folder, role)),
                    None => Err(e),
                };
            }
        };
        let mut folders: Vec<(FolderId, String, Option<FolderRole>)> = Vec::new();
        for (folder, mailbox) in self.store.jmap_mailboxes(self.account)? {
            let role = self.store.get_folder(folder)?.and_then(|f| f.details.role);
            folders.push((folder, mailbox, role));
        }
        let matching = |folder: FolderId, mailbox: &str| {
            emails
                .iter()
                .find(|e| {
                    e.mailbox_ids.iter().any(|m| m == mailbox)
                        && same_message(&header, &jmap_header_row(folder, e))
                })
                .cloned()
        };
        for role in [FolderRole::Inbox, FolderRole::Archive, FolderRole::All] {
            let targets: Vec<(FolderId, String)> = folders
                .iter()
                .filter(|(f, _, r)| *r == Some(role) && *f != header.details.folder_id)
                .map(|(f, m, _)| (*f, m.clone()))
                .collect();
            for (folder, mailbox) in targets {
                if matching(folder, &mailbox).is_some() {
                    return Ok(Located::Syncable(folder));
                }
            }
        }
        for role in [FolderRole::Trash, FolderRole::Spam] {
            for (folder, mailbox, r) in &folders {
                if *r == Some(role) && matching(*folder, mailbox).is_some() {
                    return Ok(Located::Bin(*folder, role));
                }
            }
        }
        Ok(Located::NotFound)
    }

    /// `Email/changes` from `since` until the server has no more (RFC 8620
    /// §5.2), applied to every folder that has been synced.
    async fn apply_changes(&mut self, mut since: String) -> Result<usize, SyncError> {
        let mut touched = 0usize;
        // Once a server change is held back for a queued action, the Email state stays where it was
        // before it, so the next sync asks for that change again (#659 review, as IMAP keeps its
        // HIGHESTMODSEQ). Later pages are still applied; re-applying them then is harmless. Held for
        // too long, the held messages are owed a re-read instead and the state moves on (#708).
        let mut held: Vec<MessageId> = Vec::new();
        let mut gave_up: Option<bool> = None;
        // Every mailbox is up to date as of the first read once the last page is applied (#1261),
        // except those still waiting for a catch-up: their mail from before the state hasn't
        // arrived yet, so each is stamped when its catch-up is done (#1911); and those whose
        // catch-up gave up on a lasting error, for the age limit (#2522 review). Read once, before
        // the first page: a store error ends the sync, rather than stamping them all.
        let started = super::incremental::unix_now();
        let waiting: Vec<FolderId> = self.waiting()?;
        for _ in 0..MAX_CHANGE_PAGES {
            let changes = match mailcrane_jmap::email_changes(
                &self.session,
                &self.auth,
                &self.config,
                &since,
                MAX_CHANGES,
            )
            .await
            {
                Ok(c) => c,
                Err(JmapError::Method(kind)) if kind == "cannotCalculateChanges" => {
                    // RFC 8620 §5.2: the client must start over for this type.
                    tracing::info!("JMAP server can't calculate changes; starting over");
                    self.start_over()?;
                    return Ok(touched);
                }
                Err(e) => return Err(e.into()),
            };
            if changes.new_state.is_empty()
                && changes.has_more_changes
                && self.store.count_pending_ops(self.account)? == 0
            {
                // No state to ask for the next page from (RFC 8620 §5.2 requires one):
                // asking from `since` again would bring this page back on every sync and
                // never the ones after it. With no queued action to lose, the sync starts
                // over, as after `cannotCalculateChanges` (#1909 self-review). With some,
                // the page is applied below and the state kept, so they survive until
                // they're sent and a later sync starts over (#2522 review).
                tracing::warn!(
                    account = self.account.0,
                    "Email/changes gave no newState but has more changes; starting over"
                );
                self.start_over()?;
                return Ok(touched);
            }
            let mut changed: BTreeSet<FolderId> = BTreeSet::new();
            for id in &changes.destroyed {
                for row in self.store.jmap_rows(self.account, id)? {
                    changed.insert(row.folder_id);
                    self.store.delete_message_rows(&[row.message_id])?;
                    touched = touched.saturating_add(1);
                }
            }
            let mut ids: Vec<String> = changes.created.clone();
            ids.extend(changes.updated.iter().cloned());
            ids.sort();
            ids.dedup();
            for batch in ids.chunks(self.get_batch()) {
                // Split while over the cap, so a large honest batch can't
                // hold the Email state back for good (#1519 review).
                let Fetched {
                    emails, too_large, ..
                } = self.get_splitting(batch).await?;
                // Ids the server no longer returns are gone. One whose answer
                // alone is over the cap is not: it is left as it is, and the
                // state moves on.
                for id in batch {
                    if too_large.contains(id) {
                        tracing::warn!("an email too large to fetch is left as it was");
                        continue;
                    }
                    if !emails.iter().any(|e| &e.id == id) {
                        for row in self.store.jmap_rows(self.account, id)? {
                            changed.insert(row.folder_id);
                            self.store.delete_message_rows(&[row.message_id])?;
                        }
                    }
                }
                // Read after this batch's deletes, which can raise a floor.
                let mut floors = Floors::new();
                // Oldest first, so new mail is never placed below new mail
                // this batch placed already, and listed as older (#2545
                // review): the ids come sorted by id, not by date.
                let mut emails = emails;
                emails.sort_by_key(|e| e.received_at);
                for e in &emails {
                    let created = changes.created.contains(&e.id);
                    touched = touched.saturating_add(self.place(
                        e,
                        created,
                        &mut floors,
                        &mut changed,
                        &mut held,
                    )?);
                }
            }
            let give_up = if held.is_empty() {
                false
            } else if let Some(decided) = gave_up {
                decided
            } else {
                let decided = self.give_up_holding()?;
                gave_up = Some(decided);
                decided
            };
            if give_up {
                self.store.owe_flags(&held)?;
            }
            if !held.is_empty() && !give_up {
                tracing::info!(
                    account = self.account.0,
                    "server changes held back for queued actions; Email state kept"
                );
            } else {
                if changes.new_state.is_empty() {
                    // RFC 8620 §5.2 requires a state. None is no state to keep: the state
                    // stays where it was, and the next sync asks for these changes again,
                    // which is harmless (#1909). With `hasMoreChanges` too (queued
                    // actions held the start-over off, above), there's no state to ask
                    // for the next page from, so the loop stops below and the next sync
                    // asks from the kept state again (#2522 review).
                    tracing::warn!(
                        account = self.account.0,
                        "Email/changes gave no newState; Email state kept"
                    );
                } else {
                    self.store
                        .set_jmap_state(self.account, EMAIL, &changes.new_state)?;
                }
                // A later page can still bring a moved copy, so orphan colour hides age only
                // after the last one (#1261). Best effort: the next sync ages them again.
                if !changes.has_more_changes {
                    if let Err(e) = self
                        .store
                        .account_synced_at(self.account, started, &waiting)
                    {
                        tracing::warn!(
                            account = self.account.0,
                            error = %e,
                            "orphan colour hides not aged yet"
                        );
                    }
                }
            }
            for folder in changed {
                self.listener
                    .on_event(CoreEvent::MessagesChanged { folder_id: folder });
            }
            if !changes.has_more_changes
                || changes.new_state == since
                || changes.new_state.is_empty()
            {
                break;
            }
            since = changes.new_state;
        }
        if held.is_empty() {
            self.store.clear_held_syncs(&self.held_scope())?;
        }
        // Best effort: what isn't read now stays owed for the next sync (#708).
        match self.pay_owed_flags().await {
            Ok(n) => touched = touched.saturating_add(n),
            Err(e) => {
                tracing::debug!(account = self.account.0, error = %e, "owed flags not read yet")
            }
        }
        Ok(touched)
    }

    fn held_scope(&self) -> String {
        format!("jmap:{}", self.account.0)
    }

    /// After [`super::incremental::HOLD_SYNCS`] syncs holding something back,
    /// or a day, the Email state moves on and the held messages are owed a
    /// re-read (#708). IMAP no longer waits at all: it owes a held change at
    /// once and moves on (#961, #971). Here the debt starts only then: a server that can't calculate changes from the kept
    /// state answers `cannotCalculateChanges`, and the sync starts over
    /// (RFC 8620 §5.2), so no reset can lose a held change.
    fn give_up_holding(&self) -> Result<bool, SyncError> {
        let scope = self.held_scope();
        let now = super::incremental::unix_now();
        let (count, since) = self.store.note_held_sync(&scope, now)?;
        if count <= super::incremental::HOLD_SYNCS
            && now.saturating_sub(since) < super::incremental::HOLD_SECS
        {
            return Ok(false);
        }
        self.store.clear_held_syncs(&scope)?;
        tracing::info!(
            account = self.account.0,
            syncs = count,
            "held-back changes owed; the Email state moves on"
        );
        Ok(true)
    }

    /// `Email/get` of the owed emails nothing is queued on any more: stores
    /// the server's keywords and mailboxes, and forgets the debt (#708). At
    /// most [`OWED_PER_SYNC`] rows a sync, so a large debt (every row held
    /// before the first state, #2524) is paid across syncs. Each batch is
    /// written and paid before the next is asked for, so an error keeps only
    /// the rest owed. An id the server lists in `notFound` (RFC 8620 §5.1)
    /// is gone: its owed rows are deleted, as `Email/changes` would for a
    /// destroyed one (#2524). An email whose answer alone is over the cap is
    /// not gone, and one the server leaves out of both `list` and `notFound`
    /// (twice: it is asked for once more at once) may not be: either is kept
    /// as it is and paid, since asking for it at every sync would most
    /// likely be answered the same way, and would keep it ahead of the rows
    /// after it (#2524 review). An answer with no `notFound` at all is read
    /// as listing every id it leaves out ([`Fetched::not_found`]). A row whose
    /// change is held back for a queued action again stays owed.
    async fn pay_owed_flags(&mut self) -> Result<usize, SyncError> {
        let ready = self
            .store
            .flags_owed_ready_jmap(self.account, OWED_PER_SYNC)?;
        if ready.is_empty() {
            return Ok(0);
        }
        // One email in two folders is two rows: asked for once.
        let mut ids: Vec<String> = ready.iter().map(|(_, id)| id.clone()).collect();
        ids.sort();
        ids.dedup();
        let mut changed: BTreeSet<FolderId> = BTreeSet::new();
        let mut n = 0usize;
        let mut result = Ok(());
        for batch in ids.chunks(self.get_batch()) {
            if let Err(e) = self
                .pay_owed_batch(&ready, batch, &mut changed, &mut n)
                .await
            {
                result = Err(e);
                break;
            }
        }
        // Also after a failure: the batches before it were written.
        for folder in changed {
            self.listener
                .on_event(CoreEvent::MessagesChanged { folder_id: folder });
        }
        result.map(|()| n)
    }

    /// One `Email/get` batch of [`Self::pay_owed_flags`]: `batch` is the ids
    /// asked for, `ready` every owed row of this sync.
    async fn pay_owed_batch(
        &mut self,
        ready: &[(MessageId, String)],
        batch: &[String],
        changed: &mut BTreeSet<FolderId>,
        n: &mut usize,
    ) -> Result<(), SyncError> {
        let Fetched {
            mut emails,
            mut too_large,
            mut not_found,
            ..
        } = self.get_splitting(batch).await?;
        // Ids left out of the answer are asked for once more at once, so one
        // short answer alone doesn't pay them unread (#2524 self-review).
        let unanswered: Vec<String> = batch
            .iter()
            .filter(|id| {
                !emails.iter().any(|e| &e.id == *id)
                    && !not_found.contains(id)
                    && !too_large.contains(id)
            })
            .cloned()
            .collect();
        if !unanswered.is_empty() {
            let mut again = self.get_splitting(&unanswered).await?;
            emails.append(&mut again.emails);
            too_large.append(&mut again.too_large);
            not_found.append(&mut again.not_found);
        }
        let mut held = Vec::new();
        let mut floors = Floors::new();
        for e in &emails {
            *n = n.saturating_add(self.place(e, false, &mut floors, changed, &mut held)?);
        }
        let mut paid = Vec::new();
        let mut gone = Vec::new();
        let mut kept_large = 0usize;
        let mut kept_unanswered = 0usize;
        for (row, id) in ready.iter().filter(|(_, id)| batch.contains(id)) {
            if emails.iter().any(|e| &e.id == id) {
                if !held.contains(row) {
                    paid.push(*row);
                }
            } else if not_found.contains(id) {
                // Only the owed row: another of the same email may have a
                // queued action, and is read once that is done.
                gone.push(*row);
            } else {
                // Too large to fetch, or left out of the answer: kept as it
                // is, and paid (#2524 review).
                if too_large.contains(id) {
                    kept_large = kept_large.saturating_add(1);
                } else {
                    kept_unanswered = kept_unanswered.saturating_add(1);
                }
                paid.push(*row);
            }
        }
        if kept_large > 0 {
            tracing::warn!(
                count = kept_large,
                "owed emails too large to fetch are kept as they are"
            );
        }
        if kept_unanswered > 0 {
            tracing::warn!(
                count = kept_unanswered,
                "owed emails the server left out of its answer are kept as they are"
            );
        }
        let mut folders = Vec::with_capacity(gone.len());
        for row in &gone {
            folders.push(self.store.jmap_row(*row)?.map(|r| (*row, r.folder_id)));
        }
        // A row the user queued an action on while `Email/get` was out stays,
        // still owed (#2524 self-review).
        let deleted = self.store.delete_owed_gone(&gone)?;
        for (row, folder) in folders.into_iter().flatten() {
            if deleted.contains(&row) {
                changed.insert(folder);
            }
        }
        *n = n.saturating_add(deleted.len());
        self.store.flags_paid(&paid)?;
        Ok(())
    }

    /// How many ids one `Email/get` asks for: [`GET_BATCH`], or fewer when
    /// the server's `maxObjectsInGet` (RFC 8620 §2) is lower.
    fn get_batch(&self) -> usize {
        self.session
            .max_objects_in_get
            .map_or(GET_BATCH, |n| n.min(GET_BATCH))
            .max(1)
    }

    /// How many ids one text `Email/get` asks for: [`Self::get_batch`], and
    /// never more than [`mailcrane_jmap::TEXT_BATCH`], so an honest answer
    /// fits the call cap (#1519). Each call's answer is written before the
    /// next is asked for, so a later call over the cap or failing loses none
    /// of the earlier ones' text.
    fn text_get_batch(&self) -> usize {
        self.get_batch().min(mailcrane_jmap::TEXT_BATCH)
    }

    /// `Email/get` of `ids`, in batches of at most the server's
    /// `maxObjectsInGet` (RFC 8620 §2), and never more than [`GET_BATCH`],
    /// each split while its answer is over the cap ([`Self::get_splitting`]).
    /// Also returns the ids whose answer alone is over the cap: the server
    /// has them, so a caller must not take them for gone (#1519 review).
    async fn get_in_batches(&self, ids: &[String]) -> Result<Fetched, JmapError> {
        let mut out = Fetched::default();
        for batch in ids.chunks(self.get_batch()) {
            let mut fetched = self.get_splitting(batch).await?;
            if out.state.is_empty() {
                out.state = fetched.state;
            }
            out.emails.append(&mut fetched.emails);
            out.too_large.append(&mut fetched.too_large);
            out.not_found.append(&mut fetched.not_found);
        }
        Ok(out)
    }

    /// `Email/get` of `batch`, split in halves while an answer is over the
    /// response cap (#1519 review): an honest batch of emails with long
    /// recipient lists can be, and asking for it again whole would fail at
    /// every run. An email whose answer alone is over the cap is in
    /// [`Fetched::too_large`]. Any other failure is returned as it is.
    async fn get_splitting(&self, batch: &[String]) -> Result<Fetched, JmapError> {
        let (state, answers, too_large) = get_splitting_with(batch, |ids| async move {
            let (state, emails, not_found) = mailcrane_jmap::get_emails_and_not_found(
                &self.session,
                &self.auth,
                &self.config,
                ids,
            )
            .await?;
            // An answer with no `notFound` at all says nothing either way:
            // an id it leaves out of `list` is taken as not found, as
            // `apply_changes` takes it (#2524 self-review).
            let not_found = not_found.unwrap_or_else(|| {
                ids.iter()
                    .filter(|id| !emails.iter().any(|e| &e.id == *id))
                    .cloned()
                    .collect()
            });
            let answers = emails
                .into_iter()
                .map(|e| Answer::Found(Box::new(e)))
                .chain(not_found.into_iter().map(Answer::NotFound))
                .collect::<Vec<_>>();
            Ok((state, answers))
        })
        .await?;
        let mut emails = Vec::new();
        let mut not_found = Vec::new();
        for answer in answers {
            match answer {
                Answer::Found(e) => emails.push(*e),
                Answer::NotFound(id) => not_found.push(id),
            }
        }
        Ok(Fetched {
            state,
            emails,
            too_large,
            not_found,
        })
    }

    /// Stores the email in each synced folder it's now in, and removes it
    /// from the folders it left. A folder whose first sync was cut off
    /// keeps and updates the rows it already holds (#1327 review).
    /// Adds to `held` the rows whose flag change was left out for a queued
    /// action.
    ///
    /// A row it adds for an email older than the oldest row the folder's
    /// paging stored is listed as a search's row: it lies outside that
    /// paging, and counted in it, it would push load-older's position past an
    /// email never loaded (#2535). So is a row of a folder with no paged row,
    /// unless the email is new (`created`, from `Email/changes`): new mail
    /// sorts at the top, where the paging starts, so it counts as paged; an
    /// old email moved in doesn't. Such a folder's rows are all listed, so
    /// they lie below where its paging reached: a created email older than
    /// one of them (an old email imported) does too, and is listed. One
    /// imported newer than all of them can't be told from new mail without a
    /// stored paging position, and counts as paged. A paging that reaches a listed row takes
    /// it off ([`Self::reached`], `store_into_with`). A tie with the floor
    /// isn't listed: the server may sort it above the floor, where no paging
    /// reaches it, and its mark would hold load-older on one position for
    /// good; counted, it shares the floor's place in either order. The row
    /// and its listing are written in one transaction, so a failure leaves
    /// neither; a row already there keeps its listing as it is (#2535
    /// review). `floors` caches each folder's floor for the batch.
    fn place(
        &self,
        e: &JmapEmail,
        created: bool,
        floors: &mut Floors,
        changed: &mut BTreeSet<FolderId>,
        held: &mut Vec<MessageId>,
    ) -> Result<usize, SyncError> {
        let mut n = 0usize;
        let rows = self.store.jmap_rows(self.account, &e.id)?;
        let mut wanted = Vec::new();
        for (folder, mailbox) in self.store.jmap_mailboxes(self.account)? {
            if !e.mailbox_ids.iter().any(|m| m == &mailbox) {
                continue;
            }
            let synced = self
                .store
                .get_folder(folder)?
                .is_some_and(|f| f.details.uidvalidity.is_some());
            let held_here = rows.iter().any(|r| r.folder_id == folder);
            // A folder that holds mail counts as open even while it waits for its first
            // sync to run (again): else an email another client moves into it now would
            // be dropped from where it was and never reach it (#1347 review).
            if synced || held_here || self.store.count_folder_messages(folder)? > 0 {
                wanted.push((folder, held_here));
            }
        }
        for row in rows {
            if !wanted.iter().any(|(f, _)| *f == row.folder_id) {
                self.store.delete_message_rows(&[row.message_id])?;
                floors.remove(&row.folder_id);
                changed.insert(row.folder_id);
                n = n.saturating_add(1);
            }
        }
        for (folder, held_here) in wanted {
            // Only a row added here needs the floor: one already there keeps its listing.
            let paging = if held_here {
                None
            } else {
                self.store.jmap_paging(folder)?
            };
            let unpaged = if held_here {
                false
            } else if paging.as_ref().is_some_and(|p| p.at_end) {
                // The paging saw the whole folder: every row is inside it (#2548).
                false
            } else if let Some(reached) = paging.and_then(|p| p.received_at) {
                // Where the paging reached is kept (#2548): below it, the row
                // is outside the paging; at or above it, inside, new or not.
                e.received_at < reached
            } else {
                let floor = match floors.get(&folder) {
                    Some(floor) => *floor,
                    None => {
                        let floor = self.store.jmap_paged_floor(folder)?;
                        floors.insert(folder, floor);
                        floor
                    }
                };
                let unpaged = match floor {
                    Some(f) => e.received_at < f,
                    // New mail at the top. Not an old email imported (also `created`)
                    // that sorts below a row the folder holds, all of them listed.
                    None => {
                        !created
                            || self
                                .store
                                .jmap_newest_date(folder)?
                                .is_some_and(|newest| e.received_at < newest)
                    }
                };
                if !unpaged {
                    // Counted as paged, it may be the folder's new floor.
                    let lower = floor.map_or(e.received_at, |f| f.min(e.received_at));
                    floors.insert(folder, Some(lower));
                }
                unpaged
            };
            let upserted = self.store.upsert_jmap_email_listed(
                &jmap_header_row(folder, e),
                &e.id,
                &e.blob_id,
                jmap_priority(e),
                unpaged,
            )?;
            if upserted.held_back {
                held.push(upserted.id);
            }
            changed.insert(folder);
            n = n.saturating_add(1);
        }
        Ok(n)
    }

    /// Forgets every folder's emails and the Email state, so each folder
    /// fills again on its next sync.
    fn start_over(&self) -> Result<(), SyncError> {
        // Everything is read again: nothing is held back any more (#841 review).
        self.store.clear_held_syncs(&self.held_scope())?;
        for (folder, _) in self.store.jmap_mailboxes(self.account)? {
            self.forget_and_report(folder)?;
        }
        self.store.clear_jmap_state(self.account, EMAIL)?;
        // Every folder syncs from the start again: none needs a catch-up, and
        // each first sync stamps its folder.
        self.store.clear_jmap_state(self.account, CATCH_UP)?;
        self.store.clear_jmap_state(self.account, GAVE_UP)?;
        Ok(())
    }

    /// Forgets `folder`'s emails, so it fills again on its next sync, and
    /// tells the user of the queued actions that went with them.
    fn forget_and_report(&self, folder: FolderId) -> Result<(), SyncError> {
        let dropped = self.store.forget_folder(folder)?;
        self.listener
            .on_event(CoreEvent::MessagesChanged { folder_id: folder });
        // Its queued changes were keyed by the rows just forgotten (#517).
        for op in dropped {
            let Some(action) = crate::actions::user_action(op.kind) else {
                continue;
            };
            tracing::warn!(
                folder = folder.0,
                kind = ?op.kind,
                "queued action dropped: the folder was refreshed from the server"
            );
            self.listener.on_event(CoreEvent::ActionFailed {
                account_id: self.account,
                action,
                message_ids: op.message_ids,
                reason: crate::events::SyncErrorKind::FolderReset,
            });
        }
        Ok(())
    }

    async fn body_inner(&mut self, message: MessageId) -> Result<(), SyncError> {
        let header = self
            .store
            .get_message_header(message)?
            .ok_or(SyncError::UnknownMessage)?;
        if header.body_state == BodyState::Fetched {
            return Ok(());
        }
        let row = self
            .store
            .jmap_row(message)?
            .ok_or(SyncError::UnknownMessage)?;
        let raw = match mailcrane_jmap::download_blob(
            &self.session,
            &self.auth,
            &self.config,
            &row.blob_id,
        )
        .await
        {
            Ok(raw) => raw,
            Err(JmapError::Http(404)) => return Err(SyncError::MessageGone),
            Err(e) => return Err(e.into()),
        };
        // Only while the row is still this email: ids are reused (#488).
        super::initial::save_opened_body(
            self.store,
            message,
            mailcrane_store::RowIdentity::Jmap {
                account: self.account,
                email_id: &row.email_id,
            },
            &raw,
        )?;
        self.listener.on_event(CoreEvent::MessagesChanged {
            folder_id: header.details.folder_id,
        });
        Ok(())
    }
}

/// An identity as the store keeps it.
fn stored_identity(i: mailcrane_jmap::Identity) -> mailcrane_store::StoredIdentity {
    let address = |a: mailcrane_jmap::JmapAddress| mailcrane_store::IdentityAddress {
        name: a.name,
        email: a.email,
    };
    mailcrane_store::StoredIdentity {
        identity_id: i.id,
        name: i.name,
        email: i.email,
        reply_to: i.reply_to.into_iter().map(address).collect(),
        bcc: i.bcc.into_iter().map(address).collect(),
        text_signature: i.text_signature,
        html_signature: i.html_signature,
        may_delete: i.may_delete,
    }
}

/// The sender's priority from a JMAP email's header values (#264).
fn jmap_priority(e: &JmapEmail) -> mailcrane_store::Priority {
    let [x, importance, priority] = &e.priority_headers;
    crate::convert_priority(mailcrane_mime::priority_of(
        x.as_deref(),
        importance.as_deref(),
        priority.as_deref(),
    ))
}

/// Whether a failed call is worth trying again later.
/// Whether the server's state of an email shows `action` carried out.
fn applied(action: &mailcrane_jmap::EmailAction, email: Option<&JmapEmail>) -> bool {
    use mailcrane_jmap::EmailAction;
    match action {
        EmailAction::Destroy => email.is_none(),
        EmailAction::Keyword { keyword, on } => {
            email.is_some_and(|e| e.keywords.iter().any(|k| k == keyword) == *on)
        }
        EmailAction::Move { to, .. } => {
            email.is_some_and(|e| e.mailbox_ids.iter().any(|m| m == to))
        }
    }
}

fn transient(e: &JmapError) -> bool {
    matches!(e, JmapError::Network | JmapError::Timeout)
        || matches!(e, JmapError::Http(code) if *code >= 500)
}

/// A mailbox role as a folder role (RFC 8621 §2, the IANA mailbox roles).
/// `flagged` is virtual ([`virtual_role`], #461) and `important` an
/// ordinary mailbox: neither gets a folder role.
fn folder_role(role: &MailboxRole) -> Option<FolderRole> {
    Some(match *role {
        MailboxRole::Inbox => FolderRole::Inbox,
        MailboxRole::Drafts => FolderRole::Drafts,
        MailboxRole::Sent => FolderRole::Sent,
        MailboxRole::Archive => FolderRole::Archive,
        MailboxRole::Junk => FolderRole::Spam,
        MailboxRole::Trash => FolderRole::Trash,
        MailboxRole::All => FolderRole::All,
        MailboxRole::Flagged | MailboxRole::Important => return None,
    })
}

/// A mailbox role as a virtual folder (#390, #461). Only `flagged`, as
/// IMAP's `\Flagged`: `important` (RFC 8457 §3) can be a real folder, and
/// IMAP counts it as virtual only on Gmail, which has no JMAP.
fn virtual_role(role: &MailboxRole) -> Option<VirtualRole> {
    match *role {
        MailboxRole::Flagged => Some(VirtualRole::Starred),
        _ => None,
    }
}
/// The last path segment: a JMAP mailbox's own name, still escaped (see
/// [`escape_segment`]).
fn leaf(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The folders that may hold two mailboxes' mail since before #1434, when
/// paths joined raw names: a mailbox named `a/b` and the child `b` of `a`
/// shared one `a/b` folder. Run on the first refresh after the upgrade only
/// (the caller's to check: later, a new mailbox named `a/b` looks the same).
/// Mailboxes whose old, unescaped paths are equal shared a folder if one of
/// their folders was still at that path `before` (folder → path): their
/// folders that existed `before` are returned, to fill again from the
/// server. Comparing the old paths, not an old path against the new ones,
/// keeps a name holding `%` from matching another (#1434 review), and finds
/// the merge again on a retry after a failed refresh, while the old folder
/// still has its path.
fn merged_by_a_slash(
    rows: &[(String, NewFolder)],
    ids: &[(String, FolderId)],
    before: &HashMap<FolderId, String>,
) -> BTreeSet<FolderId> {
    let folder_of: HashMap<&str, FolderId> = ids.iter().map(|(id, f)| (id.as_str(), *f)).collect();
    let mut by_old_path: HashMap<String, Vec<FolderId>> = HashMap::new();
    for (id, f) in rows {
        if let Some(&folder) = folder_of.get(id.as_str()) {
            by_old_path
                .entry(jmap_path_names(&f.remote_name).join("/"))
                .or_default()
                .push(folder);
        }
    }
    let mut merged = BTreeSet::new();
    for (old_path, folders) in by_old_path {
        let shared = folders.len() > 1
            && folders
                .iter()
                .any(|f| before.get(f).is_some_and(|p| *p == old_path));
        if shared {
            merged.extend(folders.into_iter().filter(|f| before.contains_key(f)));
        }
    }
    merged
}

/// A mailbox name as one segment of a folder path (#1434): `%` becomes
/// `%25`, then `/` becomes `%2F`, so a name holding `/` never reads as a
/// parent and child, and NUL becomes `%00`, so no path holds one: the store
/// uses such paths while it renames folders. A JMAP name may hold any
/// character (RFC 8621 §2); the path is ours, so the name shown stays the
/// server's.
fn escape_segment(name: &str) -> Cow<'_, str> {
    if name.contains(['%', '/', '\0']) {
        Cow::Owned(
            name.replace('%', "%25")
                .replace('/', "%2F")
                .replace('\0', "%00"),
        )
    } else {
        Cow::Borrowed(name)
    }
}

/// The mailbox names a JMAP folder's path is made of, outermost first: its
/// remote name split at `/`, each segment unescaped (#1434).
pub fn jmap_path_names(path: &str) -> Vec<Cow<'_, str>> {
    path.split('/').map(unescape_segment).collect()
}

/// The mailbox name of one path segment: [`escape_segment`] undone. A `%`
/// that doesn't start `%25`, `%2F` or `%00` stays as it is.
fn unescape_segment(segment: &str) -> Cow<'_, str> {
    if !segment.contains('%') {
        return Cow::Borrowed(segment);
    }
    let mut out = String::with_capacity(segment.len());
    let mut rest = segment;
    while let Some((before, tail)) = rest.split_once('%') {
        out.push_str(before);
        if let Some(after) = tail.strip_prefix("25") {
            out.push('%');
            rest = after;
        } else if let Some(after) = tail.strip_prefix("2F") {
            out.push('/');
            rest = after;
        } else if let Some(after) = tail.strip_prefix("00") {
            out.push('\0');
            rest = after;
        } else {
            out.push('%');
            rest = tail;
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

#[path = "jmap_outbox.rs"]
mod outbox;

#[path = "jmap_search.rs"]
mod search;

/// Whether `query` has something a JMAP server searches (#1573 review).
pub(super) fn server_searches(query: &crate::search::SearchQuery) -> bool {
    !search::jmap_search(query).is_empty()
}

#[cfg(test)]
mod path_tests {
    use super::{escape_segment, jmap_path_names, merged_by_a_slash, unescape_segment};
    use mailcrane_store::{AccountId, FolderId, NewFolder};
    use proptest::prelude::*;
    use std::collections::HashMap;

    /// Mailbox `id` at (new, escaped) `path`, in folder `folder`.
    fn row(id: &str, path: &str) -> (String, NewFolder) {
        let f = NewFolder {
            account_id: AccountId(1),
            remote_name: path.into(),
            display_name: String::new(),
            delimiter: Some("/".into()),
            role: None,
            uidvalidity: None,
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        };
        (id.into(), f)
    }

    fn merged(listed: &[(&str, &str, i64)], before: &[(i64, &str)]) -> Vec<i64> {
        let rows: Vec<_> = listed.iter().map(|(id, path, _)| row(id, path)).collect();
        let ids: Vec<_> = listed
            .iter()
            .map(|(id, _, f)| ((*id).to_string(), FolderId(*f)))
            .collect();
        let before: HashMap<_, _> = before
            .iter()
            .map(|(f, p)| (FolderId(*f), (*p).to_string()))
            .collect();
        merged_by_a_slash(&rows, &ids, &before)
            .into_iter()
            .map(|f| f.0)
            .collect()
    }

    /// #1434 review: mailboxes share a folder only if their old paths were equal; a `%` in a
    /// name neither makes nor hides a match.
    #[test]
    fn only_mailboxes_with_one_old_path_shared_a_folder() {
        // Child "b" of "a" kept folder 2 at "a/b"; the one named "a/b" is new (3).
        assert_eq!(
            merged(&[("m2", "a/b", 2), ("m3", "a%2Fb", 3)], &[(2, "a/b")]),
            [2]
        );
        // Retried after a failed refresh: both folders exist, the old one at its old path.
        assert_eq!(
            merged(
                &[("m2", "a/b", 2), ("m3", "a%2Fb", 3)],
                &[(2, "a/b"), (3, "a%2Fb")]
            ),
            [2, 3]
        );
        // A name holding "%" (old path "a/b%" for both).
        assert_eq!(
            merged(
                &[("m2", "a/b%25", 2), ("m3", "a%2Fb%25", 3)],
                &[(2, "a/b%")]
            ),
            [2]
        );
        // Named literally "a%2Fb" (old path "a%2Fb") and named "a/b" (old path "a/b"): apart.
        assert!(merged(
            &[("z", "a%252Fb", 1), ("x", "a%2Fb", 2)],
            &[(1, "a%2Fb"), (2, "a/b")]
        )
        .is_empty());
    }

    #[test]
    fn names_with_a_slash_or_percent_are_escaped() {
        for (name, segment) in [
            ("a/b", "a%2Fb"),
            ("50%", "50%25"),
            ("%", "%25"),
            ("/", "%2F"),
            ("//", "%2F%2F"),
            ("/a/", "%2Fa%2F"),
            ("%2F", "%252F"),
            ("\0jmap-rename-7", "%00jmap-rename-7"),
            ("Work", "Work"),
            ("Ünïcode", "Ünïcode"),
        ] {
            assert_eq!(escape_segment(name), segment, "{name}");
            assert_eq!(unescape_segment(segment), name, "{segment}");
        }
        assert_eq!(jmap_path_names("a/a%2Fb"), ["a", "a/b"]);
    }

    proptest! {
        #[test]
        fn escaping_round_trips_and_never_holds_a_slash(s in "[/%2F05éж\0]{0,12}") {
            let escaped = escape_segment(&s);
            prop_assert!(!escaped.contains(['/', '\0']));
            prop_assert_eq!(unescape_segment(&escaped), s.as_str());
        }
    }
}

#[cfg(test)]
mod catch_up_list_tests {
    use super::{format_catch_up_list, parse_catch_up_list};
    use mailcrane_store::FolderId;

    /// #1907 review: a mark survives the round trip; a bare id, as written
    /// before marks, has none; an entry that can't be read is left out.
    #[test]
    fn the_catch_up_list_keeps_each_mark() {
        let list = parse_catch_up_list("3 7:41:1764000000 x 9:1");
        assert_eq!(list.get(&FolderId(3)), Some(&None));
        assert_eq!(list.get(&FolderId(7)), Some(&Some((41, 1_764_000_000))));
        assert_eq!(list.get(&FolderId(9)), Some(&None));
        assert_eq!(list.len(), 3);
        assert_eq!(format_catch_up_list(&list), "3 7:41:1764000000 9");
        assert_eq!(parse_catch_up_list(&format_catch_up_list(&list)), list);
    }
}

/// What [`text_bodies_with`] got for one call's `ids`.
#[derive(Debug, Default)]
struct TextReply {
    /// The texts the server returned.
    texts: Vec<mailcrane_jmap::EmailText>,
    /// How many of `ids`, from the first, were asked for: the others were
    /// not, and keep no state for a later batch.
    asked: usize,
    /// Asked for alone and failed with a lasting error ([`is_lasting`], not
    /// [`about_the_account`]): the caller decides whether that's the email's
    /// fault or the server's.
    failed: Vec<String>,
    /// How many of [`Self::failed`], from the first, failed before an
    /// answer of this call ([`Self::answered`]).
    followed: usize,
    /// The first of those errors.
    fault: Option<JmapError>,
    /// A failure for now, or about the account, after some of `ids` were
    /// asked for: the call ended there.
    stopped: Option<JmapError>,
    /// The server answered about at least one email: with its text, or with
    /// an answer over the cap. An empty answer (an email it no longer has)
    /// doesn't count, so a server failing on every body isn't taken for
    /// one that answers (#2156 review).
    answered: bool,
    /// Emails whose answer was over the call cap alone, and again at
    /// [`mailcrane_jmap::TEXT_VALUE_RETRY_BYTES`]: their text is read from
    /// the downloaded message instead (#2454). They are among the `asked`
    /// ones, and have no entry in [`Self::texts`].
    needs_download: Vec<String>,
}

/// What [`JmapSyncer::get_splitting`] fetched.
#[derive(Debug, Default)]
pub(super) struct Fetched {
    /// The state the first answered call gave, empty if none was: the
    /// oldest, so changes after it are asked for again rather than missed.
    pub(super) state: String,
    /// The emails the server returned.
    pub(super) emails: Vec<JmapEmail>,
    /// The ids whose answer alone was over the response cap.
    pub(super) too_large: Vec<String>,
    /// The ids the server says it doesn't have (`notFound`, RFC 8620 §5.1),
    /// or, from an answer with no `notFound`, the ids it left out of `list`.
    /// One in neither this nor `emails` was left out of an answer that has a
    /// `notFound`: nothing is known about it (#2524 review).
    pub(super) not_found: Vec<String>,
}

/// One entry of an `Email/get` answer, as [`JmapSyncer::get_splitting`]
/// gathers them.
enum Answer {
    /// In `list`.
    Found(Box<JmapEmail>),
    /// In `notFound`.
    NotFound(String),
}

/// Asks `get` for `ids`, and asks again for each half of a call whose
/// answer is over the response cap ([`JmapError::TooLarge`]), until a call
/// is answered or asks for one email. Returns what the calls returned, in
/// the order asked for, the state the first answered call gave, and the ids
/// whose answer alone was over the cap. Any other failure is returned
/// (#1519 review).
async fn get_splitting_with<'a, T, F, Fut>(
    ids: &'a [String],
    get: F,
) -> Result<(String, Vec<T>, Vec<String>), JmapError>
where
    F: Fn(&'a [String]) -> Fut,
    Fut: std::future::Future<Output = Result<(String, Vec<T>), JmapError>>,
{
    let mut state = String::new();
    let mut found = Vec::new();
    let mut too_large = Vec::new();
    // Still to ask for, the next on top.
    let mut todo: Vec<&'a [String]> = vec![ids];
    while let Some(batch) = todo.pop() {
        if batch.is_empty() {
            continue;
        }
        match get(batch).await {
            Ok((s, mut items)) => {
                if state.is_empty() {
                    state = s;
                }
                found.append(&mut items);
            }
            Err(JmapError::TooLarge) if batch.len() == 1 => {
                too_large.extend(batch.iter().cloned());
            }
            Err(JmapError::TooLarge) => {
                let (first, second) = batch.split_at(batch.len() / 2);
                todo.push(second);
                todo.push(first);
            }
            Err(e) => return Err(e),
        }
    }
    Ok((state, found, too_large))
}

/// Asks `get` for the text of `ids`. An answer over the response cap, or a
/// lasting failure that isn't about the account ([`is_lasting`],
/// [`about_the_account`]), is asked for again one email at a time, for the
/// first [`TEXT_ONE_BY_ONE`] only. An email whose answer alone is over the cap
/// has no text; one that fails alone with a lasting error is in
/// [`TextReply::failed`]. A failure for now, or about the account, is
/// returned when nothing was asked for yet; after that the call ends with
/// what was read, and the failure in [`TextReply::stopped`].
#[cfg(test)]
async fn text_bodies_with<'a, F, Fut>(ids: &'a [String], get: F) -> Result<TextReply, JmapError>
where
    F: Fn(&'a [String]) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<mailcrane_jmap::EmailText>, JmapError>>,
{
    // No smaller ask here: an email over the cap alone is to be downloaded.
    text_bodies_between(
        ids,
        get,
        |_| async { Err(JmapError::TooLarge) },
        &mut async || true,
    )
    .await
}

/// Keeps the texts of the smaller ask ([`text_bodies_between`]) that came
/// whole, and names the emails with a value cut at that size in
/// [`TextReply::needs_download`]: indexed as they are, a word past the cut
/// could never be found (#2454). So is one with text left out (more text
/// parts than are read), which the download reads whole. An encrypted one
/// is kept as it is: it is never downloaded, and has no text.
fn keep_whole_texts(reply: &mut TextReply, texts: Vec<mailcrane_jmap::EmailText>) {
    for text in texts {
        if !text.encrypted && (text.incomplete || text.parts.iter().any(|p| p.truncated)) {
            reply.needs_download.push(text.id);
        } else {
            reply.texts.push(text);
        }
    }
}

/// [`text_bodies_with`] with a hook run before each one-by-one call, each
/// of which follows the first call (#2458): when it answers `false`, no
/// more is asked for and what was read is returned (those not asked for
/// are beyond [`TextReply::asked`]).
///
/// An email asked for alone whose answer is over the cap is asked for again
/// with `get_small`, which asks for much smaller values (#2454): its texts
/// are used if every value fits, and if that answer is over the cap too the email is
/// named in [`TextReply::needs_download`].
async fn text_bodies_between<'a, F, Fut, G, GFut>(
    ids: &'a [String],
    get: F,
    get_small: G,
    between: &mut impl AsyncFnMut() -> bool,
) -> Result<TextReply, JmapError>
where
    F: Fn(&'a [String]) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<mailcrane_jmap::EmailText>, JmapError>>,
    G: Fn(&'a [String]) -> GFut,
    GFut: std::future::Future<Output = Result<Vec<mailcrane_jmap::EmailText>, JmapError>>,
{
    let lasting = |e: &JmapError| is_lasting(e) && !about_the_account(e);
    let mut reply = TextReply::default();
    match get(ids).await {
        Ok(texts) => {
            reply.answered = !texts.is_empty();
            reply.texts = texts;
            reply.asked = ids.len();
            return Ok(reply);
        }
        Err(JmapError::TooLarge) if ids.len() == 1 => {
            if !between().await {
                return Ok(reply);
            }
            reply.asked = 1;
            match get_small(ids).await {
                Ok(texts) => {
                    reply.answered = true;
                    keep_whole_texts(&mut reply, texts);
                }
                Err(JmapError::TooLarge) => {
                    reply.answered = true;
                    reply.needs_download = ids.to_vec();
                }
                // Answered about (over the cap): the failure is the email's.
                Err(e) if lasting(&e) => {
                    reply.answered = true;
                    reply.failed = ids.to_vec();
                    reply.followed = 1;
                    reply.fault = Some(e);
                }
                Err(e) => return Err(e),
            }
            return Ok(reply);
        }
        Err(e) if lasting(&e) && ids.len() == 1 => {
            reply.failed = ids.to_vec();
            reply.fault = Some(e);
            reply.asked = 1;
            return Ok(reply);
        }
        Err(e) if lasting(&e) => {}
        Err(e) => return Err(e),
    }
    for id in ids.iter().take(TEXT_ONE_BY_ONE) {
        if !between().await {
            break;
        }
        // Whether the server answered about this email: with its text, or
        // with an answer over the cap. An email it no longer has (an empty
        // answer) isn't one (#2156 review).
        let answer = match get(std::slice::from_ref(id)).await {
            Ok(texts) => {
                let some = !texts.is_empty();
                reply.texts.extend(texts);
                some
            }
            Err(JmapError::TooLarge) => {
                if !between().await {
                    break;
                }
                match get_small(std::slice::from_ref(id)).await {
                    Ok(texts) => {
                        keep_whole_texts(&mut reply, texts);
                        true
                    }
                    Err(JmapError::TooLarge) => {
                        reply.needs_download.push(id.clone());
                        true
                    }
                    // The server answered about it (over the cap), so the
                    // failure is this email's: no text, as before #2454.
                    Err(e) if lasting(&e) => {
                        reply.failed.push(id.clone());
                        reply.fault.get_or_insert(e);
                        true
                    }
                    Err(e) if reply.asked == 0 => return Err(e),
                    Err(e) => {
                        reply.stopped = Some(e);
                        break;
                    }
                }
            }
            Err(e) if lasting(&e) => {
                reply.failed.push(id.clone());
                reply.fault.get_or_insert(e);
                false
            }
            Err(e) if reply.asked == 0 => return Err(e),
            Err(e) => {
                reply.stopped = Some(e);
                break;
            }
        };
        if answer {
            // Those that failed before it did so alone.
            reply.answered = true;
            reply.followed = reply.failed.len();
        }
        reply.asked += 1;
    }
    Ok(reply)
}

#[cfg(test)]
mod text_tests {
    use super::*;
    use std::cell::Cell;

    /// #1519 review: a batch whose answer is over the cap is asked for again
    /// in halves until each answer fits, every email is found in order, and
    /// one too large alone is named, not lost or taken for gone. The state
    /// kept is the first answered call's, the oldest (#1519 self-review).
    #[tokio::test]
    async fn a_batch_over_the_cap_is_split_until_it_fits() {
        let ids: Vec<String> = (0..7).map(|i| format!("e{i}")).collect();
        let asked: std::cell::RefCell<Vec<usize>> = std::cell::RefCell::new(Vec::new());
        // Fits up to 2 emails; e5 never fits.
        let get = |batch: &[String]| {
            asked.borrow_mut().push(batch.len());
            let r = if batch.len() > 2 || batch.iter().any(|e| e == "e5") {
                Err(JmapError::TooLarge)
            } else {
                Ok((format!("s-{}", batch[0]), batch.to_vec()))
            };
            async move { r }
        };
        let (state, found, too_large) = get_splitting_with(&ids, get).await.expect("ok");
        assert_eq!(state, "s-e0");
        assert_eq!(found, ["e0", "e1", "e2", "e3", "e4", "e6"]);
        assert_eq!(too_large, ["e5"]);
        assert_eq!(*asked.borrow(), [7, 3, 1, 2, 4, 2, 2, 1, 1]);
        // Any other failure is returned as it is.
        let fails = |_: &[String]| async { Err::<(String, Vec<String>), _>(JmapError::Http(500)) };
        assert_eq!(
            get_splitting_with(&ids, fails).await.map(|_| ()),
            Err(JmapError::Http(500))
        );
        // A batch that fits is asked for once.
        let calls = Cell::new(0);
        let fits = |batch: &[String]| {
            calls.set(calls.get() + 1);
            let r = Ok((String::new(), batch.to_vec()));
            async move { r }
        };
        let (_, found, too_large) = get_splitting_with(&ids, fits).await.expect("ok");
        assert_eq!((found.len(), too_large.len(), calls.get()), (7, 0, 1));
    }

    fn text(id: &str) -> mailcrane_jmap::EmailText {
        mailcrane_jmap::EmailText {
            id: id.to_owned(),
            encrypted: false,
            parts: Vec::new(),
            incomplete: false,
        }
    }

    /// #2454 self-review: of the smaller ask's texts, one with a cut value
    /// or with text left out goes to the download, an encrypted one never
    /// does, and a whole one is kept.
    #[test]
    fn the_smaller_ask_keeps_whole_texts_and_downloads_the_rest() {
        let cut = mailcrane_jmap::EmailText {
            parts: vec![mailcrane_jmap::TextValue {
                html: false,
                value: "abc".into(),
                truncated: true,
            }],
            ..text("cut")
        };
        let left_out = mailcrane_jmap::EmailText {
            incomplete: true,
            ..text("left-out")
        };
        let encrypted = mailcrane_jmap::EmailText {
            encrypted: true,
            incomplete: true,
            ..text("encrypted")
        };
        let mut reply = TextReply::default();
        keep_whole_texts(&mut reply, vec![cut, left_out, encrypted, text("whole")]);
        assert_eq!(reply.needs_download, ["cut", "left-out"]);
        let kept: Vec<&str> = reply.texts.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(kept, ["encrypted", "whole"]);
    }

    /// #2454 self-review: an email over the cap whose smaller ask then fails
    /// with a lasting error was answered about, so the failure is its own
    /// (no text, as before #2454), not one of a run of failures that would
    /// end the batch as the server's.
    #[tokio::test]
    async fn a_failed_smaller_ask_after_an_answer_over_the_cap_is_the_emails() {
        let small_fails = |_: &[String]| async { Err(JmapError::Http(500)) };
        // Alone.
        let ids = vec!["e0".to_owned()];
        let r = text_bodies_between(
            &ids,
            |_| async { Err(JmapError::TooLarge) },
            small_fails,
            &mut async || true,
        )
        .await
        .expect("ok");
        assert!(r.answered);
        assert_eq!((r.failed.len(), r.followed, r.asked), (1, 1, 1));
        // One by one, after a first call over the cap together.
        let ids: Vec<String> = (0..3).map(|i| format!("e{i}")).collect();
        let r = text_bodies_between(
            &ids,
            |_| async { Err(JmapError::TooLarge) },
            small_fails,
            &mut async || true,
        )
        .await
        .expect("ok");
        assert!(r.answered);
        assert_eq!((r.failed.len(), r.followed, r.asked), (3, 3, 3));
    }

    /// #2458: the hook runs before each one-by-one call, none before the
    /// first call; a `false` ends the retries there, with what was read
    /// kept and the rest not asked for.
    #[tokio::test]
    async fn the_hook_runs_before_each_one_by_one_call_and_can_end_them() {
        let ids: Vec<String> = (0..6).map(|i| format!("e{i}")).collect();
        let calls = Cell::new(0);
        let too_large_together = |batch: &[String]| {
            calls.set(calls.get() + 1);
            let r = if batch.len() > 1 {
                Err(JmapError::TooLarge)
            } else {
                Ok(vec![text(&batch[0])])
            };
            async move { r }
        };
        // Always on: every call, the first included, and no hook before it.
        let hooked = Cell::new(0);
        let r = text_bodies_between(
            &ids,
            too_large_together,
            |_| async { Err(JmapError::TooLarge) },
            &mut async || {
                hooked.set(hooked.get() + 1);
                true
            },
        )
        .await
        .expect("ok");
        assert_eq!((r.asked, r.texts.len()), (TEXT_ONE_BY_ONE, TEXT_ONE_BY_ONE));
        assert_eq!(hooked.get(), TEXT_ONE_BY_ONE);
        assert_eq!(calls.get(), 1 + TEXT_ONE_BY_ONE);
        // Stopped at the third retry: two read, the rest not asked for, and
        // the third call never made.
        calls.set(0);
        let left = Cell::new(2);
        let r = text_bodies_between(
            &ids,
            too_large_together,
            |_| async { Err(JmapError::TooLarge) },
            &mut async || {
                let go = left.get() > 0;
                left.set(left.get() - 1);
                go
            },
        )
        .await
        .expect("a stop is no error");
        assert_eq!((r.asked, r.texts.len()), (2, 2));
        assert!(r.stopped.is_none() && r.fault.is_none());
        assert_eq!(calls.get(), 1 + 2);
    }

    /// #2139 self-review: an answer over the cap costs at most
    /// [`TEXT_ONE_BY_ONE`] more calls; the rest of the chunk isn't asked for.
    #[tokio::test]
    async fn an_answer_over_the_cap_asks_a_few_emails_one_at_a_time() {
        let ids: Vec<String> = (0..25).map(|i| format!("e{i}")).collect();
        let calls = Cell::new(0);
        let all_too_large = |_: &[String]| {
            calls.set(calls.get() + 1);
            async { Err(JmapError::TooLarge) }
        };
        let r = text_bodies_with(&ids, all_too_large).await.expect("ok");
        assert!(r.texts.is_empty() && r.failed.is_empty() && r.answered);
        assert_eq!(r.asked, TEXT_ONE_BY_ONE);
        assert_eq!(calls.get(), 1 + TEXT_ONE_BY_ONE);
        // One email too large: the others of the first few are read.
        let one_large = |ids: &[String]| {
            let r = if ids.len() > 1 || ids[0] == "e1" {
                Err(JmapError::TooLarge)
            } else {
                Ok(vec![text(&ids[0])])
            };
            async move { r }
        };
        let r = text_bodies_with(&ids, one_large).await.expect("ok");
        assert_eq!(ids_of(&r.texts), ["e0", "e2", "e3"]);
        assert_eq!(r.asked, TEXT_ONE_BY_ONE);
        // An answer that fits asks everything once.
        let fits = |ids: &[String]| {
            let r = Ok(ids.iter().map(|i| text(i)).collect());
            async move { r }
        };
        let r = text_bodies_with(&ids, fits).await.expect("ok");
        assert_eq!((r.texts.len(), r.asked), (25, 25));
    }

    fn ids_of(texts: &[mailcrane_jmap::EmailText]) -> Vec<&str> {
        texts.iter().map(|t| t.id.as_str()).collect()
    }

    /// #2139 follow-up: a lasting failure on one email is asked around like
    /// an answer over the cap; a failure for now, or about the account, isn't.
    #[tokio::test]
    async fn a_lasting_failure_is_reported_for_the_email_that_fails() {
        let ids: Vec<String> = (0..6).map(|i| format!("e{i}")).collect();
        for lasting in [
            JmapError::Http(500),
            JmapError::Malformed,
            JmapError::Method("invalidArguments".into()),
        ] {
            let poisoned = |ids: &[String]| {
                let r = if ids.iter().any(|i| i == "e2") {
                    Err(lasting.clone())
                } else {
                    Ok(ids.iter().map(|i| text(i)).collect())
                };
                async move { r }
            };
            let r = text_bodies_with(&ids, poisoned).await.expect("ok");
            assert_eq!(ids_of(&r.texts), ["e0", "e1", "e3"], "{lasting:?}");
            assert_eq!(
                (r.asked, r.failed.as_slice()),
                (TEXT_ONE_BY_ONE, &["e2".to_owned()][..])
            );
            assert_eq!(r.fault, Some(lasting.clone()));
            // e3 was read after e2 failed: e2 failed alone.
            assert!(r.answered);
            assert_eq!(r.followed, 1);
            // Alone (the oldest email left, or maxObjectsInGet 1): reported,
            // not returned, so the run goes on (#2156 review).
            let single = [String::from("e2")];
            let r = text_bodies_with(&single, poisoned).await.expect("ok");
            assert_eq!(
                (r.asked, r.failed.as_slice(), r.answered),
                (1, &single[..], false)
            );
            // A server failing every call answers about nothing.
            let calls = Cell::new(0);
            let down = |_: &[String]| {
                calls.set(calls.get() + 1);
                let e = lasting.clone();
                async move { Err(e) }
            };
            let r = text_bodies_with(&ids, down).await.expect("ok");
            assert_eq!((r.failed.len(), r.answered), (TEXT_ONE_BY_ONE, false));
            assert_eq!(calls.get(), 1 + TEXT_ONE_BY_ONE);
            // An email the server no longer has (an empty answer) isn't an
            // answer: the others failing still reads as the server's fault.
            let gone = |ids: &[String]| {
                let r = match ids {
                    [one] if one == "e1" => Ok(Vec::new()),
                    _ => Err(lasting.clone()),
                };
                async move { r }
            };
            let r = text_bodies_with(&ids, gone).await.expect("ok");
            assert_eq!((r.failed.len(), r.answered), (TEXT_ONE_BY_ONE - 1, false));
            // An email too large alone is an answer: the server answers about
            // single emails, so the failing one is that email's fault.
            let pair = [String::from("e0"), String::from("e1")];
            let huge = |ids: &[String]| {
                let r = match ids {
                    [one] if one == "e1" => Err(JmapError::TooLarge),
                    _ => Err(lasting.clone()),
                };
                async move { r }
            };
            let r = text_bodies_with(&pair, huge).await.expect("ok");
            assert_eq!((r.failed.as_slice(), r.answered), (&pair[..1], true));
            assert_eq!(r.followed, 1);
            // Failures after the last answer may be the server going down:
            // they aren't counted as followed by one.
            let late = |ids: &[String]| {
                let r = match ids {
                    [one] if one == "e0" => Ok(vec![text(one)]),
                    _ => Err(lasting.clone()),
                };
                async move { r }
            };
            let r = text_bodies_with(&ids, late).await.expect("ok");
            assert_eq!((r.failed.len(), r.followed, r.answered), (3, 0, true));
        }
        for for_now in [
            JmapError::Http(503),
            JmapError::Method("serverUnavailable".into()),
            JmapError::Method("unknownMethod".into()),
        ] {
            let calls = Cell::new(0);
            let fails = |_: &[String]| {
                calls.set(calls.get() + 1);
                let e = for_now.clone();
                async move { Err(e) }
            };
            assert!(text_bodies_with(&ids, fails).await.is_err(), "{for_now:?}");
            assert_eq!(calls.get(), 1, "{for_now:?}");
        }
    }

    /// #2139 follow-up self-review: a failure for now among the one-by-one
    /// calls keeps what was read before it; the rest stay unasked.
    #[tokio::test]
    async fn a_failure_for_now_one_by_one_keeps_what_was_read() {
        let ids: Vec<String> = (0..6).map(|i| format!("e{i}")).collect();
        let flaky = |ids: &[String]| {
            let r = match ids {
                [one] if one == "e2" => Err(JmapError::Http(503)),
                [one] => Ok(vec![text(one)]),
                _ => Err(JmapError::TooLarge),
            };
            async move { r }
        };
        let r = text_bodies_with(&ids, flaky).await.expect("ok");
        assert_eq!((ids_of(&r.texts), r.asked), (vec!["e0", "e1"], 2));
        assert_eq!(r.stopped, Some(JmapError::Http(503)));
        // Failing at the first: nothing was asked, so the failure is returned.
        let first = |ids: &[String]| {
            let r = if ids.len() == 1 {
                Err(JmapError::Http(503))
            } else {
                Err(JmapError::TooLarge)
            };
            async move { r }
        };
        assert_eq!(
            text_bodies_with(&ids, first).await.err(),
            Some(JmapError::Http(503))
        );
    }
}
