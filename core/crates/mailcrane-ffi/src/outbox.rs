//! The outbox for the apps (M2-06): Send queues the message and tries it at
//! once; the app's background sender calls `send_outbox` until nothing is
//! left, and the outbox screen lists, retries, edits and deletes.

use crate::actions::now;
use crate::compose::{ComposeDraft, SendFailure, SendResult};
use crate::messages::display_line;
use crate::secrets;
use crate::sync::{failed, SyncEngine, SyncFailure};
use mailcrane_core::compose::{self as core, PreparedSend};
use mailcrane_core::events;
use mailcrane_core::outbox::{self, NotPrepared, OutboxError, SendOutcome};
use mailcrane_core::secret_at_rest::{KeyState, KeyWrap, WrapError, WrapPolicy, Wrapped};
use mailcrane_core::secrets::SecretStore;
use mailcrane_store::{
    AccountId, OutboxId, OutboxMessage, OutboxState, ScheduleMode, SentCopy, Store,
};
use std::collections::BTreeMap;
use std::sync::Mutex;

/// The outbox messages this process is sending right now (#1932), by
/// database ([`Store::scope_of`]: ids start at 1 in every database) and id.
/// A message is marked before its claim makes it `sending`, so recovery
/// ([`SyncEngine::recover_outbox`]) never takes it for one a stopped app
/// left, and never queues it again while it goes out. Process-wide, not per
/// [`SyncEngine`]: the apps make an engine per call. Counted, as compose
/// and the background sender can both mark one message (only one of them
/// claims it): the mark holds until the last of them is done.
///
/// Scheduled messages handed to the server (`decide_scheduled`) are marked
/// too (#1940), though on Android the background sender runs that and
/// recovery one at a time per account (`AccountSends`).
static IN_FLIGHT: Mutex<BTreeMap<(String, i64), usize>> = Mutex::new(BTreeMap::new());

fn in_flight_set() -> std::sync::MutexGuard<'static, BTreeMap<(String, i64), usize>> {
    // A panic while it was held leaves the set itself whole.
    IN_FLIGHT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A send the server accepted whose record failed on every try: what is
/// needed to record it later.
#[derive(Debug, Clone)]
enum Unrecorded {
    /// A hold (#1978), for [`outbox::record_held`].
    Held {
        /// As the hand-over read it, shared so a pass doesn't copy its raw
        /// MIME (#1999 self-review).
        message: std::sync::Arc<OutboxMessage>,
        rejected: Vec<String>,
        /// The hand-over time, kept from the first attempt.
        at: i64,
    },
    /// A send from this device (#1996), for [`outbox::record_sent`].
    Sent(outbox::AcceptedSend),
}

/// The sends this process couldn't record, holds (#1978) and the device's
/// own (#1996), by database and id, as [`IN_FLIGHT`]. Left `sending` and
/// undecided, they look like a send a stopped app cut off, which recovery
/// queues again or gives to the device: it would send the message a second
/// time. So they count as in flight for recovery, [`decide_scheduled`]
/// tries to record them on every pass, and [`status`] counts them as held
/// so the sender comes back for that within [`outbox::HOLD_RECHECK_SECS`].
/// Lost with the process: a new one's recovery looks for them in Sent, and
/// sends again those it doesn't find, at most one extra copy (#1940; the
/// restart window in core's outbox docs).
static UNRECORDED: Mutex<BTreeMap<(String, i64), Unrecorded>> = Mutex::new(BTreeMap::new());

fn unrecorded_set() -> std::sync::MutexGuard<'static, BTreeMap<(String, i64), Unrecorded>> {
    UNRECORDED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn is_unrecorded(scope: &str, id: OutboxId) -> bool {
    unrecorded_set().contains_key(&(scope.to_owned(), id.0))
}

/// Whether this process is sending message `id` of the database `scope`
/// right now, or holds a record of its hand-over it couldn't write yet
/// (#1978): either way recovery leaves it alone.
fn is_in_flight(scope: &str, id: OutboxId) -> bool {
    // Each set's guard is dropped before the other is taken (#1999 review).
    let sending = in_flight_set().contains_key(&(scope.to_owned(), id.0));
    sending || is_unrecorded(scope, id)
}

/// Whether this process is sending message `id` right now (not counting
/// unrecorded holds).
fn is_sending_now(scope: &str, id: OutboxId) -> bool {
    in_flight_set().contains_key(&(scope.to_owned(), id.0))
}

/// Marks a message as being sent by this process until it is dropped, on
/// every return path (#1932).
struct InFlight {
    key: (String, i64),
}

impl InFlight {
    fn mark(scope: &str, id: OutboxId) -> Self {
        let key = (scope.to_owned(), id.0);
        *in_flight_set().entry(key.clone()).or_insert(0) += 1;
        Self { key }
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        let mut set = in_flight_set();
        match set.get_mut(&self.key) {
            Some(count) if *count > 1 => *count -= 1,
            _ => {
                set.remove(&self.key);
            }
        }
    }
}

/// Where a message in the outbox is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum OutboxEntryState {
    /// Waiting to be sent (perhaps after a failed try).
    Queued,
    /// Being sent now.
    Sending,
    /// Refused for good, or retried for a day. Retry, edit or delete it.
    Failed,
    /// Sent, but its copy couldn't be saved to the Sent folder. Retry saves
    /// the copy again (it never resends the message); Delete forgets it.
    NotSaved,
    /// Scheduled and handed to the mail server, which sends it at
    /// `send_at` even with the phone off. It can't be cancelled from here.
    HeldByServer,
}

/// Who sends a scheduled message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ScheduledBy {
    /// Not decided yet (the server hasn't been asked).
    Undecided,
    /// The mail server holds it (RFC 4865).
    Server,
    /// This device sends it at the time.
    Device,
}

