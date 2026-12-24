//! OAuth sign-in for the apps (M3-01). The apps open the URL from
//! [`oauth_begin`] in the system browser (Custom Tabs on Android,
//! `ASWebAuthenticationSession` on iOS; never an in-app web view), pass the
//! redirect to [`oauth_complete`], then pass the sign-in id to
//! `add_account_google` (a new account) or `sign_in_again` (an existing
//! one), which check the token before they keep it. A finished sign-in is
//! never attached to an account without that check (#1453).
//!
//! Verifiers, `state` and tokens stay in the core's memory; the apps only
//! hold an opaque sign-in id. Refresh tokens go to the platform's secure
//! storage only when attached to an account.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use mailcrane_core::oauth::{self as core, OAuthProvider, PendingAuth, TokenCache, Tokens};

/// A started sign-in is forgotten after this long.
const PENDING_FOR: Duration = Duration::from_secs(10 * 60);
/// How long a started sign-in counts as possibly holding its provider's grant
/// (#2440): while it does, a failed add or a removal at that provider
/// revokes nothing. A sign-in the user left open in the browser would
/// otherwise keep a failed add's token live for all of `PENDING_FOR`. Two
/// minutes covers approving a consent screen; a user who takes longer and
/// whose add fails in that window may find this sign-in ended by the revoke,
/// and signs in again. Trading and finished sign-ins count however old.
pub(crate) const PENDING_SHARED_FOR: Duration = Duration::from_secs(2 * 60);
/// A finished sign-in not attached to an account is forgotten after this long.
const FINISHED_FOR: Duration = Duration::from_secs(10 * 60);
const TIMEOUT: Duration = Duration::from_secs(30);
/// How long a sign-in waits for revocations at its provider still under way
/// before it trades its code (#2413 review): longer than one takes
/// (`OAUTH_TIMEOUT` for a dropped token, `REVOKE_LIMIT` for a removal's).
const REVOKES_SETTLE_FOR: Duration = Duration::from_secs(30);

/// A provider's OAuth settings, as the apps get them from the core's
/// provider list (M3-02, M3-03).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct OAuthProviderConfig {
    pub id: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub client_id: String,
    pub scopes: Vec<String>,
    pub redirect_uri: String,
    pub extra_auth_params: Vec<OAuthParam>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct OAuthParam {
    pub name: String,
    pub value: String,
}

/// What to open in the system browser.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct OAuthStart {
    pub url: String,
}

/// Why sign-in failed. Never carries a token or server text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum OAuthFailure {
    #[error("invalid provider")]
    InvalidProvider,
    /// No sign-in is waiting for this redirect (expired, or not ours).
    #[error("no matching sign-in")]
    NoSuchSignIn,
    /// The redirect didn't match the request: nothing was exchanged.
    #[error("the response didn't match the request")]
    StateMismatch,
    #[error("cancelled or refused")]
    Denied,
    #[error("sign in again")]
    ReauthRequired,
    #[error("network error")]
    Network,
    #[error("TLS error")]
    Tls,
    #[error("the provider refused")]
    Refused,
    #[error("secure storage error")]
    Storage,
}

impl From<core::OAuthError> for OAuthFailure {
    fn from(e: core::OAuthError) -> Self {
        use core::OAuthError as E;
        match e {
            E::InvalidProvider | E::Random => Self::InvalidProvider,
            E::StateMismatch | E::MalformedRedirect => Self::StateMismatch,
            E::Denied => Self::Denied,
            E::ReauthRequired => Self::ReauthRequired,
            E::Network => Self::Network,
            E::Tls => Self::Tls,
            E::Refused | E::Malformed => Self::Refused,
            // The sign-in screen says the same for both: a new sign-in can't save its token now.
            E::Storage | E::StorageLocked => Self::Storage,
        }
    }
}

impl TryFrom<OAuthProviderConfig> for OAuthProvider {
    type Error = OAuthFailure;
    fn try_from(c: OAuthProviderConfig) -> Result<Self, OAuthFailure> {
        let parse = |s: &str| url::Url::parse(s).map_err(|_| OAuthFailure::InvalidProvider);
        Ok(OAuthProvider {
            id: c.id,
            authorization_endpoint: parse(&c.authorization_endpoint)?,
            token_endpoint: parse(&c.token_endpoint)?,
            client_id: c.client_id,
            scopes: c.scopes,
            redirect_uri: c.redirect_uri,
            extra_auth_params: c
                .extra_auth_params
                .into_iter()
                .map(|p| (p.name, p.value))
                .collect(),
            // Removal revokes only through a provider Mailcrane knows
            // (`providers::by_id`, #1508), never through one an app passes.
            revocation_endpoint: None,
        })
    }
}

