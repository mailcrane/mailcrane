//! Downloading recent messages' bodies in the background (M4-25), so most
//! messages open at once and offline.
//!
//! After a successful sync of an account's inbox (by `sync_folder`, the
//! background check, or live updates), a thread of its own downloads the
//! inbox's recent bodies in batches over a connection of its own. It holds
//! the account's lock only for one batch at a time, and before each batch
//! it gives way to any call waiting for that lock, such as opening a
//! message: that call waits for at most the batch in progress.
//!
//! Once no body is left to download, the thread goes on to index the text
//! alone of the inbox's other messages (an IMAP message's text part, a JMAP
//! email's `textBody` values, never an attachment), newest first and
//! at most [`text_index::MAX_PER_RUN`] a run (#2052), under the same
//! conditions, lock and give-way: a search then finds words in mail that was
//! never downloaded.
//!
//! When it runs comes from what the app reports
//! ([`SyncEngine::set_device_conditions`]); until then nothing is
//! downloaded. Failures are logged with the safe fields of `log_failure`
//! and never reported to the user: the next sync carries on.

use super::deadline::Deadline;
use super::pool::PoolError;
use super::*;
use mailcrane_core::sync::prefetch::{
    self, Candidate, PrefetchConditions, PrefetchLimits, PrefetchMode,
};
use mailcrane_core::sync::text_index;
use mailcrane_core::sync::{JmapSyncer, WriteLock};
use mailcrane_store::Protocol;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

/// The "Download messages in the background" setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum BackgroundDownload {
    /// Only on Wi-Fi or another unmetered network. The default.
    WifiOnly,
    /// Also on mobile data.
    Always,
    /// Never.
    Never,
}

/// What the app knows about the device, for deciding whether to download
/// bodies in the background.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct DeviceConditions {
    /// The user's setting.
    pub setting: BackgroundDownload,
    /// Whether the current network is unmetered (Wi-Fi, Ethernet).
    pub unmetered: bool,
    /// Whether Battery Saver is on.
    pub battery_saver: bool,
    /// Free bytes on the storage holding the database.
    pub free_bytes: u64,
}

impl From<DeviceConditions> for PrefetchConditions {
    fn from(c: DeviceConditions) -> Self {
        Self {
            mode: match c.setting {
                BackgroundDownload::WifiOnly => PrefetchMode::UnmeteredOnly,
                BackgroundDownload::Always => PrefetchMode::Always,
                BackgroundDownload::Never => PrefetchMode::Never,
            },
            unmetered: c.unmetered,
            battery_saver: c.battery_saver,
            free_bytes: c.free_bytes,
        }
    }
}

#[uniffi::export]
impl SyncEngine {
    /// Tells the engine about the network, Battery Saver, free storage and
    /// the "Download messages in the background" setting. Call it at start
    /// and whenever one changes. Until it is called, nothing is downloaded
    /// in the background. A download in progress stops after its current
    /// batch once the conditions no longer allow it.
    pub fn set_device_conditions(&self, conditions: DeviceConditions) {
        self.prefetch.set_conditions(conditions.into());
    }

    /// Whether search may ask the server by itself now, without the user
    /// tapping Search the server (#2052): on an unmetered network, or on
    /// any network with the setting Always, by the conditions last passed
    /// to [`Self::set_device_conditions`]. False before that.
    pub fn search_may_ask_server(&self) -> bool {
        self.prefetch.allows_unasked_search()
    }

    /// Whether a background download, which also indexes the text of
    /// messages never downloaded (#2052), runs now for `account_id`, or
    /// with `None` for any account. A `BackgroundDownloadEnded` event says
    /// when one ends.
    pub fn downloading_in_background(&self, account_id: Option<i64>) -> bool {
        self.prefetch.downloading(account_id.map(AccountId))
    }

    /// Whether a background download runs now that will index the text of
    /// messages a search for `query` has not looked into (#2144): true when
    /// the folder of a running download, for `account_id` or with `None` for
    /// any account, holds a message that search counts as unsearched
    /// (`search_unsearched_count` counted for that folder's rows only, with the
    /// query's own filters; a copy searched in another folder leaves the
    /// message out, as it does from the search's count) and whose text is
    /// still to come: a row dropped for the budget (#2890) isn't indexed by a
    /// run, so it doesn't count. A run covers only the folder it was started for, so
    /// "Still indexing." is honest only then; a run for another folder
    /// leaves the count as it is. False when the database can't be read.
    /// A `BackgroundDownloadEnded` event says when a run ends.
    pub fn indexing_text_for_query(&self, account_id: Option<i64>, query: String) -> bool {
        let account = account_id.map(AccountId);
        let folders = self.prefetch.downloading_folders(account);
        if folders.is_empty() {
            return false;
        }
        let Ok(store) = Store::open(&self.db_path) else {
            return false;
        };
        let query = mailcrane_core::search::parse_query(&query);
        folders.into_iter().any(|folder| {
            mailcrane_core::search::unsearched_count_in_folder(&store, account, folder, &query)
                .is_ok_and(|n| n > 0)
        })
    }
}