/// A message in the outbox, for the outbox screen.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct OutboxEntry {
    pub id: i64,
    /// Recipients as typed, joined with ", ".
    pub to: String,
    pub subject: String,
    pub state: OutboxEntryState,
    /// The last error as a short code (`network`, `auth`, `refused`, ...);
    /// never server text.
    pub last_error: Option<String>,
    pub attempts: u32,
    /// When it's tried next (Unix seconds), for a queued message.
    pub next_attempt_at: i64,
    /// For a scheduled message: when it goes out (Unix seconds).
    pub send_at: Option<i64>,
    /// For a scheduled message: who sends it.
    pub scheduled_by: Option<ScheduledBy>,
    /// Whether to offer Send now (`send_outbox_now`): queued and waiting for
    /// its next try after a failed one (#1307).
    pub can_send_now: bool,
}

/// Why an outbox call failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum OutboxFailure {
    /// The message doesn't exist, or is being sent right now.
    #[error("not found or busy")]
    NotFound,
    /// The local database failed.
    #[error("storage failure")]
    Storage,
    /// The message is encrypted (#527) and the sender's own key couldn't
    /// open it (the screen lock, or the key wrap isn't installed). Nothing
    /// changed.
    #[error("the encrypted message couldn't be opened")]
    Locked,
}

impl From<OutboxError> for OutboxFailure {
    fn from(e: OutboxError) -> Self {
        match e {
            OutboxError::NotFound => Self::NotFound,
            OutboxError::Store(_) => Self::Storage,
            OutboxError::Locked => Self::Locked,
        }
    }
}

fn open(db_path: &str) -> Result<Store, OutboxFailure> {
    Store::open(db_path).map_err(|_| OutboxFailure::Storage)
}

fn enqueue_draft(db_path: &str, draft: ComposeDraft) -> Result<OutboxId, SendFailure> {
    let store = Store::open(db_path).map_err(|_| SendFailure::Storage)?;
    let draft: core::ComposeDraft = draft.into();
    Ok(enqueue_core(&store, &draft, None, 0, now())?)
}

/// Queues `draft`, signed or encrypted first when it asks for that (#527):
/// the sender's own OpenPGP key is reached through the installed key wrap,
/// an S/MIME key (#668) through the installed S/MIME keys.
pub(crate) fn enqueue_core(
    store: &Store,
    draft: &core::ComposeDraft,
    from: Option<mailcrane_store::DraftId>,
    not_before: i64,
    now: i64,
) -> Result<OutboxId, core::SendError> {
    if draft.protection().any() {
        let kw = send_key_wrap(draft.protection().scheme)?;
        let keys = crate::smime_keys::installed();
        enqueue_protected_core(store, kw.as_ref(), &keys, draft, from, not_before, now)
    } else {
        outbox::enqueue_from_draft(store, draft, from, not_before, now)
    }
}

/// The key wrap for a protected send in `scheme`. OpenPGP needs the installed
/// one; S/MIME never uses it (its keys are the platform keystore's), so a key
/// wrap that isn't installed yet doesn't stop an S/MIME send (#668).
pub(crate) fn send_key_wrap(
    scheme: core::Scheme,
) -> Result<std::sync::Arc<dyn KeyWrap>, core::SendError> {
    match (crate::key_wrap::key_wrap(), scheme) {
        (Ok(kw), _) => Ok(kw),
        (Err(_), core::Scheme::Smime) => Ok(std::sync::Arc::new(NoKeyWrap)),
        (Err(_), core::Scheme::OpenPgp) => Err(core::SendError::KeyUnavailable),
    }
}

/// Stands in for the key wrap on an S/MIME send when none is installed: every
/// call fails, and nothing on the S/MIME path makes one.
pub(crate) struct NoKeyWrap;

impl NoKeyWrap {
    fn failed() -> WrapError {
        WrapError::Failed {
            reason: "no key wrap installed".into(),
        }
    }
}

impl KeyWrap for NoKeyWrap {
    fn key_state(&self, _: WrapPolicy) -> Result<KeyState, WrapError> {
        Err(Self::failed())
    }

    fn create_key(&self, _: WrapPolicy) -> Result<(), WrapError> {
        Err(Self::failed())
    }

    fn delete_key(&self, _: WrapPolicy) -> Result<(), WrapError> {
        Err(Self::failed())
    }

    fn wrap(&self, _: WrapPolicy, _: &[u8], _: &[u8]) -> Result<Wrapped, WrapError> {
        Err(Self::failed())
    }

    fn unwrap(
        &self,
        _: WrapPolicy,
        _: &[u8],
        _: &[u8],
        _: &[u8],
    ) -> Result<zeroize::Zeroizing<Vec<u8>>, WrapError> {
        Err(Self::failed())
    }
}

/// [`enqueue_core`] for a draft that asks for protection, with the key wrap
/// and S/MIME keys given (tests pass their own; the globals can't be filled
/// in a test).
pub(crate) fn enqueue_protected_core(
    store: &Store,
    kw: &dyn KeyWrap,
    keys: &crate::smime_keys::ForeignSmimeKeys,
    draft: &core::ComposeDraft,
    from: Option<mailcrane_store::DraftId>,
    not_before: i64,
    now: i64,
) -> Result<OutboxId, core::SendError> {
    crate::compose::with_smime_keys(keys, |smime| {
        outbox::enqueue_protected_with(store, kw, smime, draft, from, not_before, now)
    })
}

/// [`outbox::schedule_protected_with`] through [`crate::compose::with_smime_keys`],
/// as [`enqueue_protected_core`].
pub(crate) fn schedule_protected_core(
    store: &Store,
    kw: &dyn KeyWrap,
    keys: &crate::smime_keys::ForeignSmimeKeys,
    draft: &core::ComposeDraft,
    send_at: i64,
    now: i64,
) -> Result<OutboxId, core::SendError> {
    crate::compose::with_smime_keys(keys, |smime| {
        outbox::schedule_protected_with(store, kw, smime, draft, send_at, now)
    })
}

