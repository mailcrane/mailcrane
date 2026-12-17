//! One reused IMAP connection per account for work the user waits for
//! (issue #294): opening a message, carrying out message actions and
//! searching the server. Before this, each of those connected, did TLS and
//! logged in again, which costs several round trips.
//!
//! - One connection per account, separate from the sync connection, behind
//!   a lock of its own: calls for one account take turns on it.
//! - Reused while healthy. Checked with `NOOP` first when it has been idle
//!   for more than a minute; closed after five minutes idle, and when the
//!   app says the network changed or it has been in the background a while
//!   ([`SyncEngine::close_connections`]).
//! - On a connection failure the connection is dropped. A job marked
//!   [`Retry::Idempotent`] (fetches, searches) is then run once more on a
//!   new connection; any other job (APPEND, EXPUNGE, STORE, MOVE) is never
//!   retried here, its caller already defers or undoes it.
//! - TLS, credentials, limits and timeouts are exactly those of every other
//!   connection: the same `ImapConfig` and `Session::connect`.
//! - A call the user waits for ([`ConnectionPool::run_as`]: opening a
//!   message, searching the server) also gives up after
//!   [`PoolConfig::open_limit`] without a byte from the server, the wait
//!   for the slot included (#2340, [`super::deadline`]).

use super::deadline::{Deadline, OPEN_LIMIT};
use super::*;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

/// Whether a job may run a second time after the connection failed under
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Retry {
    /// Reading only (FETCH, SEARCH, NOOP): safe to run again.
    Idempotent,
    /// Changes something on the server: never run again automatically.
    Never,
}

/// When pooled connections are checked and closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PoolConfig {
    /// Idle for longer than this, a connection is checked with `NOOP`
    /// before it is used. Default 60 s.
    pub(crate) check_after: Duration,
    /// Idle for longer than this, a connection is closed. Default 5 min.
    pub(crate) close_after: Duration,
    /// How often idle connections are looked for. Default 15 s.
    pub(crate) sweep_every: Duration,
    /// How long a call the user waits for may go without hearing from the
    /// server (#2340). Default [`OPEN_LIMIT`], 20 s.
    pub(crate) open_limit: Duration,
}

impl Default for PoolConfig {
    fn default() -> Self {
        Self {
            check_after: Duration::from_secs(60),
            close_after: Duration::from_secs(5 * 60),
            sweep_every: Duration::from_secs(15),
            open_limit: OPEN_LIMIT,
        }
    }
}

/// Why the app asks for the connections to be closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CloseReason {
    /// The network changed: the old connections are likely dead, so they
    /// are dropped without waiting for a `LOGOUT` answer.
    NetworkChanged,
    /// The app has been in the background for a while: log out politely.
    Background,
}

#[uniffi::export]
impl SyncEngine {
    /// Closes the reused connections of every account (issue #294). Call it
    /// when the network changes, and when the app has been in the
    /// background for more than a minute. The next call that needs one
    /// connects again. Waits for any call using a connection to finish.
    pub fn close_connections(&self, reason: CloseReason) {
        self.pool.close_all(reason);
    }
}

/// A connection with the runtime its socket belongs to.
struct Pooled {
    runtime: tokio::runtime::Runtime,
    session: Session,
    last_used: Instant,
}

impl Pooled {
    /// Closes the connection on a thread with a stack this crate sets
    /// (#462): the apps call [`SyncEngine::close_connections`] on any thread.
    fn close_on_job_thread(self, reason: CloseReason) {
        // `None`: the thread didn't start (the connection is then dropped
        // without LOGOUT) or the close panicked; either way it's gone.
        let _ = crate::worker::on_job_thread(move || self.close(reason));
    }

    fn close(self, reason: CloseReason) {
        let Pooled {
            runtime, session, ..
        } = self;
        match reason {
            // `logout` gives LOGOUT at most 5 s.
            CloseReason::Background => runtime.block_on(session.logout()),
            CloseReason::NetworkChanged => drop(session),
        }
    }
}

/// One account's connection, if open. Its mutex is the connection's lock.
#[derive(Default)]
struct Slot {
    conn: Option<Pooled>,
    /// Connections opened for this account so far (tests).
    #[cfg(test)]
    opened: usize,
}

