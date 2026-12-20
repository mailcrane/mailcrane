//! Keeping tokens: refresh tokens only in the platform's secure storage
//! (`SecretKey::oauth_refresh_token`), access tokens only in memory with
//! their expiry, refreshed 5 minutes early.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::flow::{refresh, revoke, Tokens};
use super::{OAuthError, OAuthProvider};
use crate::secrets::{Secret, SecretError, SecretKey, SecretStore};

/// Refresh this long before the access token expires.
const EARLY_SECS: i64 = 5 * 60;
/// Assumed lifetime when the provider doesn't say (RFC 6749 §5.1 makes
/// `expires_in` optional): short, so it's refreshed soon.
const DEFAULT_LIFETIME_SECS: u64 = 10 * 60;

/// An access token for one request. `Debug` hides it, and it's wiped from
/// memory when dropped (#521).
#[derive(Clone, PartialEq, Eq)]
pub struct AccessToken(zeroize::Zeroizing<String>);

impl AccessToken {
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl std::fmt::Debug for AccessToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AccessToken(…)")
    }
}

/// Stack size of the thread a refresh runs on (#1816), as the FFI's job
/// threads (#462): a debug build's async frames can be large.
const REFRESH_STACK_SIZE: usize = 8 * 1024 * 1024;

/// A check a refresh that outlives its caller runs after it saved the
/// provider's answer (#1816 review), with the store it saved to: whether the
/// account is gone, having deleted what was saved for it (#1416's
/// `forget_if_removed`). A caller that is cancelled never runs its own.
pub type AfterSave = Box<dyn FnOnce(&dyn SecretStore) -> bool + Send>;

/// Access tokens by database and account, in memory only (gone when the
/// process ends). `scope` is the database's `Store::cache_scope`: account
/// IDs start at 1 in every database, so two databases (tests running side
/// by side, profiles) must never share an entry (#434).
#[derive(Default)]
pub struct TokenCache {
    /// Shared with the refresh threads a call starts ([`TokenCache::handle`]), so
    /// one still saves its answer after its caller is gone (#1816).
    inner: Arc<Mutex<Inner>>,
}

/// What the cache's one lock guards: the tokens and the accounts removed in
/// this process, so that checking for a removal and keeping a token are one
/// step (#1508).
#[derive(Default)]
struct Inner {
    tokens: HashMap<(String, i64), (AccessToken, i64)>,
    /// Accounts removed while this process runs (tombstones). Account IDs
    /// are AUTOINCREMENT and never reused (migration 0026), so one never
    /// blocks a later account. A few bytes per removed account.
    removed: HashSet<(String, i64)>,
    /// Removals not yet finished (#1881): tombstoned accounts whose removal
    /// may still fail. A refresh token a refresh gets back meanwhile is kept
    /// in `unsaved` for the removal to revoke, or for the account to use if
    /// the removal fails; never revoked by the refresh itself. Counted: on
    /// a double tap, the tombstone stays while one removal is still under
    /// way, though the other failed (#1881 review).
    removing: HashMap<(String, i64), usize>,
    /// Tombstoned accounts whose removal finished (#2393 review): one
    /// deleted the row, or found it gone. Only for these is a refresh token
    /// dropped after the removal revoked: a removal that couldn't tell
    /// ([`TokenCache::removal_unsettled`]) may have left the row and its
    /// stored token, and Google revokes the whole grant for any of its
    /// refresh tokens, so revoking the dropped one would kill the stored
    /// one too.
    finished: HashSet<(String, i64)>,
    /// Tombstoned accounts whose grant another account or sign-in may hold
    /// (#2437): their removal revokes nothing, and nor does a refresh that
    /// finishes after it with a rotated token, which is dropped unrevoked.
    shared: HashSet<(String, i64)>,
    /// One refresh at a time per account (#1639): the lock a refresh holds
    /// from reading the refresh token to saving the answer. Only accounts
    /// with a refresh out or waiting have one: the last to finish takes it
    /// out again ([`Flight`]), so the map stays as small as the refreshes
    /// running. A removal leaves it: a refresh still out must keep the
    /// account's one lock until it finishes.
    flights: HashMap<(String, i64), FlightEntry>,
    /// Refresh tokens a refresh got back but couldn't write to the secret
    /// store (#1827). The provider may already have taken back the one it
    /// replaced, which is still the stored one, so the next refresh sends
    /// this one, after trying the write again. In memory only: gone when the
    /// process ends.
    unsaved: HashMap<(String, i64), zeroize::Zeroizing<String>>,
}

/// One account's entry in [`Inner::flights`].
#[derive(Default)]
struct FlightEntry {
    lock: FlightLock,
    /// How many callers have come for this lock so far: each takes the next
    /// number before it waits, so a failure can tell who was already
    /// waiting when it was set ([`Failure::waiting`]).
    arrivals: u64,
    /// How many holders have let this lock go so far: a waiter gives up only
    /// when it didn't move for a whole wait, so it waits for each holder in
    /// turn rather than for the whole queue at once (#1825). Counted before
    /// the lock is let go, so a waiter whose wait ends as it passes on
    /// can't miss it.
    released: u64,
}

/// One account's refresh lock. It holds why the last refresh failed, for the
/// callers that waited for it (#1639 review): they take that answer instead
/// of each trying again in turn, one timeout after another. A refusal the
/// store couldn't be read to check is left for them as the read's own error
/// (#1825): they would send the refused token again and be refused in turn,
/// and a store that is only locked stays a temporary `StorageLocked`.
type FlightLock = Arc<tokio::sync::Mutex<Option<Failure>>>;

