//! The outbox (M2-06). Pressing Send puts the built message here
//! ([`enqueue`]); it is sent as soon as possible ([`send_due`]), retried
//! after temporary failures, and marked failed (with the reason) after
//! permanent ones or a day of trying. It can then be retried, edited (back
//! into a draft) or deleted.
//!
//! A message is claimed (`sending`) before it goes to the server, so two
//! senders never send it twice. If the app stops mid-send, the message stays
//! `sending`, and recovery settles it by the account's protocol (#1961):
//!
//! - IMAP: [`recover_interrupted`] looks for its Message-ID in the Sent
//!   folder.
//! - JMAP: `JmapSyncer::recover_interrupted_outbox` asks the server for
//!   emails with its Message-ID, and only one in the Sent mailbox counts.
//!   A server that drops the submitted email on success (RFC 8621 §7.5
//!   `onSuccessDestroyEmail`) or has no Sent mailbox keeps no copy to
//!   find, so the message is sent again: the same trade-off as below.
//! - Local (#289): [`recover_local_interrupted`] queues it again without
//!   asking anything, as nothing of it can have left the device.
//!
//! Found: it went out, so it's marked sent. Not found: it is sent again.
//! That can duplicate a message the server accepted but didn't file in
//! Sent (a server that doesn't save sent mail, before M2-07 saves a copy);
//! a lost message would be worse. A search the server must answer but
//! didn't (#1924) is neither: the message stays `sending` and is checked
//! again next time, for up to [`GIVE_UP_AFTER_SECS`] after it was due.
//! After that it is sent again as for "not found", by the same trade-off.
//!
//! A send the server accepted is recorded with [`record_sent`], tried again
//! after each of [`RECORD_PAUSES`] while the store fails (#1996): left
//! `sending`, recovery would take it for one a stopped app cut off and,
//! where Sent has no copy yet, send it a second time. When every try fails,
//! [`record_attempt`] hands the send to its `unrecorded` callback: the FFI
//! keeps it in memory, keeps recovery off it, and records it on the next
//! pass. That memory is lost with the process, so the restart window
//! remains: a send accepted, never recorded, and the app stopped before a
//! later try could write it is left `sending`, and recovery after the
//! restart sends it again unless its Message-ID is found in Sent. Likewise
//! a Sent copy appended whose record failed on every try: the FFI
//! remembers it ([`CopiesAppended`]) so the next pass marks it saved
//! instead of appending it again; after a restart the copy is still due,
//! and the Message-ID search before an APPEND (M2-07) finds it, except on a
//! server whose search gives no answer.

mod save_sent;
mod schedule;
mod unrecorded;

pub use save_sent::{
    save_sent_copies, save_sent_copies_remembering, CopiesAppended, Forgetful, SaveReport,
    SENT_FOLDER_NAME,
};
pub(crate) use schedule::retrying;
pub use schedule::{
    decide_scheduled, decide_scheduled_marking, record_held, reschedule, schedule,
    schedule_protected, schedule_protected_with, RECORD_PAUSES,
};
pub(crate) use unrecorded::leaves_alone;
pub use unrecorded::{
    forget_unrecorded, has_unrecorded, is_unrecorded, keep_sent, record_unrecorded,
    unrecorded_rejected,
};

use mailcrane_imap::{SearchAnswer, Session};
use mailcrane_store::{
    AccountId, DraftFields, DraftId, FolderRole, NewOutboxMessage, OutboxId, OutboxMessage,
    OutboxState, ScheduleMode, SignInScope, Store, StoreError,
};

use crate::compose::{
    build_for_sending, build_protected, prepared, send_prepared_attempt, send_settings,
    BuiltMessage, ComposeDraft, PreparedSend, SendAttempt, SendError, SendOptions,
};
use crate::drafts::OwnKeys;
use crate::secret_at_rest::KeyWrap;
use crate::secrets::SecretStore;

/// How long a message waits before the outbox looks at it again while its
/// account is signed out for sending (#766). Looking costs no login: the
/// stored state is checked first.
const SIGNED_OUT_RECHECK_SECS: i64 = 15 * 60;

/// A message is given up after this long of temporary failures, counted
/// from when it was last due (`give_up_from`, #2804), not from when it was
/// queued.
pub const GIVE_UP_AFTER_SECS: i64 = 24 * 60 * 60;

/// Seconds to wait after the `attempts`-th failed try: 30 s, 1 min, 2 min,
/// 5 min, then every 15 minutes.
pub fn retry_delay(attempts: u32) -> i64 {
    match attempts {
        0 | 1 => 30,
        2 => 60,
        3 => 120,
        4 => 300,
        _ => 900,
    }
}

/// Whether trying again later may work: no connection, a timeout, TLS
/// trouble (a captive portal looks like that), a 4xx refusal, or secure
/// storage that is locked for now (#1601).
/// Permanent: a 5xx refusal, failed login, every recipient refused, and
/// anything about the message itself.
pub fn is_temporary(error: &SendError) -> bool {
    matches!(
        error,
        SendError::CannotConnect
            | SendError::Timeout
            | SendError::TlsFailure
            | SendError::StartTlsNotOffered
            | SendError::Refused { temporary: true }
            | SendError::SecretsUnavailable
    )
}

/// A short code for an error, stored in `last_error`. Never server text.
pub fn error_code(error: &SendError) -> &'static str {
    match error {
        SendError::InvalidRecipients(_) => "invalid_recipients",
        SendError::NoRecipients => "no_recipients",
        SendError::TooManyRecipients => "too_many_recipients",
        SendError::TooLarge => "too_large",
        SendError::AccountNotFound => "account_not_found",
        SendError::InvalidSender => "invalid_sender",
        SendError::MissingCredentials => "missing_credentials",
        SendError::NoServer => "no_server",
        SendError::SignInAgain => "sign_in_again",
        SendError::AppPasswordRequired => "app_password_required",
        SendError::Storage => "storage",
        SendError::SecretsUnavailable => "secrets_unavailable",
        SendError::CannotConnect => "network",
        SendError::TlsFailure => "tls",
        SendError::StartTlsNotOffered => "starttls",
        SendError::AuthFailed => "auth",
        SendError::Timeout => "timeout",
        SendError::RecipientsRejected { .. } => "recipients_rejected",
        SendError::MissingKeys { .. } => "missing_keys",
        SendError::NoOwnKey => "no_own_key",
        SendError::NoKeyForAlias => "no_key_for_alias",
        SendError::KeyUnavailable => "key_unavailable",
        SendError::Refused { temporary: true } => "refused_temporary",
        SendError::Refused { temporary: false } => "refused",
        SendError::Internal => "internal",
    }
}

/// Puts the draft in the outbox: validated and built now (so problems with
/// the message show at once), sent later. `not_before` holds it back until
/// then (0: at once).
pub fn enqueue(
    store: &Store,
    draft: &ComposeDraft,
    not_before: i64,
    now: i64,
) -> Result<OutboxId, SendError> {
    enqueue_from_draft(store, draft, None, not_before, now)
}