/// The reused connections of one engine.
pub(crate) struct ConnectionPool {
    slots: Mutex<HashMap<i64, Arc<Mutex<Slot>>>>,
    config: Mutex<PoolConfig>,
    /// The thread closing idle connections, started on first use.
    sweeper: Mutex<Option<JoinHandle<()>>>,
    stopped: Arc<AtomicBool>,
    /// The sign-in each account's last login read its credential under
    /// (#1820): a pooled connection keeps using that credential after the
    /// user signs in again, so its rejections are checked against this,
    /// not the sign-in of the job that reused it (#1872 review).
    login_epochs: Mutex<HashMap<i64, mailcrane_store::SignInEpoch>>,
    /// Who waits for and who holds each account's connection (#2340
    /// review).
    queues: Mutex<HashMap<i64, Arc<Queue>>>,
}

impl ConnectionPool {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            slots: Mutex::new(HashMap::new()),
            config: Mutex::new(PoolConfig::default()),
            sweeper: Mutex::new(None),
            stopped: Arc::new(AtomicBool::new(false)),
            login_epochs: Mutex::new(HashMap::new()),
            queues: Mutex::new(HashMap::new()),
        })
    }

    /// Notes that `account`'s login is about to read its credential under
    /// `epoch`. Call it in the `login` given to [`Self::run`].
    pub(crate) fn note_login(&self, account: AccountId, epoch: mailcrane_store::SignInEpoch) {
        self.login_epochs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(account.0, epoch);
    }

    /// The sign-in `account`'s last login read its credential under, if it
    /// logged in since the engine started or the account was closed.
    pub(crate) fn login_epoch(&self, account: AccountId) -> Option<mailcrane_store::SignInEpoch> {
        self.login_epochs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&account.0)
            .copied()
    }

    fn config(&self) -> PoolConfig {
        *self.config.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// How long a call the user waits for may go without hearing from the
    /// server (#2340): [`PoolConfig::open_limit`].
    pub(crate) fn open_limit(&self) -> Duration {
        self.config().open_limit
    }

    /// Which connection's bytes `account`'s pooled call, or the last one,
    /// shows (a number that changes with each connection shown) and how
    /// many bytes it has heard; `None` before any call has (#2363).
    pub(crate) fn holder_heard(&self, account: AccountId) -> Option<(u64, u64)> {
        self.queue(account).holder_shown()
    }

    #[cfg(test)]
    pub(crate) fn set_config(&self, config: PoolConfig) {
        *self.config.lock().unwrap_or_else(|p| p.into_inner()) = config;
    }

    fn slot(&self, account: AccountId) -> Arc<Mutex<Slot>> {
        let mut slots = self.slots.lock().unwrap_or_else(|p| p.into_inner());
        slots.entry(account.0).or_default().clone()
    }

    /// Who waits for and who holds `account`'s connection.
    fn queue(&self, account: AccountId) -> Arc<Queue> {
        let mut queues = self.queues.lock().unwrap_or_else(|p| p.into_inner());
        queues.entry(account.0).or_default().clone()
    }

    /// Connections opened for `account` so far (tests).
    #[cfg(test)]
    pub(crate) fn opened(&self, account: AccountId) -> usize {
        self.slot(account)
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .opened
    }

    /// Whether `account` has an open connection now (tests).
    #[cfg(test)]
    pub(crate) fn is_open(&self, account: AccountId) -> bool {
        self.slot(account)
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .conn
            .is_some()
    }

    /// Runs `job` on `account`'s connection, with `ctx` lent alongside it,
    /// opening a connection with `login` if
    /// there is none or the one there no longer works. Calls for one
    /// account run one at a time. A connection failure drops the
    /// connection; with [`Retry::Idempotent`] the job then runs once more
    /// on a new one. Any other error leaves the connection for the next
    /// call.
    pub(crate) fn run<C, T>(
        self: &Arc<Self>,
        account: AccountId,
        login: impl Fn() -> Result<ImapLogin, events::SyncErrorKind>,
        retry: Retry,
        ctx: &C,
        job: impl for<'a> FnMut(&'a mut Session, &'a C) -> SyncFuture<'a, T>,
    ) -> Result<T, PoolError> {
        self.run_as(account, login, retry, None, ctx, job)
    }

    /// [`Self::run`], and with a `deadline`, for a call the user waits for
    /// (#2340): it fails with `Timeout` once the server has been silent for
    /// what is left of it ([`PoolConfig::open_limit`], started by the
    /// caller at the call's start, so the wait for the slot counts too,
    /// and the wait for the account's write lock before it, #2363), and
    /// again from each byte the server sends. A connection given up on is dropped, never reused. The retry
    /// on a new connection runs only while a quarter of the limit is left.
    pub(crate) fn run_as<C, T>(
        self: &Arc<Self>,
        account: AccountId,
        login: impl Fn() -> Result<ImapLogin, events::SyncErrorKind>,
        retry: Retry,
        mut deadline: Option<Deadline>,
        ctx: &C,
        mut job: impl for<'a> FnMut(&'a mut Session, &'a C) -> SyncFuture<'a, T>,
    ) -> Result<T, PoolError> {
        let config = self.config();
        self.start_sweeper();
        let slot = self.slot(account);
        let queue = self.queue(account);
        let waiting = &queue.bounded_waiting;
        let mut slot = match &mut deadline {
            // Another call holds the connection while the server sends it
            // nothing for the whole limit: give up without having touched
            // it. Bytes the holder hears count as the server answering.
            Some(deadline) => {
                let _queued = Queued::start(waiting);
                deadline
                    .lock(&slot, || queue.holder_heard())
                    .ok_or(PoolError::Job(TIMED_OUT))?
            }
            None => {
                // A bounded call polls for the connection, so a call parked
                // in `lock` would win every hand-over and a run of short
                // jobs could starve it: wait until none is waiting. That
                // wait ends, as a bounded call gives up at its limit, and
                // lasts one limit at most, so opens one after another can't
                // hold back a send or a replay for longer (#2340 review).
                let until = Instant::now() + config.open_limit;
                while waiting.load(Ordering::SeqCst) > 0 && Instant::now() < until {
                    std::thread::sleep(GIVE_WAY_POLL);
                }
                slot.lock().unwrap_or_else(|p| p.into_inner())
            }
        };
        // Lock order: the account's WriteLock, if needed, is taken before
        // this point, never while the connection is held (see
        // `check_lock_order`).
        let _holding = Holding::start();
        let mut attempts = 0u8;
        loop {
            attempts = attempts.saturating_add(1);
            let (mut conn, reused) = match take_healthy(&mut slot, &config, deadline.as_mut()) {
                Some(conn) => (conn, true),
                None => {
                    let conn = open(&login, deadline.as_mut())?;
                    #[cfg(test)]
                    {
                        slot.opened = slot.opened.saturating_add(1);
                    }
                    (conn, false)
                }
            };
            let received = conn.session.received_bytes();
            show_held(&queue, received.clone());
            // A reused connection may have been dropped by the network
            // while idle (a carrier NAT does that without a word): while a
            // new one may still be tried, it gets half the limit, so the
            // other half is left for the new one (#2340 review).
            let may_retry = retry == Retry::Idempotent && attempts < 2;
            let done = match deadline.as_mut() {
                Some(deadline) => {
                    let part = if reused && may_retry {
                        config.open_limit / 2
                    } else {
                        config.open_limit
                    };
                    conn.runtime.block_on(deadline.watch_within(
                        &received,
                        part,
                        job(&mut conn.session, ctx),
                    ))
                }
                None => Ok(conn.runtime.block_on(job(&mut conn.session, ctx))),
            };
            let Ok(done) = done else {
                tracing::debug!(
                    command = conn.session.last_command(),
                    reused,
                    "a pooled call heard nothing from the server for its limit"
                );
                // Mid-command: never reused. Tried again on a new
                // connection only if this one was reused and there is room.
                drop(conn);
                let room = deadline.as_ref().is_some_and(Deadline::room_for_retry);
                if reused && may_retry && room {
                    continue;
                }
                return Err(PoolError::Job(TIMED_OUT));
            };
            match done {
                Ok(value) => {
                    keep_unless_poisoned(&mut slot, conn);
                    return Ok(value);
                }
                Err(error) if breaks_connection(&error) => {
                    log_failure("pooled job", &error, conn.session.last_command());
                    // Dead or in an unknown state: never reused.
                    drop(conn);
                    let room = deadline.as_ref().is_none_or(Deadline::room_for_retry);
                    if retry == Retry::Idempotent && attempts < 2 && worth_retrying(&error) && room
                    {
                        continue;
                    }
                    return Err(PoolError::Job(error));
                }
                Err(error) => {
                    keep_unless_poisoned(&mut slot, conn);
                    return Err(PoolError::Job(error));
                }
            }
        }
    }

    /// Closes every account's connection, waiting for calls using one.
    pub(crate) fn close_all(&self, reason: CloseReason) {
        let slots: Vec<Arc<Mutex<Slot>>> = self
            .slots
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .cloned()
            .collect();
        for slot in slots {
            let conn = slot.lock().unwrap_or_else(|p| p.into_inner()).conn.take();
            if let Some(conn) = conn {
                conn.close_on_job_thread(reason);
            }
        }
    }

    /// Closes and forgets `account`'s connection, waiting for a call using
    /// it to finish first, as [`Self::close_all`] does. For a removed
    /// account (#1452). No slot: does nothing.
    pub(crate) fn close_account(&self, account: AccountId, reason: CloseReason) {
        let slot = self
            .slots
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&account.0);
        self.login_epochs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&account.0);
        let Some(slot) = slot else {
            return;
        };
        let conn = slot.lock().unwrap_or_else(|p| p.into_inner()).conn.take();
        if let Some(conn) = conn {
            conn.close_on_job_thread(reason);
        }
    }

    /// Whether `account` has a slot at all (tests): [`Self::is_open`]
    /// makes one.
    #[cfg(test)]
    pub(crate) fn has_slot(&self, account: AccountId) -> bool {
        self.slots
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(&account.0)
    }

    /// Closes connections idle for longer than `close_after`. Connections
    /// in use are skipped; they are fresh anyway.
    fn sweep(&self) {
        let close_after = self.config().close_after;
        let slots: Vec<Arc<Mutex<Slot>>> = self
            .slots
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .cloned()
            .collect();
        for slot in slots {
            let Ok(mut slot) = slot.try_lock() else {
                continue;
            };
            let idle = slot
                .conn
                .as_ref()
                .is_some_and(|c| c.last_used.elapsed() > close_after);
            if idle {
                if let Some(conn) = slot.conn.take() {
                    drop(slot);
                    conn.close(CloseReason::Background);
                }
            }
        }
    }

    fn start_sweeper(self: &Arc<Self>) {
        let mut sweeper = self.sweeper.lock().unwrap_or_else(|p| p.into_inner());
        if sweeper.as_ref().is_some_and(|t| !t.is_finished()) {
            return;
        }
        // The thread holds the pool weakly, so dropping the engine ends it.
        let pool = Arc::downgrade(self);
        let stopped = self.stopped.clone();
        let spawned = crate::worker::job_thread("mailcrane-pool-sweeper".into(), move || {
            let mut since = Instant::now();
            loop {
                std::thread::sleep(SWEEP_POLL);
                if stopped.load(Ordering::SeqCst) {
                    return;
                }
                let Some(pool) = pool.upgrade() else {
                    return;
                };
                if since.elapsed() >= pool.config().sweep_every {
                    pool.sweep();
                    since = Instant::now();
                }
            }
        });
        *sweeper = spawned.ok();
    }

    /// Stops the sweeper and closes every connection.
    pub(crate) fn shut_down(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.close_all(CloseReason::NetworkChanged);
    }
}