/// A finished sign-in waiting for an account.
struct Finished {
    tokens: Tokens,
    /// When it finished.
    at: Instant,
    /// The token endpoint that issued `tokens` (#2413 review).
    server: String,
    /// The id of the provider it signed in at: where its refresh token is
    /// revoked if no account keeps it (#2414), as `Revocation` finds it.
    provider: String,
}

#[derive(Default)]
struct Sessions {
    /// state → started sign-in
    pending: HashMap<String, (PendingAuth, Instant)>,
    /// sign-in id → tokens waiting for an account
    finished: HashMap<String, Finished>,
    /// Finished sign-ins no account kept within [`FINISHED_FOR`], waiting
    /// for [`revoke_expired`] (#2414), their access token wiped. Dropped
    /// unrevoked at twice [`FINISHED_FOR`] (#2482 review).
    expired: Vec<Finished>,
    /// sign-in id → adds and sign-ins again using it: see [`Using`].
    using: HashMap<String, usize>,
    /// token endpoint → sign-ins trading their code there, out of `pending`
    /// and not yet in `finished` (#2413 review): see [`Trading`].
    trading: HashMap<String, usize>,
    next: u64,
}

/// A sign-in counted as trading its code at a token endpoint, from before
/// it waits for revocations there until its tokens are in `finished` or it
/// has failed (#2413 review): a failed add's revoke in that window would
/// end the grant it is getting. Dropped on every path out, which undoes
/// the count; never while `sessions()` is held by the same thread.
struct Trading {
    server: String,
}

impl Trading {
    /// Counts a sign-in at `server`, in `s` (already locked).
    fn start(s: &mut Sessions, server: String) -> Self {
        let count = s.trading.entry(server.clone()).or_default();
        *count = count.saturating_add(1);
        Self { server }
    }
}

impl Drop for Trading {
    fn drop(&mut self) {
        let mut s = sessions();
        let last = s.trading.get_mut(&self.server).is_some_and(|count| {
            *count = count.saturating_sub(1);
            *count == 0
        });
        if last {
            s.trading.remove(&self.server);
        }
    }
}

fn sessions() -> MutexGuard<'static, Sessions> {
    static S: OnceLock<Mutex<Sessions>> = OnceLock::new();
    let mut s = S
        .get_or_init(|| Mutex::new(Sessions::default()))
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let now = Instant::now();
    s.pending
        .retain(|_, (_, at)| now.duration_since(*at) < PENDING_FOR);
    // Kept for their revoke, not dropped (#2414), and only the refresh token
    // is: the access token no account will use is wiped now (#2482 review).
    // Nothing is allocated while nothing expired.
    let Sessions {
        finished, expired, ..
    } = &mut *s;
    expired.extend(
        finished
            .extract_if(|_, f| now.duration_since(f.at) >= FINISHED_FOR)
            .map(|(_, mut f)| {
                use zeroize::Zeroize;
                f.tokens.access_token.zeroize();
                f
            }),
    );
    // Not kept for ever (#2482 review): no sweep came in time, or every one
    // found the grant possibly in use. Dropped unrevoked; `Tokens` wipes.
    let before = expired.len();
    expired.retain(|f| now.duration_since(f.at) < FINISHED_FOR.saturating_mul(2));
    if expired.len() < before {
        tracing::info!("unused sign-in's token not revoked: no sweep could revoke it in time");
    }
    s
}

/// An add or a sign-in again using the finished sign-in `sign_in_id`, from
/// its start until it returns (#2482 review): while another one uses it
/// too (a double tap), a refusal leaves the sign-in to that one, whose
/// attach would otherwise find it gone. Dropped on every path out, which
/// undoes the count; never while `sessions()` is held by the same thread.
pub(crate) struct Using {
    sign_in_id: String,
}

impl Using {
    /// The sign-in it counts.
    pub(crate) fn sign_in_id(&self) -> &str {
        &self.sign_in_id
    }
}

/// Counts an add or a sign-in again using `sign_in_id`: see [`Using`].
pub(crate) fn using(sign_in_id: &str) -> Using {
    let mut s = sessions();
    let count = s.using.entry(sign_in_id.to_owned()).or_default();
    *count = count.saturating_add(1);
    Using {
        sign_in_id: sign_in_id.to_owned(),
    }
}