/// One account's writer lock (issue #282) and who is waiting for it. The
/// lock is the account's single [`WriteLock`], also held by its live
/// updates for each sync, so only one writer touches the account's rows at
/// a time. Calls the user waits for take it with [`AccountGate::lock`];
/// background downloads take it per batch and check
/// [`AccountGate::foreground_waiting`] before each batch, and give way.
#[derive(Default)]
pub(crate) struct AccountGate {
    write_lock: WriteLock,
    /// How many calls the user waits for want the lock.
    waiting: AtomicUsize,
    /// Runs inside [`AccountGate::announce`], once the call counts as
    /// waiting (tests).
    #[cfg(test)]
    on_announce: Mutex<Option<AnnounceHook>>,
    /// How many calls the user waits for have been put in the lock's queue
    /// (tests, #2470): see [`AccountGate::queued`].
    #[cfg(test)]
    queued: AtomicUsize,
}

impl AccountGate {
    /// The shared writer lock, for live updates (which take it with
    /// `lock().await` inside their runtime).
    pub(crate) fn write_lock(&self) -> WriteLock {
        self.write_lock.clone()
    }

    /// Takes the lock for a call the user waits for. Outside any runtime
    /// only (`blocking_lock`).
    pub(crate) fn lock(&self) -> tokio::sync::MutexGuard<'_, ()> {
        super::pool::check_lock_order();
        let _waiting = self.announce();
        self.wait_in_queue()
    }

    /// Tokio's `blocking_lock`, with the poll that puts the call in the
    /// lock's queue (tokio's lock queues a waiter on a poll that finds it
    /// held) counted in [`Self::queued`] in tests (#2470). One path in
    /// every build, so tests run what ships (#2493 review).
    ///
    /// On a thread with a runtime handle, tokio's own `Handle::block_on`
    /// drives the wait: it refuses exactly what `blocking_lock` refuses (a
    /// runtime's async context) and allows a `spawn_blocking` thread. With
    /// no handle there is no runtime to block, and the thread parks until
    /// the lock's waker unparks it; each poll registers the waker again, so
    /// no hand-over is missed, and a wake-up that isn't one (`park` may
    /// return at any time) only polls again. Once taken, it does what
    /// `WriteLock::blocking_lock` does after tokio's wait: clears what the
    /// last holder showed.
    fn wait_in_queue(&self) -> tokio::sync::MutexGuard<'_, ()> {
        use std::future::Future;
        use std::task::{Context, Poll, Wake, Waker};
        let mut acquire = std::pin::pin!(self.write_lock.mutex().lock());
        let mut first = true;
        let queued = std::future::poll_fn(|cx| {
            let polled = acquire.as_mut().poll(cx);
            if polled.is_pending() && std::mem::take(&mut first) {
                self.count_queued();
            }
            polled
        });
        let guard = match tokio::runtime::Handle::try_current() {
            Ok(handle) => handle.block_on(queued),
            Err(_) => {
                struct Unpark(std::thread::Thread);
                impl Wake for Unpark {
                    fn wake(self: Arc<Self>) {
                        self.0.unpark();
                    }
                }
                let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
                let mut context = Context::from_waker(&waker);
                let mut queued = std::pin::pin!(queued);
                loop {
                    match queued.as_mut().poll(&mut context) {
                        Poll::Ready(guard) => break guard,
                        Poll::Pending => std::thread::park(),
                    }
                }
            }
        };
        self.write_lock.show_heard(None);
        guard
    }

    /// Counts a call put in the lock's queue, in tests ([`Self::queued`]).
    fn count_queued(&self) {
        #[cfg(test)]
        self.queued.fetch_add(1, Ordering::SeqCst);
    }

    /// [`Self::lock`] for a call the user waits for that gives up on a
    /// silent server (#2363): `None` once the holder has heard nothing for
    /// what is left of `deadline`, which the caller started before this
    /// and goes on with after it. The holder's bytes are the count it shows
    /// on the lock ([`WriteLock::show_heard`]: a sync on a connection of its
    /// own), or while it shows that it works on the account's pooled
    /// connection ([`WriteLock::show_pooled`]: a background download or a
    /// pooled job), `pooled`, the bytes on that connection, each with a key
    /// that changes with the count's owner. A holder that shows neither,
    /// as one still connecting, is silent. On
    /// `runtime`, which must not be the caller's own (the wait blocks).
    /// Given up on, the lock is never taken. Taken, `deadline` starts again
    /// from then: a hand-over is no silence of the caller's own server,
    /// which gets the whole limit for its first answer (#2363 review).
    pub(crate) fn lock_within(
        &self,
        runtime: &tokio::runtime::Runtime,
        deadline: &mut Deadline,
        pooled: impl Fn() -> Option<(u64, u64)>,
    ) -> Option<tokio::sync::MutexGuard<'_, ()>> {
        super::pool::check_lock_order();
        let _waiting = self.announce();
        let holder = || match self.write_lock.heard() {
            Some((shown, bytes)) => Some(((true, shown, 0), bytes)),
            None => {
                // At work with no count (#2386 review): its count is the
                // clock, so each look finds progress. Every such step has
                // a limit of its own.
                if let Some(shown) = self.write_lock.shows_busy() {
                    return Some(((true, shown, 1), busy_clock()));
                }
                let shown = self.write_lock.shows_pooled()?;
                pooled().map(|(owner, bytes)| ((false, shown, owner), bytes))
            }
        };
        let queued = deadline.lock_queued(self.write_lock.mutex(), holder, || self.count_queued());
        let guard = runtime.block_on(queued)?;
        // A new holder: what the last one showed is no longer this one's.
        self.write_lock.show_heard(None);
        deadline.heard();
        Some(guard)
    }

    /// Shows that the holder is at work with no byte count (#2386 review):
    /// see [`WriteLock::show_busy`]. By the holder only.
    pub(crate) fn show_busy(&self) {
        self.write_lock.show_busy();
    }

    /// Shows the bytes the holder's own connection has heard to calls
    /// waiting with [`Self::lock_within`] (#2363). By the holder only.
    pub(crate) fn show_heard(&self, received: Arc<AtomicU64>) {
        self.write_lock.show_heard(Some(received));
    }

    /// Shows that the holder works on the account's pooled connection
    /// ([`WriteLock::show_pooled`], #2363). By the holder only.
    pub(crate) fn show_pooled(&self) {
        self.write_lock.show_pooled();
    }

    /// Marks a call the user waits for as waiting, until the returned guard
    /// is dropped, so background downloads give way from the start of the
    /// call rather than only once it reaches the lock.
    pub(crate) fn announce(&self) -> Waiting<'_> {
        step(&self.waiting, |n| n.checked_add(1));
        #[cfg(test)]
        if let Some(hook) = self
            .on_announce
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
        {
            hook();
        }
        Waiting(&self.waiting)
    }

    /// Takes the lock for background work, without counting as waiting.
    /// Outside any runtime only.
    fn lock_background(&self) -> tokio::sync::MutexGuard<'_, ()> {
        super::pool::check_lock_order();
        self.write_lock.blocking_lock()
    }

    /// Lets others have the lock between two server calls of one background
    /// batch (#2458): drops `held`, waits while a call the user waits for
    /// is announced (it takes the lock first; so does anyone already
    /// queued, the lock being fair), then takes the lock again, and shows
    /// `received` as the bytes the holder has heard. Answers whether the
    /// batch goes on: `false` once `stop` says so, which it is asked
    /// before the wait, during it and after the lock is back. The lock is
    /// held again on return in every case, so what the batch has read is
    /// written under it. No database transaction or pooled connection may
    /// be held across it (lock order: this lock first).
    pub(super) async fn between_calls<'a>(
        &'a self,
        held: &mut Option<tokio::sync::MutexGuard<'a, ()>>,
        received: &Arc<AtomicU64>,
        stop: impl Fn() -> bool,
    ) -> bool {
        drop(held.take());
        while self.foreground_waiting() && !stop() {
            tokio::time::sleep(GIVE_WAY_POLL).await;
        }
        super::pool::check_lock_order();
        let guard = self.write_lock.lock().await;
        self.write_lock.show_heard(Some(received.clone()));
        *held = Some(guard);
        !stop()
    }

    /// Whether a call the user waits for wants the lock.
    pub(super) fn foreground_waiting(&self) -> bool {
        self.waiting.load(Ordering::SeqCst) > 0
    }

    /// Sets (or with `None` clears) what runs at each announcement, at the
    /// moment the call starts counting as waiting (tests).
    #[cfg(test)]
    pub(crate) fn set_on_announce(&self, hook: Option<AnnounceHook>) {
        *self.on_announce.lock().unwrap_or_else(|p| p.into_inner()) = hook;
    }

    /// How many calls the user waits for ([`Self::lock`],
    /// [`Self::lock_within`]) have been put in the lock's queue so far: each
    /// counts once, on the poll that found the lock held and queued it, so
    /// a call that takes a free lock at once never counts (tests, #2470).
    /// It counts queuings, not calls still waiting: one that gave up or got
    /// the lock still counts, so it is no queue length.
    #[cfg(test)]
    pub(crate) fn queued(&self) -> usize {
        self.queued.load(Ordering::SeqCst)
    }

    /// Whether the lock is free right now (tests).
    #[cfg(test)]
    pub(crate) fn is_free(&self) -> bool {
        self.write_lock.try_lock().is_ok()
    }

    /// What the holder shows (tests).
    #[cfg(test)]
    pub(crate) fn heard(&self) -> Option<(u64, u64)> {
        self.write_lock.heard()
    }
}