thread_local! {
    /// How many pooled connections this thread holds right now (nested
    /// `run` calls would count twice; there are none).
    static HOLDING: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// How often a call checks whether bounded calls still wait for the
/// connection it wants.
const GIVE_WAY_POLL: Duration = Duration::from_millis(5);

/// Who waits for and who holds one account's connection.
#[derive(Default)]
struct Queue {
    /// How many bounded calls wait for the connection: other calls let
    /// them go first (#2340 review).
    bounded_waiting: AtomicUsize,
    /// The bytes heard on the connection by the call holding it, or the
    /// last to hold it, with how many were shown before it (#2363).
    holder: Mutex<Option<Arc<AtomicU64>>>,
    shown: AtomicU64,
}

impl Queue {
    /// How many bytes the call holding the connection, or the last to hold
    /// it, has heard on it; `None` before any call has.
    fn holder_heard(&self) -> Option<u64> {
        let holder = self.holder.lock().unwrap_or_else(|p| p.into_inner());
        holder.as_ref().map(|heard| heard.load(Ordering::Relaxed))
    }

    /// [`Self::holder_heard`] with a number that tells one connection's
    /// count from the next one's (#2363).
    fn holder_shown(&self) -> Option<(u64, u64)> {
        let holder = self.holder.lock().unwrap_or_else(|p| p.into_inner());
        let shown = self.shown.load(Ordering::Relaxed);
        holder
            .as_ref()
            .map(|heard| (shown, heard.load(Ordering::Relaxed)))
    }
}

/// Shows the bytes heard on the connection to calls waiting for it. Kept
/// after the call lets go, so a waiter that takes the connection next still
/// sees its last answer, which may have come just before (#2340 review).
fn show_held(queue: &Queue, received: Arc<AtomicU64>) {
    let mut holder = queue.holder.lock().unwrap_or_else(|p| p.into_inner());
    if !holder
        .as_ref()
        .is_some_and(|shown| Arc::ptr_eq(shown, &received))
    {
        queue.shown.fetch_add(1, Ordering::Relaxed);
    }
    *holder = Some(received);
}

/// Counts a bounded call as waiting for the connection while it lives.
struct Queued<'a>(&'a AtomicUsize);