/// Claims and prepares a message; in its own function so the `Store` (not
/// `Sync`) is dropped before the send awaits.
fn prepare_one(
    db_path: &str,
    secrets: &dyn SecretStore,
    id: OutboxId,
    options: &core::SendOptions,
) -> Result<Option<PreparedSend>, NotPrepared> {
    let store = Store::open(db_path).map_err(|_| NotPrepared::Error(core::SendError::Storage))?;
    outbox::prepare(&store, secrets, id, options, now())
}

/// Why [`record_one`] couldn't record a send.
#[derive(Debug)]
enum NotWritten {
    /// The store failed; nothing is known to have gone.
    Failed,
    /// The server accepted it, refusing `rejected`, but every try to record
    /// it failed (#1996): kept in [`UNRECORDED`] for the next pass.
    Accepted { rejected: Vec<String> },
}

/// Records a send, as core's [`outbox::record_attempt`] (tried again while
/// the store fails); one the server accepted that couldn't be recorded is
/// kept in [`UNRECORDED`].
async fn record_one(
    db_path: &str,
    id: OutboxId,
    attempt: core::SendAttempt,
) -> Result<SendOutcome, NotWritten> {
    let scope = Store::scope_of(db_path);
    let Ok(store) = Store::open(db_path) else {
        // No store to try: a send the server accepted is kept to record on
        // the next pass all the same (#1996 self-review), or recovery would
        // send it again.
        return Err(match attempt.result {
            Ok(report) => {
                let sent = outbox::AcceptedSend {
                    id,
                    rejected: report.rejected,
                    filed_in_sent: report.filed_in_sent,
                    at: now(),
                };
                let rejected = sent.rejected.clone();
                unrecorded_set().insert((scope, id.0), Unrecorded::Sent(sent));
                NotWritten::Accepted { rejected }
            }
            Err(_) => NotWritten::Failed,
        });
    };
    let kept = std::cell::RefCell::new(None);
    let unrecorded = |sent: &outbox::AcceptedSend| {
        unrecorded_set().insert((scope.clone(), sent.id.0), Unrecorded::Sent(sent.clone()));
        *kept.borrow_mut() = Some(sent.rejected.clone());
    };
    match outbox::record_attempt(&store, id, attempt, now(), &unrecorded).await {
        Ok(outcome) => Ok(outcome),
        Err(_) => Err(match kept.into_inner() {
            Some(rejected) => NotWritten::Accepted { rejected },
            None => NotWritten::Failed,
        }),
    }
}

/// Takes a message the send refused for good back out at once, with no
/// Undo hold (#1364): compose shows the error and keeps the draft. Returns
/// true only if it was taken out. It stays in the outbox, as the one copy,
/// if some of its Bcc copies already went (#527: sent again from compose,
/// they would arrive twice), or if the store can't tell or can't take it
/// (#1537 review: compose keeping it too would send it twice).
fn delete_quietly(db_path: &str, id: OutboxId) -> bool {
    let Ok(store) = Store::open(db_path) else {
        return false;
    };
    match outbox::partly_sent(&store, id) {
        // `None`: gone already (nothing to send twice), or being sent
        // right now and not taken.
        Ok(false) => match store.take_outbox(id) {
            Ok(Some(_)) => true,
            Ok(None) => matches!(store.get_outbox(id), Ok(None)),
            Err(_) => false,
        },
        Ok(true) | Err(_) => false,
    }
}

/// Marks a Bcc copy done as the server takes or refuses it (#527), with a
/// store of its own so the send's future stays `Send`.
fn mark_copy_done(db_path: &str, id: OutboxId, position: u32, delivered: bool) {
    match Store::open(db_path) {
        Ok(store) => outbox::mark_copy_done(&store, id, position, delivered),
        Err(_) => tracing::warn!("couldn't mark a Bcc copy done yet"),
    }
}

/// Send, as the compose screen calls it: validates and queues the draft,
/// then tries it once.
///
/// - Accepted: `SendResult { rejected, queued: false }`.
/// - Failed for now (offline, busy server): `SendResult { queued: true }`;
///   it stays in the outbox and the background sender retries it.
/// - Invalid or refused for good: the error, and the message is taken out
///   of the outbox again, so the compose screen keeps it to fix and resend.
/// - Refused for good once part of it went, or when it can't be taken out:
///   `SendResult { rejected, partly_failed: true }`; it stays in the outbox
///   as failed, where Retry sends only the rest (#1537 review).
#[uniffi::export(async_runtime = "tokio")]
pub async fn send_via_outbox(
    db_path: String,
    draft: ComposeDraft,
) -> Result<SendResult, SendFailure> {
    crate::worker::on_worker_thread(move || async move {
        let secrets = secrets::secret_store().map_err(|_| SendFailure::NotReady)?;
        send_via_outbox_with(
            &db_path,
            secrets.as_ref(),
            draft,
            &core::SendOptions::default(),
        )
        .await
    })
    .await
    .unwrap_or(Err(SendFailure::NotReady))
}