/// [`enqueue`] for a message sent from saved draft `from` (if any): the
/// outbox keeps that draft's Message-ID, so Undo restores the same draft
/// and its next upload replaces the draft's server copy instead of adding
/// a second one (#1042). A draft that no longer exists, or belongs to
/// another account, is ignored.
///
/// A draft that asks to be signed or encrypted needs the key wrap: use
/// [`enqueue_protected`]. Here it is refused with
/// [`SendError::KeyUnavailable`].
pub fn enqueue_from_draft(
    store: &Store,
    draft: &ComposeDraft,
    from: Option<DraftId>,
    not_before: i64,
    now: i64,
) -> Result<OutboxId, SendError> {
    if draft.protection().any() {
        return Err(SendError::KeyUnavailable);
    }
    let built = build_for_sending(store, draft)?;
    insert(store, draft, from, not_before, now, built, false, &[])
}

/// [`enqueue_from_draft`] with the draft's OpenPGP choices applied (#527):
/// signed or encrypted now with the keys on file (`kw` unlocks the user's
/// own, which may ask for the screen lock), so a missing key shows at once
/// ([`SendError::MissingKeys`]) and nothing is queued.
///
/// An encrypted message's row keeps no plaintext: the body and rich text
/// are left out (the Subject stays, as it does in the message's outer
/// header), and Edit and Undo decrypt the message, which is encrypted to
/// the sender too. Each Bcc recipient gets a copy of their own, encrypted to
/// them and the sender only, sent with the message and taken back with it.
///
/// An S/MIME draft (#668) gets no key of its own here: it is refused with
/// [`SendError::NoOwnKey`] when it signs or encrypts. [`enqueue_protected_with`]
/// takes the platform keystore's key ops.
pub fn enqueue_protected(
    store: &Store,
    kw: &dyn KeyWrap,
    draft: &ComposeDraft,
    from: Option<DraftId>,
    not_before: i64,
    now: i64,
) -> Result<OutboxId, SendError> {
    enqueue_protected_with(
        store,
        kw,
        &crate::smime::NoSmimeKeys,
        draft,
        from,
        not_before,
        now,
    )
}

/// [`enqueue_protected`] with `smime`, the keystore's key operations, for a
/// draft whose scheme is S/MIME (#668): it signs with the user's own key and
/// checks that the key encrypted to as the sender is there.
pub fn enqueue_protected_with(
    store: &Store,
    kw: &dyn KeyWrap,
    smime: &dyn crate::smime::SmimeKeyOps,
    draft: &ComposeDraft,
    from: Option<DraftId>,
    not_before: i64,
    now: i64,
) -> Result<OutboxId, SendError> {
    let protected = build_protected(store, kw, smime, draft, now)?;
    insert(
        store,
        draft,
        from,
        not_before,
        now,
        protected.built,
        protected.encrypted,
        &protected.bcc,
    )
}

#[allow(clippy::too_many_arguments)]
fn insert(
    store: &Store,
    draft: &ComposeDraft,
    from: Option<DraftId>,
    not_before: i64,
    now: i64,
    built: BuiltMessage,
    encrypted: bool,
    bcc: &[(String, Vec<u8>)],
) -> Result<OutboxId, SendError> {
    // Kept only for a draft of the account it is sent from: a draft whose
    // account was switched in compose is sent as a new message, so Undo
    // gives it a fresh Message-ID and the old account's copy stays alone.
    let origin = match from {
        Some(id) => store.draft_origin(id).map_err(|_| SendError::Storage)?,
        None => None,
    }
    .filter(|o| o.account_id == draft.account_id);
    // Every compose field but the attachments, which are in `raw` with a
    // forward's original ones (#975). Encrypted: no plaintext at rest.
    let mut fields = crate::drafts::text_fields_of_compose(draft);
    // The identity it is sent as (#1661): the one the build settled on,
    // which a send checks against the server's list again. A From chosen
    // without an id (no identities stored yet, or a server copy's From)
    // keeps its address, so Undo and Edit don't fall back to the account's
    // (#1680 review).
    let from = built.envelope.from.clone();
    match &built.identity_id {
        Some(id) => {
            fields.identity_id = Some(id.clone());
            fields.identity_email = Some(from);
        }
        None => {
            let kept = draft
                .identity
                .as_ref()
                .filter(|c| c.email.eq_ignore_ascii_case(&from));
            fields.identity_id = kept.map(|c| c.identity_id.clone());
            fields.identity_email = kept.map(|_| from);
        }
    }
    if encrypted {
        fields.body = String::new();
        fields.rich_json = None;
    }
    let message = NewOutboxMessage {
        account_id: draft.account_id,
        raw: built.raw,
        envelope_from: built.envelope.from,
        envelope_to: built.envelope.to,
        message_id_header: built.message_id,
        fields,
        not_before,
        scheduled: false,
        draft_message_id: origin.as_ref().map(|o| o.message_id.clone()),
        draft_server_copy: origin.and_then(|o| o.server_copy),
    };
    if encrypted {
        store.insert_outbox_encrypted(&message, bcc, now)
    } else {
        store.insert_outbox(&message, now)
    }
    .map_err(|_| SendError::Storage)
}

/// How one send attempt ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendOutcome {
    /// The server accepted it; `rejected` lists recipients it refused.
    Sent { rejected: Vec<String> },
    /// Failed for now; queued again for `retry_at`.
    Queued { error: SendError, retry_at: i64 },
    /// Failed for good (or after a day of trying); left in the outbox as
    /// failed.
    Failed { error: SendError },
}

/// Why [`prepare`] gave nothing to send.
#[derive(Debug)]
pub enum NotPrepared {
    /// The store failed before the claim; the message is as it was.
    Error(SendError),
    /// The account's server or credentials couldn't be had once it was
    /// claimed. [`record`] took that like a failed send: temporary errors
    /// (offline before an OAuth token could be had) keep it queued with
    /// back-off, the rest fail it, a sign-out keeps it waiting (#766, #1493).
    Recorded(SendOutcome),
    /// Claimed, but recording why it couldn't be sent failed: it stays
    /// `sending` until [`recover_interrupted`] (#1493 review).
    Unrecorded(StoreError),
}

