//! Opened OpenPGP messages, kept in memory for one message view (#1514).
//!
//! A view reads its message several times: the body two to four times, each `cid:` image (in
//! parallel), each attachment it saves. Opening an encrypted message costs a secret-key unwrap,
//! which may need a recent screen unlock, and a decryption. So the first read opens it and the
//! rest of the view is served from here, until the app closes the view ([`close_message`]).
//!
//! An entry is keyed by the database ([`Store::cache_scope`], #434) and the message, and is used
//! only while what it was opened from is unchanged: the body (its length and a keyed hash) and
//! every stored OpenPGP key. Backstops for a close that never comes: at most [`PER_DATABASE`]
//! entries per database, the least recently used dropped first, and none unused for [`TTL`].
//! A read that reaches the cache just after its view closed (an image read still on its way)
//! is answered but not kept, for [`AFTER_CLOSE`].
//! The decrypted bytes are `Zeroizing`: they're zeroed when the last reader drops them.

use std::collections::hash_map::RandomState;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use mailcrane_core::pgp;
use mailcrane_core::secret_at_rest::KeyWrap;
use mailcrane_store::{MessageId, PgpKeyRow, Store};

/// Opened messages kept per database. A view shows one message; a few more cover a tablet's two
/// panes and a view whose close was lost.
const PER_DATABASE: usize = 4;

/// How long an unused entry is kept, should its view never close (the process killed mid-view,
/// a caller that never closes). Each read starts it again, so a view being read keeps its copy.
const TTL: Duration = Duration::from_secs(10 * 60);

/// How long after a close a message's openings aren't kept: reads of the closed view still on
/// their way (a WebView image, an FFI call the app can't cancel) mustn't keep the plaintext once
/// the view is gone.
const AFTER_CLOSE: Duration = Duration::from_secs(3);

/// Drops message `message_id`'s opened copy, if any: the app calls it when the message's view
/// closes. The next read opens the message again. Two views of one message (a tablet's two
/// panes) share the copy, so closing one makes the other open it again on its next read. Never
/// fails; a message that isn't open is a no-op.
#[uniffi::export]
pub fn close_message(db_path: String, message_id: i64) {
    cache().close(&Store::scope_of(&db_path), message_id, Instant::now());
}