pub(crate) async fn send_via_outbox_with(
    db_path: &str,
    secrets: &dyn SecretStore,
    draft: ComposeDraft,
    options: &core::SendOptions,
) -> Result<SendResult, SendFailure> {
    let account = AccountId(draft.account_id);
    let id = enqueue_draft(db_path, draft)?;
    // Before the claim, until every return below (#1932).
    let _in_flight = InFlight::mark(&Store::scope_of(db_path), id);
    crate::secrets::refresh_oauth(db_path, secrets, account).await;
    // No server or credentials yet is recorded like a failed send (#1493):
    // offline before an OAuth token could be had keeps it queued, no
    // password or no server fails it, a sign-out keeps it waiting (#766).
    let outcome = match prepare_one(db_path, secrets, id, options) {
        Ok(Some(prepared)) => {
            let result = core::send_prepared_attempt(prepared, |position, delivered| {
                mark_copy_done(db_path, id, position, delivered)
            })
            .await;
            match record_one(db_path, id, result).await {
                Ok(outcome) => outcome,
                // It went (#1996): compose mustn't keep a copy to send
                // again. The next pass records it.
                Err(NotWritten::Accepted { rejected }) => SendOutcome::Sent { rejected },
                Err(NotWritten::Failed) => return Err(core::SendError::Storage.into()),
            }
        }
        Ok(None) => {
            return Ok(SendResult {
                rejected: Vec::new(),
                queued: true,
                partly_failed: false,
            })
        }
        // Failed before anything was sent (no password, no server): an
        // error, whether or not the row could be taken back out, since
        // Android reads only `queued` and would say "sent" (#1493 review).
        // A row left behind stays failed: the background sender never tries
        // it, only Retry in the Outbox does, so it's sent twice only if the
        // user sends both copies.
        Err(NotPrepared::Recorded(SendOutcome::Failed { error })) => {
            delete_quietly(db_path, id);
            return Err(error.into());
        }
        Err(NotPrepared::Recorded(outcome)) => outcome,
        Err(NotPrepared::Error(e)) if delete_quietly(db_path, id) => return Err(e.into()),
        // Still queued in the outbox (it couldn't be taken back): the
        // background sender tries it, so compose must not keep a copy to
        // send again (#1493 review).
        Err(NotPrepared::Error(_)) => {
            return Ok(SendResult {
                rejected: Vec::new(),
                queued: true,
                partly_failed: false,
            })
        }
        // Claimed and left `sending`, which take_outbox can't take:
        // `recover_interrupted` queues it again and the background sender
        // tries it, so it's queued, and compose mustn't keep a copy to send
        // twice (#1493 review).
        Err(NotPrepared::Unrecorded(_)) => {
            return Ok(SendResult {
                rejected: Vec::new(),
                queued: true,
                partly_failed: false,
            })
        }
    };
    match outcome {
        SendOutcome::Sent { rejected } => Ok(SendResult {
            rejected,
            queued: false,
            partly_failed: false,
        }),
        // Kept queued, but the user is told to sign in again (#867 review).
        SendOutcome::Queued {
            error: core::SendError::SignInAgain,
            ..
        } => Err(core::SendError::SignInAgain.into()),
        SendOutcome::Queued { .. } => Ok(SendResult {
            rejected: Vec::new(),
            queued: true,
            partly_failed: false,
        }),
        SendOutcome::Failed { error } => {
            if delete_quietly(db_path, id) {
                Err(error.into())
            } else {
                // It stays in the outbox as failed, not queued: the
                // background sender won't retry it, so compose says so
                // and who was refused (#1537 review).
                let rejected = match error {
                    core::SendError::RecipientsRejected { rejected } => rejected,
                    _ => Vec::new(),
                };
                Ok(SendResult {
                    rejected,
                    queued: false,
                    partly_failed: true,
                })
            }
        }
    }
}

/// Undo send (M4-08): validates and queues the draft to go out after
/// `delay_secs` seconds (0: at once, for the background sender). Returns the
/// outbox id for `undo_send`. Invalid drafts fail here, as with Send.
/// `draft_id` is the saved draft it's sent from, if any: Undo restores that
/// same draft, so its server copy is replaced rather than doubled (#1042).
#[uniffi::export]
pub fn enqueue_with_delay(
    db_path: String,
    draft: ComposeDraft,
    delay_secs: u32,
    draft_id: Option<i64>,
) -> Result<i64, SendFailure> {
    let store = Store::open(&db_path).map_err(|_| SendFailure::Storage)?;
    let draft: core::ComposeDraft = draft.into();
    let now = now();
    let not_before = now.saturating_add(i64::from(delay_secs));
    let from = draft_id.map(mailcrane_store::DraftId);
    Ok(enqueue_core(&store, &draft, from, not_before, now)?.0)
}

/// What became of an Undo send.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum UndoSendOutcome {
    /// Taken back and saved as draft `draft_id`, every field as it was
    /// (attachments too), to reopen in compose.
    Draft { draft_id: i64 },
    /// It had already started sending ("Already sent").
    TooLate,
}

/// Undo send: takes the message back out of the outbox, if it hasn't
/// started sending, and saves it as a draft, in one step (#1151). An error
/// means neither happened: the message is still queued and will be sent.
#[uniffi::export]
pub fn undo_send(db_path: String, outbox_id: i64) -> Result<UndoSendOutcome, OutboxFailure> {
    let store = open(&db_path)?;
    Ok(
        match undo_core(&store, OutboxId(outbox_id)).map_err(|e| match e {
            // Not "too late": the message is still queued (#1151).
            OutboxError::NotFound | OutboxError::Store(_) => OutboxFailure::Storage,
            OutboxError::Locked => OutboxFailure::Locked,
        })? {
            Some(draft) => UndoSendOutcome::Draft { draft_id: draft.0 },
            None => UndoSendOutcome::TooLate,
        },
    )
}

/// [`outbox::undo_send`], decrypting an encrypted message with the sender's
/// own key: OpenPGP's when the key wrap is installed (#527), S/MIME's with
/// the installed S/MIME keys (#2433).
fn undo_core(store: &Store, id: OutboxId) -> Result<Option<mailcrane_store::DraftId>, OutboxError> {
    let kw = crate::key_wrap::key_wrap().ok();
    let smime = crate::smime_keys::installed();
    let keys = crate::smime_keys::own_keys(kw.as_deref(), &smime);
    outbox::undo_send_with_keys(store, keys, id, now())
}