/// Why a refresh failed, and who may take that answer.
#[derive(Clone)]
struct Failure {
    error: OAuthError,
    /// Callers numbered up to this one were already waiting when it failed.
    /// One that came later asks the provider itself: the failure is over by
    /// then, and taking it would keep the account from refreshing for as
    /// long as callers keep the entry alive (#1817 review).
    waiting: u64,
    /// The timeout the failed refresh had: a `Network` failure goes only to
    /// waiters whose own timeout is no longer (#1825), as one with longer
    /// might have had its answer.
    timeout: Duration,
}

/// Why [`TokenCache::refresh_held`] had no token.
enum Held {
    /// The answer, as the caller gets it.
    Failed(OAuthError),
    /// Refused, and the store couldn't be read to tell whether the refused
    /// token is still the stored one: `ReauthRequired` for the caller, as
    /// since #1639, and the read's own error for those waiting behind it
    /// (#1825 review), so a store that is only locked stays temporary
    /// (`StorageLocked`) for them. None of them sends the refused token
    /// again.
    Unreadable(OAuthError),
}

impl From<OAuthError> for Held {
    fn from(error: OAuthError) -> Self {
        Held::Failed(error)
    }
}

/// The right to refresh one account's token, held by one
/// [`TokenCache::access_token`] at a time (#1639). Released when dropped,
/// also when the call is cancelled or fails, so a waiter never waits for
/// ever.
struct Flight {
    /// The cache it belongs to: owned, so a refresh thread can hold it
    /// (#1816).
    cache: TokenCache,
    key: (String, i64),
    lock: FlightLock,
    /// This caller's number among the lock's arrivals ([`FlightEntry`]).
    arrival: u64,
    guard: Option<tokio::sync::OwnedMutexGuard<Option<Failure>>>,
}

impl Flight {
    /// Why the refresh this caller waited for failed, if it did and this
    /// caller was already waiting by then.
    /// A `Network` failure only if this caller's `timeout` is no longer
    /// than the failed refresh's.
    fn earlier_failure(&self, timeout: Duration) -> Option<OAuthError> {
        let failure = self.guard.as_ref().and_then(|kept| (**kept).as_ref())?;
        let waited_for = self.arrival <= failure.waiting;
        let as_patient = failure.error != OAuthError::Network || timeout <= failure.timeout;
        (waited_for && as_patient).then(|| failure.error.clone())
    }

    /// Leaves `error`, from a refresh with `timeout`, for the callers already
    /// waiting behind this one.
    fn failed(&mut self, error: OAuthError, timeout: Duration) {
        let waiting = self
            .cache
            .lock()
            .flights
            .get(&self.key)
            .map_or(self.arrival, |entry| entry.arrivals);
        if let Some(kept) = self.guard.as_mut() {
            **kept = Some(Failure {
                error,
                waiting,
                timeout,
            });
        }
    }

    /// This refresh had an answer: nobody after it takes an older failure.
    fn answered(&mut self) {
        if let Some(kept) = self.guard.as_mut() {
            **kept = None;
        }
    }
}

impl Drop for Flight {
    fn drop(&mut self) {
        if self.guard.is_some() {
            if let Some(entry) = self.cache.lock().flights.get_mut(&self.key) {
                entry.released = entry.released.saturating_add(1);
            }
        }
        // Released first, so the next caller can go on.
        self.guard.take();
        let mut inner = self.cache.lock();
        // Nobody else holds or waits for it (the map and this one are the
        // only owners; new owners only clone it under this lock), so the
        // map doesn't keep it.
        let unused = Arc::strong_count(&self.lock) == 2
            && inner
                .flights
                .get(&self.key)
                .is_some_and(|kept| Arc::ptr_eq(&kept.lock, &self.lock));
        // A waiter cancelled while it waits drops its own `Flight` (built
        // before the wait), so it takes the entry out too when it's last.
        if unused {
            inner.flights.remove(&self.key);
        }
    }
}

/// Whether two secrets are equal, taking the same time whichever byte
/// differs (only the length shows), so the comparison can't be timed to
/// guess a stored refresh token (#1639).
fn same_secret(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let diff = a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y));
    std::hint::black_box(diff) == 0
}

impl std::fmt::Debug for TokenCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TokenCache(…)")
    }
}