/// What [`AccountGate::set_on_announce`] runs (tests).
#[cfg(test)]
pub(crate) type AnnounceHook = Box<dyn Fn() + Send + Sync>;

/// Milliseconds since the first call: the count of a holder that is busy,
/// which grows between any two looks (#2386 review).
fn busy_clock() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let ms = START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis();
    u64::try_from(ms).unwrap_or(u64::MAX).saturating_add(1)
}

/// Counts a waiting call while it lives; see [`AccountGate::announce`].
pub(crate) struct Waiting<'a>(&'a AtomicUsize);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        step(self.0, |n| n.checked_sub(1));
    }
}

/// Changes `counter` by `change`, leaving it as it is where that would
/// overflow.
fn step(counter: &AtomicUsize, change: impl Fn(usize) -> Option<usize>) {
    let mut current = counter.load(Ordering::SeqCst);
    while let Some(next) = change(current) {
        match counter.compare_exchange_weak(current, next, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return,
            Err(actual) => current = actual,
        }
    }
}

/// The lock for `account` in `locks`, made on first use.
pub(crate) fn gate_for(
    locks: &Mutex<HashMap<i64, Arc<AccountGate>>>,
    account: AccountId,
) -> Arc<AccountGate> {
    let mut locks = locks.lock().unwrap_or_else(|p| p.into_inner());
    locks.entry(account.0).or_default().clone()
}