/// Scheduled send (M4-07): validates and queues the draft to go out at
/// `send_at` (Unix seconds). If the mail server can hold it, the background
/// sender hands it over right away; otherwise this device sends it then.
/// Returns the outbox id.
#[uniffi::export]
pub fn schedule_message(
    db_path: String,
    draft: ComposeDraft,
    send_at: i64,
) -> Result<i64, SendFailure> {
    let store = Store::open(&db_path).map_err(|_| SendFailure::Storage)?;
    let draft: core::ComposeDraft = draft.into();
    let id = if draft.protection().any() {
        let kw = send_key_wrap(draft.protection().scheme)?;
        let keys = crate::smime_keys::installed();
        schedule_protected_core(&store, kw.as_ref(), &keys, &draft, send_at, now())?
    } else {
        outbox::schedule(&store, &draft, send_at, now())?
    };
    Ok(id.0)
}

/// Moves a scheduled message that hasn't gone out (or to the server).
#[uniffi::export]
pub fn reschedule_outbox(
    db_path: String,
    outbox_id: i64,
    send_at: i64,
) -> Result<(), OutboxFailure> {
    Ok(outbox::reschedule(
        &open(&db_path)?,
        OutboxId(outbox_id),
        send_at,
    )?)
}

/// What the background sender should do next.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct OutboxStatus {
    /// Messages still to send: queued, or left `sending` and waiting for
    /// `recover_outbox` (held while the Sent search gets no answer, #1924),
    /// not counting those this process is sending right now (#1932). A
    /// message left `sending` counts only when `recover_outbox` checks its
    /// account, the rule `outbox_accounts` lists by too (#1955).
    pub remaining: u32,
    /// Of `remaining`, those left `sending` (#1947 review). While it isn't
    /// zero the app runs `recover_outbox` again before its next pass, and
    /// when it equals `remaining` (nothing queued) it saves the Sent copies
    /// of what went out rather than wait for the held ones.
    pub held: u32,
    /// When to look again (Unix seconds), if anything is left: when the
    /// next queued message is due, a few minutes from now when one left
    /// `sending` is to be checked again, or when the server is to be asked
    /// again to hold scheduled messages a try couldn't decide (#1973: 5
    /// minutes, doubling to an hour, never past their time), whichever
    /// comes first.
    pub next_attempt_at: Option<i64>,
    /// When the next Sent copy comes due after now (Unix seconds, #1974):
    /// a message the server holds has its copy saved at its time, a
    /// deferred copy at its retry. The app wakes then to save it
    /// (`sent_copy_accounts`), as nothing is left to send.
    pub next_copy_at: Option<i64>,
}

/// Forgets deleted messages whose Undo hold has ended (#1364). A failure
/// only keeps them a little longer; nothing sends them either way.
fn purge_deleted(db_path: &str) {
    if let Ok(store) = Store::open(db_path) {
        let _ = outbox::purge_deleted(&store, now());
    }
}

/// Decides who sends the account's scheduled messages whose sender isn't
/// decided yet (M4-07, #1938), through core's
/// [`outbox::decide_scheduled_marking`]: the server holds what it can (RFC
/// 4865 `FUTURERELEASE`), the rest is marked for this device, and a
/// scheduled message whose time has passed goes to the device and out in
/// this same pass. Core leaves them undecided while the account is signed
/// out for sending (#766) or the server can't be reached. Each hand-over is
/// marked in flight (#1940), so recovery leaves it alone. A hold the server
/// accepted but the store couldn't record (#1978) is kept in [`UNRECORDED`]
/// and recorded first on a later pass. Its own function so the `Store` is
/// dropped before the due loop opens one per message.
async fn decide_scheduled(
    db_path: &str,
    secrets: &dyn SecretStore,
    account: AccountId,
    options: &core::SendOptions,
) -> Result<(), mailcrane_store::StoreError> {
    let store = Store::open(db_path)?;
    let scope = Store::scope_of(db_path);
    record_unrecorded(&store, &scope);
    outbox::decide_scheduled_marking(
        &store,
        secrets,
        account,
        options,
        now(),
        &|id| InFlight::mark(&scope, id),
        &|message, rejected, at| {
            unrecorded_set().insert(
                (scope.clone(), message.id.0),
                Unrecorded::Held {
                    message: std::sync::Arc::new(message.clone()),
                    rejected: rejected.to_vec(),
                    at,
                },
            );
        },
    )
    .await
}

/// Tries again to record the sends this process couldn't record, holds
/// (#1978) and the device's own (#1996), for every account in `scope`.
/// Each is forgotten once recorded, or once its message has moved on
/// (deleted, or changed meanwhile: nothing is written then, and that is
/// logged). At the first that fails again, it and the rest are kept for the
/// next pass. Not capped: forgetting one would let recovery send it a
/// second time, so it is tried on each pass for the life of the process,
/// and each failure is logged with its kind (#1999 review).
fn record_unrecorded(store: &Store, scope: &str) {
    let waiting: Vec<(i64, Unrecorded)> = unrecorded_set()
        .iter()
        // Every account's, not only the one being sent: a removed
        // account's entries are then forgotten (its message is gone).
        .filter(|((s, _), _)| s == scope)
        .map(|((_, id), u)| (*id, u.clone()))
        .collect();
    for (id, waiting) in waiting {
        let recorded = match &waiting {
            Unrecorded::Held {
                message,
                rejected,
                at,
            } => outbox::record_held(store, message, rejected, *at),
            Unrecorded::Sent(sent) => outbox::record_sent(store, sent),
        };
        match recorded {
            Ok(recorded) => {
                if !recorded {
                    tracing::warn!(
                        outbox = id,
                        "a send the server accepted found its message moved on"
                    );
                }
                unrecorded_set().remove(&(scope.to_owned(), id));
            }
            Err(error) => {
                tracing::warn!(
                    outbox = id,
                    kind = store_error_kind(&error),
                    "still couldn't record a send the server accepted"
                );
                // The store is failing: the rest would wait out the same
                // error (#1999 self-review). Tried on the next pass.
                break;
            }
        }
    }
}

