//! Scheduled send (M4-07). A scheduled message waits in the outbox until its
//! time (`not_before`). If the account's SMTP server offers `FUTURERELEASE`
//! (RFC 4865) far enough ahead, the message is handed over at once with
//! `HOLDUNTIL`, and the server sends it on time even with the phone off;
//! otherwise this device sends it at the time. The outbox records which, so
//! the app can say so honestly.

use std::time::Duration;

use mailcrane_store::{
    AccountId, OutboxId, OutboxMessage, ScheduleMode, SignInScope, Store, StoreError,
};

use crate::compose::{smtp_settings, ComposeDraft, SendError, SendOptions};
use crate::secret_at_rest::KeyWrap;
use crate::secrets::SecretStore;

use super::{enqueue, error_code, is_temporary, OutboxError};

/// Puts the draft in the outbox to be sent at `send_at` (Unix seconds).
/// Validated and built now, like Send.
pub fn schedule(
    store: &Store,
    draft: &ComposeDraft,
    send_at: i64,
    now: i64,
) -> Result<OutboxId, SendError> {
    let id = enqueue(store, draft, send_at, now)?;
    store
        .set_schedule_mode(id, ScheduleMode::Pending)
        .map_err(|_| SendError::Storage)?;
    Ok(id)
}

/// [`schedule`] with the draft's OpenPGP choices applied (#527), as
/// [`super::enqueue_protected`] does.
pub fn schedule_protected(
    store: &Store,
    kw: &dyn KeyWrap,
    draft: &ComposeDraft,
    send_at: i64,
    now: i64,
) -> Result<OutboxId, SendError> {
    schedule_protected_with(store, kw, &crate::smime::NoSmimeKeys, draft, send_at, now)
}

/// [`schedule_protected`] with the keystore's key operations for an S/MIME
/// draft (#668), as [`super::enqueue_protected_with`].
pub fn schedule_protected_with(
    store: &Store,
    kw: &dyn KeyWrap,
    smime: &dyn crate::smime::SmimeKeyOps,
    draft: &ComposeDraft,
    send_at: i64,
    now: i64,
) -> Result<OutboxId, SendError> {
    let id = super::enqueue_protected_with(store, kw, smime, draft, None, send_at, now)?;
    store
        .set_schedule_mode(id, ScheduleMode::Pending)
        .map_err(|_| SendError::Storage)?;
    Ok(id)
}

/// Moves a scheduled message that hasn't gone out (or to the server) to
/// `send_at`.
pub fn reschedule(store: &Store, id: OutboxId, send_at: i64) -> Result<(), OutboxError> {
    if store.reschedule_outbox(id, send_at)? {
        Ok(())
    } else {
        Err(OutboxError::NotFound)
    }
}