/// A running download thread.
struct Running {
    thread: JoinHandle<()>,
    /// The folder this run downloads (#2144): a run covers that folder only.
    folder: FolderId,
    /// Set to stop this thread alone after its current batch (#1452).
    cancel: Arc<AtomicBool>,
    /// Set by the thread once it is done downloading, just before it says
    /// so with `BackgroundDownloadEnded` (#2052), so a caller that hears
    /// the event never still sees the download running.
    ended: Arc<AtomicBool>,
    /// Earlier runs of the account this one replaced while they were still
    /// saying they ended (#2052 self-review): tracked until they finish,
    /// so [`Prefetcher::wait`] and [`Prefetcher::stop_account`] never let
    /// go of a thread still calling into the app.
    ending: Vec<JoinHandle<()>>,
}

impl Running {
    fn downloading(&self) -> bool {
        !self.ended.load(Ordering::SeqCst) && !self.thread.is_finished()
    }

    /// Whether this run and every earlier one it replaced have finished.
    fn finished(&self) -> bool {
        self.thread.is_finished() && self.ending.iter().all(JoinHandle::is_finished)
    }

    /// Joins this run and the earlier ones it replaced.
    fn join(self) {
        for thread in self.ending {
            let _ = thread.join();
        }
        let _ = self.thread.join();
    }
}

/// Background downloads of one engine: the conditions and the running
/// threads, one per account at most.
pub(crate) struct Prefetcher {
    conditions: Mutex<PrefetchConditions>,
    limits: Mutex<PrefetchLimits>,
    running: Mutex<HashMap<i64, Running>>,
    /// Set when the engine is dropped: threads stop after their batch.
    stopped: AtomicBool,
}

/// Says a background run ended (#2052): marks it ended and sends
/// [`CoreEvent::BackgroundDownloadEnded`] when dropped, so a run that panics
/// says it too (#2052 review).
pub(super) struct RunEnded {
    pub(super) done: Arc<AtomicBool>,
    pub(super) listener: Arc<dyn CoreEventListener>,
    pub(super) account: i64,
}

impl Drop for RunEnded {
    fn drop(&mut self) {
        self.done.store(true, Ordering::SeqCst);
        self.listener.on_event(CoreEvent::BackgroundDownloadEnded {
            account_id: self.account,
        });
    }
}

/// What a download thread needs; it owns all of it.
pub(crate) struct PrefetchJob {
    pub(crate) db_path: String,
    pub(crate) listener: Arc<dyn CoreEventListener>,
    pub(crate) extra_root_cert: Option<Vec<u8>>,
    pub(crate) gate: Arc<AccountGate>,
    /// The engine's reused connections: IMAP downloads run on the
    /// account's one (#294).
    pub(crate) pool: Arc<ConnectionPool>,
    pub(crate) account: AccountId,
    pub(crate) folder: FolderId,
    pub(crate) sync_config: SyncConfig,
}

/// How long a download thread waits before checking again whether the
/// call it gave way to has its lock.
const GIVE_WAY_POLL: Duration = Duration::from_millis(10);