impl Drop for Using {
    fn drop(&mut self) {
        let mut s = sessions();
        let last = s.using.get_mut(&self.sign_in_id).is_some_and(|count| {
            *count = count.saturating_sub(1);
            *count == 0
        });
        if last {
            s.using.remove(&self.sign_in_id);
        }
    }
}

/// The process-wide access-token cache (memory only).
pub(crate) fn token_cache() -> &'static TokenCache {
    // The core's, so sync and sending see the tokens a sign-in saved.
    core::token_cache()
}

/// Starts a sign-in with `provider`: returns the URL to open in the system
/// browser. `login_hint` pre-fills the account at the provider.
#[uniffi::export]
pub fn oauth_begin(
    provider: OAuthProviderConfig,
    login_hint: Option<String>,
) -> Result<OAuthStart, OAuthFailure> {
    let provider = OAuthProvider::try_from(provider)?;
    let (request, pending) = core::begin(&provider, login_hint.as_deref())?;
    sessions()
        .pending
        .insert(request.state.clone(), (pending, Instant::now()));
    Ok(OAuthStart {
        url: request.url.to_string(),
    })
}

/// Finishes a sign-in from the URL the browser redirected to. Returns an
/// opaque sign-in id for `add_account_google` (a new account) or
/// `sign_in_again` (an existing one); the tokens stay in the core.
#[uniffi::export(async_runtime = "tokio")]
pub async fn oauth_complete(redirect_url: String) -> Result<String, OAuthFailure> {
    complete_with(redirect_url, Vec::new()).await
}

pub(crate) async fn complete_with(
    redirect_url: String,
    extra_roots: Vec<Vec<u8>>,
) -> Result<String, OAuthFailure> {
    // Holds the code: wiped when dropped (#2239). uniffi lifts a String
    // argument by taking over its buffer, uncopied, so this is that buffer
    // (#2398).
    let redirect_url = zeroize::Zeroizing::new(redirect_url);
    crate::worker::on_worker_thread(move || async move {
        // Wipes the decoded code it walks past (#2239 review).
        let state = mailcrane_core::oauth::redirect_state(&redirect_url)
            .ok_or(OAuthFailure::StateMismatch)?;
        // Checked in place first (#2504): a redirect with our `state` that
        // `complete` would refuse anyway (another redirect URI, no code)
        // leaves the sign-in for the real redirect. One that passes is
        // taken out, so a replayed redirect finds nothing, and counted as
        // trading its code under the same lock, so the shared-grant guard
        // sees it at every moment until it is in `finished`. A refusal from
        // the provider (the user said no) ends the sign-in, with no trade.
        let (pending, _trading) = {
            let mut s = sessions();
            let (pending, _) = s.pending.get(&state).ok_or(OAuthFailure::NoSuchSignIn)?;
            match core::check_redirect(pending, &redirect_url) {
                Ok(()) => {}
                Err(core::OAuthError::Denied) => {
                    s.pending.remove(&state);
                    return Err(OAuthFailure::Denied);
                }
                Err(e) => return Err(e.into()),
            }
            let pending = s
                .pending
                .remove(&state)
                .map(|(p, _)| p)
                .ok_or(OAuthFailure::NoSuchSignIn)?;
            let server = pending.provider.token_endpoint.as_str().to_owned();
            let trading = Trading::start(&mut s, server);
            (pending, trading)
        };
        // Google ends the whole grant when any of its refresh tokens is
        // revoked (#2413 review): a revoke at this provider still under
        // way (a failed add's, a removal's) would end the token this
        // trade gets if it landed after it. So the code is traded once
        // they have landed or given up.
        if !core::revocations_settled(&pending.provider, REVOKES_SETTLE_FOR).await {
            tracing::info!("a revocation is still under way; signing in all the same");
        }
        let tokens = core::complete(&pending, &redirect_url, &extra_roots, TIMEOUT).await?;
        let finished = Finished {
            tokens,
            at: Instant::now(),
            server: pending.provider.token_endpoint.as_str().to_owned(),
            provider: pending.provider.id.clone(),
        };
        let mut s = sessions();
        s.next = s.next.wrapping_add(1);
        let id = format!("signin-{}", s.next);
        s.finished.insert(id.clone(), finished);
        // Let go before `_trading` drops, which takes the lock again.
        drop(s);
        Ok(id)
    })
    .await
    .unwrap_or(Err(OAuthFailure::Network))
}