/// For the account's scheduled messages whose sender isn't decided: asks the
/// server whether it can hold them; if so, submits each now with
/// `HOLDUNTIL`, otherwise marks it for this device to send. Errors only for
/// a local database failure.
///
/// - A message already due goes to the device at once, without asking the
///   server (#1940); with none left that the server could hold, it isn't
///   asked at all.
/// - An SMTP account signed out for sending (#766) isn't asked: no login
///   until the user signs in again. Its messages stay undecided.
/// - Trouble that may pass (no connection, a timeout, a 4xx, secure storage
///   locked, a database hiccup) leaves them undecided, to ask again next
///   pass. A hand-over that fails that way is asked once more; a second
///   such failure gives it to the device (#1940: a lost reply after DATA
///   may mean the server has it: the server may get it twice that way,
///   and the device sends it at its time, 3 copies at most, the bound the
///   spec accepts).
/// - Each such undecided try is counted for the account
///   ([`Store::note_schedule_recheck`], #1973), so [`super::status`] names
///   a look within 5 minutes, then 10, 20, 40 and at most an hour, never
///   past the message's own time. A pass that decides them clears it,
///   once none is left undecided by an overlapping pass (#2004 review). A
///   probe the server answers starts the count again, so a hand-over's
///   first failure waits 5 minutes after any night of failed probes; a
///   probe it refuses outright notes no look. A signed-out account isn't
///   counted (`status` names no early look for it) and its count starts
///   again. The count is bookkeeping: a failed write is logged, never the
///   pass's error.
/// - A permanent problem gives them to the device, whose send at the time
///   reports it.
/// - Every write applies only to the message as it was read: one moved,
///   cancelled or claimed during the pass is left for the next (#1940).
/// - Once the server has accepted a hold, recording it is tried up to
///   [`RECORD_PAUSES`]` + 1` times (#1978). If every try fails, the error is
///   returned and the message stays `sending` and undecided, which the next
///   recovery takes for a cut-off hand-over and gives to the device: the
///   FFI ([`decide_scheduled_marking`]'s `unrecorded`) keeps it from
///   recovery and records it on a later pass, but a process killed between
///   the server's accept and the write still gives at most one extra copy,
///   never a lost one. This function itself passes no `unrecorded`, so a
///   caller of it (or of [`super::send_due`]) that runs recovery later can
///   still send such a message twice: only the FFI tracks them.
/// - A recovery run beside the pass that `mark` didn't keep out (core's own
///   callers pass none) may give a message to the device mid-hand-over:
///   the record takes it back while nothing has tried it since, so only a
///   device send already started, or a copy recovery found in Sent, goes
///   out beside the server's
///   (#1999 review).
pub async fn decide_scheduled(
    store: &Store,
    secrets: &dyn SecretStore,
    account: AccountId,
    options: &SendOptions,
    now: i64,
) -> Result<(), StoreError> {
    decide_scheduled_marking(
        store,
        secrets,
        account,
        options,
        now,
        &|_| (),
        &|_, _, _| (),
    )
    .await
}

/// The pauses between tries of recording a hold the server accepted
/// (#1978): a briefly full disk or a failed write may take it a moment
/// later. A busy database has already waited out the connection's busy
/// timeout before a try fails, so the pass may wait that long per try.
/// Three tries in all.
pub const RECORD_PAUSES: [Duration; 2] = [Duration::from_millis(100), Duration::from_millis(500)];

