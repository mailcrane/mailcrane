//! One time limit on a call the user waits for (#2340): opening a message
//! and searching the server. Without it, such a call had only the limits
//! of each step (30 s to connect, 60 s for each IMAP command, 30 s for each
//! JMAP request), and the pool's retry on a new connection, which add up
//! to minutes against a server that accepts and goes silent.
//!
//! The limit counts silence, not total time: it runs from the start of the
//! call (so the wait for the account's pooled connection counts) and starts
//! again whenever bytes arrive from the server. A large body that keeps
//! arriving is never cut by it; a server that sends nothing for the whole
//! limit is given up on. The per-command limits still apply as before, so
//! a server that trickles a byte now and then still can't hold a command
//! for longer than its 60 s.

use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

/// How long an open or a server search waits without hearing from the
/// server before it fails with `Timeout` (#2340).
pub(crate) const OPEN_LIMIT: Duration = Duration::from_secs(20);

/// How often a waiting call checks for the slot or for new bytes, at most.
const MAX_TICK: Duration = Duration::from_millis(250);
/// How often, at least.
const MIN_TICK: Duration = Duration::from_millis(5);

/// The silence limit of one call (see the module docs).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Deadline {
    limit: Duration,
    /// When the server was last heard from, or the call started.
    quiet_since: Instant,
}

/// The server was silent for the whole limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Expired;

impl Deadline {
    /// A limit of `limit` of silence, counted from now.
    pub(crate) fn start(limit: Duration) -> Self {
        Self {
            limit,
            quiet_since: Instant::now(),
        }
    }

    /// How much of the limit is left.
    pub(crate) fn left(&self) -> Duration {
        self.limit.saturating_sub(self.quiet_since.elapsed())
    }

    pub(crate) fn expired(&self) -> bool {
        self.left().is_zero()
    }

    /// Bytes arrived: the silence starts again from now.
    pub(crate) fn heard(&mut self) {
        self.quiet_since = Instant::now();
    }

    /// Whether a new connection still has a fair chance: at least a quarter
    /// of the limit is left (5 s of 20 s), enough for a connect and login
    /// to a server that answers.
    pub(crate) fn room_for_retry(&self) -> bool {
        self.left() >= self.limit / 4
    }

    fn tick(&self) -> Duration {
        (self.limit / 20).clamp(MIN_TICK, MAX_TICK)
    }

    /// Runs `fut` until it finishes or the server, whose bytes `received`
    /// counts, has been silent for the rest of the limit. On expiry `fut`
    /// is dropped where it waits: at an `.await`, never inside a store
    /// write, which has none.
    pub(crate) async fn watch<F: Future>(
        &mut self,
        received: &AtomicU64,
        fut: F,
    ) -> Result<F::Output, Expired> {
        let mut fut = std::pin::pin!(fut);
        let mut seen = received.load(Ordering::Relaxed);
        loop {
            let wait = self.tick().min(self.left());
            // `timeout` polls `fut` before its timer, so a finished job
            // always wins over the limit.
            if let Ok(out) = tokio::time::timeout(wait, fut.as_mut()).await {
                return Ok(out);
            }
            let now = received.load(Ordering::Relaxed);
            if now != seen {
                seen = now;
                self.heard();
            }
            if self.expired() {
                return Err(Expired);
            }
        }
    }

    /// Takes `lock`, waiting at most for the rest of the limit: `None` if
    /// another call still holds it then. A poisoned lock is taken anyway,
    /// as the pool does everywhere.
    pub(crate) fn lock<'a, T>(&self, lock: &'a Mutex<T>) -> Option<MutexGuard<'a, T>> {
        loop {
            match lock.try_lock() {
                Ok(guard) => return Some(guard),
                Err(TryLockError::Poisoned(p)) => return Some(p.into_inner()),
                Err(TryLockError::WouldBlock) => {}
            }
            if self.expired() {
                return None;
            }
            std::thread::sleep(MIN_TICK.max(self.tick() / 10).min(self.left()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
    }

    #[test]
    fn the_open_limit_is_twenty_seconds() {
        // The spec's number (#2340), not read from the code under test.
        assert_eq!(OPEN_LIMIT, Duration::from_secs(20));
    }

    #[test]
    fn silence_for_the_whole_limit_expires() {
        let received = AtomicU64::new(0);
        let mut deadline = Deadline::start(Duration::from_millis(200));
        let started = Instant::now();
        let out = runtime().block_on(deadline.watch(&received, std::future::pending::<()>()));
        assert_eq!(out, Err(Expired));
        let took = started.elapsed();
        assert!(took >= Duration::from_millis(200), "{took:?}");
        assert!(took < Duration::from_secs(5), "{took:?}");
    }

    #[test]
    fn bytes_that_keep_arriving_are_never_cut() {
        let received = Arc::new(AtomicU64::new(0));
        let mut deadline = Deadline::start(Duration::from_millis(300));
        let feed = received.clone();
        // A byte every 100 ms for 1.2 s: four times the limit in all, but
        // never silent for a third of it.
        let job = async move {
            for _ in 0..12 {
                tokio::time::sleep(Duration::from_millis(100)).await;
                feed.fetch_add(1, Ordering::Relaxed);
            }
            "done"
        };
        let out = runtime().block_on(deadline.watch(&received, job));
        assert_eq!(out, Ok("done"));
    }

    #[test]
    fn a_trickle_slower_than_the_limit_expires() {
        let received = Arc::new(AtomicU64::new(0));
        let mut deadline = Deadline::start(Duration::from_millis(200));
        let feed = received.clone();
        // A byte every 500 ms: some progress, but silent for longer than
        // the limit each time (the spec's "a byte a minute" against 20 s).
        let job = async move {
            loop {
                tokio::time::sleep(Duration::from_millis(500)).await;
                feed.fetch_add(1, Ordering::Relaxed);
            }
        };
        let out = runtime().block_on(deadline.watch(&received, job));
        assert_eq!(out, Err(Expired));
    }

    #[test]
    fn a_finished_job_wins_over_an_expired_limit() {
        let received = AtomicU64::new(0);
        let mut deadline = Deadline::start(Duration::ZERO);
        let out = runtime().block_on(deadline.watch(&received, async { 7 }));
        assert_eq!(out, Ok(7));
    }

    #[test]
    fn a_held_lock_is_given_up_on_at_the_limit() {
        let lock = Mutex::new(());
        let held = lock.lock().expect("lock");
        let deadline = Deadline::start(Duration::from_millis(200));
        let started = Instant::now();
        assert!(deadline.lock(&lock).is_none());
        assert!(started.elapsed() >= Duration::from_millis(200));
        drop(held);
        assert!(Deadline::start(Duration::from_millis(200))
            .lock(&lock)
            .is_some());
    }

    #[test]
    fn a_retry_needs_a_quarter_of_the_limit() {
        let mut deadline = Deadline::start(Duration::from_secs(20));
        assert!(deadline.room_for_retry());
        deadline.quiet_since = Instant::now()
            .checked_sub(Duration::from_secs(16))
            .expect("clock");
        assert!(!deadline.room_for_retry());
    }
}
