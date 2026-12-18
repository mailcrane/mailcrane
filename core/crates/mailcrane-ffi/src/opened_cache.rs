//! Opened OpenPGP and S/MIME messages, kept in memory for one message view (#1514, #667).
//!
//! A view reads its message several times: the body two to four times, each `cid:` image (in
//! parallel), each attachment it saves. Opening an encrypted message costs a secret-key unwrap,
//! which may need a recent screen unlock, and a decryption. So the first read opens it and the
//! rest of the view is served from here, until the app closes the view ([`close_message`]).
//!
//! An entry is keyed by the database ([`Store::cache_scope`], #434) and the message, and is used
//! only while what it was opened from is unchanged: the body (its length and a keyed hash) and
//! every stored OpenPGP key, or for S/MIME the account's own certificates. Backstops for a close that never comes: at most [`PER_DATABASE`]
//! entries per database, the least recently used dropped first (never one still being opened),
//! and none unused for [`TTL`]. The TTL is checked whenever the cache is read or a view closes,
//! not on a timer.
//! A read that started before its message's view closed (an image read still on its way) is
//! answered but not kept; a view opened after the close keeps its copy as usual.
//! The decrypted bytes are `Zeroizing`: they're zeroed when the last reader drops them.

use std::collections::hash_map::RandomState;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use mailcrane_core::pgp;
use mailcrane_core::secret_at_rest::KeyWrap;
use mailcrane_core::smime;
use mailcrane_store::{MessageId, PgpKeyRow, SmimeCertSource, Store};

use crate::crypto_status::Kind;

/// Opened messages kept per database. A view shows one message; a few more cover a tablet's two
/// panes and a view whose close was lost.
const PER_DATABASE: usize = 4;

/// How long an unused entry is kept, should its view never close (the process killed mid-view,
/// a caller that never closes). Each read starts it again, so a view being read keeps its copy.
const TTL: Duration = Duration::from_secs(10 * 60);

/// Drops message `message_id`'s opened copy, if any: the app calls it when the message's view
/// closes. The next read opens the message again. Two views of one message (a tablet's two
/// panes) share the copy, so closing one makes the other open it again on its next read. Never
/// fails; a message that isn't open is a no-op.
#[uniffi::export]
pub fn close_message(db_path: String, message_id: i64) {
    cache().close(&Store::scope_of(&db_path), message_id, Instant::now());
}

/// `raw`, the stored message `id` from `from`, opened if it's OpenPGP- or S/MIME-protected: from
/// this cache, or opened now and kept. Without its keys (a key wrap, or S/MIME keys, not
/// installed yet at app start-up) it's opened without them and not kept, so a later read can
/// decrypt it.
pub(crate) fn open(
    store: &Store,
    kw: Option<&Arc<dyn KeyWrap>>,
    id: MessageId,
    raw: &[u8],
    from: &str,
) -> Option<Arc<pgp::Opened>> {
    // Before anything is read, so a close from here on is one this read started before.
    let started = cache().closes_so_far();
    let kind = crate::crypto_status::protection_kind(raw)?;
    let open_now = || crate::crypto_status::open_protected(store, kw, id, kind, raw, from);
    let keys = match kind {
        Kind::OpenPgp => {
            if kw.is_none() {
                return open_now().map(Arc::new);
            }
            // Without the keys there's nothing to check an entry against: open it now.
            let Ok(keys) = store.pgp_keys() else {
                return open_now().map(Arc::new);
            };
            Keys::OpenPgp(keys)
        }
        Kind::Smime { .. } => {
            if !crate::smime_keys::installed().is_installed() {
                return open_now().map(Arc::new);
            }
            let Some(own) = own_certificates(store, id) else {
                return open_now().map(Arc::new);
            };
            Keys::Smime(own)
        }
    };
    let source = Source {
        len: raw.len(),
        hash: cache().hash(raw, from),
        keys,
    };
    let key = (store.cache_scope().to_owned(), id.0);
    cache().get_or_open(key, source, Instant::now(), started, open_now)
}