/// Claims queued message `id` and gets it ready to send. `Ok(None)` if it
/// isn't queued (sent, being sent elsewhere, deleted). A missing password,
/// account or server is recorded through [`record`], at `now`, and
/// returned as [`NotPrepared::Recorded`].
pub fn prepare(
    store: &Store,
    secrets: &dyn SecretStore,
    id: OutboxId,
    options: &SendOptions,
    now: i64,
) -> Result<Option<PreparedSend>, NotPrepared> {
    let storage = |_| NotPrepared::Error(SendError::Storage);
    let Some(message) = store.get_outbox(id).map_err(storage)? else {
        return Ok(None);
    };
    // An encrypted message's Bcc copies still to send (#527), read before
    // the claim: a failed read leaves it queued, not stuck in `sending`.
    // Those an earlier attempt finished with still count (#1537 review).
    let mut bcc = Vec::new();
    let mut before = crate::compose::CopiesBefore::default();
    if message.encrypted {
        for c in store.outbox_bcc_copies(id).map_err(storage)? {
            if c.sent {
                before.delivered += 1;
            } else if c.refused {
                before.refused.push(c.address);
            } else {
                bcc.push((c.position, c.address, c.raw));
            }
        }
    }
    // Only while due (#1970 review): a message moved to a later time since
    // the pass read it isn't sent early. One still undecided (the pass's `decide_scheduled` failed, or
    // it fell due just after) becomes the device's in the same write, so a
    // row left `sending` and undecided is only ever a hand-over to the
    // server, which recovery doesn't look for in Sent (#1940).
    if !store.claim_due_outbox(id, now).map_err(storage)? {
        return Ok(None);
    }
    // Before the credential is read, even if it is refreshed (#1873).
    let epoch = store.sign_in_epoch(message.account_id);
    match send_settings(store, secrets, message.account_id, options) {
        Ok(transport) => Ok(Some(
            prepared(
                transport,
                mailcrane_smtp::Envelope {
                    from: message.envelope_from,
                    to: message.envelope_to,
                },
                message.raw,
                epoch,
            )
            .with_bcc(bcc, before)
            .with_identity(message.fields.identity_id)
            .kept_out_of_sent(message.receipt),
        )),
        // Recorded as a send that failed this way: a sign-out (#766) keeps it
        // queued with the reason, not as an attempt; a temporary error (no
        // OAuth token while offline) queues it with back-off rather than
        // failing it for good (#1493); the rest fail it.
        Err(error) => Err(match record(store, id, Err(error), now, epoch) {
            Ok(outcome) => NotPrepared::Recorded(outcome),
            Err(e) => NotPrepared::Unrecorded(e),
        }),
    }
}

/// A send the server accepted (#1996): what [`record_sent`] needs to
/// record it, now or on a later pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptedSend {
    pub id: OutboxId,
    /// The recipients the server refused.
    pub rejected: Vec<String>,
    /// A JMAP server filed it in Sent itself ([`crate::compose::SendReport`]).
    pub filed_in_sent: bool,
    /// When it went, kept from the send.
    pub at: i64,
}

/// [`record`] for a [`SendAttempt`]: first marks the Bcc copies the server
/// accepted or refused (#527), so a retry sends only the rest. The sender
/// marks each one as it goes ([`mark_copy_done`]); this catches any it
/// couldn't.
///
/// A send the server accepted is recorded with [`record_sent`], tried again
/// after each of [`RECORD_PAUSES`] (#1996), and its Bcc marks never stop
/// that: nothing is sent again once it is recorded sent. When every try
/// fails, the send is kept to record later ([`record_unrecorded`], which
/// [`send_pass`] runs first; recovery leaves it alone meanwhile, #2001) and
/// the error is returned with what the server refused ([`NotRecorded`]), so
/// the caller never reads the shared kept set again: a pass running meanwhile
/// may have recorded and forgotten it.
pub async fn record_attempt(
    store: &Store,
    id: OutboxId,
    attempt: SendAttempt,
    now: i64,
) -> Result<SendOutcome, NotRecorded> {
    let marked = mark_bcc(store, id, &attempt);
    let epoch = attempt.epoch;
    let report = match attempt.result {
        Ok(report) => report,
        Err(error) => {
            marked?;
            return record(store, id, Err(error), now, epoch).map_err(NotRecorded::from);
        }
    };
    if marked.is_err() {
        tracing::warn!("couldn't mark the Bcc copies of a sent message");
    }
    let sent = AcceptedSend {
        id,
        rejected: report.rejected,
        filed_in_sent: report.filed_in_sent,
        at: now,
    };
    match record_sent_retrying(store, &sent).await {
        Ok(true) => {}
        Ok(false) => tracing::info!("a sent message moved on before it was recorded"),
        Err(error) => {
            let accepted = Some(sent.rejected.clone());
            unrecorded::keep_sent(store.cache_scope(), sent);
            return Err(NotRecorded { error, accepted });
        }
    }
    Ok(SendOutcome::Sent {
        rejected: sent.rejected,
    })
}

/// A [`record_attempt`] that couldn't write its answer to the store.
#[derive(Debug)]
pub struct NotRecorded {
    pub error: StoreError,
    /// The recipients the server refused, when it had accepted the send: core
    /// keeps it to record later ([`keep_sent`]). `None`: nothing went, or
    /// nothing is kept.
    pub accepted: Option<Vec<String>>,
}

impl From<StoreError> for NotRecorded {
    fn from(error: StoreError) -> Self {
        Self {
            error,
            accepted: None,
        }
    }
}

fn mark_bcc(store: &Store, id: OutboxId, attempt: &SendAttempt) -> Result<(), StoreError> {
    if !attempt.bcc_sent.is_empty() {
        store.outbox_bcc_sent(id, &attempt.bcc_sent)?;
    }
    if !attempt.bcc_refused.is_empty() {
        store.outbox_bcc_refused(id, &attempt.bcc_refused)?;
    }
    Ok(())
}

/// Records that the server accepted `sent` (#1996), in one write: sent at
/// its time with the recipients it refused, and its Sent copy due at once,
/// or, for a JMAP account, as the server filed it (RFC 8621 §7.5
/// onSuccessUpdateEmail: there is no copy to append; without a Sent mailbox
/// there is nowhere to keep one, #276, so none is kept rather than one
/// claimed to be saved). Then counts its recipients for suggestions. Only a
/// message still `sending`, or queued again by a recovery that ran
/// meanwhile: false, with nothing written, for one deleted or recorded
/// already. A read receipt gets no copy (#264). One try; [`record_attempt`]
/// tries again itself.
pub fn record_sent(store: &Store, sent: &AcceptedSend) -> Result<bool, StoreError> {
    let Some(message) = store.get_outbox(sent.id)? else {
        return Ok(false);
    };
    let copy = if matches!(
        store.account_protocol(message.account_id)?,
        Some(mailcrane_store::Protocol::Jmap { .. })
    ) {
        if sent.filed_in_sent {
            mailcrane_store::SentCopy::Saved
        } else {
            mailcrane_store::SentCopy::Skipped
        }
    } else if message.receipt {
        // A read receipt is never kept in Sent (#264, #2113).
        mailcrane_store::SentCopy::Skipped
    } else {
        mailcrane_store::SentCopy::Pending
    };
    if !store.outbox_sent_as(sent.id, &sent.rejected, sent.at, copy)? {
        return Ok(false);
    }
    // Suggestions only: a failed count must not report the pass as
    // failed and stop the account's other mail (#1940).
    if crate::contacts::record_sent(store, &message, sent.at).is_err() {
        tracing::warn!(
            account = message.account_id.0,
            "couldn't count the recipients of a sent message"
        );
    }
    Ok(true)
}

/// [`record_sent`], tried again after each of [`RECORD_PAUSES`] while it
/// fails (#1996). False if the message moved on meanwhile.
pub async fn record_sent_retrying(store: &Store, sent: &AcceptedSend) -> Result<bool, StoreError> {
    schedule::retrying("a sent message", || record_sent(store, sent)).await
}

/// Marks Bcc copy `position` of message `id` done the moment the server
/// takes it (`delivered`) or refuses its address for good (#527, #1537
/// review), so an attempt cut short never sends it twice. A failed write is
/// left to [`record_attempt`], which marks it again.
pub fn mark_copy_done(store: &Store, id: OutboxId, position: u32, delivered: bool) {
    let marked = if delivered {
        store.outbox_bcc_sent(id, &[position])
    } else {
        store.outbox_bcc_refused(id, &[position])
    };
    if marked.is_err() {
        tracing::warn!("couldn't mark a Bcc copy done yet");
    }
}