/// Keeps a finished sign-in's tokens for `account_id` in the database named
/// by its `Store::cache_scope`: the refresh token in secure storage, the
/// access token in memory. The sign-in id is then used up. Not exported
/// (#1453): only `add_account_google` and `sign_in_again` call it, after
/// they check the token logs in to the account. Waits for a refresh of the
/// account that is out, so a refusal of the old token can't delete the new
/// one (#1826). For an account whose removal finished meanwhile, the new
/// refresh token is revoked at the provider stored for it, `provider_id`,
/// as `how` finds it (#2393): never the app's provider settings, which have
/// no revocation endpoint (#1508). Not waited for. Nothing is revoked while
/// `stored_in_use` says another stored account may use the grant, or while
/// another sign-in at the same provider is under way ([`sign_in_waiting`], #2413
/// review, #2425): see [`TokenCache::save_signed_in`]. Returns the refresh
/// token it stored, if the sign-in brought one (#2420): what a caller that
/// finds the account gone afterwards revokes, never a value read back from
/// the store, which a removal or another write may have changed. Wiped when
/// dropped.
pub(crate) async fn attach_with(
    secrets: &dyn mailcrane_core::secrets::SecretStore,
    scope: &str,
    sign_in_id: &str,
    account_id: i64,
    provider_id: &str,
    how: &crate::account::Revocation,
    stored_in_use: &(dyn Fn() -> bool + Sync),
) -> Result<Option<zeroize::Zeroizing<String>>, OAuthFailure> {
    let finished = sessions()
        .finished
        .remove(sign_in_id)
        .ok_or(OAuthFailure::NoSuchSignIn)?;
    // Copied before the save, into a buffer wiped on every path out, a
    // cancelled await included (#2224).
    let refresh = finished
        .tokens
        .refresh_token
        .clone()
        .map(zeroize::Zeroizing::new);
    let provider = (how.provider)(provider_id);
    let in_use = || sign_ins_waiting_at(&finished.server) || stored_in_use();
    let saved = token_cache()
        .save_signed_in(
            secrets,
            scope,
            account_id,
            &finished.tokens,
            now(),
            mailcrane_core::account::stored::OAUTH_TIMEOUT,
            provider.as_ref(),
            &how.extra_roots,
            &in_use,
        )
        .await;
    // A write that failed drops the sign-in's token, live when another
    // sign-in at the provider waits (the cache can't tell the sweep): kept
    // for a later one to revoke, as a removal's is (#2525). Not when a
    // stored account may hold the grant: nothing would revoke it then.
    if let (Err(e), Some(refresh), Some(provider)) = (&saved, &refresh, &provider) {
        if !matches!(e, core::OAuthError::Network)
            && provider.revocation_endpoint.is_some()
            && sign_ins_waiting_at(&finished.server)
            && !stored_in_use()
        {
            defer_revoke(
                provider,
                provider_id,
                &[mailcrane_core::secrets::Secret::from_string(
                    refresh.to_string(),
                )],
            );
        }
    }
    if let Err(core::OAuthError::Network) = saved {
        // The refresh it waited for never ended: the sign-in can be used
        // again, rather than done again in the browser.
        sessions().finished.insert(sign_in_id.to_owned(), finished);
    }
    saved?;
    Ok(refresh)
}

/// How a refresh token no account keeps is dealt with, by where its
/// provider is found.
enum Unattached {
    /// At a provider `how` knows that issued it and has a revocation endpoint.
    Revoke(Box<OAuthProvider>),
    /// Its provider has no revocation endpoint, or it has no refresh token:
    /// nothing to send.
    Nothing,
    /// `how` doesn't know its provider, or knows another one under its id.
    Unknown,
}

fn unattached(finished: &Finished, how: &crate::account::Revocation) -> Unattached {
    if finished.tokens.refresh_token.is_none() {
        return Unattached::Nothing;
    }
    // Only the provider that issued it: one found under the same id with
    // another token endpoint is not.
    match (how.provider)(&finished.provider)
        .filter(|p| p.token_endpoint.as_str() == finished.server)
    {
        Some(p) if p.revocation_endpoint.is_some() => Unattached::Revoke(Box::new(p)),
        Some(_) => Unattached::Nothing,
        None => Unattached::Unknown,
    }
}