/// The fingerprints of the own certificates of the account message `id` belongs to: the
/// certificates an S/MIME message is decrypted with. Correspondents' aren't: opening a signed
/// message may store or refresh one, which mustn't open it again on every read.
fn own_certificates(store: &Store, id: MessageId) -> Option<Vec<String>> {
    let account = crate::crypto_status::account_of(store, id)?;
    let rows = smime::certificates(store, account).ok()?;
    Some(
        rows.into_iter()
            .filter(|row| row.source == SmimeCertSource::Own)
            .map(|row| row.fingerprint)
            .collect(),
    )
}

/// Drops every opened message of the database `scope` (its account was removed).
pub(crate) fn forget_database(scope: &str) {
    cache().forget_scope(scope);
}

/// Whether message `id` of the database `scope` has an entry, for tests.
#[cfg(test)]
pub(crate) fn is_open(scope: &str, id: i64) -> bool {
    cache()
        .lock()
        .entries
        .get(scope)
        .is_some_and(|messages| messages.contains_key(&id))
}

fn cache() -> &'static Cache {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    CACHE.get_or_init(Cache::default)
}

/// What an entry was opened from. A changed body or key set opens the message again.
#[derive(PartialEq, Eq)]
struct Source {
    len: usize,
    /// Of the body and the From address, keyed per process, so a sender can't make two bodies
    /// that collide.
    hash: u64,
    /// The keys it was opened with.
    keys: Keys,
}

/// What an entry was opened with ([`Source::keys`]).
#[derive(PartialEq, Eq)]
enum Keys {
    /// Every stored OpenPGP key, as read: one imported, deleted, rewrapped or reassigned is a
    /// change.
    OpenPgp(Vec<PgpKeyRow>),
    /// The account's own S/MIME certificates' fingerprints: one imported or deleted is a change.
    Smime(Vec<String>),
}

/// One opening: filled by the first reader, who holds its lock while opening, so readers that
/// come meanwhile wait for that one opening rather than unwrapping again.
type Slot = Arc<Mutex<Option<Arc<pgp::Opened>>>>;

struct Entry {
    source: Source,
    /// When it was last read: [`TTL`] counts from here.
    touched: Instant,
    /// When it was last used, in [`Inner::tick`]s: the smallest is dropped first.
    used: u64,
    slot: Slot,
}

#[derive(Default)]
struct Inner {
    /// Per database scope, per message id.
    entries: HashMap<String, HashMap<i64, Entry>>,
    /// Messages closed in the last [`TTL`], per database scope and message id: the
    /// [`Inner::closes`] count just after their last close, and when it was. A read still under
    /// way that long after its view closed is not expected.
    closed: HashMap<(String, i64), (u64, Instant)>,
    /// Closes so far.
    closes: u64,
    tick: u64,
}

struct Cache {
    inner: Mutex<Inner>,
    hasher: RandomState,
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            hasher: RandomState::new(),
        }
    }
}