impl Prefetcher {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            conditions: Mutex::new(PrefetchConditions::UNKNOWN),
            limits: Mutex::new(PrefetchLimits::default()),
            running: Mutex::new(HashMap::new()),
            stopped: AtomicBool::new(false),
        })
    }

    fn set_conditions(&self, conditions: PrefetchConditions) {
        *self.conditions.lock().unwrap_or_else(|p| p.into_inner()) = conditions;
    }

    fn allows(&self) -> bool {
        !self.stopped.load(Ordering::SeqCst)
            && self
                .conditions
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .allows()
    }

    /// Whether search may ask the server without a tap now (#2052), by
    /// the network the app last reported.
    pub(crate) fn allows_unasked_search(&self) -> bool {
        !self.stopped.load(Ordering::SeqCst)
            && self
                .conditions
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .allows_unasked_search()
    }

    /// Whether a background download runs for `account`, or with `None`
    /// for any account (#2052).
    pub(crate) fn downloading(&self, account: Option<AccountId>) -> bool {
        let running = self.running.lock().unwrap_or_else(|p| p.into_inner());
        match account {
            Some(account) => running.get(&account.0).is_some_and(Running::downloading),
            None => running.values().any(Running::downloading),
        }
    }

    /// The folders the running downloads cover (#2144), for `account`, or
    /// with `None` for every account: the runs [`Self::downloading`] counts.
    pub(crate) fn downloading_folders(&self, account: Option<AccountId>) -> Vec<FolderId> {
        let running = self.running.lock().unwrap_or_else(|p| p.into_inner());
        running
            .iter()
            .filter(|(id, run)| account.is_none_or(|a| a.0 == **id) && run.downloading())
            .map(|(_, run)| run.folder)
            .collect()
    }

    fn limits(&self) -> PrefetchLimits {
        *self.limits.lock().unwrap_or_else(|p| p.into_inner())
    }

    #[cfg(test)]
    pub(crate) fn set_limits(&self, limits: PrefetchLimits) {
        *self.limits.lock().unwrap_or_else(|p| p.into_inner()) = limits;
    }

    /// Tells running threads to stop after their current batch.
    pub(crate) fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }

    /// Starts downloading the folder's recent bodies in the background, if
    /// the conditions allow it, there is something to download and no
    /// download runs for the account yet. Returns at once.
    pub(crate) fn start(self: &Arc<Self>, job: PrefetchJob) {
        if !self.allows() {
            return;
        }
        // Don't open a connection for nothing.
        let has_work = Store::open(&job.db_path).ok().is_some_and(|store| {
            let bodies = prefetch::candidates(
                &store,
                job.folder,
                unix_now(),
                &self.limits(),
                &HashSet::new(),
            );
            let texts = || {
                indexes_text(&store, job.account)
                    && text_index::candidates(&store, job.folder, 1, &HashSet::new())
                        .is_ok_and(|t| !t.is_empty())
            };
            // An account left over its text budget (a run killed between a
            // batch and its enforcement) is brought back within it (#2124).
            let over = || {
                store
                    .indexed_text_bytes(job.account)
                    .is_ok_and(|bytes| bytes > self.limits().text_budget)
            };
            bodies.is_ok_and(|b| !b.is_empty()) || texts() || over()
        });
        if !has_work {
            return;
        }
        let mut running = self.running.lock().unwrap_or_else(|p| p.into_inner());
        // A run that has ended but is still saying so (`BackgroundDownloadEnded`
        // calls into the app) takes no more work: a new run starts (#2052
        // self-review).
        if running
            .get(&job.account.0)
            .is_some_and(Running::downloading)
        {
            return;
        }
        let account = job.account.0;
        let folder = job.folder;
        let prefetcher = self.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = cancel.clone();
        let ended = Arc::new(AtomicBool::new(false));
        let done = ended.clone();
        let spawned =
            crate::worker::job_thread(format!("mailcrane-prefetch-{account}"), move || {
                // Search's "Getting their text now." ends when this is dropped (#2052),
                // even if the download panics (#2052 review).
                let _ended = RunEnded {
                    done,
                    listener: job.listener.clone(),
                    account,
                };
                download(&prefetcher, &job, &cancelled);
            });
        if let Ok(thread) = spawned {
            // The run replaced, if any, stays tracked until it finishes.
            let mut ending = Vec::new();
            if let Some(old) = running.remove(&account) {
                ending.extend(old.ending);
                ending.push(old.thread);
            }
            let (finished, ending): (Vec<_>, Vec<_>) =
                ending.into_iter().partition(JoinHandle::is_finished);
            for thread in finished {
                let _ = thread.join();
            }
            running.insert(
                account,
                Running {
                    thread,
                    folder,
                    cancel,
                    ended,
                    ending,
                },
            );
        }
    }

    /// Stops the account's download, if one runs, after its current batch,
    /// and waits up to `limit` for it to end (#1452). Returns whether no
    /// download is left running for the account. One still running past
    /// `limit` stays tracked, so [`Self::wait`] and the next start see it,
    /// and ends after its batch by itself.
    pub(crate) fn stop_account(&self, account: AccountId, limit: Duration) -> bool {
        let started = std::time::Instant::now();
        loop {
            {
                let mut running = self.running.lock().unwrap_or_else(|p| p.into_inner());
                let Some(left) = running.get(&account.0) else {
                    return true;
                };
                left.cancel.store(true, Ordering::SeqCst);
                if left.finished() {
                    if let Some(left) = running.remove(&account.0) {
                        left.join();
                    }
                    return true;
                }
            }
            if started.elapsed() >= limit {
                return false;
            }
            std::thread::sleep(GIVE_WAY_POLL);
        }
    }

    /// Records a run for `folder` that downloads until the returned sender
    /// is used or dropped (tests, #2144): a run held with no server and no
    /// clock.
    #[cfg(test)]
    pub(crate) fn hold_for_test(
        &self,
        account: AccountId,
        folder: FolderId,
    ) -> std::sync::mpsc::Sender<()> {
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            let _ = wait.recv();
        });
        self.running
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(
                account.0,
                Running {
                    thread,
                    folder,
                    cancel: Arc::new(AtomicBool::new(false)),
                    ended: Arc::new(AtomicBool::new(false)),
                    ending: Vec::new(),
                },
            );
        release
    }

    /// Whether a download thread is held for `account` (tests).
    #[cfg(test)]
    pub(crate) fn holds(&self, account: AccountId) -> bool {
        self.running
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(&account.0)
    }

    /// Waits up to `limit` for every running download to finish. Returns
    /// whether they all did.
    pub(crate) fn wait(&self, limit: Duration) -> bool {
        let started = std::time::Instant::now();
        loop {
            let busy = self
                .running
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .values()
                .any(|r| !r.finished());
            if !busy {
                return true;
            }
            if started.elapsed() >= limit {
                return false;
            }
            std::thread::sleep(GIVE_WAY_POLL);
        }
    }
}