/// [`decide_scheduled`], calling `mark` for each message just before its
/// claim for a hand-over and holding what it returns until the hand-over is
/// recorded (#1940): the FFI marks the message in flight there (#1947), so a
/// recovery run beside this pass leaves it alone rather than queueing it for
/// the device while the server takes it.
///
/// When the server accepted a hold but every try to record it failed
/// (#1978), `unrecorded` gets the message, the recipients the server
/// refused and the hand-over time, while `mark`'s value is still held, and
/// the store error is returned. The FFI keeps them, so recovery doesn't
/// hand the message to the device, and records them later with
/// [`record_held`].
pub async fn decide_scheduled_marking<G>(
    store: &Store,
    secrets: &dyn SecretStore,
    account: AccountId,
    options: &SendOptions,
    now: i64,
    mark: &dyn Fn(OutboxId) -> G,
    unrecorded: &dyn Fn(&OutboxMessage, &[String], i64),
) -> Result<(), StoreError> {
    let mut undecided = Vec::new();
    for message in store.undecided_scheduled(account)? {
        if message.not_before <= now {
            // Due already: nothing for the server to hold (#1940).
            store.decide_schedule_mode(message.id, message.not_before, ScheduleMode::Device)?;
        } else {
            undecided.push(message);
        }
    }
    if undecided.is_empty() {
        // Nothing left to ask about: no early look (#1973).
        clear_recheck(store, account);
        return Ok(());
    }
    // Server-held sending is an SMTP extension; JMAP accounts send from the
    // device at the time (JMAP sendAt is a later issue).
    if matches!(
        store.account_protocol(account)?,
        Some(mailcrane_store::Protocol::Jmap { .. })
    ) {
        to_device(store, &undecided)?;
        clear_recheck(store, account);
        return Ok(());
    }
    // Signed out for sending (#766): no SMTP login until the user signs in
    // again, so they stay undecided. One that comes due meanwhile goes to
    // the device on the pass after (above), and its send is kept queued
    // while the account is signed out, as other mail is.
    if store.needs_sign_in_for(account, SignInScope::Sending)? {
        return Ok(());
    }
    // Before the credential is read, even if it is refreshed (#1873).
    let epoch = store.sign_in_epoch(account);
    let (config, auth) = match smtp_settings(store, secrets, account, options) {
        Ok(settings) => settings,
        // It may work next pass: an OAuth token that couldn't be refreshed
        // offline, secure storage locked, the database busy (#1940).
        // Signed out (an OAuth refresh token gone, #663): recorded as a
        // sign-out, as a hand-over's 535 is below, and left undecided until
        // the user signs in again (#1940 review).
        Err(SendError::SignInAgain) => {
            if crate::account::stored::record_send_sign_out(store, account, epoch) {
                tracing::info!("scheduled messages wait for the user to sign in again");
                // No early look while signed out; signing in starts afresh.
                reset_failures(store, account);
            } else {
                // Signed in again since the credential was read (#1873):
                // look again soon, with the new one.
                note_recheck(store, account, now);
            }
            return Ok(());
        }
        Err(error) if is_temporary(&error) || error == SendError::Storage => {
            tracing::info!(
                code = error_code(&error),
                "scheduled messages left undecided for now"
            );
            note_recheck(store, account, now);
            return Ok(());
        }
        Err(error) => {
            // No password and so on: the device tries at the time, and that
            // send reports the problem.
            tracing::info!(
                code = error_code(&error),
                "scheduled messages go to the device"
            );
            to_device(store, &undecided)?;
            clear_recheck(store, account);
            return Ok(());
        }
    };
    let limit = match mailcrane_smtp::future_release_limit(&config).await {
        Ok(limit) => {
            // The server answered: earlier failures (a night offline) say
            // nothing about a hand-over now, whose first failure waits 5
            // minutes again (#2004 review).
            reset_failures(store, account);
            limit
        }
        Err(error) => {
            let error = crate::compose::map_smtp(error);
            if is_temporary(&error) {
                // The connection failed or dropped: it may work in a while
                // (#1973).
                note_recheck(store, account, now);
            } else {
                // Refused outright (a 554 greeting): asking again soon would
                // only wake the app hourly. They stay undecided for the next
                // pass, and the device sends them at their time (#2004
                // review).
                tracing::info!(
                    code = error_code(&error),
                    "the server refused the hold check"
                );
                // A look left from an earlier failure would otherwise stay
                // past and keep waking the app (#2004 self-review).
                end_recheck(store, account);
            }
            return Ok(());
        }
    };
    for (index, message) in undecided.iter().enumerate() {
        let wait = message.not_before.saturating_sub(now);
        let server_can_hold =
            limit.is_some_and(|max| wait > 0 && u64::try_from(wait).is_ok_and(|w| w <= max));
        // An encrypted message with Bcc copies (#527) is more than one
        // message: this device sends them all at the time.
        let has_copies = message.encrypted && store.outbox_has_bcc_copies(message.id)?;
        if !server_can_hold || has_copies {
            store.decide_schedule_mode(message.id, message.not_before, ScheduleMode::Device)?;
            continue;
        }
        // Marked before the claim makes it `sending`, so recovery never
        // takes it for a hold a stopped app left (#1940).
        let _mark = mark(message.id);
        // Only as it was read: a move during the probe or an earlier
        // hand-over would otherwise be held at its old time (#1940).
        if !store.claim_scheduled(message.id, message.not_before)? {
            continue;
        }
        let envelope = mailcrane_smtp::Envelope {
            from: message.envelope_from.clone(),
            to: message.envelope_to.clone(),
        };
        let result = mailcrane_smtp::send_with_hold(
            &config,
            &auth,
            &envelope,
            &message.raw,
            Some(message.not_before),
        )
        .await;
        let error = match result {
            Ok(report) => {
                // The server has it now, in one write: `sent_at` records the
                // hand-over, and its Sent copy waits for its time (#1940).
                // Tried again if it fails (#1978): left unrecorded, recovery
                // would give it to the device, and it would go out twice.
                match record_held_retrying(store, message, &report.rejected, now).await {
                    Ok(true) => {}
                    // Moved on during the hand-over (deleted, or already
                    // claimed by the device after a recovery `mark` didn't
                    // keep out): the server holds it anyway, so say so.
                    Ok(false) => tracing::warn!(
                        account = account.0,
                        "a hold the server accepted found its message moved on"
                    ),
                    Err(error) => {
                        tracing::warn!(
                            account = account.0,
                            "couldn't record a hold the server accepted"
                        );
                        unrecorded(message, &report.rejected, now);
                        // The rest wait for the next pass: the store is
                        // failing, so their holds couldn't be recorded either.
                        return Err(error);
                    }
                }
                continue;
            }
            Err(error) => crate::compose::map_smtp(error),
        };
        let code = error_code(&error);
        match error {
            // The server rejected the credentials (#766): record the
            // sign-out, keep it undecided, and log in no more.
            SendError::SignInAgain => {
                tracing::info!(
                    code,
                    "a scheduled hand-over needs the user to sign in again"
                );
                let recorded = crate::account::stored::record_send_sign_out(store, account, epoch);
                if !recorded {
                    // Signed in again since the credential was read (#1873):
                    // the message stays undecided, and a look comes soon.
                    // Noted first, so a failed requeue can't skip it.
                    note_recheck(store, account, now);
                }
                store.requeue_interrupted(message.id, message.not_before)?;
                // The probe's answer already started the count again.
                return Ok(());
            }
            // It may work next pass (#1940). Once: a lost reply after DATA
            // looks the same, and the server may have it each time, so a
            // second failure gives it to the device. The rest aren't tried
            // now: they would fail the same way.
            error if is_temporary(&error) => {
                if message.last_error.is_none() {
                    tracing::info!(code, "a scheduled hand-over failed for now");
                    store.requeue_hold(message.id, message.not_before, code)?;
                } else {
                    tracing::info!(
                        code,
                        "a scheduled hand-over failed again: the device sends it"
                    );
                    back_to_device(store, message)?;
                }
                // Either way the rest wait undecided: ask again soon
                // (#1973). None left (the last went to the device): the
                // look ends, so no count is left over (#2004 self-review).
                if message.last_error.is_none() || index + 1 < undecided.len() {
                    note_recheck(store, account, now);
                } else {
                    clear_recheck(store, account);
                }
                return Ok(());
            }
            // Not held: this device sends it at the time.
            error => {
                tracing::info!(code, "server can't hold a scheduled message");
                back_to_device(store, message)?;
                // A refused login is the same for every message: one try
                // per pass, not one per message (#1940).
                if matches!(
                    error,
                    SendError::AuthFailed | SendError::AppPasswordRequired
                ) {
                    to_device(store, undecided.get(index + 1..).unwrap_or_default())?;
                    clear_recheck(store, account);
                    return Ok(());
                }
            }
        }
    }
    // Every one is decided, or left for the next pass for a reason that
    // isn't trouble (moved meanwhile): no early look (#1973).
    clear_recheck(store, account);
    Ok(())
}