/// Revokes the refresh tokens of finished sign-ins no account will keep
/// (#2414), one thread per provider, each token in turn (RFC 7009, best
/// effort, as `revoke_later` does). Nothing is revoked at a provider while
/// the grant may be in use (#2425, #2428): `stored_in_use` says a stored
/// account signs in at that provider id (each id checked on its own, even
/// at a shared token endpoint, #2482 self-review), or a sign-in there is
/// under way ([`sign_in_waiting`]). Counted as under way from before that
/// check. What is skipped is put back with the expired sign-ins when
/// `keep_skipped`, for a later sweep once the grant is free (or the
/// database reads again), within the cap `sessions` keeps; otherwise it is
/// dropped unrevoked (no caller passes false now, #2525). The sessions are never locked across a revoke.
/// Returns the revoking threads: only tests wait for them.
fn revoke_unattached(
    entries: Vec<Finished>,
    how: &crate::account::Revocation,
    stored_in_use: &dyn Fn(&str) -> bool,
    keep_skipped: bool,
) -> Vec<std::thread::JoinHandle<()>> {
    // (server, provider id) → its provider and the sign-ins to revoke there
    let mut by_provider: HashMap<(String, String), (OAuthProvider, Vec<Finished>)> = HashMap::new();
    for finished in entries {
        let Unattached::Revoke(provider) = unattached(&finished, how) else {
            tracing::info!("unused sign-in's token not revoked: no endpoint");
            continue;
        };
        by_provider
            .entry((finished.server.clone(), finished.provider.clone()))
            .or_insert_with(|| (*provider, Vec::new()))
            .1
            .push(finished);
    }
    let mut threads = Vec::new();
    for ((server, provider_id), (provider, group)) in by_provider {
        let revoking = core::Revoking::start(&provider);
        if stored_in_use(&provider_id) || sign_ins_waiting_at(&server) {
            tracing::info!("unused sign-in's token not revoked: grant may be in use");
            if keep_skipped {
                sessions().expired.extend(group);
            }
            continue;
        }
        // Moved out, not copied: `Tokens` wipes what is left.
        let tokens = group
            .into_iter()
            .filter_map(|mut f| f.tokens.refresh_token.take())
            .map(mailcrane_core::secrets::Secret::from_string)
            .collect();
        threads.extend(crate::account::revoke_later(
            None,
            provider,
            tokens,
            how,
            Some(revoking),
        ));
    }
    threads
}

/// Drops the finished sign-in `sign_in_id`, which an add or a sign-in again
/// refused for good (#2414): no account will keep it. When `revoke`, its
/// refresh token is revoked as [`revoke_unattached`] does it; otherwise it is
/// only wiped. A sign-in already used or dropped: nothing. `using` is the
/// caller's own count: while another add or sign-in again uses the same
/// sign-in, it is left to that one (#2482 review), which keeps it or drops
/// it in turn; one that both refuse at once waits for [`revoke_expired`].
pub(crate) fn discard_finished(
    using: &Using,
    revoke: bool,
    how: &crate::account::Revocation,
    stored_in_use: &dyn Fn(&str) -> bool,
) -> Vec<std::thread::JoinHandle<()>> {
    let sign_in_id = using.sign_in_id.as_str();
    let finished = {
        let mut s = sessions();
        if s.using.get(sign_in_id).is_some_and(|count| *count > 1) {
            tracing::info!("refused sign-in kept: another add is using it");
            return Vec::new();
        }
        s.finished.remove(sign_in_id)
    };
    let Some(finished) = finished else {
        return Vec::new();
    };
    if !revoke {
        tracing::info!("refused sign-in's token not revoked: grant may be in use");
        return Vec::new();
    }
    // A skipped token is kept for a later sweep, as an expired one is: a
    // sign-in at the same provider may be waiting now and be gone then (#2525).
    revoke_unattached(vec![finished], how, stored_in_use, true)
}

