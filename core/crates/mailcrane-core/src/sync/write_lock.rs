//! The account's write lock (issue #282), and what its holder has heard
//! from the server (#2363).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::{MutexGuard, TryLockError};

/// One per account: whoever holds it is the only one writing that
/// account's synced mail to the database, so two syncs (live updates and a
/// refresh, say) never fight over the write lock (issue #282). Held across
/// a whole sync, including its network round trips; reads don't need it.
///
/// A holder on a connection of its own also shows how many bytes it has
/// heard from the server ([`WriteLock::show_heard`]), so a call the user
/// waits for, queued behind it, can tell a sync that is still hearing from
/// its server from one stuck on a silent server (#2363). Clones share the
/// lock and that count.
#[derive(Clone, Default)]
pub struct WriteLock {
    lock: Arc<tokio::sync::Mutex<()>>,
    heard: Arc<Mutex<Heard>>,
}

/// What the holder showed last.
#[derive(Default)]
struct Heard {
    /// How many times a count was shown or cleared: tells one holder's
    /// count from the next one's, even when both read the same (#2363).
    shown: u64,
    what: Shown,
}

/// What a holder shows.
#[derive(Default)]
enum Shown {
    /// Nothing: as silence.
    #[default]
    Nothing,
    /// The bytes its own connection has heard.
    Count(Arc<AtomicU64>),
    /// It works on the account's pooled connection, whose count the pool
    /// shows.
    Pooled,
}