/// The Sent copies this process appended but couldn't record saved
/// (#1996), by database and id, as [`IN_FLIGHT`]: the next pass marks
/// them saved rather than appending them again. Lost with the process; a
/// new one's pass finds the copy by its Message-ID first (M2-07).
static APPENDED: Mutex<std::collections::BTreeSet<(String, i64)>> =
    Mutex::new(std::collections::BTreeSet::new());

/// [`APPENDED`] for one database, for core's
/// [`outbox::save_sent_copies_remembering`].
pub(crate) struct Appended<'a> {
    pub(crate) scope: &'a str,
}

impl Appended<'_> {
    fn set() -> std::sync::MutexGuard<'static, std::collections::BTreeSet<(String, i64)>> {
        APPENDED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl outbox::CopiesAppended for Appended<'_> {
    fn ids(&self) -> Vec<OutboxId> {
        Self::set()
            .iter()
            .filter(|(s, _)| s == self.scope)
            .map(|(_, id)| OutboxId(*id))
            .collect()
    }

    fn remember(&self, id: OutboxId) {
        Self::set().insert((self.scope.to_owned(), id.0));
    }

    fn forget(&self, id: OutboxId) {
        Self::set().remove(&(self.scope.to_owned(), id.0));
    }
}

/// A fixed name for a store error's kind, for logs: never its text, which
/// may quote stored values.
fn store_error_kind(error: &mailcrane_store::StoreError) -> &'static str {
    use mailcrane_store::StoreError;
    match error {
        StoreError::DiskFull => "disk full",
        StoreError::Sqlite(_) => "sqlite",
        StoreError::Corrupt { .. } => "corrupt",
        StoreError::Invalid { .. } => "invalid",
        _ => "other",
    }
}

fn due_ids(db_path: &str, account: AccountId) -> Result<Vec<OutboxId>, SyncFailure> {
    let store = Store::open(db_path).map_err(|_| failed(events::SyncErrorKind::Storage))?;
    Ok(store
        .due_outbox(account, now())
        .map_err(|_| failed(events::SyncErrorKind::Storage))?
        .into_iter()
        .map(|m| m.id)
        .collect())
}

/// Whether [`SyncEngine::recover_outbox`] checks the account's messages
/// left `sending` (#1955): the one rule for [`status`] and
/// [`outbox_accounts`], so the two never disagree. Recovery settles them
/// for every account whose protocol it can read: over IMAP and JMAP in the
/// Sent folder, on a local account by queueing them again (#1961). An
/// account whose protocol can't be read (an error, or none for a removed
/// account) isn't checked, as recovery fails for it: counting its rows
/// would keep the sender waking for nothing.
fn recovery_checks(store: &Store, account: AccountId) -> bool {
    matches!(store.account_protocol(account), Ok(Some(_)))
}

/// Core's [`outbox::status`], leaving out what this process is sending
/// right now (#1932).
fn status(db_path: &str, account: AccountId) -> Result<OutboxStatus, SyncFailure> {
    let store = Store::open(db_path).map_err(|_| failed(events::SyncErrorKind::Storage))?;
    let scope = store.cache_scope();
    // A message left `sending` that recovery doesn't check isn't counted
    // (#1947 self-review): it would keep the sender waking every few
    // minutes for nothing, as it stays `sending` either way.
    let checked = recovery_checks(&store, account);
    // A hold this process couldn't record (#1978) counts as held, whatever
    // the protocol: the next pass records it.
    let in_flight = |id| !is_unrecorded(scope, id) && (!checked || is_sending_now(scope, id));
    let pending = outbox::status(&store, account, now(), &in_flight)
        .map_err(|_| failed(events::SyncErrorKind::Storage))?;
    Ok(OutboxStatus {
        remaining: u32::try_from(pending.remaining).unwrap_or(u32::MAX),
        held: u32::try_from(pending.held).unwrap_or(u32::MAX),
        next_attempt_at: pending.next_attempt_at,
        next_copy_at: pending.next_copy_at,
    })
}

/// Sends the account's queued messages that are due now, oldest first,
/// stopping at the first that fails for now. Call it on start-up, when the
/// network comes back, and at `next_attempt_at`.
#[uniffi::export(async_runtime = "tokio")]
pub async fn send_outbox(db_path: String, account_id: i64) -> Result<OutboxStatus, SyncFailure> {
    crate::worker::on_worker_thread(move || async move {
        let secrets = secrets::secret_store_for_sync().map_err(failed)?;
        send_outbox_with(
            &db_path,
            secrets.as_ref(),
            AccountId(account_id),
            &core::SendOptions::default(),
        )
        .await
    })
    .await
    .unwrap_or(Err(failed(events::SyncErrorKind::Network)))
}

