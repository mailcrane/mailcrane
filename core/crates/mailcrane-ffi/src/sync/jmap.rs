//! JMAP accounts in the sync engine (M3-04): the same calls as IMAP, run by
//! `JmapSyncer` instead of an IMAP session.

use super::*;
use mailcrane_core::sync::JmapSyncer;
use mailcrane_jmap::{Auth, ClientConfig};
use mailcrane_store::Protocol;

/// Whether a JMAP job takes the account's writer lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JmapAccess {
    /// Syncs and other work that writes many rows: one writer at a time.
    Writer,
    /// Opening a message (#472): writes only that body, beside a sync.
    Open,
    /// Looking for a moved message on the side of an open (#979): as `Open`,
    /// but a failure isn't reported to the app (#1107 review).
    Lookup,
}

impl SyncEngine {
    /// Runs `job` for a JMAP account under its writer lock and threads what
    /// it stored; `None` if the account speaks IMAP (the caller then does the
    /// IMAP work). The protocol is read here, a short database read; the
    /// JMAP work runs on a thread with a stack this crate sets (#462), never
    /// on the caller's.
    pub(crate) fn run_jmap<T: Send>(
        &self,
        account: AccountId,
        job: impl for<'a> FnOnce(&'a mut JmapSyncer<'_>) -> SyncFuture<'a, T> + Send,
    ) -> Option<Result<T, SyncFailure>> {
        self.run_jmap_as(account, JmapAccess::Writer, job)
    }

    /// [`Self::run_jmap`] for opening a message (#472): no writer lock, so it
    /// never waits for the account's sync, and no threading pass, since it
    /// adds no rows. The job's only writes are the opened body's own.
    pub(crate) fn run_jmap_open<T: Send>(
        &self,
        account: AccountId,
        job: impl for<'a> FnOnce(&'a mut JmapSyncer<'_>) -> SyncFuture<'a, T> + Send,
    ) -> Option<Result<T, SyncFailure>> {
        self.run_jmap_as(account, JmapAccess::Open, job)
    }

    /// [`Self::run_jmap_open`] whose failures the app isn't told about.
    pub(crate) fn run_jmap_lookup<T: Send>(
        &self,
        account: AccountId,
        job: impl for<'a> FnOnce(&'a mut JmapSyncer<'_>) -> SyncFuture<'a, T> + Send,
    ) -> Option<Result<T, SyncFailure>> {
        self.run_jmap_as(account, JmapAccess::Lookup, job)
    }

    fn run_jmap_as<T: Send>(
        &self,
        account: AccountId,
        access: JmapAccess,
        job: impl for<'a> FnOnce(&'a mut JmapSyncer<'_>) -> SyncFuture<'a, T> + Send,
    ) -> Option<Result<T, SyncFailure>> {
        let session_url = {
            let store = match self.open_store() {
                Ok(store) => store,
                Err(e) => return Some(Err(e)),
            };
            match store.account_protocol(account) {
                Ok(Some(Protocol::Jmap { session_url })) => session_url,
                Ok(_) => return None,
                Err(_) => return Some(Err(failed(events::SyncErrorKind::Storage))),
            }
        };
        Some(self.account_job(account, || {
            let store = self.open_store()?;
            self.jmap_inner(&store, account, &session_url, access, job)
        }))
    }