/// Whether any of message `id`'s Bcc copies was delivered (#527): past
/// taking back, as sending it again would reach those recipients twice. A
/// refused copy doesn't count: nobody got it (#1537 review).
pub fn partly_sent(store: &Store, id: OutboxId) -> Result<bool, StoreError> {
    store.outbox_bcc_any_sent(id)
}

/// Records how sending message `id` went and decides what happens next.
/// `epoch` is the account's sign-in the send read its credential under: a
/// rejection of one the user has replaced since isn't recorded as a
/// sign-out, and the message is retried like any temporary failure (#1873).
pub fn record(
    store: &Store,
    id: OutboxId,
    result: Result<crate::compose::SendReport, SendError>,
    now: i64,
    epoch: mailcrane_store::SignInEpoch,
) -> Result<SendOutcome, StoreError> {
    let Some(message) = store.get_outbox(id)? else {
        // Deleted meanwhile; nothing to record.
        return Ok(match result {
            Ok(report) => SendOutcome::Sent {
                rejected: report.rejected,
            },
            Err(error) => SendOutcome::Failed { error },
        });
    };
    let attempts = message.attempts.saturating_add(1);
    let was_sign_in = matches!(result, Err(SendError::SignInAgain));
    let result =
        result.map_err(|e| crate::compose::settle_sign_out(store, message.account_id, epoch, e));
    Ok(match result {
        Ok(report) => {
            let sent = AcceptedSend {
                id,
                rejected: report.rejected,
                filed_in_sent: report.filed_in_sent,
                at: now,
            };
            record_sent(store, &sent)?;
            SendOutcome::Sent {
                rejected: sent.rejected,
            }
        }
        // Signed out for sending (#766): record it and keep the message queued
        // (not failed, not counted as an attempt) until the user signs in
        // again; the outbox shows why. No login is tried meanwhile.
        Err(SendError::SignInAgain) => {
            let retry_at = now.saturating_add(SIGNED_OUT_RECHECK_SECS);
            // Two writes, not one: a stop between them leaves the message
            // `sending`, which start-up recovery queues again.
            store.outbox_held_for_sign_in(id, now)?;
            store.outbox_retry_at(
                id,
                message.attempts,
                retry_at,
                error_code(&SendError::SignInAgain),
            )?;
            SendOutcome::Queued {
                error: SendError::SignInAgain,
                retry_at,
            }
        }
        // A rejection the user's newer sign-in has settled isn't a failure of
        // the message, however old it is: no give-up check (#1873 review).
        Err(error)
            if is_temporary(&error)
                && (was_sign_in
                    || now.saturating_sub(message.give_up_from) < GIVE_UP_AFTER_SECS) =>
        {
            let retry_at = now.saturating_add(retry_delay(attempts));
            store.outbox_retry_at(id, attempts, retry_at, error_code(&error))?;
            tracing::info!(attempts, "outbox message deferred");
            SendOutcome::Queued { error, retry_at }
        }
        Err(error) => {
            store.outbox_failed(id, attempts, error_code(&error))?;
            tracing::warn!(attempts, code = error_code(&error), "outbox message failed");
            SendOutcome::Failed { error }
        }
    })
}

/// Sends queued message `id` now (if it's still queued). `Ok(None)` if
/// there was nothing to send.
pub async fn send_one(
    store: &Store,
    secrets: &dyn SecretStore,
    id: OutboxId,
    options: &SendOptions,
    now: i64,
) -> Result<Option<SendOutcome>, StoreError> {
    send_one_with(store, secrets, id, options, &|| now).await
}

/// [`send_one`] with the pass's clock, read at each write.
async fn send_one_with(
    store: &Store,
    secrets: &dyn SecretStore,
    id: OutboxId,
    options: &SendOptions,
    now: &dyn Fn() -> i64,
) -> Result<Option<SendOutcome>, StoreError> {
    let prepared = match prepare(store, secrets, id, options, now()) {
        Ok(Some(p)) => p,
        Ok(None) => return Ok(None),
        Err(NotPrepared::Recorded(outcome)) => return Ok(Some(outcome)),
        Err(NotPrepared::Error(error)) => return Ok(Some(SendOutcome::Failed { error })),
        Err(NotPrepared::Unrecorded(e)) => return Err(e),
    };
    let attempt = send_prepared_attempt(prepared, |position, delivered| {
        mark_copy_done(store, id, position, delivered)
    })
    .await;
    record_attempt(store, id, attempt, now())
        .await
        .map(Some)
        .map_err(|e| e.error)
}

/// What the app's sender adds to a [`send_pass`] (#1943): it marks, for
/// the life of its process, what recovery must leave alone. Core's own
/// callers pass [`PassHooks::NONE`]. What the server accepted but couldn't
/// be recorded is kept by core itself ([`record_unrecorded`], #2001).
pub struct PassHooks<'a, G> {
    /// Marks a message as being sent by this process until the guard it
    /// returns is dropped (#1932): each scheduled message handed to the
    /// server (#1940), and each due message from before its claim until
    /// its send is recorded.
    pub mark: &'a dyn Fn(OutboxId) -> G,
}

fn no_mark(_: OutboxId) {}

impl PassHooks<'static, ()> {
    /// No hooks: nothing is kept beyond the store.
    pub const NONE: Self = Self { mark: &no_mark };
}

/// What one [`send_pass`] did.
#[derive(Debug, Default)]
pub struct PassOutcome {
    pub sent: usize,
    pub failed: usize,
    /// Why deciding who sends the scheduled messages failed, if it did.
    /// The due messages were sent all the same (#1938 review): the
    /// undecided ones are asked about again on the next pass.
    pub undecided: Option<StoreError>,
}

/// The account's send pass, in its one order (#1943): forgets deleted
/// messages whose Undo hold has ended, decides who sends the scheduled
/// messages ([`decide_scheduled_marking`]), then sends those due, oldest
/// first. [`send_due`] and the app's sender both run it, so a step added
/// here reaches both (#1938 was one missing from the app's copy).
///
/// `now` is read at each step and each write: a pass with many slow
/// messages runs for minutes. A message kept queued for a reason the rest
/// share (offline, signed out for sending, #766) ends the loop; one that
/// failed, or wasn't there to send, doesn't.
///
/// No write transaction is open across an await: each store call commits
/// before the next network step.
pub async fn send_pass<G>(
    store: &Store,
    secrets: &dyn SecretStore,
    account: AccountId,
    options: &SendOptions,
    now: &dyn Fn() -> i64,
    hooks: &PassHooks<'_, G>,
) -> Result<PassOutcome, StoreError> {
    let mut outcome = PassOutcome::default();
    // What an earlier pass couldn't record (#2001), before anything is
    // handed over or sent again.
    record_unrecorded(store);
    // A failed purge only keeps held messages a little longer; nothing
    // sends them either way.
    let _ = purge_deleted(store, now());
    // Scheduled messages the server can hold go to it now (M4-07); one
    // whose time has passed goes to the device and out in this pass.
    let decided =
        decide_scheduled_marking(store, secrets, account, options, now(), hooks.mark).await;
    for message in store.due_outbox(account, now())? {
        // Before the claim, until this message is done with (#1932).
        let _in_flight = (hooks.mark)(message.id);
        match send_one_with(store, secrets, message.id, options, now).await? {
            Some(SendOutcome::Sent { .. }) => outcome.sent += 1,
            Some(SendOutcome::Failed { .. }) => outcome.failed += 1,
            // The server is unreachable: the rest would fail the same way.
            Some(SendOutcome::Queued { .. }) => break,
            None => {}
        }
    }
    outcome.undecided = decided.err();
    Ok(outcome)
}