pub(crate) async fn send_outbox_with(
    db_path: &str,
    secrets: &dyn SecretStore,
    account: AccountId,
    options: &core::SendOptions,
) -> Result<OutboxStatus, SyncFailure> {
    let storage = |_| failed(events::SyncErrorKind::Storage);
    crate::secrets::refresh_oauth(db_path, secrets, account).await;
    purge_deleted(db_path);
    // The same order as core's `send_due`: after the OAuth refresh, so the
    // SMTP sign-in sees a fresh token, and before the due loop. A database
    // error here never stops the account's other mail, nor the status the
    // app schedules its next pass by (#1938 review): the undecided ones are
    // asked about again next pass, and one that comes due goes from here.
    if decide_scheduled(db_path, secrets, account, options)
        .await
        .is_err()
    {
        tracing::warn!(
            account = account.0,
            "couldn't decide who sends scheduled messages"
        );
    }
    let scope = Store::scope_of(db_path);
    for id in due_ids(db_path, account)? {
        // Before the claim, until this message is done with (#1932).
        let _in_flight = InFlight::mark(&scope, id);
        let prepared = match prepare_one(db_path, secrets, id, options) {
            Ok(Some(p)) => p,
            // Kept queued: signed out for sending (#766), or offline before
            // an OAuth token could be had (#1493). The rest would wait the
            // same way.
            Err(NotPrepared::Recorded(SendOutcome::Queued { .. })) => break,
            // Claimed, but the store couldn't record why (#1493 review).
            Err(NotPrepared::Unrecorded(_)) => return Err(failed(events::SyncErrorKind::Storage)),
            // Claimed elsewhere, or failed for good (recorded already).
            Ok(None) | Err(_) => continue,
        };
        let result = core::send_prepared_attempt(prepared, |position, delivered| {
            mark_copy_done(db_path, id, position, delivered)
        })
        .await;
        let recorded = record_one(db_path, id, result).await;
        if let SendOutcome::Queued { .. } = recorded.map_err(storage)? {
            break;
        }
    }
    status(db_path, account)
}

/// How many of the account's messages removing it would delete unsent
/// (#1462), for the Remove account dialog: [`outbox::unsent_count`].
#[uniffi::export]
pub fn outbox_unsent_count(db_path: String, account_id: i64) -> Result<u32, OutboxFailure> {
    let store = open(&db_path)?;
    let count =
        outbox::unsent_count(&store, AccountId(account_id)).map_err(|_| OutboxFailure::Storage)?;
    Ok(u32::try_from(count).unwrap_or(u32::MAX))
}

/// The account's unsent messages (queued, sending, failed), oldest first.
#[uniffi::export]
pub fn list_outbox(db_path: String, account_id: i64) -> Result<Vec<OutboxEntry>, OutboxFailure> {
    let store = open(&db_path)?;
    let now = now();
    // Deleted messages whose Undo hold has ended go for good (#1364).
    let _ = outbox::purge_deleted(&store, now);
    let list = store
        .list_outbox(AccountId(account_id))
        .map_err(|_| OutboxFailure::Storage)?;
    Ok(list
        .into_iter()
        .filter_map(|m| {
            let state = match m.state {
                OutboxState::Queued => OutboxEntryState::Queued,
                OutboxState::Sending => OutboxEntryState::Sending,
                OutboxState::Failed => OutboxEntryState::Failed,
                OutboxState::Sent if m.sent_copy == SentCopy::Failed => OutboxEntryState::NotSaved,
                OutboxState::Sent if m.schedule_mode == ScheduleMode::Server => {
                    OutboxEntryState::HeldByServer
                }
                OutboxState::Sent => return None,
            };
            let can_send_now = outbox::can_send_now(&m, now);
            Some(OutboxEntry {
                can_send_now,
                id: m.id.0,
                to: display_line(
                    &m.fields
                        .to
                        .iter()
                        .chain(&m.fields.cc)
                        .chain(&m.fields.bcc)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", "),
                ),
                subject: crate::messages::display_line(&m.fields.subject),
                state,
                last_error: m.last_error,
                attempts: m.attempts,
                next_attempt_at: m.next_attempt_at.max(m.not_before),
                send_at: (m.schedule_mode != ScheduleMode::None).then_some(m.not_before),
                scheduled_by: match m.schedule_mode {
                    ScheduleMode::None => None,
                    ScheduleMode::Pending => Some(ScheduledBy::Undecided),
                    ScheduleMode::Server => Some(ScheduledBy::Server),
                    ScheduleMode::Device => Some(ScheduledBy::Device),
                },
            })
        })
        .collect())
}

/// Accounts with messages still to send, for the background sender: one
/// with a queued message, or one left `sending` that recovery checks
/// (#1955), by the rule [`OutboxStatus::remaining`] counts with. An account
/// whose only unsent message recovery can't settle isn't listed, so the
/// worker doesn't retry for it forever.
#[uniffi::export]
pub fn outbox_accounts(db_path: String) -> Result<Vec<i64>, OutboxFailure> {
    let store = open(&db_path)?;
    let mut listed = Vec::new();
    for account in store
        .outbox_accounts()
        .map_err(|_| OutboxFailure::Storage)?
    {
        // Listed for a `sending` message only when recovery checks it;
        // otherwise only for a queued one.
        let keep = recovery_checks(&store, account)
            || store
                .next_outbox_attempt(account)
                .map_err(|_| OutboxFailure::Storage)?
                .is_some();
        if keep {
            listed.push(account.0);
        }
    }
    Ok(listed)
}

/// Accounts with a Sent copy due now (#1974), for the background sender
/// woken at a `next_copy_at` to save them.
#[uniffi::export]
pub fn sent_copy_accounts(db_path: String) -> Result<Vec<i64>, OutboxFailure> {
    Ok(open(&db_path)?
        .sent_copy_accounts(now())
        .map_err(|_| OutboxFailure::Storage)?
        .into_iter()
        .map(|a| a.0)
        .collect())
}

/// When the next Sent copy of any account comes due (#1974), for the
/// background sender to wake then after its saves: a copy whose save
/// failed waits for its retry. `None` when none waits for a later time.
#[uniffi::export]
pub fn next_sent_copy_at(db_path: String) -> Result<Option<i64>, OutboxFailure> {
    open(&db_path)?
        .next_sent_copy_wake(now())
        .map_err(|_| OutboxFailure::Storage)
}

/// The device's connection came back (#1307): makes every message
/// waiting out a retry delay because the server couldn't be reached due
/// now, so the next `send_outbox` sends it. Call before waking the
/// senders. Returns how many messages it made due.
#[uniffi::export]
pub fn outbox_network_back(db_path: String) -> Result<u32, OutboxFailure> {
    let changed =
        outbox::network_back(&open(&db_path)?, now()).map_err(|_| OutboxFailure::Storage)?;
    Ok(u32::try_from(changed).unwrap_or(u32::MAX))
}

