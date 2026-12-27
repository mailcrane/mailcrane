//! The sends and holds the server accepted whose record failed on every try
//! (#1978, #1996, #2001), kept for the life of the process.
//!
//! Left `sending` (and, for a hold, undecided) they look like a send a
//! stopped app cut off, which recovery queues again or gives to the device:
//! the message would go out a second time. So core keeps them here, by
//! database ([`Store::cache_scope`]: ids start at 1 in every database) and
//! id, where every caller of it finds them: recovery leaves them alone, and
//! [`send_pass`](super::send_pass) records them first on each pass, for the
//! life of the process. Process-wide, not per store handle: the apps open a
//! store per call.
//!
//! Lost with the process: a new one's recovery looks for them in Sent, and
//! sends again those it doesn't find, at most one extra copy (#1940; the
//! restart window in the module docs).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use mailcrane_store::{OutboxId, OutboxMessage, Store, StoreError};

use super::{record_held, record_sent, AcceptedSend};

/// What is needed to record one later.
#[derive(Debug, Clone)]
enum Unrecorded {
    /// A hold (#1978), for [`record_held`].
    Held {
        /// As the hand-over read it, shared so a pass doesn't copy its raw
        /// MIME (#1999 self-review).
        message: Arc<OutboxMessage>,
        rejected: Vec<String>,
        /// The hand-over time, kept from the first attempt.
        at: i64,
    },
    /// A send from this device (#1996), for [`record_sent`].
    Sent(AcceptedSend),
}

type Key = (String, i64);

static UNRECORDED: Mutex<BTreeMap<Key, Unrecorded>> = Mutex::new(BTreeMap::new());

fn set() -> MutexGuard<'static, BTreeMap<Key, Unrecorded>> {
    // A panic while it was held leaves the map itself whole.
    UNRECORDED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Keeps a hold the server accepted whose record failed on every try.
pub(super) fn keep_held(scope: &str, message: &OutboxMessage, rejected: &[String], at: i64) {
    set().insert(
        (scope.to_owned(), message.id.0),
        Unrecorded::Held {
            message: Arc::new(message.clone()),
            rejected: rejected.to_vec(),
            at,
        },
    );
}

/// Keeps a send the server accepted whose record failed on every try. Core
/// does it for each record it tries ([`record_attempt`](super::record_attempt));
/// the app's sender calls it for one it couldn't try at all (no store could
/// be opened, #1996). What is kept stays, with its message's raw MIME, until
/// a [`send_pass`](super::send_pass) of that database records it: every
/// caller that keeps one leaves the next pass to record it.
pub fn keep_sent(scope: &str, sent: AcceptedSend) {
    set().insert((scope.to_owned(), sent.id.0), Unrecorded::Sent(sent));
}

/// Whether message `id` of the database `scope` is kept here: recovery
/// leaves it alone.
#[must_use]
pub fn is_unrecorded(scope: &str, id: OutboxId) -> bool {
    set().contains_key(&(scope.to_owned(), id.0))
}

/// The recipients the server refused of the send kept for `id`, if one is.
#[must_use]
pub fn unrecorded_rejected(scope: &str, id: OutboxId) -> Option<Vec<String>> {
    match set().get(&(scope.to_owned(), id.0))? {
        Unrecorded::Held { rejected, .. } => Some(rejected.clone()),
        Unrecorded::Sent(sent) => Some(sent.rejected.clone()),
    }
}

/// Whether anything of the database `scope` is kept.
#[must_use]
pub fn has_unrecorded(scope: &str) -> bool {
    set().keys().any(|(s, _)| s == scope)
}

/// Forgets what is kept for the database `store` has open, as a new process
/// would find it (the set is lost with the process): for tests of the
/// restart window only; nothing else may clear what keeps recovery from
/// sending a message twice.
#[doc(hidden)]
pub fn forget_unrecorded(store: &Store) {
    let scope = store.cache_scope();
    set().retain(|(s, _), _| s != scope);
}

/// Whether recovery must leave `id` alone: `in_flight` says this process is
/// sending it, or it is kept here.
pub(crate) fn leaves_alone(
    scope: &str,
    id: OutboxId,
    in_flight: &dyn Fn(OutboxId) -> bool,
) -> bool {
    // The set's guard is dropped before `in_flight` runs (#1999 review).
    is_unrecorded(scope, id) || in_flight(id)
}

/// Tries again to record what was kept for every account in `store`'s
/// database. Each is forgotten once recorded, or once its message has moved
/// on (deleted, or changed meanwhile: nothing is written then, and that is
/// logged). At the first that fails again, it and the rest are kept for the
/// next pass. Not capped: forgetting one would let recovery send it a
/// second time, so it is tried on each pass for the life of the process,
/// and each failure is logged with its kind (#1999 review).
/// [`send_pass`](super::send_pass) runs it first.
pub fn record_unrecorded(store: &Store) {
    let scope = store.cache_scope();
    let waiting: Vec<(i64, Unrecorded)> = set()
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
            } => record_held(store, message, rejected, *at),
            Unrecorded::Sent(sent) => record_sent(store, sent),
        };
        match recorded {
            Ok(recorded) => {
                if !recorded {
                    tracing::warn!(
                        outbox = id,
                        "a send the server accepted found its message moved on"
                    );
                }
                set().remove(&(scope.to_owned(), id));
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

fn store_error_kind(error: &StoreError) -> &'static str {
    match error {
        StoreError::DiskFull => "disk full",
        StoreError::Sqlite(_) => "sqlite",
        StoreError::Corrupt { .. } => "corrupt",
        StoreError::Invalid { .. } => "invalid",
        _ => "other",
    }
}