/// Revokes the refresh tokens of finished sign-ins no account kept within
/// [`FINISHED_FOR`] (#2414), as [`revoke_unattached`] does it. There is no
/// timer: this runs at the next add, sign-in again or removal, the calls
/// that know the database `stored_in_use` reads (#2428); `oauth_begin` and
/// `oauth_complete` don't. If the process ends first, nothing is revoked.
/// An entry whose provider `how` doesn't know, or at whose server a sign-in
/// is under way (the caller's own, as often as not: it may hold the same
/// grant, #2482 review), is kept for a later call, up to twice
/// [`FINISHED_FOR`] in all, then dropped unrevoked (`sessions`). Adds and
/// sign-ins again sweep once their own sign-in has left `finished`.
pub(crate) fn revoke_expired(
    how: &crate::account::Revocation,
    stored_in_use: &dyn Fn(&str) -> bool,
) -> Vec<std::thread::JoinHandle<()>> {
    // Sorted and taken out under one lock, so a sweep that doesn't know an
    // entry's provider never hides it from one that does. `how.provider` is
    // a lookup (`providers::by_id`): no lock of its own, no I/O.
    let now = Instant::now();
    let ours: Vec<Finished> = {
        let mut s = sessions();
        if s.expired.is_empty() {
            return Vec::new();
        }
        let waiting: std::collections::HashSet<String> = s
            .expired
            .iter()
            .filter(|f| waiting_in(&s, &f.server, now))
            .map(|f| f.server.clone())
            .collect();
        // Nothing to send: dropped. Unknown or waiting: kept.
        s.expired
            .retain(|f| !matches!(unattached(f, how), Unattached::Nothing));
        s.expired
            .extract_if(.., |f| {
                matches!(unattached(f, how), Unattached::Revoke(_)) && !waiting.contains(&f.server)
            })
            .collect()
    };
    revoke_unattached(ours, how, stored_in_use, true)
}

/// Keeps the refresh `tokens` of an account removed while a sign-in at its
/// provider waited (#2525), for [`revoke_expired`] to revoke once nothing
/// waits there: the removal revoked nothing then, as that sign-in may hold
/// the same grant (#2437), and nothing else would revoke them. They are
/// kept as unused sign-ins are, in memory only (`Tokens` wipes them when
/// dropped, and nothing is written to disk), and dropped unrevoked at twice
/// [`FINISHED_FOR`] if no sweep can revoke them, or whenever a stored
/// account holds the grant by then (`revoke_unattached`). If the process
/// ends first, nothing is revoked, as for those. A token already kept is
/// not kept twice.
pub(crate) fn defer_revoke(
    provider: &OAuthProvider,
    provider_id: &str,
    tokens: &[mailcrane_core::secrets::Secret],
) {
    let mut s = sessions();
    for token in tokens {
        let Ok(refresh) = std::str::from_utf8(token.expose()) else {
            continue;
        };
        // At this provider only: a token string is unique per provider.
        let server = provider.token_endpoint.as_str();
        if s.expired
            .iter()
            .any(|f| f.server == server && f.tokens.refresh_token.as_deref() == Some(refresh))
        {
            continue;
        }
        s.expired.push(Finished {
            tokens: Tokens {
                access_token: String::new(),
                expires_in: None,
                refresh_token: Some(refresh.to_owned()),
            },
            at: Instant::now(),
            server: server.to_owned(),
            provider: provider_id.to_owned(),
        });
    }
}

/// Whether a sign-in at `provider` is under way (#2413 review): started and
/// not yet back from the browser (the user may already have approved it),
/// trading its code, or finished and waiting for its account. It may be the
/// same user's, holding the same grant.
pub(crate) fn sign_in_waiting(provider: &mailcrane_core::oauth::OAuthProvider) -> bool {
    sign_ins_waiting_at(provider.token_endpoint.as_str())
}

/// [`sign_in_waiting`] for the token endpoint `server`. A started sign-in
/// counts only for its first [`PENDING_SHARED_FOR`] (#2440).
fn sign_ins_waiting_at(server: &str) -> bool {
    waiting_in(&sessions(), server, Instant::now())
}

/// [`sign_ins_waiting_at`] in `s`, already locked.
fn waiting_in(s: &Sessions, server: &str, now: Instant) -> bool {
    s.trading.contains_key(server)
        || s.finished.values().any(|f| f.server == server)
        || s.pending.values().any(|(p, at)| {
            p.provider.token_endpoint.as_str() == server
                && now.duration_since(*at) < PENDING_SHARED_FOR
        })
}

/// Makes the started sign-in with `state` `by` older, as if it had been
/// started that long ago (#2440): tests don't sleep. Only that one: other
/// tests' sign-ins share the map.
#[cfg(test)]
pub(crate) fn backdate_pending(state: &str, by: Duration) {
    let mut s = sessions();
    let (_, at) = s.pending.get_mut(state).expect("a started sign-in");
    *at = at.checked_sub(by).expect("an instant that old");
}

/// Makes the finished sign-in `sign_in_id` older than [`FINISHED_FOR`], as
/// if no account had kept it in time (#2414): tests don't sleep.
#[cfg(test)]
pub(crate) fn backdate_finished(sign_in_id: &str) {
    let mut s = sessions();
    let f = s.finished.get_mut(sign_in_id).expect("a finished sign-in");
    f.at =
        f.at.checked_sub(FINISHED_FOR + Duration::from_secs(1))
            .expect("an instant that old");
}