/// Send now (#1307): makes a queued message waiting for its next try due
/// now (`OutboxEntry.can_send_now`), then `send_outbox` sends it. Never a
/// message being sent. `NotFound` if it isn't such a message any more.
#[uniffi::export]
pub fn send_outbox_now(db_path: String, outbox_id: i64) -> Result<(), OutboxFailure> {
    Ok(outbox::send_now(
        &open(&db_path)?,
        OutboxId(outbox_id),
        now(),
    )?)
}

/// Queues a failed message again, to be sent now (for a `NotSaved` one,
/// tries saving its copy to Sent again). A message already queued, being
/// sent or sent is left as it is, and that counts as success (#1360).
#[uniffi::export]
pub fn retry_outbox(db_path: String, outbox_id: i64) -> Result<(), OutboxFailure> {
    Ok(outbox::retry(&open(&db_path)?, OutboxId(outbox_id), now())?)
}

/// Removes a message from the outbox (not while it's being sent). It is
/// held for `undo_delete_outbox` for a short while, and nothing sends it
/// (#1364). `NotFound` if it is gone or being sent right now.
#[uniffi::export]
pub fn delete_outbox(db_path: String, outbox_id: i64) -> Result<(), OutboxFailure> {
    outbox::delete(&open(&db_path)?, OutboxId(outbox_id), now())?;
    Ok(())
}

/// Undo for `delete_outbox` (#1364): puts the message back exactly as it
/// was, same id and state. `false` when it is too late (its hold ended) or
/// it is gone; nothing changed then.
#[uniffi::export]
pub fn undo_delete_outbox(db_path: String, outbox_id: i64) -> Result<bool, OutboxFailure> {
    outbox::undo_delete(&open(&db_path)?, OutboxId(outbox_id), now())
        .map_err(|_| OutboxFailure::Storage)
}

/// Takes a message out of the outbox and makes it a draft again. Returns
/// the draft id, for the compose screen. An encrypted one is decrypted with
/// the sender's own key, OpenPGP's (#527) or S/MIME's (#2433).
#[uniffi::export]
pub fn edit_outbox(db_path: String, outbox_id: i64) -> Result<i64, OutboxFailure> {
    let store = open(&db_path)?;
    let id = OutboxId(outbox_id);
    let kw = crate::key_wrap::key_wrap().ok();
    let smime = crate::smime_keys::installed();
    let keys = crate::smime_keys::own_keys(kw.as_deref(), &smime);
    Ok(outbox::edit_with_keys(&store, keys, id, now())?.0)
}

#[uniffi::export]
impl SyncEngine {
    /// For messages left `sending` when the app stopped: marks them sent if
    /// their Message-ID is in the Sent folder (over IMAP, or the Sent
    /// mailbox over JMAP, #1961), otherwise queues them again. A local
    /// account's are queued again with no connection: nothing of it ever
    /// left the device. Call on start-up, before `send_outbox`, and again
    /// while `send_outbox` reports messages left. Returns how many were
    /// found sent. Messages this process is sending right now are left
    /// alone (#1932). An account whose protocol can't be read fails with
    /// a storage error. Blocking.
    pub fn recover_outbox(&self, account_id: i64) -> Result<u32, SyncFailure> {
        let account = AccountId(account_id);
        let (scope, interrupted, protocol, local) = {
            let store = self.open_store()?;
            let scope = store.cache_scope().to_owned();
            // Messages deleted before the app stopped: their delete stands
            // once the Undo hold has ended (#1364).
            let _ = outbox::purge_deleted(&store, now());
            // A hand-over cut off by the app stopping needs no server: done
            // here, so it reaches the device even when IMAP can't (#1940).
            outbox::recover_interrupted_holds(&store, account, now(), &|id| {
                is_in_flight(&scope, id)
            })
            .map_err(|_| failed(events::SyncErrorKind::Storage))?;
            let interrupted = store
                .interrupted_outbox(account)
                .map_err(|_| failed(events::SyncErrorKind::Storage))?
                .iter()
                .filter(|m| !is_in_flight(&scope, m.id))
                .count();
            // Never guessed (#1961): an unreadable protocol fails as before.
            let protocol = store
                .account_protocol(account)
                .map_err(|_| failed(events::SyncErrorKind::Storage))?
                .ok_or_else(|| failed(events::SyncErrorKind::Storage))?;
            // As `status` reads it (#1955): an error counts as not local.
            let local = store.is_local_account(account).unwrap_or(false);
            (scope, interrupted, protocol, local)
        };
        if interrupted == 0 {
            return Ok(0);
        }
        if local {
            let store = self.open_store()?;
            outbox::recover_local_interrupted(&store, account, now(), &|id| {
                is_in_flight(&scope, id)
            })
            .map_err(|_| failed(events::SyncErrorKind::Storage))?;
            return Ok(0);
        }
        let found = match protocol {
            mailcrane_store::Protocol::Jmap { .. } => self
                .run_jmap(account, |syncer| {
                    Box::pin(async move {
                        let in_flight = |id| is_in_flight(&scope, id);
                        syncer.recover_interrupted_outbox(now(), &in_flight).await
                    })
                })
                // No longer JMAP since the read above (#1961): as unreadable.
                .unwrap_or_else(|| Err(failed(events::SyncErrorKind::Storage)))?,
            mailcrane_store::Protocol::Imap => {
                self.with_session(account, |store, session, _listener| {
                    Box::pin(async move {
                        let in_flight = |id| is_in_flight(&scope, id);
                        outbox::recover_interrupted_except(
                            store,
                            session,
                            account,
                            now(),
                            &in_flight,
                        )
                        .await
                    })
                })?
            }
        };
        Ok(u32::try_from(found).unwrap_or(u32::MAX))
    }
}

#[cfg(test)]
mod tests;