/// What one [`send_due`] did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct OutboxReport {
    pub sent: usize,
    pub failed: usize,
    /// Messages still to send: queued, or left `sending` and waiting for
    /// [`recover_interrupted`] (see [`status`]).
    pub remaining: usize,
    /// When the sender should look again, if anything is left.
    pub next_attempt_at: Option<i64>,
}

/// How often a message left `sending` is looked at again (#1932): one held
/// because the Sent search got no answer (#1924), or one a failed recovery
/// left. The sender runs recovery again before its next pass while
/// [`OutboxPending::held`] isn't zero (Android's `AccountSends`).
pub const HOLD_RECHECK_SECS: i64 = 5 * 60;

/// What is left of the account's outbox, for the sender's next pass
/// (#1932): how many messages are still to send, and when to look again.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct OutboxPending {
    /// Queued messages, plus those left `sending` that `in_flight` doesn't
    /// claim.
    pub remaining: usize,
    /// Of `remaining`, those left `sending` (#1947 review): they wait for
    /// recovery, not for a send, so the sender runs recovery again before
    /// its next pass, and saves the Sent copies of what went out when
    /// these are all that is left.
    pub held: usize,
    /// When the next queued message is due, [`HOLD_RECHECK_SECS`] from
    /// `now` when a message left `sending` is to be checked again, or the
    /// account's recheck time when its scheduled messages are to be asked
    /// about again (#1973), whichever comes first.
    pub next_attempt_at: Option<i64>,
    /// When the next Sent copy comes due after `now` (#1974): a message the
    /// server holds has its copy saved at its time, a deferred copy at its
    /// retry. Nothing else wakes the app then, as neither is left to send.
    pub next_copy_at: Option<i64>,
}

/// The one place that counts what is left to send (#1932). A message left
/// `sending` that isn't being sent right now (`in_flight` says which are)
/// counts, and brings the next look to at most [`HOLD_RECHECK_SECS`] away:
/// a message held by [`recover_interrupted`] is checked again every few
/// minutes until it is found in Sent, the search says it isn't there, or
/// its day ends, rather than when the background retry next comes round.
///
/// A message left `sending` after this process's recovery already ran
/// (a send whose outcome couldn't be recorded, `NotPrepared::Unrecorded`)
/// counts too, in [`OutboxPending::held`]: the sender runs recovery again
/// whenever that isn't zero (#1947 review), so it is checked too.
///
/// When a try at deciding the account's scheduled messages left them
/// undecided for a reason that may pass (#1973; secure storage locked, the
/// probe failed, a hand-over failed for now), the account's recheck time
/// ([`Store::schedule_recheck`]) brings the next look forward, so the
/// server is asked again before their time, when the device would take
/// them. Only while an undecided message is still ahead, never past the
/// earliest one's time; a recheck time already past gives 5 minutes from
/// `now`, and one set before the clock went back at most an hour.
pub fn status(
    store: &Store,
    account: AccountId,
    now: i64,
    in_flight: &dyn Fn(OutboxId) -> bool,
) -> Result<OutboxPending, StoreError> {
    let mut queued = 0;
    let mut held = 0;
    // The earliest undecided scheduled message still ahead (#1973).
    let mut undecided_ahead: Option<i64> = None;
    // Nothing is asked while signed out for sending (#766), so no quick
    // look then (#1970 review).
    let can_ask = !store.needs_sign_in_for(account, SignInScope::Sending)?;
    for message in store.list_outbox(account)? {
        match message.state {
            OutboxState::Queued => {
                queued += 1;
                if message.schedule_mode == ScheduleMode::Pending && message.not_before > now {
                    undecided_ahead = Some(
                        undecided_ahead.map_or(message.not_before, |at| at.min(message.not_before)),
                    );
                }
            }
            OutboxState::Sending if !in_flight(message.id) => held += 1,
            _ => {}
        }
    }
    let next_queued = store.next_outbox_attempt(account)?;
    let next_attempt_at = match (next_queued, held > 0) {
        (Some(at), true) => Some(at.min(now.saturating_add(HOLD_RECHECK_SECS))),
        (None, true) => Some(now.saturating_add(HOLD_RECHECK_SECS)),
        (at, false) => at,
    };
    // Asked again early (#1973): at the account's recheck time, capped at
    // the earliest undecided message's own time.
    let recheck = match (can_ask, undecided_ahead) {
        (true, Some(ahead)) => {
            let (at, failures) = store.schedule_recheck(account)?;
            at.map(|at| recheck_at(at, failures, now).min(ahead))
        }
        _ => None,
    };
    let next_attempt_at = match (next_attempt_at, recheck) {
        (Some(at), Some(recheck)) => Some(at.min(recheck)),
        (at, recheck) => at.or(recheck),
    };
    Ok(OutboxPending {
        remaining: queued + held,
        held,
        next_attempt_at,
        // A failed read never fails a pass that sent (#1974 review).
        next_copy_at: store.next_sent_copy_at(account, now).unwrap_or_else(|_| {
            tracing::warn!("couldn't read when the next Sent copy is due");
            None
        }),
    })
}

/// The stored recheck time as a wake-up time (#1973 review). One already
/// past means the pass that should have asked didn't conclude (it failed
/// early, or is still running): taken as one more failed try, so the next
/// look is the back-off's next gap after the `failures` counted (10
/// minutes after one, up to an hour), never at once and never a flat
/// 5-minute loop (#2004 self-review). One more than an hour ahead means
/// the clock was set back: an hour at most, the longest gap.
fn recheck_at(stored: i64, failures: i64, now: i64) -> i64 {
    if stored <= now {
        now.saturating_add(mailcrane_store::schedule_recheck_gap(
            failures.saturating_add(1),
        ))
    } else {
        stored.min(now.saturating_add(mailcrane_store::SCHEDULE_RECHECK_MAX_SECS))
    }
}

/// Sends the account's queued messages that are due by `now`, oldest
/// first: [`send_pass`] with a fixed clock and no hooks. A failure to
/// decide who sends the scheduled messages is returned after the due
/// messages went (#1943, as the app's sender: their send never waits on
/// it).
pub async fn send_due(
    store: &Store,
    secrets: &dyn SecretStore,
    account: AccountId,
    options: &SendOptions,
    now: i64,
) -> Result<OutboxReport, StoreError> {
    let started = std::time::Instant::now();
    let pass = send_pass(store, secrets, account, options, &|| now, &PassHooks::NONE).await?;
    if let Some(error) = pass.undecided {
        return Err(error);
    }
    // Every send of this pass has finished: whatever is still `sending`
    // waits for recovery. The recheck counts from the end of the pass, not
    // its start (#1947 review): `now` moved on by the time it took.
    let elapsed = i64::try_from(started.elapsed().as_secs()).unwrap_or(i64::MAX);
    let pending = status(store, account, now.saturating_add(elapsed), &|_| false)?;
    Ok(OutboxReport {
        sent: pass.sent,
        failed: pass.failed,
        remaining: pending.remaining,
        next_attempt_at: pending.next_attempt_at,
    })
}