/// Whether a finished sign-in brought a refresh token: without one, an
/// account signed in again would need it again within the hour (#740 review).
pub(crate) fn finished_has_refresh_token(sign_in_id: &str) -> bool {
    sessions()
        .finished
        .get(sign_in_id)
        .is_some_and(|f| f.tokens.refresh_token.is_some())
}

/// The access token of a finished sign-in, still waiting for an account.
/// The copy is wiped when it's dropped, early returns and a cancelled await
/// included, as `Tokens` wipes its own (#2224).
pub(crate) fn finished_access_token(sign_in_id: &str) -> Option<zeroize::Zeroizing<String>> {
    sessions()
        .finished
        .get(sign_in_id)
        .map(|f| zeroize::Zeroizing::new(f.tokens.access_token.clone()))
}

/// The Google provider's settings (M3-02), for `oauth_begin`.
#[uniffi::export]
pub fn google_oauth_provider() -> Result<OAuthProviderConfig, OAuthFailure> {
    let p = mailcrane_core::oauth::providers::google::provider()
        .ok_or(OAuthFailure::InvalidProvider)?;
    Ok(OAuthProviderConfig {
        id: p.id,
        authorization_endpoint: p.authorization_endpoint.to_string(),
        token_endpoint: p.token_endpoint.to_string(),
        client_id: p.client_id,
        scopes: p.scopes,
        redirect_uri: p.redirect_uri,
        extra_auth_params: p
            .extra_auth_params
            .into_iter()
            .map(|(name, value)| OAuthParam { name, value })
            .collect(),
    })
}