impl WriteLock {
    /// Takes the lock. What the last holder showed is cleared: a holder
    /// with a connection of its own shows its count once connected.
    pub async fn lock(&self) -> MutexGuard<'_, ()> {
        let guard = self.lock.lock().await;
        self.show_heard(None);
        guard
    }

    /// [`Self::lock`] outside any runtime.
    pub fn blocking_lock(&self) -> MutexGuard<'_, ()> {
        self.blocking_lock_queued(|| {})
    }

    /// [`Self::blocking_lock`] that calls `on_queued` once the call is in
    /// the lock's queue: tokio's lock is first come, first served, and puts
    /// a waiter in its queue on the poll that finds it held. Not called
    /// when the lock is free. A test waits on it to order waiters (#2470).
    ///
    /// Panics inside a runtime, as tokio's `blocking_lock` does.
    pub fn blocking_lock_queued(&self, on_queued: impl FnOnce()) -> MutexGuard<'_, ()> {
        use std::future::Future;
        use std::task::{Context, Poll, Wake, Waker};
        struct Unpark(std::thread::Thread);
        impl Wake for Unpark {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }
        assert!(
            tokio::runtime::Handle::try_current().is_err(),
            "Cannot block the current thread from within a runtime."
        );
        let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
        let mut context = Context::from_waker(&waker);
        let mut acquire = std::pin::pin!(self.lock.lock());
        let mut on_queued = Some(on_queued);
        // Each poll registers this thread's waker again, so no hand-over is
        // missed; a wake-up that isn't one (`park` may return at any time)
        // only polls again.
        let guard = loop {
            match acquire.as_mut().poll(&mut context) {
                Poll::Ready(guard) => break guard,
                Poll::Pending => {
                    if let Some(on_queued) = on_queued.take() {
                        on_queued();
                    }
                    std::thread::park();
                }
            }
        };
        self.show_heard(None);
        guard
    }

    /// Takes the lock if it is free. Only a look whether it is (the guard
    /// is dropped at once by every caller): what the holder showed is kept.
    pub fn try_lock(&self) -> Result<MutexGuard<'_, ()>, TryLockError> {
        self.lock.try_lock()
    }

    /// The lock itself, for a call that waits for it in its own way and
    /// clears what was shown once it has it.
    pub fn mutex(&self) -> &tokio::sync::Mutex<()> {
        &self.lock
    }

    /// Shows `received`, the bytes the holder's connection has heard from
    /// the server, to calls waiting for the lock; `None` clears it. Called
    /// by the holder only. Kept after the holder lets go, so a call that
    /// takes the lock next can still see an answer that came just before.
    pub fn show_heard(&self, received: Option<Arc<AtomicU64>>) {
        let mut heard = self.heard.lock().unwrap_or_else(|p| p.into_inner());
        heard.shown = heard.shown.wrapping_add(1);
        heard.what = received.map_or(Shown::Nothing, Shown::Count);
    }

    /// Shows that the holder works on the account's pooled connection, so
    /// a call waiting for the lock may count the pool's bytes as the
    /// holder's. Without it they are not: the pooled connection may be
    /// another call's, one that holds no lock. Called by the holder only.
    pub fn show_pooled(&self) {
        let mut heard = self.heard.lock().unwrap_or_else(|p| p.into_inner());
        heard.shown = heard.shown.wrapping_add(1);
        heard.what = Shown::Pooled;
    }

    /// While the holder shows [`Self::show_pooled`], which time it was (a
    /// number that changes with each new one); `None` otherwise.
    pub fn shows_pooled(&self) -> Option<u64> {
        let heard = self.heard.lock().unwrap_or_else(|p| p.into_inner());
        matches!(heard.what, Shown::Pooled).then_some(heard.shown)
    }

    /// Which count the holder shows (a number that changes with each new
    /// one) and how many bytes it has heard; `None` while none is shown,
    /// as for a holder with no connection of its own.
    pub fn heard(&self) -> Option<(u64, u64)> {
        let heard = self.heard.lock().unwrap_or_else(|p| p.into_inner());
        match &heard.what {
            Shown::Count(received) => Some((heard.shown, received.load(Ordering::Relaxed))),
            Shown::Nothing | Shown::Pooled => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blocking_lock_says_once_that_it_queued_and_only_when_held() {
        // #2470: called on the poll that queued the call, never for a free
        // lock; the lock is still handed over.
        let lock = WriteLock::default();
        let calls = std::sync::atomic::AtomicUsize::new(0);
        drop(lock.blocking_lock_queued(|| {
            calls.fetch_add(1, Ordering::SeqCst);
        }));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "a free lock queues nothing"
        );
        let held = lock.blocking_lock();
        let (queued_tx, queued_rx) = std::sync::mpsc::channel();
        let (got_tx, got_rx) = std::sync::mpsc::channel();
        let waiter = {
            let lock = lock.clone();
            std::thread::spawn(move || {
                let _guard = lock.blocking_lock_queued(|| queued_tx.send(()).expect("send"));
                got_tx.send(()).expect("send");
            })
        };
        queued_rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the waiter queued");
        assert!(got_rx.try_recv().is_err(), "it took a held lock");
        drop(held);
        got_rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the waiter got the lock once it was let go");
        waiter.join().expect("waiter");
        assert!(queued_rx.try_recv().is_err(), "said once");
    }

    #[test]
    fn a_new_holder_starts_with_nothing_shown() {
        let lock = WriteLock::default();
        let received = Arc::new(AtomicU64::new(5));
        {
            let _held = lock.blocking_lock();
            lock.show_heard(Some(received.clone()));
            received.fetch_add(1, Ordering::Relaxed);
        }
        // Kept after the holder lets go.
        assert!(matches!(lock.heard(), Some((_, 6))));
        // A look at whether it is free keeps it.
        drop(lock.try_lock().expect("free"));
        assert!(matches!(lock.heard(), Some((_, 6))));
        let _next = lock.blocking_lock();
        assert_eq!(lock.heard(), None);
    }

    #[test]
    fn two_holders_with_the_same_count_are_told_apart() {
        let lock = WriteLock::default();
        lock.show_heard(Some(Arc::new(AtomicU64::new(0))));
        let first = lock.heard().expect("shown");
        lock.show_heard(Some(Arc::new(AtomicU64::new(0))));
        let second = lock.heard().expect("shown");
        assert_eq!(first.1, second.1);
        assert_ne!(first.0, second.0);
    }

    #[test]
    fn a_pooled_holder_shows_no_count_of_its_own() {
        let lock = WriteLock::default();
        assert_eq!(lock.shows_pooled(), None);
        let _held = lock.blocking_lock();
        lock.show_pooled();
        let first = lock.shows_pooled().expect("pooled");
        assert_eq!(lock.heard(), None);
        lock.show_pooled();
        assert_ne!(lock.shows_pooled(), Some(first), "told apart");
        lock.show_heard(Some(Arc::new(AtomicU64::new(0))));
        assert_eq!(lock.shows_pooled(), None);
    }
}