impl TokenCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Keeps the result of a sign-in or refresh: the access token here, a
    /// new refresh token (if any) in `secrets`. For an account removed
    /// meanwhile ([`TokenCache::remove_account`]) nothing is kept: the
    /// refresh token just written is deleted again, and the result is
    /// `ReauthRequired` (#1508).
    pub fn save(
        &self,
        secrets: &dyn SecretStore,
        scope: &str,
        account: i64,
        tokens: &Tokens,
        now: i64,
    ) -> Result<AccessToken, OAuthError> {
        // Never revokes (#2393): there is no provider here, so a refresh
        // token dropped for an account whose removal finished stays live at
        // the provider. Only tests call it; a sign-in goes through
        // [`TokenCache::save_signed_in`], which revokes it. While the removal
        // is still under way, it is kept for the removal, which revokes it
        // (#1881 review).
        self.keep(secrets, scope, account, tokens, now, false)
            .result
    }

    /// [`TokenCache::save`] for a sign-in (#1826): waits for a refresh of the
    /// same account that is out, as a second refresh would, so a refresh
    /// refused meanwhile can't compare the stored token, see the old one,
    /// and then delete the one this sign-in saved. `timeout` is the
    /// refresh's: it makes at most two requests of that long. The wait is
    /// three times `timeout` in all, however many refreshes are queued
    /// (#1825 review), then `Network`.
    ///
    /// For an account whose removal finished meanwhile, or when the new
    /// refresh token can't be written (#2413), it is dropped and revoked at
    /// `provider` (#2393), as
    /// [`TokenCache::access_token`] revokes a rotated one (#1881): on a
    /// thread of its own within `timeout`, after the cache lock is let go,
    /// never waited for and never changing the result. No provider, or one
    /// without a revocation endpoint, revokes nothing; nor does a sign-in
    /// without a refresh token (Google may leave it out on a repeat): its
    /// access token, never stored, lapses within the hour. Nor is it revoked
    /// while `in_use` says another account or sign-in may use the same grant
    /// (#2413 review, #2425): Google ends the whole grant for any of its
    /// refresh tokens, so the revoke would sign that one out too. It is then
    /// dropped live. `in_use` is asked only for a token to revoke, after
    /// the cache lock is let go.
    #[allow(clippy::too_many_arguments)]
    pub async fn save_signed_in(
        &self,
        secrets: &dyn SecretStore,
        scope: &str,
        account: i64,
        tokens: &Tokens,
        now: i64,
        timeout: Duration,
        provider: Option<&OAuthProvider>,
        extra_roots: &[Vec<u8>],
        in_use: &(dyn Fn() -> bool + Sync),
    ) -> Result<AccessToken, OAuthError> {
        let key = (scope.to_owned(), account);
        let waited = timeout.saturating_mul(3);
        // A sign-in the user is watching waits `waited` in all, however many
        // refreshes are queued ahead of it (#1825 review): `Network` then,
        // and the sign-in can be tried again.
        let Ok(Some(mut flight)) = tokio::time::timeout(waited, self.flight(key, waited)).await
        else {
            return Err(OAuthError::Network);
        };
        let kept = self.keep(secrets, scope, account, tokens, now, false);
        if let Some(dropped) = kept.dropped {
            match provider {
                Some(provider) => {
                    // Counted as under way before `in_use` is asked, and
                    // until `revoke_dropped` has counted its own (#2413
                    // review): a sign-in that starts after the check waits
                    // for the revoke instead of trading its code meanwhile.
                    let checking = super::Revoking::start(provider);
                    if in_use() {
                        tracing::info!(
                            account,
                            "dropped refresh token not revoked: grant may be in use"
                        );
                    } else {
                        revoke_dropped(account, provider, dropped, extra_roots, timeout);
                    }
                    drop(checking);
                }
                None => tracing::info!(account, "dropped refresh token not revoked: no provider"),
            }
        }
        let saved = kept.result;
        if saved.is_ok() {
            // Signed in: a refresh failure from before is over.
            flight.answered();
        }
        saved
    }

    /// [`TokenCache::save`]. `refreshed`: the tokens came from a refresh,
    /// so a new refresh token that can't be written is kept in memory
    /// instead (#1827), with the access token: the provider may already
    /// have taken back the one it replaced. A sign-in's fails instead, and
    /// the user can sign in again; its token is dropped for the caller to
    /// revoke (#2413).
    fn keep(
        &self,
        secrets: &dyn SecretStore,
        scope: &str,
        account: i64,
        tokens: &Tokens,
        now: i64,
        refreshed: bool,
    ) -> Kept {
        let mut unsaved = None;
        if let Some(refresh) = &tokens.refresh_token {
            let put = secrets.put(
                &SecretKey::oauth_refresh_token(account),
                &Secret::from_string(refresh.clone()),
            );
            match put {
                Ok(()) => {}
                Err(_) if refreshed => {
                    tracing::warn!(
                        account,
                        "couldn't store a new refresh token; kept in memory"
                    );
                    unsaved = Some(zeroize::Zeroizing::new(refresh.clone()));
                }
                // A sign-in's: nobody keeps it, so it is dropped for the
                // caller to revoke (#2413), or the provider's grant stays
                // live with no account to use it.
                Err(e) => {
                    return Kept {
                        result: Err(storage_error(e)),
                        dropped: Some(zeroize::Zeroizing::new(refresh.clone())),
                    }
                }
            }
        }
        let lifetime = tokens.expires_in.unwrap_or(DEFAULT_LIFETIME_SECS);
        let expires_at = now.saturating_add(i64::try_from(lifetime).unwrap_or(i64::MAX));
        let token = AccessToken(zeroize::Zeroizing::new(tokens.access_token.clone()));
        let key = (scope.to_owned(), account);
        // The secret is written first, then the removal is checked, under
        // the lock `remove_account` takes before the removal deletes the
        // secrets (#1508). Whichever of the two takes the lock second sees
        // the other's work: a removal that came first is seen here, and the
        // secret just written is deleted again; a save that came first left a
        // secret that the removal deletes after it.
        let mut inner = self.lock();
        if inner.removed.contains(&key) {
            // A rotated token replaced the one kept in memory, which the
            // provider may have taken back. Without one, the one kept is
            // still good, and a removal that fails needs it (#1872 review).
            // While the removal may still fail, the new one is kept in
            // memory in its place (#1881): the removal revokes it once it
            // succeeds, and the account uses it if the removal fails.
            let pending = inner.removing.contains_key(&key);
            // Revoked only once the removal finished (#2393 review): a
            // removal that couldn't tell leaves nothing pending, but may
            // have left the account and its stored token, which a revoke
            // would kill too at a provider that revokes the whole grant.
            let finished = inner.finished.contains(&key);
            match &tokens.refresh_token {
                Some(refresh) if pending => {
                    inner
                        .unsaved
                        .insert(key.clone(), zeroize::Zeroizing::new(refresh.clone()));
                }
                Some(_) => {
                    inner.unsaved.remove(&key);
                }
                None => {}
            }
            drop(inner);
            // Only when this save wrote a token: without one, the stored
            // token is the removal's to delete, and stays if the removal
            // fails. A rotated token was written over the stored one, so
            // a removal that then fails leaves the account to sign in
            // again (#1623 review; Google doesn't rotate), unless it kept
            // the new one in memory above (#1881).
            // While the removal is pending the new one stays stored too: the
            // removal deletes it in its second pass, which comes after it
            // took the one in memory, and a removal that fails leaves the
            // account its token across a restart (#1881).
            if tokens.refresh_token.is_some()
                && !pending
                && secrets
                    .delete(&SecretKey::oauth_refresh_token(account))
                    .is_err()
            {
                tracing::warn!(account, "couldn't delete a removed account's token");
            }
            // The removal already succeeded and revoked what it had: only
            // this refresh knows the token the provider now holds live, so
            // its caller revokes it (#1881). A provider that answered with
            // the token sent gets it revoked twice, a no-op (RFC 7009 §2.2).
            // After a removal that couldn't tell, it is dropped unrevoked.
            return Kept {
                result: Err(OAuthError::ReauthRequired),
                dropped: tokens
                    .refresh_token
                    .as_ref()
                    .filter(|_| finished && !pending)
                    .map(|refresh| zeroize::Zeroizing::new(refresh.clone())),
            };
        }
        // A new refresh token replaces one kept in memory, written or not.
        match unsaved {
            Some(refresh) => {
                inner.unsaved.insert(key.clone(), refresh);
            }
            None if tokens.refresh_token.is_some() => {
                inner.unsaved.remove(&key);
            }
            None => {}
        }
        inner.tokens.insert(key, (token.clone(), expires_at));
        Kept {
            result: Ok(token),
            dropped: None,
        }
    }

    /// The account is being removed (#1508): from now on nothing is kept for
    /// it in this process ([`TokenCache::save`]), and its cached access token
    /// is dropped. Call it **before** deleting the account's secrets, so a
    /// refresh that finishes after the removal can't put its token back.
    /// Only this database's account (`scope`, #434). A refresh token kept
    /// in memory (#1827) stays until [`TokenCache::removal_succeeded`]: the
    /// tombstone already stops it being sent or written, and a removal that
    /// fails needs it, the stored one being dead (#1872 review).
    pub fn remove_account(&self, scope: &str, account: i64) {
        self.remove_account_sharing(scope, account, false);
    }

    /// [`TokenCache::remove_account`] for a removal that revokes nothing
    /// when `grant_shared`, as another account or sign-in at the provider
    /// may hold the same grant (#2437): a refresh that finishes after the
    /// removal then drops its rotated token without revoking it. The latest
    /// removal's answer holds: one that finds the grant no longer shared
    /// clears what an earlier one left (an unsettled removal, #2482
    /// self-review), so a later refresh revokes its token.
    pub fn remove_account_sharing(&self, scope: &str, account: i64, grant_shared: bool) {
        let key = (scope.to_owned(), account);
        let mut inner = self.lock();
        if grant_shared {
            inner.shared.insert(key.clone());
        } else {
            inner.shared.remove(&key);
        }
        inner.tokens.remove(&key);
        // A second removal (a double tap) after one that succeeded finds
        // the row gone: nothing is pending, so a refresh landing now revokes
        // its own token instead of leaving it for a removal that won't.
        // With one still under way, this one counts too (#1881 review).
        let under_way = inner.removing.contains_key(&key);
        if under_way || !inner.removed.contains(&key) {
            *inner.removing.entry(key.clone()).or_insert(0) += 1;
        }
        inner.removed.insert(key);
    }

    /// Takes back [`TokenCache::remove_account`] when the removal failed and
    /// the account is still there, so its tokens are kept again, with the
    /// refresh token kept in memory, if any. On a double tap, only once the
    /// other removal ends too: while it is under way the account stays
    /// tombstoned for it, and a token a refresh gets meanwhile waits for it
    /// (#1881 review).
    pub fn removal_failed(&self, scope: &str, account: i64) {
        let key = (scope.to_owned(), account);
        let mut inner = self.lock();
        if let Some(pending) = inner.removing.get_mut(&key) {
            if *pending > 1 {
                *pending -= 1;
                return;
            }
        }
        inner.removing.remove(&key);
        inner.finished.remove(&key);
        inner.shared.remove(&key);
        inner.removed.remove(&key);
    }

    /// The account's removal succeeded, the one that deleted its row: a
    /// refresh token still kept in memory for it (#1827) goes. Returns the
    /// refresh tokens for the removal to revoke: that one, the newest the
    /// provider handed out (#1881), then `read`, the one the removal read
    /// before, unless they are the same. Both may still be live: a sign-in
    /// during the removal, or a provider that rotates without retiring the
    /// old token at once (#1881 review). The tombstone stays; a refresh that
    /// finishes after this revokes its own new token. Another removal of the
    /// account (a double tap) that finds the row gone calls
    /// [`TokenCache::removal_found_row_gone`], which leaves what this one
    /// takes to it.
    pub fn removal_succeeded(
        &self,
        scope: &str,
        account: i64,
        read: Option<Secret>,
    ) -> Vec<Secret> {
        let key = (scope.to_owned(), account);
        let mut inner = self.lock();
        inner.removing.remove(&key);
        inner.finished.insert(key.clone());
        let late = inner
            .unsaved
            .remove(&key)
            .map(|refresh| Secret::from_string(refresh.to_string()));
        drop(inner);
        let mut revoke: Vec<Secret> = late.into_iter().collect();
        match read {
            Some(read)
                if revoke
                    .iter()
                    .any(|late| same_secret(late.expose(), read.expose())) => {}
            Some(read) => revoke.push(read),
            None => {}
        }
        revoke
    }

    /// A removal found the account's row already gone (#1881 review). While
    /// another removal of it is under way here (a double tap), that one
    /// deleted it, or will find it gone too: it takes and revokes what a
    /// refresh left in memory, and this one takes nothing. The last one
    /// under way, the row gone some other way, is
    /// [`TokenCache::removal_succeeded`]: it takes and returns the tokens
    /// to revoke. A removal that wasn't counted (its tombstone came after
    /// one succeeded, or after one that couldn't tell) takes nothing, but
    /// marks the removal finished: the row is gone (#2393 review).
    pub fn removal_found_row_gone(
        &self,
        scope: &str,
        account: i64,
        read: Option<Secret>,
    ) -> Vec<Secret> {
        let key = (scope.to_owned(), account);
        let mut inner = self.lock();
        match inner.removing.get_mut(&key) {
            Some(pending) if *pending > 1 => {
                *pending -= 1;
                Vec::new()
            }
            Some(_) => {
                drop(inner);
                self.removal_succeeded(scope, account, read)
            }
            None => {
                inner.finished.insert(key);
                Vec::new()
            }
        }
    }

    /// A removal failed and couldn't tell whether the account's row is
    /// still there (#1881 review): it stops counting as under way, so
    /// another that then fails lifts the tombstone. The tombstone stays and
    /// so does a token kept in memory: for a removal that later succeeds,
    /// or for the account if the row is there.
    pub fn removal_unsettled(&self, scope: &str, account: i64) {
        let key = (scope.to_owned(), account);
        let mut inner = self.lock();
        if let Some(pending) = inner.removing.get_mut(&key) {
            *pending -= 1;
            if *pending == 0 {
                inner.removing.remove(&key);
            }
        }
    }

    /// The account's newest refresh token if it is kept in memory only
    /// (#1827): the one to revoke when it's removed, as the stored one may
    /// already be taken back by the provider (#1872 review).
    pub fn unsaved_refresh_token(&self, scope: &str, account: i64) -> Option<Secret> {
        self.lock()
            .unsaved
            .get(&(scope.to_owned(), account))
            .map(|refresh| Secret::from_string(refresh.to_string()))
    }

    /// A usable access token for `account`: the cached one if it's good for
    /// more than 5 minutes, otherwise a fresh one from the refresh token in
    /// `secrets`. `ReauthRequired` if there is no refresh token, or the
    /// provider no longer accepts the stored one (it's then deleted, unless
    /// the store couldn't be read to tell), or the account was removed while
    /// the refresh was out ([`TokenCache::save`]). A refusal of a token that
    /// was replaced meanwhile deletes nothing.
    ///
    /// One refresh per account at a time (#1639): a second caller waits for
    /// the first and takes the token it saved. A provider that rotates
    /// refresh tokens takes the old one back once it has answered, so two
    /// refreshes with the same one would have the second refused, and the
    /// account signed out. Other accounts, and the same account ID in another
    /// database, don't wait.
    ///
    /// Once the refresh request is out, it finishes and its answer is saved
    /// even if this call is cancelled (#1816), for a store that can share
    /// itself ([`SecretStore::shared`]), on a thread of its own: the provider may
    /// already have taken the sent token back.
    #[allow(clippy::too_many_arguments)]
    pub async fn access_token(
        &self,
        secrets: &dyn SecretStore,
        scope: &str,
        account: i64,
        provider: &OAuthProvider,
        now: i64,
        extra_roots: &[Vec<u8>],
        timeout: Duration,
    ) -> Result<AccessToken, OAuthError> {
        self.access_token_then(
            secrets,
            scope,
            account,
            provider,
            now,
            extra_roots,
            timeout,
            None,
        )
        .await
    }

    /// [`TokenCache::access_token`], and a refresh that runs on a thread of
    /// its own runs `after_save` once it saved the provider's answer, before
    /// the waiters see it: `true` (the account is gone) answers
    /// `ReauthRequired`. A refresh that runs in the caller leaves the check
    /// to it (#1816 review).
    #[allow(clippy::too_many_arguments)]
    pub async fn access_token_then(
        &self,
        secrets: &dyn SecretStore,
        scope: &str,
        account: i64,
        provider: &OAuthProvider,
        now: i64,
        extra_roots: &[Vec<u8>],
        timeout: Duration,
        after_save: Option<AfterSave>,
    ) -> Result<AccessToken, OAuthError> {
        let key = (scope.to_owned(), account);
        if let Some(token) = self.fresh(&key, now) {
            return Ok(token);
        }
        let before = self.lock().tokens.get(&key).cloned();
        // The caller ahead makes at most two requests of `timeout` each; one
        // that is never finished nor dropped doesn't hold this one for ever.
        // Counted per holder (#1825): behind a queue, each in turn gets as
        // long.
        let waited = timeout.saturating_mul(3);
        let started = tokio::time::Instant::now();
        let Some(mut flight) = self.flight(key.clone(), waited).await else {
            return Err(OAuthError::Network);
        };
        // Refreshed by the caller this one waited for: its token is taken
        // even when it's good for 5 minutes or less (a provider's short
        // `expires_in`), or each waiter would refresh in turn (#1817 review).
        if let Some(token) = self
            .fresh(&key, now)
            .or_else(|| self.saved_since(&key, before, now, started.elapsed()))
        {
            return Ok(token);
        }
        // Removed while this one waited: it keeps nothing (#1508), and needn't
        // ask. Ahead of a failure it waited for: the account is gone, which
        // no passing failure should hide.
        if self.lock().removed.contains(&key) {
            return Err(OAuthError::ReauthRequired);
        }
        // Or that caller failed (an outage, say): so does this one, at once.
        // A `Network` one only if this caller wouldn't wait longer (#1825).
        if let Some(failure) = flight.earlier_failure(timeout) {
            return Err(failure);
        }
        // The read, refresh and save run on a thread of their own, which
        // holds the flight (#1816): once the provider has answered, a
        // rotating one has taken back the token sent, so its answer must be
        // saved even if this caller is cancelled meanwhile (a timeout, a sync
        // stopped). Not a task on the caller's runtime: the app's are made
        // per call and dropped with it, which would drop the refresh too (or
        // leave it parked, holding the flight, #1816 review). The waiters
        // wait for that thread's flight, and take what it saved or why it
        // failed. Without an owned store (test stores), it runs here.
        let Some(shared) = secrets.shared() else {
            return self
                .refresh_flown(
                    &mut flight,
                    secrets,
                    scope,
                    account,
                    provider,
                    now,
                    extra_roots,
                    timeout,
                )
                .await;
        };
        let cache = self.handle();
        let scope = scope.to_owned();
        let provider = provider.clone();
        let extra_roots = extra_roots.to_vec();
        let (answer, answered) = tokio::sync::oneshot::channel();
        let started = std::thread::Builder::new()
            .name("mailcrane-oauth".into())
            .stack_size(REFRESH_STACK_SIZE)
            .spawn(move || {
                let mut flight = flight;
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    // Nothing sent: the flight is released as it's dropped.
                    return;
                };
                let result = runtime.block_on(cache.refresh_flown(
                    &mut flight,
                    shared.as_ref(),
                    &scope,
                    account,
                    &provider,
                    now,
                    &extra_roots,
                    timeout,
                ));
                // The caller's check after the save (#1416), which it can't
                // run once cancelled; before the flight is released, so a
                // waiter never takes a token of an account that is gone.
                let result = match (result, after_save) {
                    (Ok(token), Some(gone)) => {
                        if gone(shared.as_ref()) {
                            Err(OAuthError::ReauthRequired)
                        } else {
                            Ok(token)
                        }
                    }
                    (result, _) => result,
                };
                // Released after the save, before the answer goes back.
                drop(flight);
                // The caller may be gone; its answer is saved all the same.
                let _ = answer.send(result);
            });
        // A thread that didn't start (nothing sent, the flight released as
        // the closure is dropped), or that ended without an answer, is a
        // passing failure.
        if started.is_err() {
            return Err(OAuthError::Network);
        }
        answered.await.unwrap_or(Err(OAuthError::Network))
    }

    /// [`TokenCache::refresh_held`], then leaves its answer on `flight` for
    /// the callers waiting for it.
    #[allow(clippy::too_many_arguments)]
    async fn refresh_flown(
        &self,
        flight: &mut Flight,
        secrets: &dyn SecretStore,
        scope: &str,
        account: i64,
        provider: &OAuthProvider,
        now: i64,
        extra_roots: &[Vec<u8>],
        timeout: Duration,
    ) -> Result<AccessToken, OAuthError> {
        let result = self
            .refresh_held(secrets, scope, account, provider, now, extra_roots, timeout)
            .await;
        match result {
            // Each waiter checks the stored token again itself.
            Ok(token) => {
                flight.answered();
                Ok(token)
            }
            Err(Held::Failed(OAuthError::ReauthRequired)) => {
                flight.answered();
                Err(OAuthError::ReauthRequired)
            }
            Err(Held::Failed(failure)) => {
                flight.failed(failure.clone(), timeout);
                Err(failure)
            }
            // The waiters can't read the store either (#1825): they take
            // the read's error, temporary while it is only locked.
            Err(Held::Unreadable(read)) => {
                flight.failed(read, timeout);
                Err(OAuthError::ReauthRequired)
            }
        }
    }

    /// [`TokenCache::access_token`]'s read, refresh and save, with the
    /// account's flight held.
    #[allow(clippy::too_many_arguments)]
    async fn refresh_held(
        &self,
        secrets: &dyn SecretStore,
        scope: &str,
        account: i64,
        provider: &OAuthProvider,
        now: i64,
        extra_roots: &[Vec<u8>],
        timeout: Duration,
    ) -> Result<AccessToken, Held> {
        let key = (scope.to_owned(), account);
        // A rotated token that couldn't be written goes first (#1827): the
        // stored one may be taken back already. Its write is tried again.
        let unsaved = self.lock().unsaved.get(&key).cloned();
        let mut sent = match unsaved {
            Some(unsaved) => {
                self.write_unsaved(secrets, &key, &unsaved);
                unsaved
            }
            None => stored_refresh_token(secrets, account)?.ok_or(OAuthError::ReauthRequired)?,
        };
        // A refused token that is no longer the stored one gives way to the
        // stored one, once.
        for _ in 0..2 {
            match refresh(provider, &sent, extra_roots, timeout).await {
                Ok(tokens) => {
                    let kept = self.keep(secrets, scope, account, &tokens, now, true);
                    if let Some(dropped) = kept.dropped {
                        if self.lock().shared.contains(&key) {
                            // The removal left the grant live (#2437): so
                            // does its rotated token, dropped unrevoked.
                            tracing::info!(
                                account,
                                "dropped refresh token not revoked: grant may be in use"
                            );
                        } else {
                            revoke_dropped(account, provider, dropped, extra_roots, timeout);
                        }
                    }
                    return kept.result.map_err(Held::Failed);
                }
                Err(OAuthError::ReauthRequired) => {}
                Err(e) => return Err(Held::Failed(e)),
            }
            // The refused one was the newest the account had, kept in memory
            // only: it's dead, and so is the older one stored.
            if self.take_unsaved(&key, &sent) {
                self.forget(scope, account);
                let _ = secrets.delete(&SecretKey::oauth_refresh_token(account));
                return Err(OAuthError::ReauthRequired.into());
            }
            let now_stored = match stored_refresh_token(secrets, account) {
                Ok(now_stored) => now_stored,
                // Refused, and the store can't say whether the refused token
                // is still the stored one: nothing is deleted, but the
                // account is asked to sign in, as before #1639 (#1639
                // review). The callers waiting behind this one take the
                // read's error instead of sending it again (#1825).
                Err(read) => {
                    self.forget(scope, account);
                    return Err(Held::Unreadable(read));
                }
            };
            match now_stored {
                // Still the refused one: it's dead. Deleted, so the app asks
                // once, not on every sync. A sign-in in this process waits
                // for this flight ([`TokenCache::save_signed_in`], #1826), so
                // none saves between this read and the delete.
                Some(stored) if same_secret(stored.as_bytes(), sent.as_bytes()) => {
                    self.forget(scope, account);
                    let _ = secrets.delete(&SecretKey::oauth_refresh_token(account));
                    return Err(OAuthError::ReauthRequired.into());
                }
                None => {
                    self.forget(scope, account);
                    return Err(OAuthError::ReauthRequired.into());
                }
                // A newer one was saved meanwhile (a sign-in, or another
                // process): the refusal was about the old one, so the newer
                // one stays.
                Some(newer) => {
                    if let Some(token) = self.fresh(&key, now) {
                        return Ok(token);
                    }
                    sent = newer;
                }
            }
        }
        // Refused twice, each time with a token replaced meanwhile: the
        // stored one was never refused, so it stays, and the next try should
        // work. A passing failure, not a sign-out (#1639 review).
        Err(OAuthError::Network.into())
    }

    /// Tries again to write `refresh`, a refresh token kept in memory
    /// because its write failed (#1827); once written, it's no longer kept.
    /// Not for an account removed meanwhile: a removal it raced is undone
    /// (#1508).
    fn write_unsaved(
        &self,
        secrets: &dyn SecretStore,
        key: &(String, i64),
        refresh: &zeroize::Zeroizing<String>,
    ) {
        if self.lock().removed.contains(key) {
            return;
        }
        let secret_key = SecretKey::oauth_refresh_token(key.1);
        let put = secrets.put(&secret_key, &Secret::from_string(refresh.to_string()));
        if put.is_err() {
            tracing::warn!(account = key.1, "still couldn't store a new refresh token");
            return;
        }
        let mut inner = self.lock();
        if inner.removed.contains(key) {
            drop(inner);
            let _ = secrets.delete(&secret_key);
            return;
        }
        if inner
            .unsaved
            .get(key)
            .is_some_and(|kept| same_secret(kept.as_bytes(), refresh.as_bytes()))
        {
            inner.unsaved.remove(key);
        }
    }

    /// Stops keeping `key`'s unwritten refresh token if it is `sent`, and
    /// says whether it was.
    fn take_unsaved(&self, key: &(String, i64), sent: &str) -> bool {
        let mut inner = self.lock();
        let kept = inner
            .unsaved
            .get(key)
            .is_some_and(|kept| same_secret(kept.as_bytes(), sent.as_bytes()));
        if kept {
            inner.unsaved.remove(key);
        }
        kept
    }

    /// The cached access token for `key` if it's good for more than 5 minutes.
    fn fresh(&self, key: &(String, i64), now: i64) -> Option<AccessToken> {
        self.lock()
            .tokens
            .get(key)
            .filter(|(_, expires_at)| expires_at.saturating_sub(EARLY_SECS) > now)
            .map(|(token, _)| token.clone())
    }

    /// The cached access token for `key` if one was saved since `before` was
    /// read, and it's still good after `waited`, how long the caller waited
    /// since `now` was read (rounded up to the second).
    fn saved_since(
        &self,
        key: &(String, i64),
        before: Option<(AccessToken, i64)>,
        now: i64,
        waited: Duration,
    ) -> Option<AccessToken> {
        let secs = waited
            .as_secs()
            .saturating_add(u64::from(waited.subsec_nanos() > 0));
        let waited = i64::try_from(secs).unwrap_or(i64::MAX);
        self.lock()
            .tokens
            .get(key)
            .filter(|saved| before.as_ref() != Some(*saved) && saved.1 > now.saturating_add(waited))
            .map(|(token, _)| token.clone())
    }

    /// Waits for, then holds, the right to refresh `key`'s token. `None`
    /// once one caller has held it for a whole `waited` (one that is never
    /// finished nor dropped): the wait starts again each time a holder lets
    /// it go, so a waiter behind a queue isn't failed for the time the
    /// callers ahead of it took together (#1825). A zero `waited` tries
    /// once, without waiting. The place in the queue is kept throughout.
    ///
    /// Keyed by database and account, as the spec for #1639 asks, so the same
    /// account ID in another database doesn't wait. The refresh token is
    /// keyed by account ID alone until #437, so two databases with the same
    /// account ID can still race on it.
    async fn flight(&self, key: (String, i64), waited: Duration) -> Option<Flight> {
        let (lock, arrival) = {
            let mut inner = self.lock();
            let entry = inner.flights.entry(key.clone()).or_default();
            entry.arrivals = entry.arrivals.saturating_add(1);
            (entry.lock.clone(), entry.arrivals)
        };
        // Dropped on the way out (`None`, or this call cancelled), which
        // takes the entry out when nobody else holds or waits for it.
        let mut flight = Flight {
            cache: self.handle(),
            key,
            lock,
            arrival,
            guard: None,
        };
        let acquire = flight.lock.clone().lock_owned();
        tokio::pin!(acquire);
        loop {
            let released = self.released(&flight.key);
            match tokio::time::timeout(waited, &mut acquire).await {
                Ok(guard) => {
                    flight.guard = Some(guard);
                    return Some(flight);
                }
                Err(_) if waited.is_zero() || self.released(&flight.key) == released => {
                    return None
                }
                // The holder let it go meanwhile: the next one gets its own
                // wait.
                Err(_) => {}
            }
        }
    }

    /// How many holders have let `key`'s refresh lock go
    /// ([`FlightEntry::released`]).
    fn released(&self, key: &(String, i64)) -> u64 {
        self.lock()
            .flights
            .get(key)
            .map_or(0, |entry| entry.released)
    }

    /// The cached access token for `account` if it hasn't expired, without
    /// refreshing: for the synchronous paths that build a login once
    /// [`TokenCache::access_token`] has run.
    pub fn cached(&self, scope: &str, account: i64, now: i64) -> Option<AccessToken> {
        self.lock()
            .tokens
            .get(&(scope.to_owned(), account))
            .filter(|(_, expires_at)| *expires_at > now)
            .map(|(token, _)| token.clone())
    }

    /// Drops the cached access token (after the server rejected it, or the
    /// account was removed).
    pub fn forget(&self, scope: &str, account: i64) {
        self.lock().tokens.remove(&(scope.to_owned(), account));
    }

    /// Another handle on this cache, sharing its entries: for a refresh
    /// run on a thread of its own, to outlive its caller (#1816).
    fn handle(&self) -> TokenCache {
        TokenCache {
            inner: Arc::clone(&self.inner),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// What [`TokenCache::keep`] did with a sign-in's or refresh's tokens.
struct Kept {
    /// The access token kept, or why nothing was.
    result: Result<AccessToken, OAuthError>,
    /// A new refresh token dropped because the account's removal finished
    /// while it was asked for (#1881, #2393), or a sign-in's that couldn't be
    /// written (#2413): still live at the provider, and nobody else knows
    /// it. While a removal is still pending, a token that was written is
    /// kept in memory for the removal instead.
    dropped: Option<zeroize::Zeroizing<String>>,
}

/// Revokes `token`, the refresh token a refresh (#1881) or a sign-in (#2393)
/// got for an account whose removal finished meanwhile, or a sign-in's that
/// couldn't be written (#2413), on a thread of its own within `timeout`
/// (RFC 7009 §2.1), as the removal revokes the stored one: the caller
/// doesn't wait, and a refresh that outlived its caller (#1816) still
/// revokes it. Only for a provider that publishes an endpoint. Best effort:
/// a failure is logged as an error code only, never the token or the
/// provider's answer.
fn revoke_dropped(
    account: i64,
    provider: &OAuthProvider,
    token: zeroize::Zeroizing<String>,
    extra_roots: &[Vec<u8>],
    timeout: Duration,
) {
    if provider.revocation_endpoint.is_none() {
        tracing::info!(account, "dropped refresh token not revoked: no endpoint");
        return;
    }
    // Under way until the thread ends: a new sign-in at this provider waits
    // for it (#2413 review).
    let revoking = super::Revoking::start(provider);
    let provider = provider.clone();
    let extra_roots = extra_roots.to_vec();
    let started = std::thread::Builder::new()
        .name("mailcrane-revoke".into())
        .stack_size(REFRESH_STACK_SIZE)
        .spawn(move || {
            let _revoking = revoking;
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                tracing::info!(account, "dropped refresh token not revoked: no runtime");
                return;
            };
            match runtime.block_on(revoke(&provider, &token, &extra_roots, timeout)) {
                Ok(()) => tracing::info!(account, "dropped refresh token revoked"),
                // The variant only: `OAuthError` never carries a token or
                // server text.
                Err(e) => tracing::info!(account, error = ?e, "dropped refresh token not revoked"),
            }
        });
    if started.is_err() {
        tracing::info!(account, "dropped refresh token not revoked: no thread");
    }
}

/// A secure-storage failure as an [`OAuthError`]: locked for now is
/// temporary (#1601), anything else is a storage failure.
fn storage_error(error: SecretError) -> OAuthError {
    match error {
        SecretError::Unavailable => OAuthError::StorageLocked,
        SecretError::Invalidated | SecretError::Other { .. } => OAuthError::Storage,
    }
}

/// The account's stored refresh token, or `None` if there is none.
/// `ReauthRequired` for one that isn't text (no provider would take it).
fn stored_refresh_token(
    secrets: &dyn SecretStore,
    account: i64,
) -> Result<Option<zeroize::Zeroizing<String>>, OAuthError> {
    let Some(stored) = secrets
        .get(&SecretKey::oauth_refresh_token(account))
        .map_err(storage_error)?
    else {
        return Ok(None);
    };
    let text = std::str::from_utf8(stored.expose()).map_err(|_| OAuthError::ReauthRequired)?;
    Ok(Some(zeroize::Zeroizing::new(text.to_owned())))
}

#[cfg(test)]
mod tests {
    use super::same_secret;

    #[test]
    fn secrets_are_equal_only_byte_for_byte() {
        assert!(same_secret(b"refresh-2", b"refresh-2"));
        assert!(same_secret(b"", b""));
        assert!(!same_secret(b"refresh-2", b"refresh-3"));
        assert!(!same_secret(b"refresh-2", b"Refresh-2"));
        assert!(!same_secret(b"refresh-2", b"refresh-22"));
        assert!(!same_secret(b"refresh-2", b""));
    }

    /// #2482 self-review: a removal that finds the grant no longer shared
    /// clears the mark an unsettled shared one left, so a refresh landing
    /// after it revokes its rotated token instead of dropping it.
    #[test]
    fn a_later_unshared_removal_clears_the_shared_mark() {
        let cache = super::TokenCache::new();
        let key = ("scope".to_owned(), 7);
        cache.remove_account_sharing("scope", 7, true);
        cache.removal_unsettled("scope", 7);
        assert!(
            cache.lock().shared.contains(&key),
            "left by the unsettled one"
        );
        cache.remove_account_sharing("scope", 7, false);
        assert!(!cache.lock().shared.contains(&key));
    }
}