/// For messages left `sending` by a stopped app: marks them sent if their
/// Message-ID is in the Sent folder, otherwise queues them again (see the
/// module docs for the trade-off). Returns how many were found sent.
/// Leaves the Sent folder selected.
///
/// When the search got no answer the server had to send
/// ([`SearchAnswer::Unknown`], #1924), the message is held: left `sending`,
/// so it is neither sent again nor marked sent, while `now` is within
/// [`GIVE_UP_AFTER_SECS`] of when it was due; after that it is queued again.
/// The other messages are still handled, then an error says the check is
/// to be run again (the account's next send attempt does).
///
/// A search or SELECT that fails for any reason but a refusal (`NO` or
/// `BAD`: a dropped connection, a timeout, a reply that isn't IMAP) stops
/// the check (#1932): that message and the rest are treated as if no
/// answer came, so they are held while young enough to wait, and those
/// past their day are queued again as a held one would be. The error is
/// returned. A refused search (or one that can't be sent, a Message-ID the
/// command can't carry) reads as "not in Sent", and a refused SELECT of
/// Sent as "can't check", as before: the message is sent again.
pub async fn recover_interrupted(
    store: &Store,
    session: &mut Session,
    account: AccountId,
    now: i64,
) -> Result<usize, crate::sync::SyncError> {
    recover_interrupted_except(store, session, account, now, &|_| false).await
}

/// A message left `sending` that was being handed to the server: claimed
/// undecided (only `decide_scheduled` does that) for a time still ahead (a
/// hold is only ever tried for one). One past its time was a device send,
/// such as one the previous version claimed undecided after a failed
/// probe, and is looked for in Sent as any other (#1970 review). A hold
/// cut off and found only after its time is looked for too: not there, it
/// is sent again, the same outcome.
pub(crate) fn is_hand_over(message: &OutboxMessage, now: i64) -> bool {
    message.schedule_mode == ScheduleMode::Pending && message.not_before > now
}

/// The local part of recovery (#1940): a hand-over to the server cut off
/// by the app stopping. Only `decide_scheduled` claims an undecided
/// message, so one left `sending` and undecided was being handed to the
/// server. Sent can't tell (a held message isn't there before its time),
/// and holding it again could leave the server two copies, so the device
/// sends it at its time: at most one extra copy, never a lost one. Needs no
/// server, so the FFI runs it even when IMAP can't be reached (#1940
/// review); [`recover_interrupted_except`] runs it too. Returns how many it
/// gave to the device.
///
/// A hold the server accepted but whose record failed on every try
/// (#1978) looks the same. Core keeps those for the life of the process
/// ([`is_unrecorded`], #2001) and records them on a later pass, so they are
/// left alone here, as are those `in_flight` says are being sent; a process
/// killed between the server's accept and the write leaves one this gives to
/// the device: at most one extra copy, never a lost one.
pub fn recover_interrupted_holds(
    store: &Store,
    account: AccountId,
    now: i64,
    in_flight: &dyn Fn(OutboxId) -> bool,
) -> Result<usize, StoreError> {
    let scope = store.cache_scope();
    let mut moved = 0;
    for message in store.interrupted_outbox(account)? {
        if !is_hand_over(&message, now) || unrecorded::leaves_alone(scope, message.id, in_flight) {
            continue;
        }
        if store.requeue_for_device(message.id, message.not_before)? {
            moved += 1;
        }
    }
    Ok(moved)
}

/// Recovery for a local account (#289, #1961): each message left
/// `sending` that `in_flight` doesn't claim is queued again, due at `now`.
/// Nothing of it can have left the device, since a local account's send
/// fails with [`SendError::NoServer`] before any network, so this never
/// sends one twice; the next pass records that failure as for any send from
/// it. Opens no connection. Returns how many were queued again: one a send
/// recorded meanwhile isn't counted.
pub fn recover_local_interrupted(
    store: &Store,
    account: AccountId,
    now: i64,
    in_flight: &dyn Fn(OutboxId) -> bool,
) -> Result<usize, StoreError> {
    let scope = store.cache_scope();
    let mut queued = 0;
    for message in store.interrupted_outbox(account)? {
        if !unrecorded::leaves_alone(scope, message.id, in_flight)
            && store.requeue_interrupted(message.id, now)?
        {
            queued += 1;
        }
    }
    Ok(queued)
}

/// [`recover_interrupted`], leaving alone the messages `in_flight` says are
/// being sent right now by this process (#1932): they are `sending`
/// because a send claimed them, not because one stopped, and queueing one
/// again while its send goes on would deliver it twice. `in_flight` is
/// asked for each message just before it is checked, so a send that
/// claimed it after the list was read is seen too.
pub async fn recover_interrupted_except(
    store: &Store,
    session: &mut Session,
    account: AccountId,
    now: i64,
    in_flight: &(dyn Fn(OutboxId) -> bool + Sync),
) -> Result<usize, crate::sync::SyncError> {
    use mailcrane_imap::ChangeError;

    // What this process keeps unrecorded is left alone too (#2001).
    let scope = store.cache_scope().to_owned();
    let in_flight = |id| unrecorded::leaves_alone(&scope, id, in_flight);
    recover_interrupted_holds(store, account, now, &in_flight)?;
    let interrupted: Vec<_> = store
        .interrupted_outbox(account)?
        .into_iter()
        .filter(|m| !is_hand_over(m, now))
        .collect();
    if !interrupted.iter().any(|m| !in_flight(m.id)) {
        return Ok(0);
    }
    let sent_folder = store
        .list_folders(account)?
        .into_iter()
        .find(|f| f.details.role == Some(FolderRole::Sent));
    // Refused (`NO`, `BAD`): it can't be checked, so it is sent again
    // rather than lost. Any other error stops the check (#1932).
    let mut stopped = None;
    let selected = match &sent_folder {
        Some(folder) => match session.select(&folder.details.remote_name).await {
            Ok(_) => true,
            Err(e) if refused(&e) => false,
            Err(e) => {
                stopped = Some(e);
                false
            }
        },
        None => false,
    };
    let mut found = 0;
    let mut held = false;
    for message in interrupted {
        if in_flight(message.id) {
            continue;
        }
        let answer = if stopped.is_some() {
            // The connection can't answer: as if no answer came.
            SearchAnswer::Unknown
        } else if selected {
            match session
                .uid_search_message_id(&message.message_id_header)
                .await
            {
                Ok(answer) => answer,
                // A refused search: "not in Sent", sent again rather than lost.
                Err(ChangeError::Refused { .. }) => SearchAnswer::Hits(Vec::new()),
                Err(ChangeError::Imap(e)) if refused(&e) => SearchAnswer::Hits(Vec::new()),
                // A dropped connection or the like: this one and the rest
                // may be in Sent, so none is sent again now (#1932).
                Err(ChangeError::Imap(e)) => {
                    stopped = Some(e);
                    SearchAnswer::Unknown
                }
            }
        } else {
            SearchAnswer::Hits(Vec::new())
        };
        // A send may have started on it while the search was out.
        if in_flight(message.id) {
            continue;
        }
        match answer {
            // Only while it is still `sending` (#1947 review): a send outside
            // the sender's lock (compose) may have recorded it since the
            // list was read, refused recipients and Sent copy included.
            SearchAnswer::Hits(uids) if !uids.is_empty() => {
                if store.recovered_sent(message.id, now)? {
                    // Suggestions only, as in `record` (#1940).
                    if crate::contacts::record_sent(store, &message, now).is_err() {
                        tracing::warn!(
                            account = account.0,
                            "couldn't count the recipients of a recovered message"
                        );
                    }
                    found += 1;
                }
            }
            // No answer the server had to send, or none could come: it may
            // be in Sent, so sending it again could deliver it twice. Hold
            // it while it is young enough to wait (#1924).
            SearchAnswer::Unknown
                if now
                    < message
                        .next_attempt_at
                        .max(message.not_before)
                        .saturating_add(GIVE_UP_AFTER_SECS) =>
            {
                // Unless a send recorded it since the list was read: then
                // nothing is held, and recovery hasn't failed for it.
                if store
                    .get_outbox(message.id)?
                    .is_some_and(|m| m.state == OutboxState::Sending)
                {
                    tracing::warn!(
                        outbox = message.id.0,
                        "held an interrupted send: the Sent search got no answer"
                    );
                    held = true;
                }
            }
            _ => {
                store.requeue_interrupted(message.id, now)?;
            }
        }
    }
    if let Some(e) = stopped {
        return Err(crate::sync::SyncError::Imap(e));
    }
    if held {
        return Err(crate::sync::SyncError::SearchUnanswered);
    }
    Ok(found)
}