impl Cache {
    fn hash(&self, raw: &[u8], from: &str) -> u64 {
        let mut h = self.hasher.build_hasher();
        h.write(raw);
        h.write_u8(0xff);
        h.write(from.as_bytes());
        h.finish()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        // A reader that panicked left the map whole: every change to it is one statement.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// How many closes there have been: a read takes it when it starts.
    fn closes_so_far(&self) -> u64 {
        self.lock().closes
    }

    /// The opened message for `key`, opened with `open` unless an entry from the same `source`
    /// is kept. `None` and transient results are returned but not kept, and take no room; so is
    /// the opening of a read that `started` (a [`Cache::closes_so_far`]) before `key` was closed.
    fn get_or_open(
        &self,
        (scope, id): (String, i64),
        source: Source,
        now: Instant,
        started: u64,
        open: impl FnOnce() -> Option<pgp::Opened>,
    ) -> Option<Arc<pgp::Opened>> {
        let slot = {
            let mut inner = self.lock();
            inner.expire(now);
            inner.tick += 1;
            let tick = inner.tick;
            let messages = inner.entries.entry(scope.clone()).or_default();
            match messages.get_mut(&id) {
                Some(entry) if entry.source == source => {
                    entry.used = tick;
                    entry.touched = now;
                    Arc::clone(&entry.slot)
                }
                _ => {
                    let slot = Slot::default();
                    messages.insert(
                        id,
                        Entry {
                            source,
                            touched: now,
                            used: tick,
                            slot: Arc::clone(&slot),
                        },
                    );
                    slot
                }
            }
        };
        let mut opened = slot.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(opened) = opened.as_ref() {
            return Some(Arc::clone(opened));
        }
        let fresh = open().map(Arc::new);
        let mut inner = self.lock();
        let ours = inner
            .entries
            .get(&scope)
            .and_then(|messages| messages.get(&id))
            .is_some_and(|e| Arc::ptr_eq(&e.slot, &slot));
        if !ours {
            // Closed (or dropped) while it was opened: nothing is kept.
            return fresh;
        }
        let closed_since = inner
            .closed
            .get(&(scope.clone(), id))
            .is_some_and(|(at, _)| *at > started);
        match fresh.as_ref().filter(|o| keeps(o) && !closed_since) {
            Some(fresh) => {
                *opened = Some(Arc::clone(fresh));
                inner.make_room(&scope, id);
            }
            None => {
                if let Some(messages) = inner.entries.get_mut(&scope) {
                    messages.remove(&id);
                }
            }
        }
        fresh
    }

    fn close(&self, scope: &str, id: i64, now: Instant) {
        let mut inner = self.lock();
        if let Some(messages) = inner.entries.get_mut(scope) {
            messages.remove(&id);
        }
        inner.closes += 1;
        let at = inner.closes;
        inner.closed.insert((scope.to_owned(), id), (at, now));
        inner.expire(now);
    }

    fn forget_scope(&self, scope: &str) {
        let mut inner = self.lock();
        inner.entries.remove(scope);
        inner.closed.retain(|(s, _), _| s != scope);
    }
}

impl Inner {
    /// Drops entries unused for [`TTL`], in every database, databases left with none, and
    /// closes older than [`TTL`].
    fn expire(&mut self, now: Instant) {
        for messages in self.entries.values_mut() {
            messages.retain(|_, e| now.saturating_duration_since(e.touched) < TTL);
        }
        self.entries.retain(|_, messages| !messages.is_empty());
        self.closed
            .retain(|_, (_, when)| now.saturating_duration_since(*when) < TTL);
    }