impl<'a> Queued<'a> {
    fn start(waiting: &'a AtomicUsize) -> Self {
        waiting.fetch_add(1, Ordering::SeqCst);
        Queued(waiting)
    }
}

impl Drop for Queued<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Marks the current thread as holding a pooled connection while it lives.
struct Holding;

impl Holding {
    fn start() -> Self {
        HOLDING.with(|h| h.set(h.get().saturating_add(1)));
        Holding
    }
}

impl Drop for Holding {
    fn drop(&mut self) {
        HOLDING.with(|h| h.set(h.get().saturating_sub(1)));
    }
}

/// Whether the current thread holds a pooled connection: inside
/// [`ConnectionPool::run`], including its job.
pub(crate) fn holding_pooled_connection() -> bool {
    HOLDING.with(|h| h.get() > 0)
}

/// The lock order is the account's WriteLock first, then its pooled
/// connection. A call that held the connection and then waited for the
/// WriteLock could wait forever for a sync or download that holds the
/// WriteLock and waits for the connection. Called before every WriteLock
/// acquisition: a breach fails tests at once and is logged in the app.
pub(crate) fn check_lock_order() {
    if holding_pooled_connection() {
        // Test builds only: the app never panics, it logs (below).
        #[cfg(test)]
        #[allow(
            clippy::panic,
            reason = "compiled into tests only, to fail them at once"
        )]
        {
            panic!("lock order: WriteLock taken while holding the pooled connection");
        }
        #[cfg(not(test))]
        tracing::error!(
            stage = "lock order",
            "WriteLock taken while holding the pooled connection"
        );
    }
}