/// `raw`, the stored message `id` from `from`, opened if it's OpenPGP-protected: from this
/// cache, or opened now and kept. Without a key wrap (one not installed yet, at app start-up)
/// it's opened without secrets and not kept, so a later read can decrypt it.
pub(crate) fn open(
    store: &Store,
    kw: Option<&Arc<dyn KeyWrap>>,
    id: MessageId,
    raw: &[u8],
    from: &str,
) -> Option<Arc<pgp::Opened>> {
    let open_now = || crate::crypto_status::open_message(store, kw, raw, from);
    if kw.is_none() || !crate::crypto_status::is_protected(raw) {
        return open_now().map(Arc::new);
    }
    // Without the keys there's nothing to check an entry against: open it now.
    let Ok(keys) = store.pgp_keys() else {
        return open_now().map(Arc::new);
    };
    let source = Source {
        len: raw.len(),
        hash: cache().hash(raw, from),
        keys,
    };
    let key = (store.cache_scope().to_owned(), id.0);
    cache().get_or_open(key, source, Instant::now(), open_now)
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
    /// Every stored key, as read: one imported, deleted, rewrapped or reassigned is a change.
    keys: Vec<PgpKeyRow>,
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
    /// Messages closed within [`AFTER_CLOSE`], per database scope and message id: when.
    closed: HashMap<(String, i64), Instant>,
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

    /// The opened message for `key`, opened with `open` unless an entry from the same `source`
    /// is kept. `None` and transient results are returned but not kept, and take no room.
    fn get_or_open(
        &self,
        (scope, id): (String, i64),
        source: Source,
        now: Instant,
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
        let closed_lately = inner.closed.contains_key(&(scope.clone(), id));
        match fresh.as_ref().filter(|o| keeps(o) && !closed_lately) {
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
        inner.closed.insert((scope.to_owned(), id), now);
        inner.expire(now);
    }

    fn forget_scope(&self, scope: &str) {
        let mut inner = self.lock();
        inner.entries.remove(scope);
        inner.closed.retain(|(s, _), _| s != scope);
    }
}

impl Inner {
    /// Drops entries unused for [`TTL`], in every database, databases left with none, and closes
    /// older than [`AFTER_CLOSE`].
    fn expire(&mut self, now: Instant) {
        for messages in self.entries.values_mut() {
            messages.retain(|_, e| now.saturating_duration_since(e.touched) < TTL);
        }
        self.entries.retain(|_, messages| !messages.is_empty());
        self.closed
            .retain(|_, at| now.saturating_duration_since(*at) < AFTER_CLOSE);
    }

    /// Drops the least recently used entries of database `scope` but `keep` while it holds more
    /// than [`PER_DATABASE`]. Run when an opening is kept, so one that isn't takes no room.
    fn make_room(&mut self, scope: &str, keep: i64) {
        let Some(messages) = self.entries.get_mut(scope) else {
            return;
        };
        while messages.len() > PER_DATABASE {
            let Some(oldest) = messages
                .iter()
                .filter(|(id, _)| **id != keep)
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
            status: pgp::CryptoStatus {
                encryption,
                signature: pgp::Signature::None,
                coverage: pgp::Coverage::Whole,
            },
        }
    }

    fn source(hash: u64) -> Source {
        Source {
            len: 10,
            hash,
            keys: Vec::new(),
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
        cache.get_or_open(("a".into(), id), src, now, || {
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
                    cache.get_or_open(("a".into(), 1), source(7), now, || {
                        count.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(50));
                        Some(opened(pgp::Encryption::Decrypted, b"inner"))
                    })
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
            cache.get_or_open(("b".into(), id), source(7), now, || {
                Some(opened(pgp::Encryption::Decrypted, b"other"))
            });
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

    /// #1514 review: a read of the closed view that arrives after the close, or is opening when
    /// it comes, gets its answer, but the plaintext isn't kept.
    #[test]
    fn a_read_just_after_or_during_a_close_is_not_kept() {
        let cache = Cache::default();
        let count = AtomicUsize::new(0);
        let now = Instant::now();
        read(&cache, 1, source(7), now, &count);
        cache.close("a", 1, now);
        let soon = now + Duration::from_secs(1);
        assert!(read(&cache, 1, source(7), soon, &count).is_some());
        read(&cache, 1, source(7), soon, &count);
        assert_eq!(count.load(Ordering::SeqCst), 3, "not kept after the close");
        let then = now + AFTER_CLOSE;
        read(&cache, 1, source(7), then, &count);
        read(&cache, 1, source(7), then, &count);
        assert_eq!(count.load(Ordering::SeqCst), 4, "a new view keeps it");
        // Closed while it's being opened.
        let later = then + AFTER_CLOSE + AFTER_CLOSE;
        let opened_meanwhile = cache.get_or_open(("a".into(), 2), source(7), later, || {
            count.fetch_add(1, Ordering::SeqCst);
            cache.close("a", 2, later);
            Some(opened(pgp::Encryption::Decrypted, b"inner"))
        });
        assert!(opened_meanwhile.is_some());
        assert!(!cache
            .lock()
            .entries
            .get("a")
            .is_some_and(|m| m.contains_key(&2)));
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
            cache.get_or_open(("a".into(), id), source(7), now, || {
                Some(opened(
                    pgp::Encryption::CannotDecrypt(pgp::CannotDecrypt::AuthenticationRequired),
                    b"",
                ))
            });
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
        cache.get_or_open(("a".into(), 1), source(7), now, needs_unlock);
        cache.get_or_open(("a".into(), 1), source(7), now, needs_unlock);
        assert_eq!(count.load(Ordering::SeqCst), 2);
        let none = || {
            count.fetch_add(1, Ordering::SeqCst);
            None
        };
        cache.get_or_open(("a".into(), 2), source(7), now, none);
        cache.get_or_open(("a".into(), 2), source(7), now, none);
        assert_eq!(count.load(Ordering::SeqCst), 4);
        // A failure the user can't fix by unlocking is kept for the view.
        let other_key = || {
            count.fetch_add(1, Ordering::SeqCst);
            Some(opened(
                pgp::Encryption::CannotDecrypt(pgp::CannotDecrypt::NoSecretKey),
                b"",
            ))
        };
        cache.get_or_open(("a".into(), 3), source(7), now, other_key);
        cache.get_or_open(("a".into(), 3), source(7), now, other_key);
        assert_eq!(count.load(Ordering::SeqCst), 5);
    }
}