/// The connection a download thread uses: the account's reused IMAP
/// connection (#294), or a JMAP session of its own.
enum Link<'a> {
    Imap {
        /// The folder's name on the server.
        remote_name: String,
        /// Its UIDVALIDITY as stored: a UID means the stored message only
        /// while the server still reports this.
        uidvalidity: Option<i64>,
    },
    /// With the sign-in its password was read under (#1820).
    Jmap(Box<JmapSyncer<'a>>, mailcrane_store::SignInEpoch),
}

impl Link<'_> {
    /// Downloads one batch. Blocking: IMAP runs on the pool's connection and
    /// runtime, JMAP on `runtime`, adding the bytes it reads to `received`
    /// (#2363).
    fn batch(
        &mut self,
        runtime: &tokio::runtime::Runtime,
        job: &PrefetchJob,
        store: &Store,
        batch: &[Candidate],
        max_size: u32,
        received: &Arc<AtomicU64>,
    ) -> Result<prefetch::BatchOutcome, CoreSyncError> {
        match self {
            Link::Imap {
                remote_name,
                uidvalidity,
            } => {
                let login = || imap_login(store, job.account, job.extra_root_cert.as_deref());
                let ctx = (store, remote_name.as_str(), *uidvalidity, job.folder, batch);
                job.pool
                    .run(
                        job.account,
                        login,
                        Retry::Idempotent,
                        &ctx,
                        |session, &(store, remote_name, uidvalidity, folder, batch)| {
                            Box::pin(async move {
                                let info = session.select_reusing(remote_name).await?;
                                if uidvalidity != Some(i64::from(info.uidvalidity)) {
                                    // The next sync starts the folder over.
                                    return Err(CoreSyncError::FolderReset);
                                }
                                prefetch::imap_batch(
                                    store,
                                    session,
                                    folder,
                                    info.uidvalidity,
                                    batch,
                                )
                                .await
                            })
                        },
                    )
                    .map_err(|e| match e {
                        PoolError::Job(e) => e,
                        // Already logged when the connection failed.
                        PoolError::Connect(_) => CoreSyncError::Imap(ImapError::CannotConnect),
                    })
            }
            Link::Jmap(syncer, _) => runtime.block_on(mailcrane_jmap::counting_reads(
                received.clone(),
                syncer.prefetch_batch(batch, max_size),
            )),
        }
    }

    /// Indexes one batch's text (#2052): the text parts over IMAP, the
    /// `textBody` values over JMAP. Blocking, as [`Self::batch`]. An email
    /// over `max_size` bytes is never downloaded for its text (#2454).
    // The gate hook and the size limit take it past seven (#2458, #2454).
    #[allow(clippy::too_many_arguments)]
    fn text_batch(
        &mut self,
        runtime: &tokio::runtime::Runtime,
        job: &PrefetchJob,
        store: &Store,
        batch: &[Candidate],
        max_size: u32,
        received: &Arc<AtomicU64>,
        between: &mut impl AsyncFnMut() -> bool,
    ) -> Result<prefetch::BatchOutcome, CoreSyncError> {
        let (remote_name, uidvalidity) = match self {
            Link::Imap {
                remote_name,
                uidvalidity,
            } => (remote_name, uidvalidity),
            Link::Jmap(syncer, _) => {
                return runtime.block_on(mailcrane_jmap::counting_reads(
                    received.clone(),
                    syncer.text_batch_between(batch, max_size, between),
                ));
            }
        };
        let login = || imap_login(store, job.account, job.extra_root_cert.as_deref());
        let ctx = (store, remote_name.as_str(), *uidvalidity, job.folder, batch);
        job.pool
            .run(
                job.account,
                login,
                Retry::Idempotent,
                &ctx,
                |session, &(store, remote_name, uidvalidity, folder, batch)| {
                    Box::pin(async move {
                        let info = session.select_reusing(remote_name).await?;
                        if uidvalidity != Some(i64::from(info.uidvalidity)) {
                            return Err(CoreSyncError::FolderReset);
                        }
                        text_index::imap_text_batch(store, session, folder, info.uidvalidity, batch)
                            .await
                    })
                },
            )
            .map_err(|e| match e {
                PoolError::Job(e) => e,
                PoolError::Connect(_) => CoreSyncError::Imap(ImapError::CannotConnect),
            })
    }
}

/// Whether the background thread indexes `account`'s text (#2052): an
/// account with a server, IMAP or JMAP.
fn indexes_text(store: &Store, account: AccountId) -> bool {
    matches!(
        store.account_protocol(account),
        Ok(Some(Protocol::Imap | Protocol::Jmap { .. }))
    )
}

/// Records a JMAP server's rejection of the password (#1814) and, for a
/// 401, tells the app now, so the sign-in prompt shows without waiting for
/// the next sync, as push does (#1814 review).
pub(super) fn rejected(
    store: &Store,
    listener: &ListenerAdapter,
    account: AccountId,
    kind: events::SyncErrorKind,
    epoch: mailcrane_store::SignInEpoch,
) {
    // Not for a password replaced since (#1872 review).
    let kind = jmap::record_rejection(store, account, kind, epoch);
    if kind == events::SyncErrorKind::SignInAgain {
        listener.on_event(events::CoreEvent::SyncError {
            account_id: account,
            kind,
        });
    }
}