/// Records that the server holds `message`, as the hand-over read it
/// (#1978): sent at `at`, the hand-over, with the recipients it `rejected`,
/// and its Sent copy due at the message's time ([`Store::outbox_held`]),
/// then counts its recipients for suggestions. Only a message still
/// `sending` and undecided, as the hand-over's claim left it, or queued
/// again by a recovery that ran meanwhile and not tried since (#1999
/// review): false, with nothing written, for one that moved on otherwise
/// (deleted, rescheduled, being sent by the device) or was recorded
/// already. One try; [`decide_scheduled`] tries again itself.
pub fn record_held(
    store: &Store,
    message: &OutboxMessage,
    rejected: &[String],
    at: i64,
) -> Result<bool, StoreError> {
    if !store.outbox_held(message.id, message.not_before, rejected, at)? {
        return Ok(false);
    }
    // Suggestions only: never what keeps it listed (#1940), and the hold is
    // recorded either way.
    if crate::contacts::record_sent(store, message, at).is_err() {
        tracing::warn!(
            account = message.account_id.0,
            "couldn't count the recipients of a held message"
        );
    }
    Ok(true)
}

/// [`record_held`], tried again after each of [`RECORD_PAUSES`] while it
/// fails. False if the message moved on meanwhile.
async fn record_held_retrying(
    store: &Store,
    message: &OutboxMessage,
    rejected: &[String],
    at: i64,
) -> Result<bool, StoreError> {
    retrying("a held message", || {
        record_held(store, message, rejected, at)
    })
    .await
}