/// Whether a Sent search or SELECT failed as a refusal (#1932): the server
/// said `NO` or `BAD`, or the command couldn't be sent (a Message-ID it
/// can't carry). The message is sent again, as before. Anything else (a
/// dropped connection, a timeout, a reply that isn't IMAP) may have hidden
/// a "found", so recovery stops and holds what it hasn't checked.
fn refused(e: &mailcrane_imap::ImapError) -> bool {
    matches!(
        e,
        mailcrane_imap::ImapError::CommandFailed | mailcrane_imap::ImapError::InvalidInput
    )
}

/// Undo send (M4-08): takes message `id` back out of the outbox if it
/// hasn't started sending, and saves it as a draft exactly as it was
/// (recipients, subject, body, thread headers, attachments): the draft it
/// was sent from, under its Message-ID, when there was one (#1042). `None`
/// if it's too late. Both happen or neither does (#1151): on an error the message
/// is still queued, and will be sent.
pub fn undo_send(store: &Store, id: OutboxId, now: i64) -> Result<Option<DraftId>, OutboxError> {
    to_draft(store, OwnKeys::default(), id, true, now)
}

/// [`undo_send`] that can take back an encrypted message (#527): `kw`
/// unlocks the sender's own key to decrypt its text, which the outbox
/// doesn't keep in the clear.
pub fn undo_send_protected(
    store: &Store,
    kw: &dyn KeyWrap,
    id: OutboxId,
    now: i64,
) -> Result<Option<DraftId>, OutboxError> {
    to_draft(store, OwnKeys::pgp(kw), id, true, now)
}

/// [`undo_send`] that can take back an encrypted message with the sender's
/// own keys, OpenPGP's (#527) or S/MIME's (#2433), whichever it was sent
/// with: its text and files are decrypted from the sender's copy, and an
/// S/MIME one comes back as a draft still encrypted with S/MIME.
pub fn undo_send_with_keys(
    store: &Store,
    keys: OwnKeys<'_>,
    id: OutboxId,
    now: i64,
) -> Result<Option<DraftId>, OutboxError> {
    to_draft(store, keys, id, true, now)
}

/// Turns outbox message `id` into a draft, in one store transaction
/// (#1151). Edit gives it a fresh Message-ID (the new version is a new
/// message); Undo gives back the Message-ID of the draft it was sent from,
/// if it had one and no draft holds it now (#1042).
fn to_draft(
    store: &Store,
    keys: OwnKeys<'_>,
    id: OutboxId,
    only_if_queued: bool,
    now: i64,
) -> Result<Option<DraftId>, OutboxError> {
    // An invite reply (#263) has no draft to go back to: it is taken back
    // with `calendar::undo_reply`, or retried or deleted. A message that
    // only forwards a calendar file is an ordinary message.
    // Nor a read receipt (#264): it has no Undo, and only Retry or Delete
    // when it fails.
    if store.is_invite_reply(id)? || store.is_read_receipt(id)? {
        return Err(OutboxError::NotFound);
    }
    store.outbox_to_draft(id, only_if_queued, now, |message| {
        let message_id =
            crate::drafts::fresh_message_id(store, message.account_id).map_err(|e| match e {
                crate::drafts::DraftError::Store(s) => OutboxError::Store(s),
                _ => OutboxError::NotFound,
            })?;
        let fields = if message.encrypted {
            decrypted_fields(store, keys, message, now)?
        } else {
            fields_with_attachments(message)
        };
        Ok((fields, message_id))
    })
}

/// An outbox message's fields with its attachments, taken back out of the
/// built message (#975). A forward's original attachments are among them.
/// One signed with S/MIME (#2433) gives back the files it signed, never its
/// `smime.p7s` (`attachments_in`).
fn fields_with_attachments(m: &mailcrane_store::OutboxMessage) -> DraftFields {
    DraftFields {
        attachments: crate::drafts::attachments_in(&m.raw),
        ..m.fields.clone()
    }
}

/// An encrypted outbox message's fields (#527): its text and attachments
/// decrypted from `raw` with the sender's own key, OpenPGP's or, for one
/// sent with S/MIME (#2433), S/MIME's; never the other scheme's. The rich
/// text isn't kept, so the draft comes back as its plain text.
fn decrypted_fields(
    store: &Store,
    keys: OwnKeys<'_>,
    m: &mailcrane_store::OutboxMessage,
    now: i64,
) -> Result<DraftFields, OutboxError> {
    let (body, attachments) = if m.fields.security.scheme == mailcrane_store::SecurityScheme::Smime
    {
        // The sender's copy is encrypted to the sender's own certificate too
        // (`smime::protect`). One that doesn't open is `Locked`, as for
        // OpenPGP: the message stays queued, unchanged.
        let opened = crate::drafts::fields_from_smime_copy(
            store,
            m.account_id,
            keys.smime,
            &m.raw,
            &m.envelope_from,
            now,
        )
        .ok()
        .flatten()
        .filter(|f| f.security.encrypt)
        .ok_or(OutboxError::Locked)?;
        (opened.body, opened.attachments)
    } else {
        let kw = keys.pgp.ok_or(OutboxError::Locked)?;
        let opened = crate::pgp::open_stored(store, kw, &m.raw, &m.envelope_from)
            .map_err(|_| OutboxError::Locked)?;
        let content = opened
            .and_then(|o| o.content)
            .filter(|c| c.kind == crate::pgp::ContentKind::Entity)
            .ok_or(OutboxError::Locked)?;
        // As the S/MIME copy's body is (#2557 review).
        let body = mailcrane_mime::own_chars(
            &mailcrane_mime::parse_message(&content.bytes)
                .ok()
                .and_then(|p| p.text_plain)
                .unwrap_or_default(),
        );
        (body, crate::drafts::attachments_in(&content.bytes))
    };
    Ok(DraftFields {
        body,
        rich_json: None,
        attachments,
        ..m.fields.clone()
    })
}