/// What a call given up on by its limit fails with (#2340).
const TIMED_OUT: CoreSyncError = CoreSyncError::Imap(ImapError::Timeout);

/// How often the sweeper wakes to check whether it should stop or sweep.
const SWEEP_POLL: Duration = Duration::from_millis(200);

/// Why a pooled call failed.
#[derive(Debug)]
pub(crate) enum PoolError {
    /// No connection could be opened.
    Connect(events::SyncErrorKind),
    /// The job failed.
    Job(CoreSyncError),
}

impl PoolError {
    pub(crate) fn kind(&self) -> events::SyncErrorKind {
        match self {
            PoolError::Connect(kind) => *kind,
            PoolError::Job(error) => error.kind(),
        }
    }
}

/// Puts `conn` back in the slot for the next job, unless a command on it
/// ended in a way that leaves it in an unknown state (#614): a job can
/// swallow a timeout or a dropped connection (replay defers the action) and
/// still return `Ok`, and the next job would then get a dead socket or the
/// abandoned command's late reply. Such a connection is dropped instead.
fn keep_unless_poisoned(slot: &mut Slot, mut conn: Pooled) {
    if conn.session.is_poisoned() {
        tracing::debug!(
            command = conn.session.last_command(),
            "dropping a pooled connection a job left in an unknown state"
        );
        return;
    }
    conn.last_used = Instant::now();
    slot.conn = Some(conn);
}