/// Whether setup should offer "Sign in with Google" first for `email`: a
/// gmail.com or googlemail.com address. Google Workspace accounts can use
/// it too.
#[uniffi::export]
pub fn is_gmail_address(email: String) -> bool {
    mailcrane_core::oauth::providers::google::is_gmail_address(&email)
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailcrane_core::secrets::SecretKey;
    use mailcrane_testkit::{FakeTokenEndpoint, MemorySecretStore};

    fn config(server: &FakeTokenEndpoint) -> OAuthProviderConfig {
        OAuthProviderConfig {
            id: "test".into(),
            authorization_endpoint: "https://auth.example.org/authorize".into(),
            token_endpoint: server.token_url(),
            client_id: "client-1".into(),
            scopes: vec!["mail".into()],
            redirect_uri: "app.mailcrane:/oauth2redirect".into(),
            extra_auth_params: vec![],
        }
    }

    #[tokio::test]
    async fn begin_complete_attach_through_the_ffi() {
        let server = FakeTokenEndpoint::start().await.expect("server");
        let start = oauth_begin(config(&server), Some("ana@example.org".into())).expect("begin");
        let url = url::Url::parse(&start.url).expect("url");
        let q: HashMap<String, String> = url.query_pairs().into_owned().collect();
        let code = server.authorize(
            &q["code_challenge"],
            "app.mailcrane:/oauth2redirect",
            "client-1",
        );
        let redirect = format!(
            "app.mailcrane:/oauth2redirect?code={code}&state={}",
            q["state"]
        );
        let roots = vec![server.root_cert_der().to_vec()];

        let id = complete_with(redirect.clone(), roots.clone())
            .await
            .expect("complete");
        // The same redirect again finds no sign-in (state is single use).
        assert_eq!(
            complete_with(redirect, roots).await,
            Err(OAuthFailure::NoSuchSignIn)
        );

        let secrets = MemorySecretStore::new();
        let how = crate::account::Revocation::default();
        attach_with(&secrets, "file:test.db", &id, 42, "google", &how, &|| false)
            .await
            .expect("attach");
        assert_eq!(
            secrets.keys(),
            vec![SecretKey::oauth_refresh_token(42).as_str().to_owned()]
        );
        assert_eq!(
            attach_with(&secrets, "file:test.db", &id, 42, "google", &how, &|| false).await,
            Err(OAuthFailure::NoSuchSignIn)
        );
    }

    #[tokio::test]
    async fn finished_access_token_is_wiped_on_drop() {
        // #2224: the copy handed to the add-account and sign-in-again flows
        // is `Zeroizing`, so it's wiped when dropped like `Tokens` itself.
        // The wipe is zeroize's; this pins the type (it didn't compile on a
        // plain `String`) and that the token is the one the server issued.
        let server = FakeTokenEndpoint::start().await.expect("server");
        let start = oauth_begin(config(&server), None).expect("begin");
        let url = url::Url::parse(&start.url).expect("url");
        let q: HashMap<String, String> = url.query_pairs().into_owned().collect();
        let code = server.authorize(
            &q["code_challenge"],
            "app.mailcrane:/oauth2redirect",
            "client-1",
        );
        let redirect = format!(
            "app.mailcrane:/oauth2redirect?code={code}&state={}",
            q["state"]
        );
        let id = complete_with(redirect, vec![server.root_cert_der().to_vec()])
            .await
            .expect("complete");

        let token: Option<zeroize::Zeroizing<String>> = finished_access_token(&id);
        let token = token.expect("a finished sign-in has a token");
        assert!(!token.is_empty());
        // Asked again, a fresh copy: the first one's drop didn't take the
        // sign-in's own token with it.
        drop(token);
        assert!(finished_access_token(&id).is_some());
        assert!(finished_access_token("no-such-sign-in").is_none());
    }

    /// #2504: a redirect that carries the right `state` but is refused
    /// before the exchange (another authority, another path, no code)
    /// leaves the started sign-in in place, so the real redirect that comes
    /// after it still trades its code. One that is used still ends it.
    #[tokio::test]
    async fn a_refused_redirect_with_our_state_leaves_the_sign_in() {
        let server = FakeTokenEndpoint::start().await.expect("server");
        let start = oauth_begin(config(&server), None).expect("begin");
        let url = url::Url::parse(&start.url).expect("url");
        let q: HashMap<String, String> = url.query_pairs().into_owned().collect();
        let code = server.authorize(
            &q["code_challenge"],
            "app.mailcrane:/oauth2redirect",
            "client-1",
        );
        let state = &q["state"];
        let roots = vec![server.root_cert_der().to_vec()];
        for refused in [
            format!("app.mailcrane://evil.example.org/oauth2redirect?code={code}&state={state}"),
            format!("app.mailcrane://x@/oauth2redirect?code={code}&state={state}"),
            format!("https://evil.example.org/oauth2redirect?code={code}&state={state}"),
            format!("app.mailcrane:/other?code={code}&state={state}"),
            format!("app.mailcrane:/oauth2redirect?state={state}"),
            format!("app.mailcrane:/oauth2redirect?code=&state={state}"),
        ] {
            assert_eq!(
                complete_with(refused.clone(), roots.clone()).await,
                Err(OAuthFailure::StateMismatch),
                "{refused}"
            );
        }
        assert_eq!(
            server.grants(),
            Vec::<String>::new(),
            "nothing was exchanged"
        );

        let real = format!("app.mailcrane:/oauth2redirect?code={code}&state={state}");
        let id = complete_with(real.clone(), roots.clone())
            .await
            .expect("the real redirect still signs in");
        assert!(finished_access_token(&id).is_some());
        // Used: the same redirect again finds nothing.
        assert_eq!(
            complete_with(real, roots).await,
            Err(OAuthFailure::NoSuchSignIn)
        );
    }

    /// #2504: a refusal from the provider (the user said no) passes the
    /// redirect check, so it ends the sign-in, as before.
    #[tokio::test]
    async fn a_denied_redirect_ends_the_sign_in() {
        let server = FakeTokenEndpoint::start().await.expect("server");
        let start = oauth_begin(config(&server), None).expect("begin");
        let url = url::Url::parse(&start.url).expect("url");
        let q: HashMap<String, String> = url.query_pairs().into_owned().collect();
        let denied = format!(
            "app.mailcrane:/oauth2redirect?error=access_denied&state={}",
            q["state"]
        );
        assert_eq!(
            complete_with(denied.clone(), vec![]).await,
            Err(OAuthFailure::Denied)
        );
        assert_eq!(
            complete_with(denied, vec![]).await,
            Err(OAuthFailure::NoSuchSignIn)
        );
    }

    #[tokio::test]
    async fn a_forged_redirect_is_refused() {
        let server = FakeTokenEndpoint::start().await.expect("server");
        oauth_begin(config(&server), None).expect("begin");
        let forged = "app.mailcrane:/oauth2redirect?code=x&state=someone-elses".to_string();
        assert_eq!(
            complete_with(forged, vec![]).await,
            Err(OAuthFailure::NoSuchSignIn)
        );
        assert_eq!(
            server.grants(),
            Vec::<String>::new(),
            "nothing was exchanged"
        );
    }
}