/// Why an outbox call on one message failed.
#[derive(Debug, thiserror::Error)]
pub enum OutboxError {
    /// The message doesn't exist, or is being sent right now.
    #[error("not found or busy")]
    NotFound,
    /// The message is encrypted (#527) and the sender's own key couldn't
    /// decrypt it: the screen lock is needed, or the key is gone. Nothing
    /// changed.
    #[error("the encrypted message couldn't be opened")]
    Locked,
    /// The local database failed.
    #[error("store error: {0}")]
    Store(#[from] StoreError),
}

/// Queues a failed message again, due now; for a sent message whose copy
/// in Sent failed, tries the copy again instead (the message is never sent
/// twice for that). A message already queued, being sent or sent is left
/// as it is and counts as done (#1360): it's on its way or gone, and a
/// double tap isn't an error. `NotFound` only for a missing message.
pub fn retry(store: &Store, id: OutboxId, now: i64) -> Result<(), OutboxError> {
    if store.retry_sent_copy(id)? || store.requeue_outbox(id, now)? {
        return Ok(());
    }
    // The sender may have moved it on since: a send that failed just now
    // is queued again here (#1360 review), so this tap isn't lost.
    match store.get_outbox(id)?.map(|m| m.state) {
        Some(OutboxState::Failed) if store.requeue_outbox(id, now)? => Ok(()),
        Some(OutboxState::Queued | OutboxState::Sending | OutboxState::Sent) => Ok(()),
        _ => Err(OutboxError::NotFound),
    }
}

/// Send now (#1307): makes queued message `id` due now, its back-off
/// starting again, when [`can_send_now`] offers it. It never touches a
/// message being sent: putting that back in the queue would hide it from
/// [`recover_interrupted`], and a crash could then send it twice.
/// `NotFound` when it isn't such a message (sent, being sent, scheduled
/// for later, already due): nothing changed.
pub fn send_now(store: &Store, id: OutboxId, now: i64) -> Result<(), OutboxError> {
    if store.outbox_due_now(id, error_code(&SendError::SignInAgain), now)? {
        Ok(())
    } else {
        Err(OutboxError::NotFound)
    }
}

/// Whether the outbox offers Send now for `message` (#1307): queued and
/// waiting for its next try after a failed one, so [`send_now`] would make
/// it due now. Not a message never tried yet or already due (it goes
/// anyway), one whose scheduled time is still ahead, or one waiting for
/// the user to sign in again (#766), which sending can't cure.
pub fn can_send_now(message: &OutboxMessage, now: i64) -> bool {
    message.state == OutboxState::Queued
        && message.attempts > 0
        && message.next_attempt_at > now
        && message.not_before <= now
        && message.last_error.as_deref() != Some(error_code(&SendError::SignInAgain))
}

/// The device's connection came back (#1307): every queued message whose
/// last try couldn't reach the server is due now, and its back-off starts
/// again from 30 s, even for one that was due already. Without this, a
/// message queued offline waited up to 15 minutes after the network
/// returned. A scheduled message still waits for its time; one refused by
/// the server for now (4xx), one whose server doesn't offer STARTTLS, or
/// one waiting for the user to sign in again (#766), keeps its delay. Returns how many messages were made due or had their
/// back-off reset.
pub fn network_back(store: &Store, now: i64) -> Result<usize, StoreError> {
    // Failures to reach the server at all, which a connection coming back
    // can cure. TLS trouble is among them: a captive portal looks like that.
    // A server that doesn't offer STARTTLS isn't: that's its setup.
    let codes = [
        SendError::CannotConnect,
        SendError::Timeout,
        SendError::TlsFailure,
    ]
    .map(|error| error_code(&error));
    store.outbox_due_now_after(&codes, now)
}

/// How long a deleted message is held for Undo (#1364), in seconds. The
/// app offers Undo for 5 s on a monotonic clock; this margin covers a wall
/// clock moved forward during the window, so a visible Undo never finds
/// the message purged already.
pub const DELETE_HOLD_SECS: i64 = 30;

/// Removes a message from the outbox (not while it's being sent), held for
/// [`undo_delete`] for [`DELETE_HOLD_SECS`]: nothing sends it meanwhile
/// (#1364). Returns it as it was.
pub fn delete(store: &Store, id: OutboxId, now: i64) -> Result<OutboxMessage, OutboxError> {
    store.hold_outbox(id, now)?.ok_or(OutboxError::NotFound)
}

/// Undo for [`delete`]: puts message `id` back in the outbox exactly as it
/// was, same id and state; a sent message whose Sent copy failed comes back
/// sent and is never sent again. Returns `false` (nothing changed) when its
/// hold has ended or it is gone.
pub fn undo_delete(store: &Store, id: OutboxId, now: i64) -> Result<bool, StoreError> {
    store.restore_outbox(id, now, DELETE_HOLD_SECS)
}

/// How many of `account`'s messages haven't gone yet (queued, being sent or
/// failed): removing the account deletes them unsent (#1462). One a server
/// holds for later goes anyway, and one already sent is past losing, so
/// neither is counted.
pub fn unsent_count(store: &Store, account: AccountId) -> Result<usize, StoreError> {
    Ok(store
        .list_outbox(account)?
        .iter()
        .filter(|m| m.state != OutboxState::Sent)
        .count())
}

/// Forgets the deleted messages whose hold has ended: their delete stands.
/// Runs on each list, each send pass and at start-up (#1364).
pub fn purge_deleted(store: &Store, now: i64) -> Result<usize, StoreError> {
    store.purge_deleted_outbox(now.saturating_sub(DELETE_HOLD_SECS))
}

/// Takes a message out of the outbox and makes it a draft again, to edit
/// and send anew. Returns the draft.
///
/// Both happen or neither does (#1151): on an error the message stays in
/// the outbox as it was.
pub fn edit(store: &Store, id: OutboxId, now: i64) -> Result<DraftId, OutboxError> {
    to_draft(store, OwnKeys::default(), id, false, now)?.ok_or(OutboxError::NotFound)
}

/// [`edit`] that can take back an encrypted message (#527), decrypting its
/// text with the sender's own key through `kw`.
pub fn edit_protected(
    store: &Store,
    kw: &dyn KeyWrap,
    id: OutboxId,
    now: i64,
) -> Result<DraftId, OutboxError> {
    to_draft(store, OwnKeys::pgp(kw), id, false, now)?.ok_or(OutboxError::NotFound)
}

/// [`edit`] that can take back an encrypted message with the sender's own
/// keys, OpenPGP's (#527) or S/MIME's (#2433), as [`undo_send_with_keys`].
pub fn edit_with_keys(
    store: &Store,
    keys: OwnKeys<'_>,
    id: OutboxId,
    now: i64,
) -> Result<DraftId, OutboxError> {
    to_draft(store, keys, id, false, now)?.ok_or(OutboxError::NotFound)
}