/// Runs `write` once, then again after each of [`RECORD_PAUSES`] while it
/// fails (#1978, #1996), and returns its last result. `what` names the
/// record in the log, never a stored value.
pub(crate) async fn retrying<T>(
    what: &str,
    mut write: impl FnMut() -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    let mut pauses = RECORD_PAUSES.iter();
    loop {
        match write() {
            Err(error) => match pauses.next() {
                Some(pause) => {
                    tracing::info!("recording {what} failed: trying again");
                    tokio::time::sleep(*pause).await;
                }
                None => return Err(error),
            },
            done => return done,
        }
    }
}

/// Counts an undecided try for the account's early look (#1973). Only
/// bookkeeping: a failed write is logged and the pass goes on, so it never
/// turns a pass that left mail safely queued into a failed one.
fn note_recheck(store: &Store, account: AccountId, now: i64) {
    if let Err(error) = store.note_schedule_recheck(account, now) {
        tracing::warn!(
            account = account.0,
            %error,
            "couldn't note when to ask the server again"
        );
    }
}

/// Ends the account's early look whatever is left ([`Store::end_schedule_recheck`]);
/// best effort, as [`note_recheck`].
fn end_recheck(store: &Store, account: AccountId) {
    if let Err(error) = store.end_schedule_recheck(account) {
        tracing::warn!(
            account = account.0,
            %error,
            "couldn't end when to ask the server again"
        );
    }
}

/// Starts the account's back-off again (#2004 review); best effort, as
/// [`note_recheck`].
fn reset_failures(store: &Store, account: AccountId) {
    if let Err(error) = store.reset_schedule_recheck_failures(account) {
        tracing::warn!(
            account = account.0,
            %error,
            "couldn't reset when to ask the server again"
        );
    }
}

/// Ends the account's early look (#1973) once none of its scheduled
/// messages is left undecided ([`Store::clear_schedule_recheck`]): a pass
/// overlapping this one may have queued one again. Best effort, as
/// [`note_recheck`].
fn clear_recheck(store: &Store, account: AccountId) {
    if let Err(error) = store.clear_schedule_recheck(account) {
        tracing::warn!(
            account = account.0,
            %error,
            "couldn't clear when to ask the server again"
        );
    }
}

/// Gives these undecided messages, as they were read, to the device.
fn to_device(store: &Store, messages: &[OutboxMessage]) -> Result<(), StoreError> {
    for m in messages {
        store.decide_schedule_mode(m.id, m.not_before, ScheduleMode::Device)?;
    }
    Ok(())
}

/// A message this pass claimed for a hand-over that didn't happen: queued
/// again for its time, for the device to send. Claimed above, so it's in
/// `sending`: Retry's requeue doesn't match that (#1360).
fn back_to_device(store: &Store, message: &OutboxMessage) -> Result<(), StoreError> {
    store.requeue_for_device(message.id, message.not_before)?;
    Ok(())
}
