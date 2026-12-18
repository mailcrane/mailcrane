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
        let whole = self.limit;
        self.watch_within(received, whole, fut).await
    }

    /// [`Self::watch`], but it gives up sooner too, once the server has
    /// been silent for `part` since this call started or last sent a byte:
    /// for a step that has a cheaper way out than the whole limit, such as
    /// a reused connection that a new one can replace (#2340 review).
    pub(crate) async fn watch_within<F: Future>(
        &mut self,
        received: &AtomicU64,
        part: Duration,
        fut: F,
    ) -> Result<F::Output, Expired> {
        let mut fut = std::pin::pin!(fut);
        let mut seen = received.load(Ordering::Relaxed);
        let mut part_since = Instant::now();
        loop {
            let part_left = part.saturating_sub(part_since.elapsed());
            let wait = self.tick().min(self.left()).min(part_left);
            // `timeout` polls `fut` before its timer, so a finished job
            // always wins over the limit.
            if let Ok(out) = tokio::time::timeout(wait, fut.as_mut()).await {
                return Ok(out);
            }
            let now = received.load(Ordering::Relaxed);
            if now != seen {
                seen = now;
                self.heard();
                part_since = Instant::now();
            }
            if self.expired() || part_since.elapsed() >= part {
                return Err(Expired);
            }
        }
    }

    /// Takes `lock`, waiting at most for the rest of the limit: `None` if
    /// another call still holds it then. While it waits, `holder` tells
    /// how many bytes the call holding (or last holding) the lock has heard
    /// from the server (`None` while there is no such count): if that grows, the server is
    /// answering, so the silence starts again (#2340 review). A holder the
    /// server doesn't answer still can't keep this waiting for longer than
    /// the limit. A poisoned lock is taken anyway, as the pool does
    /// everywhere.
    pub(crate) fn lock<'a, T>(
        &mut self,
        lock: &'a Mutex<T>,
        holder: impl Fn() -> Option<u64>,
    ) -> Option<MutexGuard<'a, T>> {
        let mut seen = holder();
        loop {
            let guard = match lock.try_lock() {
                Ok(guard) => Some(guard),
                Err(TryLockError::Poisoned(p)) => Some(p.into_inner()),
                Err(TryLockError::WouldBlock) => None,
            };
            // Looked at once more after taking it: the holder's last answer
            // may have come just before it let go.
            let now = holder();
            if now.is_some() && now != seen {
                self.heard();
            }
            if guard.is_some() {
                return guard;
            }
            seen = now;
            if self.expired() {
                return None;
            }
            std::thread::sleep(MIN_TICK.max(self.tick() / 10).min(self.left()));
        }
    }

    /// Takes a tokio `lock`, waiting at most for the rest of the limit:
    /// `None` if it is still held then (#2363). As [`Self::lock`], `holder`
    /// tells what the call holding it has heard: which count it shows (a
    /// key that changes with each holder) and the bytes in it; bytes added
    /// to the same count start the silence again. A new holder's count,
    /// whatever it reads, is not an answer, and no count at all is
    /// silence. Polled under a runtime's timer, the same wait all along,
    /// so it keeps its place in the lock's queue (tokio's lock is first
    /// come, first served) and a free lock is taken even with no time
    /// left. In tests, `queued` counts the wait once it is in the lock's
    /// queue (#2470).
    pub(crate) async fn lock_queued<'a, T, K: PartialEq>(
        &mut self,
        lock: &'a tokio::sync::Mutex<T>,
        holder: impl Fn() -> Option<(K, u64)>,
        #[cfg(test)] queued: Option<&std::sync::atomic::AtomicUsize>,
    ) -> Option<tokio::sync::MutexGuard<'a, T>> {
        let mut acquire = std::pin::pin!(lock.lock());
        let mut seen = holder();
        // The first poll alone, to see whether it queued: tokio's lock puts
        // a waiter in its queue on a poll that finds it held, and the waker
        // of each later poll replaces this one's.
        #[cfg(test)]
        let mut taken_at_once = None;
        #[cfg(test)]
        if let Some(queued) = queued {
            use std::future::Future;
            let first =
                std::future::poll_fn(|cx| std::task::Poll::Ready(acquire.as_mut().poll(cx)));
            match first.await {
                std::task::Poll::Ready(guard) => taken_at_once = Some(guard),
                std::task::Poll::Pending => {
                    queued.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            }
        }
        loop {
            let wait = self.tick().min(self.left());
            // `timeout` polls the wait before its timer: a lock already
            // handed over is taken even when the limit is up.
            #[cfg(not(test))]
            let guard = tokio::time::timeout(wait, acquire.as_mut()).await.ok();
            #[cfg(test)]
            let guard = match taken_at_once.take() {
                Some(guard) => Some(guard),
                None => tokio::time::timeout(wait, acquire.as_mut()).await.ok(),
            };
            // Looked at once more after taking it: the holder's last answer
            // may have come just before it let go.
            let now = holder();
            if let (Some((was, before)), Some((is, after))) = (&seen, &now) {
                if was == is && after != before {
                    self.heard();
                }
            }
            if guard.is_some() {
                return guard;
            }
            seen = now;
            if self.expired() {
                return None;
            }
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
        let mut deadline = Deadline::start(Duration::from_millis(200));
        let started = Instant::now();
        assert!(deadline.lock(&lock, || None).is_none());
        assert!(started.elapsed() >= Duration::from_millis(200));
        drop(held);
        assert!(Deadline::start(Duration::from_millis(200))
            .lock(&lock, || None)
            .is_some());
    }

    #[test]
    fn a_lock_whose_holder_keeps_hearing_is_waited_for() {
        // The holder hears a byte every 50 ms for 600 ms, three times the
        // limit, then lets go: the wait is never silent for the limit.
        let lock = Arc::new(Mutex::new(()));
        let heard = Arc::new(AtomicU64::new(0));
        let (taken_tx, taken_rx) = std::sync::mpsc::channel();
        let holder = {
            let lock = lock.clone();
            let heard = heard.clone();
            std::thread::spawn(move || {
                let _held = lock.lock().expect("lock");
                let _ = taken_tx.send(());
                for _ in 0..12 {
                    std::thread::sleep(Duration::from_millis(50));
                    heard.fetch_add(1, Ordering::Relaxed);
                }
            })
        };
        taken_rx.recv().expect("held");
        let mut deadline = Deadline::start(Duration::from_millis(200));
        let started = Instant::now();
        let got = deadline.lock(&lock, || Some(heard.load(Ordering::Relaxed)));
        assert!(got.is_some(), "gave up after {:?}", started.elapsed());
        assert!(started.elapsed() >= Duration::from_millis(400));
        drop(got);
        holder.join().expect("holder");
    }

    #[test]
    fn a_gap_is_not_silence_while_the_holder_is_busy() {
        // The test holds the lock while a helper bumps the holder's count
        // every 20 ms for 10 ticks, starting once the waiter has looked
        // at it, then lets go (#2449). The bumps fall between the waiter's
        // first look and the look after it takes the lock, so it hears
        // them however its thread is scheduled: the outcome, not a margin
        // of time, is what is checked; against the 2 s limit, the 20 ms
        // gaps leave a stall of the runner almost 2 s of room.
        let lock = Arc::new(Mutex::new(()));
        let heard = Arc::new(AtomicU64::new(0));
        let held = lock.lock().expect("lock");
        let (looked_tx, looked_rx) = std::sync::mpsc::channel();
        let waiter = {
            let lock = lock.clone();
            let heard = heard.clone();
            std::thread::spawn(move || {
                let mut deadline = Deadline::start(Duration::from_secs(2));
                let started = deadline.quiet_since;
                let got = deadline
                    .lock(&lock, || {
                        let _ = looked_tx.send(());
                        Some(heard.load(Ordering::Relaxed))
                    })
                    .is_some();
                (got, started, deadline)
            })
        };
        looked_rx.recv().expect("the waiter looked");
        let bumper = {
            let heard = heard.clone();
            std::thread::spawn(move || {
                for _ in 0..10 {
                    std::thread::sleep(Duration::from_millis(20));
                    heard.fetch_add(1, Ordering::Relaxed);
                }
            })
        };
        bumper.join().expect("bumper");
        drop(held);
        let (got, started, deadline) = waiter.join().expect("waiter");
        assert!(got, "gave up while the holder was hearing");
        assert!(!deadline.expired());
        // The silence started again at a bump: without that, the short
        // wait alone would pass the two checks above.
        assert!(deadline.quiet_since > started, "the bumps were not heard");
    }

    #[test]
    fn a_held_lock_whose_count_is_frozen_expires() {
        // The same wait with a count that never moves: a holder showing a
        // count is not an answer unless it grows. The lock is held all
        // along, so the outcome doesn't depend on the runner (#2449).
        let lock = Mutex::new(());
        let held = lock.lock().expect("lock");
        let mut deadline = Deadline::start(Duration::from_millis(300));
        let started = deadline.quiet_since;
        assert!(deadline.lock(&lock, || Some(10)).is_none());
        assert!(deadline.expired());
        assert_eq!(deadline.quiet_since, started, "a frozen count was heard");
        drop(held);
    }

    #[test]
    fn a_free_tokio_lock_is_taken_with_no_time_left() {
        let lock = tokio::sync::Mutex::new(());
        let mut deadline = Deadline::start(Duration::ZERO);
        let got = runtime().block_on(deadline.lock_queued(&lock, || None::<(u8, u64)>, None));
        assert!(got.is_some());
    }

    #[test]
    fn a_held_tokio_lock_whose_holder_shows_nothing_expires() {
        let lock = tokio::sync::Mutex::new(());
        let held = lock.try_lock().expect("free");
        let mut deadline = Deadline::start(Duration::from_millis(200));
        let started = Instant::now();
        let got = runtime().block_on(deadline.lock_queued(&lock, || None::<(u8, u64)>, None));
        assert!(got.is_none());
        let took = started.elapsed();
        assert!(took >= Duration::from_millis(200), "{took:?}");
        assert!(took < Duration::from_secs(5), "{took:?}");
        drop(held);
        assert!(lock.try_lock().is_ok(), "not left taken");
    }

    #[test]
    fn a_tokio_lock_whose_holder_keeps_hearing_is_waited_for() {
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        let heard = Arc::new(AtomicU64::new(0));
        let (taken_tx, taken_rx) = std::sync::mpsc::channel();
        let holder = {
            let lock = lock.clone();
            let heard = heard.clone();
            std::thread::spawn(move || {
                let _held = lock.blocking_lock();
                let _ = taken_tx.send(());
                for _ in 0..12 {
                    std::thread::sleep(Duration::from_millis(50));
                    heard.fetch_add(1, Ordering::Relaxed);
                }
            })
        };
        taken_rx.recv().expect("held");
        let mut deadline = Deadline::start(Duration::from_millis(200));
        let started = Instant::now();
        let got = runtime().block_on(deadline.lock_queued(
            &lock,
            || Some((1u8, heard.load(Ordering::Relaxed))),
            None,
        ));
        assert!(got.is_some(), "gave up after {:?}", started.elapsed());
        assert!(started.elapsed() >= Duration::from_millis(400));
        drop(got);
        holder.join().expect("holder");
    }

    #[test]
    fn a_new_holder_is_not_an_answer() {
        // The count's owner changes each look and its bytes grow: never
        // the same count growing, so never an answer.
        let lock = tokio::sync::Mutex::new(());
        let held = lock.try_lock().expect("free");
        let looks = std::sync::atomic::AtomicU8::new(0);
        let mut deadline = Deadline::start(Duration::from_millis(200));
        let got = runtime().block_on(deadline.lock_queued(
            &lock,
            || {
                let n = looks.fetch_add(1, Ordering::Relaxed);
                Some((n, u64::from(n)))
            },
            None,
        ));
        assert!(got.is_none());
        drop(held);
    }

    #[test]
    fn a_part_of_the_limit_expires_sooner() {
        let received = AtomicU64::new(0);
        let mut deadline = Deadline::start(Duration::from_secs(10));
        let started = Instant::now();
        let out = runtime().block_on(deadline.watch_within(
            &received,
            Duration::from_millis(100),
            std::future::pending::<()>(),
        ));
        assert_eq!(out, Err(Expired));
        let took = started.elapsed();
        assert!(took >= Duration::from_millis(100), "{took:?}");
        assert!(took < Duration::from_secs(5), "{took:?}");
        // The rest of the limit is still there for another try.
        assert!(deadline.room_for_retry());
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