    /// Drops the least recently used entries of database `scope` but `keep` while it holds more
    /// than [`PER_DATABASE`]. Run when an opening is kept, so one that isn't takes no room. An
    /// entry still being opened (its slot busy or empty) isn't dropped: its opening would be lost.
    fn make_room(&mut self, scope: &str, keep: i64) {
        let Some(messages) = self.entries.get_mut(scope) else {
            return;
        };
        while messages.len() > PER_DATABASE {
            let Some(oldest) = messages
                .iter()
                .filter(|(id, _)| **id != keep)
                .filter(|(_, e)| e.slot.try_lock().is_ok_and(|opened| opened.is_some()))
                .min_by_key(|(_, e)| e.used)
                .map(|(id, _)| *id)
            else {
                break;
            };
            messages.remove(&oldest);
        }
    }
}

/// Whether an opening is kept for the view. A key that needs the user's screen lock first isn't:
/// once the user unlocks, the next read must try again. Every other failure is, as #1514's spec
/// decides (keys that can't be read or unwrapped included), so a message with 15 images doesn't
/// try 15 unwraps; the next view of it, or a changed key set, tries again. Each case is named,
/// so a new one is decided here.
fn keeps(opened: &pgp::Opened) -> bool {
    use pgp::CannotDecrypt as C;
    match &opened.status.encryption {
        pgp::Encryption::CannotDecrypt(why) => match why {
            C::AuthenticationRequired => false,
            C::NoSecretKey
            | C::KeysUnavailable
            | C::KeyDamaged
            | C::NotIntegrityProtected
            | C::Malformed
            | C::OverLimit
            | C::Unsupported
            | C::PassphraseOnly => true,
        },
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn opened(encryption: pgp::Encryption, text: &[u8]) -> pgp::Opened {
        pgp::Opened {
            content: Some(pgp::Content {
                bytes: zeroize::Zeroizing::new(text.to_vec()),
                kind: pgp::ContentKind::Entity,
            }),
            status: pgp::CryptoStatus::openpgp(
                encryption,
                pgp::Signature::None,
                pgp::Coverage::Whole,
            ),
        }
    }

    fn source(hash: u64) -> Source {
        Source {
            len: 10,
            hash,
            keys: Keys::OpenPgp(Vec::new()),
        }
    }

    /// Opens through `cache` for message `id` of scope "a", counting openings in `count`.
    fn read(
        cache: &Cache,
        id: i64,
        src: Source,
        now: Instant,
        count: &AtomicUsize,
    ) -> Option<Arc<pgp::Opened>> {
        cache.get_or_open(("a".into(), id), src, now, cache.closes_so_far(), || {
            count.fetch_add(1, Ordering::SeqCst);
            Some(opened(pgp::Encryption::Decrypted, b"inner"))
        })
    }

    #[test]
    fn a_message_is_opened_once_while_its_source_is_unchanged() {
        let cache = Cache::default();
        let count = AtomicUsize::new(0);
        let now = Instant::now();
        let first = read(&cache, 1, source(7), now, &count).expect("opened");
        let again = read(&cache, 1, source(7), now, &count).expect("opened");
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert!(Arc::ptr_eq(&first, &again));
        // A changed body or key set opens it again.
        read(&cache, 1, source(8), now, &count);
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn readers_at_once_wait_for_one_opening() {
        let cache = Arc::new(Cache::default());
        let count = Arc::new(AtomicUsize::new(0));
        let now = Instant::now();
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let (cache, count) = (Arc::clone(&cache), Arc::clone(&count));
                std::thread::spawn(move || {
                    cache.get_or_open(
                        ("a".into(), 1),
                        source(7),
                        now,
                        cache.closes_so_far(),
                        || {
                            count.fetch_add(1, Ordering::SeqCst);
                            std::thread::sleep(Duration::from_millis(50));
                            Some(opened(pgp::Encryption::Decrypted, b"inner"))
                        },
                    )
                })
            })
            .collect();
        for t in threads {
            assert!(t.join().expect("thread").is_some());
        }
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_fifth_message_drops_the_least_recently_used() {
        let cache = Cache::default();
        let count = AtomicUsize::new(0);
        let now = Instant::now();
        for id in 1..=4 {
            read(&cache, id, source(7), now, &count);
        }
        // 1 is used again, so 2 is now the least recently used.
        read(&cache, 1, source(7), now, &count);
        read(&cache, 5, source(7), now, &count);
        assert_eq!(count.load(Ordering::SeqCst), 5);
        for id in [1, 3, 4, 5] {
            read(&cache, id, source(7), now, &count);
        }
        assert_eq!(count.load(Ordering::SeqCst), 5, "kept");
        read(&cache, 2, source(7), now, &count);
        assert_eq!(count.load(Ordering::SeqCst), 6, "2 was dropped");
    }

    #[test]
    fn another_databases_messages_take_no_room() {
        let cache = Cache::default();
        let count = AtomicUsize::new(0);
        let now = Instant::now();
        read(&cache, 1, source(7), now, &count);
        for id in 1..=4 {
            cache.get_or_open(
                ("b".into(), id),
                source(7),
                now,
                cache.closes_so_far(),
                || Some(opened(pgp::Encryption::Decrypted, b"other")),
            );
        }
        let kept = read(&cache, 1, source(7), now, &count).expect("opened");
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(
            kept.content.as_ref().map(|c| &c.bytes[..]),
            Some(&b"inner"[..])
        );
        // Forgetting "b" leaves "a".
        cache.forget_scope("b");
        read(&cache, 1, source(7), now, &count);
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn an_entry_unused_for_ten_minutes_opens_again() {
        let cache = Cache::default();
        let count = AtomicUsize::new(0);
        let start = Instant::now();
        let later = start + TTL - Duration::from_secs(1);
        read(&cache, 1, source(7), start, &count);
        read(&cache, 1, source(7), later, &count);
        // Read meanwhile, so still kept ten minutes after the first read.
        read(&cache, 1, source(7), start + TTL, &count);
        assert_eq!(count.load(Ordering::SeqCst), 1);
        read(&cache, 1, source(7), start + TTL + TTL, &count);
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }

    /// #1514 review: a read of the closed view that started before the close, or is opening when
    /// it comes, gets its answer, but the plaintext isn't kept. A view opened after the close,
    /// at once (#1648 review), keeps it.
    #[test]
    fn only_a_read_started_before_the_close_is_not_kept() {
        let cache = Cache::default();
        let count = AtomicUsize::new(0);
        let now = Instant::now();
        let open_1 = |started| {
            cache.get_or_open(("a".into(), 1), source(7), now, started, || {
                count.fetch_add(1, Ordering::SeqCst);
                Some(opened(pgp::Encryption::Decrypted, b"inner"))
            })
        };
        let before = cache.closes_so_far();
        open_1(before);
        cache.close("a", 1, now);
        // An image read of the closed view, started before the close.
        assert!(open_1(before).is_some());
        assert!(open_1(before).is_some());
        assert_eq!(count.load(Ordering::SeqCst), 3, "not kept");
        // The message opened again straight away: the new view keeps it.
        let after = cache.closes_so_far();
        open_1(after);
        open_1(after);
        assert_eq!(count.load(Ordering::SeqCst), 4, "kept");
        // Another message's close changes nothing for it.
        cache.close("a", 9, now);
        open_1(after);
        assert_eq!(count.load(Ordering::SeqCst), 4);

        // Closed while it's being opened.
        let opened_meanwhile = cache.get_or_open(
            ("a".into(), 2),
            source(7),
            now,
            cache.closes_so_far(),
            || {
                cache.close("a", 2, now);
                Some(opened(pgp::Encryption::Decrypted, b"inner"))
            },
        );
        assert!(opened_meanwhile.is_some());
        assert!(!cache
            .lock()
            .entries
            .get("a")
            .is_some_and(|m| m.contains_key(&2)));
    }

    /// #1648 self-review: closes are remembered for [`TTL`], however many come meanwhile, so a
    /// slow opening still sees its view's close; then they're dropped.
    #[test]
    fn closes_are_remembered_for_the_ttl() {
        let cache = Cache::default();
        let count = AtomicUsize::new(0);
        let now = Instant::now();
        let before = cache.closes_so_far();
        cache.close("a", 1, now);
        for id in 2..200 {
            cache.close("a", id, now);
        }
        cache.get_or_open(("a".into(), 1), source(7), now, before, || {
            count.fetch_add(1, Ordering::SeqCst);
            Some(opened(pgp::Encryption::Decrypted, b"inner"))
        });
        assert!(!cache
            .lock()
            .entries
            .get("a")
            .is_some_and(|m| m.contains_key(&1)));
        cache.close("a", 500, now + TTL);
        let inner = cache.lock();
        assert_eq!(inner.closed.len(), 1);
        assert!(inner.closed.contains_key(&("a".to_string(), 500)));
    }

    /// #1648 self-review: a message still being opened isn't dropped to make room, so its
    /// opening is kept.
    #[test]
    fn a_message_being_opened_is_not_dropped_for_room() {
        let cache = Arc::new(Cache::default());
        let count = Arc::new(AtomicUsize::new(0));
        let now = Instant::now();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let slow = {
            let (cache, count) = (Arc::clone(&cache), Arc::clone(&count));
            std::thread::spawn(move || {
                read(&cache, 1, source(7), now, &count);
                // Opened while 1 was: started first, so the least recently used.
                cache.get_or_open(
                    ("a".into(), 9),
                    source(7),
                    now,
                    cache.closes_so_far(),
                    || {
                        let _ = started_tx.send(());
                        let _ = go_rx.recv();
                        Some(opened(pgp::Encryption::Decrypted, b"slow"))
                    },
                );
            })
        };
        started_rx.recv().expect("opening");
        for id in 2..=5 {
            read(&cache, id, source(7), now, &count);
        }
        go_tx.send(()).expect("go");
        slow.join().expect("thread");
        let opened_9 = cache.get_or_open(("a".into(), 9), source(7), now, 0, || {
            count.fetch_add(100, Ordering::SeqCst);
            None
        });
        assert!(opened_9.is_some(), "9 was kept");
        assert!(count.load(Ordering::SeqCst) < 100);
    }

    /// #1514 review: a read whose result isn't kept doesn't push a kept one out.
    #[test]
    fn a_result_not_kept_takes_no_room() {
        let cache = Cache::default();
        let count = AtomicUsize::new(0);
        let now = Instant::now();
        for id in 1..=4 {
            read(&cache, id, source(7), now, &count);
        }
        for id in 5..=8 {
            cache.get_or_open(
                ("a".into(), id),
                source(7),
                now,
                cache.closes_so_far(),
                || {
                    Some(opened(
                        pgp::Encryption::CannotDecrypt(pgp::CannotDecrypt::AuthenticationRequired),
                        b"",
                    ))
                },
            );
        }
        for id in 1..=4 {
            read(&cache, id, source(7), now, &count);
        }
        assert_eq!(count.load(Ordering::SeqCst), 4, "all four kept");
    }

    #[test]
    fn close_drops_the_entry_and_is_a_no_op_otherwise() {
        let cache = Cache::default();
        let count = AtomicUsize::new(0);
        let now = Instant::now();
        cache.close("a", 1, now);
        read(&cache, 1, source(7), now, &count);
        cache.close("a", 1, now);
        cache.close("a", 1, now);
        cache.close("b", 1, now);
        read(&cache, 1, source(7), now, &count);
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_key_that_needs_the_screen_lock_and_no_result_are_not_kept() {
        let cache = Cache::default();
        let count = AtomicUsize::new(0);
        let now = Instant::now();
        let needs_unlock = || {
            count.fetch_add(1, Ordering::SeqCst);
            Some(opened(
                pgp::Encryption::CannotDecrypt(pgp::CannotDecrypt::AuthenticationRequired),
                b"",
            ))
        };
        cache.get_or_open(
            ("a".into(), 1),
            source(7),
            now,
            cache.closes_so_far(),
            needs_unlock,
        );
        cache.get_or_open(
            ("a".into(), 1),
            source(7),
            now,
            cache.closes_so_far(),
            needs_unlock,
        );
        assert_eq!(count.load(Ordering::SeqCst), 2);
        let none = || {
            count.fetch_add(1, Ordering::SeqCst);
            None
        };
        cache.get_or_open(("a".into(), 2), source(7), now, cache.closes_so_far(), none);
        cache.get_or_open(("a".into(), 2), source(7), now, cache.closes_so_far(), none);
        assert_eq!(count.load(Ordering::SeqCst), 4);
        // A failure the user can't fix by unlocking is kept for the view.
        let other_key = || {
            count.fetch_add(1, Ordering::SeqCst);
            Some(opened(
                pgp::Encryption::CannotDecrypt(pgp::CannotDecrypt::NoSecretKey),
                b"",
            ))
        };
        cache.get_or_open(
            ("a".into(), 3),
            source(7),
            now,
            cache.closes_so_far(),
            other_key,
        );
        cache.get_or_open(
            ("a".into(), 3),
            source(7),
            now,
            cache.closes_so_far(),
            other_key,
        );
        assert_eq!(count.load(Ordering::SeqCst), 5);
    }
}