/// What the download thread connects with: for IMAP the folder to select
/// on the reused connection, for JMAP a session. None if that fails
/// (logged).
async fn connect<'a>(
    job: &PrefetchJob,
    store: &'a Store,
    listener: &'a ListenerAdapter,
) -> Option<Link<'a>> {
    match store.account_protocol(job.account) {
        Ok(Some(Protocol::Jmap { session_url })) => {
            // Before the password is read (#1820).
            let epoch = store.sign_in_epoch(job.account);
            let auth = match jmap::jmap_auth(store, job.account) {
                Ok(auth) => auth,
                Err(kind) => {
                    tracing::warn!(stage = "prefetch login", ?kind, "prefetch stopped");
                    return None;
                }
            };
            let mut config = mailcrane_jmap::ClientConfig::default();
            if let Some(der) = &job.extra_root_cert {
                config.extra_roots.push(der.clone());
            }
            match JmapSyncer::connect(
                store,
                listener,
                job.account,
                &session_url,
                auth,
                config,
                job.sync_config,
            )
            .await
            {
                Ok(syncer) => Some(Link::Jmap(Box::new(syncer), epoch)),
                Err(e) => {
                    // A rejected password stops the next login too (#1814).
                    rejected(store, listener, job.account, e.kind(), epoch);
                    log_failure("prefetch connect", &e, None);
                    None
                }
            }
        }
        Ok(_) => {
            let folder = store.get_folder(job.folder).ok().flatten()?;
            Some(Link::Imap {
                remote_name: folder.details.remote_name,
                uidvalidity: folder.details.uidvalidity,
            })
        }
        Err(_) => None,
    }
}

