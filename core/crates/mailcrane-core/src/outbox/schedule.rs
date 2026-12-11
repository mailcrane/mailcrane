//! Scheduled send (M4-07). A scheduled message waits in the outbox until its
//! time (`not_before`). If the account's SMTP server offers `FUTURERELEASE`
//! (RFC 4865) far enough ahead, the message is handed over at once with
//! `HOLDUNTIL`, and the server sends it on time even with the phone off;
//! otherwise this device sends it at the time. The outbox records which, so
//! the app can say so honestly.

use mailcrane_store::{
    AccountId, OutboxId, OutboxMessage, ScheduleMode, SignInScope, Store, StoreError,
};

use crate::compose::{smtp_settings, ComposeDraft, SendError, SendOptions};
use crate::secret_at_rest::KeyWrap;
use crate::secrets::SecretStore;

use super::{enqueue, enqueue_protected, error_code, is_temporary, OutboxError};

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
    let id = enqueue_protected(store, kw, draft, None, send_at, now)?;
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
/// - A permanent problem gives them to the device, whose send at the time
///   reports it.
/// - Every write applies only to the message as it was read: one moved,
///   cancelled or claimed during the pass is left for the next (#1940).
pub async fn decide_scheduled(
    store: &Store,
    secrets: &dyn SecretStore,
    account: AccountId,
    options: &SendOptions,
    now: i64,
) -> Result<(), StoreError> {
    decide_scheduled_marking(store, secrets, account, options, now, &|_| ()).await
}

/// [`decide_scheduled`], calling `mark` for each message just before its
/// claim for a hand-over and holding what it returns until the hand-over is
/// recorded (#1940): the FFI marks the message in flight there (#1947), so a
/// recovery run beside this pass leaves it alone rather than queueing it for
/// the device while the server takes it.
pub async fn decide_scheduled_marking<G>(
    store: &Store,
    secrets: &dyn SecretStore,
    account: AccountId,
    options: &SendOptions,
    now: i64,
    mark: &dyn Fn(OutboxId) -> G,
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
        return Ok(());
    }
    // Server-held sending is an SMTP extension; JMAP accounts send from the
    // device at the time (JMAP sendAt is a later issue).
    if matches!(
        store.account_protocol(account)?,
        Some(mailcrane_store::Protocol::Jmap { .. })
    ) {
        return to_device(store, &undecided);
    }
    // Signed out for sending (#766): no SMTP login until the user signs in
    // again, so they stay undecided. One that comes due meanwhile goes to
    // the device on the pass after (above), and its send is kept queued
    // while the account is signed out, as other mail is.
    if store.needs_sign_in_for(account, SignInScope::Sending)? {
        return Ok(());
    }
    let (config, auth) = match smtp_settings(store, secrets, account, options) {
        Ok(settings) => settings,
        // It may work next pass: an OAuth token that couldn't be refreshed
        // offline, secure storage locked, the database busy (#1940).
        // Signed out (an OAuth refresh token gone, #663): recorded as a
        // sign-out, as a hand-over's 535 is below, and left undecided until
        // the user signs in again (#1940 review).
        Err(SendError::SignInAgain) => {
            tracing::info!("scheduled messages wait for the user to sign in again");
            crate::account::stored::record_send_sign_out(store, account);
            return Ok(());
        }
        Err(error) if is_temporary(&error) || error == SendError::Storage => {
            tracing::info!(
                code = error_code(&error),
                "scheduled messages left undecided for now"
            );
            return Ok(());
        }
        Err(error) => {
            // No password and so on: the device tries at the time, and that
            // send reports the problem.
            tracing::info!(
                code = error_code(&error),
                "scheduled messages go to the device"
            );
            return to_device(store, &undecided);
        }
    };
    let limit = match mailcrane_smtp::future_release_limit(&config).await {
        Ok(limit) => limit,
        Err(_) => return Ok(()),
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
                store.outbox_held(message.id, &report.rejected, now)?;
                // Suggestions only: never what keeps it listed (#1940).
                if crate::contacts::record_sent(store, message, now).is_err() {
                    tracing::warn!(
                        account = account.0,
                        "couldn't count the recipients of a held message"
                    );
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
                crate::account::stored::record_send_sign_out(store, account);
                store.requeue_interrupted(message.id, message.not_before)?;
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
                    return to_device(store, undecided.get(index + 1..).unwrap_or_default());
                }
            }
        }
    }
    Ok(())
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