    fn jmap_inner<T>(
        &self,
        store: &Store,
        account: AccountId,
        session_url: &str,
        access: JmapAccess,
        job: impl for<'a> FnOnce(&'a mut JmapSyncer<'_>) -> SyncFuture<'a, T>,
    ) -> Result<T, SyncFailure> {
        let lock = self.account_lock(account);
        let _guard = (access == JmapAccess::Writer).then(|| lock.lock());
        let report = |kind| {
            if access == JmapAccess::Lookup {
                failed(kind)
            } else {
                self.report(account, kind)
            }
        };
        let auth = jmap_auth(store, account).map_err(report)?;
        let mut config = ClientConfig::default();
        if let Some(der) = self.extra_root_cert() {
            config.extra_roots.push(der);
        }
        let listener = ListenerAdapter(self.listener.clone());
        let runtime = runtime().map_err(report)?;
        runtime.block_on(async {
            let mut syncer = JmapSyncer::connect(
                store,
                &listener,
                account,
                session_url,
                auth,
                config,
                self.config,
            )
            .await
            .map_err(|e| {
                let kind = e.kind();
                if access != JmapAccess::Lookup {
                    record_rejection(store, account, kind);
                }
                report(kind)
            })?;
            let result = job(&mut syncer).await;
            drop(syncer);
            // New rows join their conversations (M4-02), as after IMAP syncs,
            // announced once threaded (#745).
            if result.is_ok() && access == JmapAccess::Writer {
                mailcrane_core::threading::assign_new_and_announce(store, account, &listener);
            }
            result.map_err(|e| {
                if access != JmapAccess::Lookup {
                    record_rejection(store, account, e.kind());
                }
                SyncFailure::from(e)
            })
        })
    }

    /// The account a folder belongs to.
    pub(crate) fn folder_account(&self, folder: FolderId) -> Result<AccountId, SyncFailure> {
        Ok(self
            .open_store()?
            .get_folder(folder)
            .map_err(|_| failed(events::SyncErrorKind::Storage))?
            .ok_or_else(|| failed(events::SyncErrorKind::NotFound))?
            .details
            .account_id)
    }

    /// Whether the account speaks JMAP.
    pub(super) fn is_jmap(&self, account: AccountId) -> bool {
        self.open_store()
            .ok()
            .and_then(|s| s.account_protocol(account).ok().flatten())
            .is_some_and(|p| matches!(p, Protocol::Jmap { .. }))
    }
}

/// HTTP Basic with the account's username and its password (an app
/// password at most providers) from secure storage. `SignInAgain`, with no
/// secret read, while the server's rejection of that password stands
/// (#1814): every JMAP request starts here, and resending a rejected
/// password can get the account locked or the IP blocked, as #766 found
/// for IMAP. Sending's flag counts too: a JMAP account sends with the same
/// password (`compose::send_settings`), so a send's 401 is the same
/// rejection.
pub(crate) fn jmap_auth(store: &Store, account: AccountId) -> Result<Auth, events::SyncErrorKind> {
    let row = store
        .get_account(account)
        .map_err(|_| events::SyncErrorKind::Storage)?
        .ok_or(events::SyncErrorKind::NotFound)?;
    for scope in JMAP_PASSWORD_SCOPES {
        if store
            .needs_sign_in_for(account, scope)
            .map_err(|_| events::SyncErrorKind::Storage)?
        {
            return Err(events::SyncErrorKind::SignInAgain);
        }
    }
    let password = crate::secrets::secret_store()
        .and_then(|s| s.get(&SecretKey::account_password(account.0)))
        .map_err(|_| events::SyncErrorKind::Auth)?
        .ok_or(events::SyncErrorKind::Auth)?;
    let password = std::str::from_utf8(password.expose())
        .map_err(|_| events::SyncErrorKind::Auth)?
        .to_owned();
    Ok(Auth::Basic {
        username: row.details.username,
        password,
    })
}

/// The sign-in scopes a JMAP account's one password serves: syncing and
/// sending (`compose::send_settings` checks the second).
const JMAP_PASSWORD_SCOPES: [mailcrane_store::SignInScope; 2] = [
    mailcrane_store::SignInScope::Receiving,
    mailcrane_store::SignInScope::Sending,
];

/// Records that the JMAP server rejected the account's password (HTTP 401,
/// RFC 9110 §15.5.2), so neither [`jmap_auth`] nor a send uses it again
/// until the user signs in (#1814), as the IMAP paths do (#766). Other
/// failures change nothing.
pub(crate) fn record_rejection(store: &Store, account: AccountId, kind: events::SyncErrorKind) {
    if kind == events::SyncErrorKind::SignInAgain {
        for scope in JMAP_PASSWORD_SCOPES {
            stored::record_sign_out(store, account, scope);
        }
    }
}