/// The download thread: batch after batch until nothing is left, the
/// conditions stop allowing it, `cancel` is set, or something fails.
fn download(prefetcher: &Prefetcher, job: &PrefetchJob, cancel: &AtomicBool) {
    let Ok(runtime) = runtime() else {
        return;
    };
    let Ok(store) = Store::open(&job.db_path) else {
        return;
    };
    let listener = ListenerAdapter(job.listener.clone());
    let limits = prefetcher.limits();
    let batch_size = limits.batch.max(1);
    // Messages already tried in this run: one the server didn't return is
    // not asked for again until the next run.
    let mut tried: HashSet<MessageId> = HashSet::new();
    // The same for the text pass (#2052), which runs while no body is
    // left and stops after `text_index::MAX_PER_RUN` messages.
    let mut texts_tried: HashSet<MessageId> = HashSet::new();
    let index_text = indexes_text(&store, job.account);
    let mut link: Option<Link<'_>> = None;
    // Text saved but not announced yet: the account is over its budget, and
    // the drop that follows announces it (#2124).
    let mut untold = false;
    loop {
        if cancel.load(Ordering::SeqCst) || !prefetcher.allows() {
            break;
        }
        // Give way: let every waiting call take the locks first.
        if job.gate.foreground_waiting() {
            std::thread::sleep(GIVE_WAY_POLL);
            continue;
        }
        // Lock order: WriteLock here, then the pooled connection in
        // `Link::batch`.
        let mut guard = Some(job.gate.lock_background());
        if job.gate.foreground_waiting() {
            drop(guard);
            continue;
        }
        // Past the budget the oldest text goes first, one chunk a pass under
        // the lock, so a stop or a call the user waits for gets in between
        // two (#2124, #2891 review). It runs before the next batch, so
        // nothing is told of text the budget would drop.
        if over_budget(&store, job.account, limits.text_budget) {
            match store.enforce_text_budget_chunk(job.account, limits.text_budget) {
                Ok(dropped) if dropped > 0 => {
                    drop(guard);
                    untold = false;
                    listener.on_event(events::CoreEvent::MessagesChanged {
                        folder_id: job.folder,
                    });
                    continue;
                }
                Ok(_) => {}
                Err(e) => {
                    log_failure("prefetch", &CoreSyncError::from(e), None);
                    break;
                }
            }
        }
        // Bodies first, asked again each batch: new mail's bodies come
        // before the text pass's next batch.
        let mut todo = prefetch::candidates(&store, job.folder, unix_now(), &limits, &tried);
        let text = matches!(&todo, Ok(t) if t.is_empty());
        if text {
            let left = text_index::MAX_PER_RUN
                .saturating_sub(u32::try_from(texts_tried.len()).unwrap_or(u32::MAX));
            if !index_text || left == 0 {
                break;
            }
            let wanted = u32::try_from(batch_size).unwrap_or(u32::MAX).min(left);
            todo = text_index::candidates(&store, job.folder, wanted, &texts_tried);
        }
        // Past the account's byte budget the oldest text is not fetched
        // at all (#2124): the rest of the run, newest first, goes on.
        if text {
            if let Ok(batch) = &todo {
                let batch = batch.get(..batch.len().min(batch_size)).unwrap_or_default();
                match text_index::within_budget(
                    &store,
                    job.account,
                    job.folder,
                    limits.text_budget,
                    batch,
                ) {
                    Ok((take, skipped)) => {
                        texts_tried.extend(skipped.iter().copied());
                        if take.is_empty() && !skipped.is_empty() {
                            // Nothing to fetch: the left-out messages end
                            // "still indexing"; ask for the next ones.
                            drop(guard);
                            listener.on_event(events::CoreEvent::MessagesChanged {
                                folder_id: job.folder,
                            });
                            continue;
                        }
                        todo = Ok(take);
                    }
                    Err(e) => todo = Err(e),
                }
            }
        }
        let todo = match todo {
            Ok(todo) => todo,
            Err(e) => {
                log_failure("prefetch", &e, None);
                break;
            }
        };
        let batch = todo.get(..todo.len().min(batch_size)).unwrap_or_default();
        if batch.is_empty() {
            break;
        }
        // What a search queued behind this counts as its bytes (#2363):
        // over JMAP this batch's own requests, the connect's included;
        // over IMAP the pooled connection's.
        let received = Arc::new(AtomicU64::new(0));
        job.gate.show_heard(received.clone());
        if link.is_none() {
            link = runtime.block_on(mailcrane_jmap::counting_reads(
                received.clone(),
                connect(job, &store, &listener),
            ));
        }
        let Some(open) = link.as_mut() else {
            break;
        };
        if matches!(open, Link::Imap { .. }) {
            job.gate.show_pooled();
        }
        let jmap = match open {
            Link::Jmap(_, epoch) => Some(*epoch),
            Link::Imap { .. } => None,
        };
        let result = if text {
            // The text pass's JMAP calls each take the lock for one call:
            // between two, a call the user waits for gets it (#2458).
            let mut between = async || {
                job.gate
                    .between_calls(&mut guard, &received, || {
                        cancel.load(Ordering::SeqCst) || !prefetcher.allows()
                    })
                    .await
            };
            open.text_batch(
                &runtime,
                job,
                &store,
                batch,
                limits.max_size,
                &received,
                &mut between,
            )
        } else {
            open.batch(&runtime, job, &store, batch, limits.max_size, &received)
        };
        drop(guard);
        // Some bodies may be saved even when a later one failed.
        let changed = !matches!(&result, Ok(o) if o.saved == 0);
        // Past the budget the oldest text goes before anyone is told
        // (#2124): the next pass drops it and tells.
        if changed && over_budget(&store, job.account, limits.text_budget) {
            untold = true;
        } else if changed {
            listener.on_event(events::CoreEvent::MessagesChanged {
                folder_id: job.folder,
            });
        }
        match result {
            Ok(outcome) if text => texts_tried.extend(outcome.tried),
            Ok(outcome) => tried.extend(outcome.tried),
            Err(e) => {
                // A password rejected mid-download (#1814 review); an IMAP
                // link's logins are the pool's.
                if let Some(epoch) = jmap {
                    rejected(&store, &listener, job.account, e.kind(), epoch);
                }
                log_failure("prefetch", &e, None);
                break;
            }
        }
    }
    // A run stopped while over its budget leaves the rest to the next run,
    // whose start sees the account over it (#2124); what it saved is told.
    if untold {
        listener.on_event(events::CoreEvent::MessagesChanged {
            folder_id: job.folder,
        });
    }
}

/// Whether the search text of `account` is over `budget` bytes (#2124). A
/// failed read counts as not over: the next pass or run checks again.
fn over_budget(store: &Store, account: AccountId, budget: u64) -> bool {
    store
        .indexed_text_bytes(account)
        .is_ok_and(|bytes| bytes > budget)
}

/// Starts background downloads when live updates report changes in the
/// inbox, and passes every event on.
pub(crate) struct PrefetchOnChange {
    pub(crate) inner: ListenerAdapter,
    pub(crate) prefetcher: Arc<Prefetcher>,
    pub(crate) locks: Arc<Mutex<HashMap<i64, Arc<AccountGate>>>>,
    pub(crate) pool: Arc<ConnectionPool>,
    pub(crate) db_path: String,
    pub(crate) extra_root_cert: Option<Vec<u8>>,
    pub(crate) account: AccountId,
    pub(crate) sync_config: SyncConfig,
}

impl events::EventListener for PrefetchOnChange {
    fn on_event(&self, event: events::CoreEvent) {
        let folder = match &event {
            events::CoreEvent::MessagesChanged { folder_id } => Some(*folder_id),
            _ => None,
        };
        self.inner.on_event(event);
        let Some(folder) = folder else {
            return;
        };
        let is_inbox = Store::open(&self.db_path)
            .ok()
            .and_then(|store| inbox_of(&store, self.account).ok().flatten())
            == Some(folder);
        if is_inbox {
            self.prefetcher.start(PrefetchJob {
                db_path: self.db_path.clone(),
                listener: self.inner.0.clone(),
                extra_root_cert: self.extra_root_cert.clone(),
                gate: gate_for(&self.locks, self.account),
                pool: self.pool.clone(),
                account: self.account,
                folder,
                sync_config: self.sync_config,
            });
        }
    }
}