/// The slot's connection if it can be used: not left in an unknown state
/// (#614), not idle for too long, and, after a minute's idleness, answering
/// `NOOP`. A connection that fails the check is dropped.
/// Under a `deadline`, a `NOOP` the server doesn't answer within a quarter
/// of the limit fails the check too.
fn take_healthy(
    slot: &mut Slot,
    config: &PoolConfig,
    deadline: Option<&mut Deadline>,
) -> Option<Pooled> {
    let mut conn = slot.conn.take()?;
    if conn.session.is_poisoned() {
        return None;
    }
    let idle = conn.last_used.elapsed();
    if idle > config.close_after {
        conn.close(CloseReason::Background);
        return None;
    }
    if idle > config.check_after {
        let answered = match deadline {
            // A quarter of the limit: a connection the network dropped
            // while idle fails the check soon enough for a new one to be
            // opened within the rest (#2340 review).
            Some(deadline) => {
                let received = conn.session.received_bytes();
                conn.runtime
                    .block_on(deadline.watch_within(
                        &received,
                        config.open_limit / 4,
                        conn.session.noop(),
                    ))
                    .unwrap_or(Err(ImapError::Timeout))
            }
            None => conn.runtime.block_on(conn.session.noop()),
        };
        match answered {
            Ok(()) => conn.last_used = Instant::now(),
            Err(_) => return None,
        }
    }
    Some(conn)
}

/// Opens a connection with its own runtime. Under a `deadline`, connecting
/// and logging in must finish within what is left of it (the bytes of a
/// login aren't counted, it's short), and finishing starts the silence
/// over.
fn open(
    login: &impl Fn() -> Result<ImapLogin, events::SyncErrorKind>,
    deadline: Option<&mut Deadline>,
) -> Result<Pooled, PoolError> {
    let login = login().map_err(PoolError::Connect)?;
    let runtime = runtime().map_err(PoolError::Connect)?;
    let connect = Session::connect_auth(&login.config, &login.username, &login.auth);
    let session = match deadline {
        Some(deadline) => {
            // The timer is made inside the runtime: it needs its clock.
            let left = deadline.left();
            let session = runtime
                .block_on(async { tokio::time::timeout(left, connect).await })
                .unwrap_or(Err(ImapError::Timeout));
            if session.is_ok() {
                deadline.heard();
            }
            session
        }
        None => runtime.block_on(connect),
    };
    let session = session.map_err(|e| {
        let e = CoreSyncError::from(e);
        log_failure("connect", &e, None);
        PoolError::Connect(e.kind())
    })?;
    Ok(Pooled {
        runtime,
        session,
        last_used: Instant::now(),
    })
}

/// Whether the connection can't be trusted after `error`: it closed, timed
/// out mid-command, or the server sent something unreadable or too big.
fn breaks_connection(error: &CoreSyncError) -> bool {
    matches!(
        error,
        CoreSyncError::Imap(
            ImapError::ConnectionClosed
                | ImapError::ServerBye
                | ImapError::Timeout
                | ImapError::Protocol
                | ImapError::LineTooLong
                | ImapError::ResponseTooLarge
        )
    )
}

/// Whether a new connection may do better at once: the old one dropped or
/// timed out. After a QRESYNC SELECT timed out, the mod-sequence is
/// forgotten, so this retry compares in windows (#1510). A malformed answer
/// would only come again. An oversized answer, or a line over the line
/// cap (#1752), isn't retried here: from a QRESYNC SELECT, the mod-sequence is already
/// forgotten and the next sync compares in windows (#1510); from any other
/// command, it would come again.
fn worth_retrying(error: &CoreSyncError) -> bool {
    matches!(
        error,
        CoreSyncError::Imap(
            ImapError::ConnectionClosed | ImapError::ServerBye | ImapError::Timeout
        )
    )
}
