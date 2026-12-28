//! JMAP accounts in the sync engine (M3-04): the same calls as IMAP, run by
//! `JmapSyncer` instead of an IMAP session.

use super::*;
use mailcrane_core::sync::JmapSyncer;
use mailcrane_jmap::{Auth, ClientConfig};
use mailcrane_store::Protocol;

/// What of a JMAP call gives up on silence (#2340, #2386).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bound {
    /// Nothing: it waits for the lock and runs without a limit.
    Unbounded,
    /// Only its wait for the write lock.
    LockWait,
    /// The wait for the lock, and the job, which a silent server ends.
    Whole,
}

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

/// A JMAP job's future whose error is the job's own (#3218): an import's
/// stop, a folder change's failure, which carry more than its kind.
pub(crate) type JobFuture<'a, T, E> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<T, E>> + 'a>>;

/// A JMAP job's own error, as [`SyncEngine::run_jmap_user_job`] reads it.
pub(crate) trait JobError {
    /// Whether it is the server's rejection of the password: a JMAP 401
    /// (`SignInAgain`), which [`record_rejection`] records.
    fn rejects_password(&self) -> bool;
}

impl JobError for CoreSyncError {
    fn rejects_password(&self) -> bool {
        self.kind() == events::SyncErrorKind::SignInAgain
    }
}

/// How a JMAP job ended in its own error.
pub(crate) struct JobStop<E> {
    /// The job's error, as it returned it.
    pub(crate) error: E,
    /// For a rejected password, the kind to report: `SignInAgain` once the
    /// sign-out is recorded, or [`stored::REPLACED_CREDENTIAL`] when the
    /// password was replaced since it was read (#1820). `None` for any
    /// other error, which keeps its own kind.
    pub(crate) rejection: Option<events::SyncErrorKind>,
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
        self.run_jmap_as(account, JmapAccess::Writer, Bound::Unbounded, job)
    }

    /// [`Self::run_jmap`] for a call the user waits for behind the write
    /// lock (#2386): it gives up, with `Timeout`, once the lock's holder has
    /// been silent for the pool's open limit. After the lock is taken the job
    /// runs as under `run_jmap`, with no silence limit of its own.
    pub(crate) fn run_jmap_user<T: Send>(
        &self,
        account: AccountId,
        job: impl for<'a> FnOnce(&'a mut JmapSyncer<'_>) -> SyncFuture<'a, T> + Send,
    ) -> Option<Result<T, SyncFailure>> {
        self.run_jmap_as(account, JmapAccess::Writer, Bound::LockWait, job)
    }

    /// [`Self::run_jmap_user`] for a job with an error of its own (an
    /// import's stop, a folder change's failure, #3218), handed back whole
    /// in the inner `Err`. A rejected password in it is recorded, and the
    /// app told to sign in, as for any other JMAP call: only here, where
    /// the epoch was read before the password (#1820).
    pub(crate) fn run_jmap_user_job<T: Send, E: JobError + Send>(
        &self,
        account: AccountId,
        job: impl for<'a> FnOnce(&'a mut JmapSyncer<'_>) -> JobFuture<'a, T, E> + Send,
    ) -> Option<Result<Result<T, JobStop<E>>, SyncFailure>> {
        let ran = self.run_job_as(account, JmapAccess::Writer, Bound::LockWait, job);
        if let Some(Ok(Err(JobStop {
            rejection: Some(events::SyncErrorKind::SignInAgain),
            ..
        }))) = &ran
        {
            // The job's own error isn't reported by the job: the syncer's
            // sync calls report theirs, an import's upload doesn't.
            let _ = self.report(account, events::SyncErrorKind::SignInAgain);
        }
        ran
    }

    /// [`Self::run_jmap`] for a call the user waits for, server search
    /// (#2340): it gives up on a server silent for the pool's open limit.
    pub(crate) fn run_jmap_within<T: Send>(
        &self,
        account: AccountId,
        job: impl for<'a> FnOnce(&'a mut JmapSyncer<'_>) -> SyncFuture<'a, T> + Send,
    ) -> Option<Result<T, SyncFailure>> {
        self.run_jmap_as(account, JmapAccess::Writer, Bound::Whole, job)
    }

    /// [`Self::run_jmap`] for opening a message (#472): no writer lock, so it
    /// never waits for the account's sync, and no threading pass, since it
    /// adds no rows. The job's only writes are the opened body's own.
    pub(crate) fn run_jmap_open<T: Send>(
        &self,
        account: AccountId,
        job: impl for<'a> FnOnce(&'a mut JmapSyncer<'_>) -> SyncFuture<'a, T> + Send,
    ) -> Option<Result<T, SyncFailure>> {
        self.run_jmap_as(account, JmapAccess::Open, Bound::Whole, job)
    }

    /// [`Self::run_jmap_open`] whose failures the app isn't told about.
    pub(crate) fn run_jmap_lookup<T: Send>(
        &self,
        account: AccountId,
        job: impl for<'a> FnOnce(&'a mut JmapSyncer<'_>) -> SyncFuture<'a, T> + Send,
    ) -> Option<Result<T, SyncFailure>> {
        self.run_jmap_as(account, JmapAccess::Lookup, Bound::Unbounded, job)
    }

    fn run_jmap_as<T: Send>(
        &self,
        account: AccountId,
        access: JmapAccess,
        bounded: Bound,
        job: impl for<'a> FnOnce(&'a mut JmapSyncer<'_>) -> SyncFuture<'a, T> + Send,
    ) -> Option<Result<T, SyncFailure>> {
        self.run_job_as(account, access, bounded, job).map(|ran| {
            ran?.map_err(|stop| failed(stop.rejection.unwrap_or_else(|| stop.error.kind())))
        })
    }

    /// [`Self::run_jmap_as`] keeping the job's own error apart, in the
    /// inner `Err`, from a failure around it (the lock, the password, the
    /// session, a silent server), which is reported already.
    fn run_job_as<T: Send, E: JobError + Send>(
        &self,
        account: AccountId,
        access: JmapAccess,
        bounded: Bound,
        job: impl for<'a> FnOnce(&'a mut JmapSyncer<'_>) -> JobFuture<'a, T, E> + Send,
    ) -> Option<Result<Result<T, JobStop<E>>, SyncFailure>> {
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
            self.jmap_inner(&store, account, &session_url, access, bounded, job)
        }))
    }

    fn jmap_inner<T, E: JobError>(
        &self,
        store: &Store,
        account: AccountId,
        session_url: &str,
        access: JmapAccess,
        bounded: Bound,
        job: impl for<'a> FnOnce(&'a mut JmapSyncer<'_>) -> JobFuture<'a, T, E>,
    ) -> Result<Result<T, JobStop<E>>, SyncFailure> {
        let report = |kind| {
            if access == JmapAccess::Lookup {
                failed(kind)
            } else {
                self.report(account, kind)
            }
        };
        // An open or a server search gives up on a server silent for the
        // pool's open limit (#2340), counted from here: a search's wait for
        // the write lock is bounded by it too, and it starts again once the
        // lock is taken (#2363).
        let mut deadline =
            (bounded != Bound::Unbounded).then(|| Deadline::start(self.pool.open_limit()));
        let runtime = runtime().map_err(report)?;
        let lock = self.account_lock(account);
        let _guard = match (access, deadline.as_mut()) {
            (JmapAccess::Writer, None) => Some(lock.lock()),
            // Given up on while another call holds the lock and hears
            // nothing: never taken, nothing run, nothing stored.
            (JmapAccess::Writer, Some(deadline)) => {
                match lock.lock_within(&runtime, deadline, || None) {
                    Some(guard) => Some(guard),
                    None => {
                        tracing::debug!("a JMAP call heard nothing from the write lock's holder");
                        return Err(report(events::SyncErrorKind::Timeout));
                    }
                }
            }
            (JmapAccess::Open | JmapAccess::Lookup, _) => None,
        };
        // The bytes this call hears, shown to a search queued behind a
        // writer (#2363) and watched by its own limit (#2340).
        let received = Arc::new(std::sync::atomic::AtomicU64::new(0));
        if access == JmapAccess::Writer {
            lock.show_heard(received.clone());
        }
        // Before the credential is read (#1820).
        let epoch = store.sign_in_epoch(account);
        let auth = jmap_auth(store, account).map_err(report)?;
        let mut config = ClientConfig::default();
        if let Some(der) = self.extra_root_cert() {
            config.extra_roots.push(der);
        }
        let listener = ListenerAdapter(self.listener.clone());
        let work = async {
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
                let mut kind = e.kind();
                if access != JmapAccess::Lookup {
                    kind = record_rejection(store, account, kind, epoch);
                }
                report(kind)
            })?;
            let result = job(&mut syncer).await;
            drop(syncer);
            // The threading below shows no count (#2386 review).
            if access == JmapAccess::Writer {
                lock.show_busy();
            }
            // New rows join their conversations (M4-02), as after IMAP syncs,
            // announced once threaded (#745). Even when a later step failed,
            // such as a listed folder's catch-up (#1930): Email/changes may
            // already have stored new mail and moved the state on, and the
            // conversation list shows only threaded rows. As in live.rs.
            if access == JmapAccess::Writer {
                mailcrane_core::threading::assign_new_and_announce(store, account, &listener);
            }
            Ok(result.map_err(|error| {
                let rejection =
                    (access != JmapAccess::Lookup && error.rejects_password()).then(|| {
                        record_rejection(store, account, events::SyncErrorKind::SignInAgain, epoch)
                    });
                JobStop { error, rejection }
            }))
        };
        let work = mailcrane_jmap::counting_reads(received.clone(), work);
        // A wait for the lock alone is bounded (#2386): the job after it
        // runs as an unbounded call's does.
        let Some(deadline) = deadline.as_mut().filter(|_| bounded == Bound::Whole) else {
            return runtime.block_on(work);
        };
        // The session fetch and the requests alike, as on IMAP (#2340).
        // Given up on, the job never finished, so it reported nothing; a
        // search may have stored headers by then, threaded as above (#1930).
        runtime
            .block_on(deadline.watch(&received, work))
            .unwrap_or_else(|_| {
                if access == JmapAccess::Writer {
                    mailcrane_core::threading::assign_new_and_announce(store, account, &listener);
                }
                Err(report(events::SyncErrorKind::Timeout))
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

/// The account's secret from secure storage, as HTTP Basic with its
/// username and password (an app password at most providers), or as a
/// Bearer token for an account that signs in with an API token (#1194).
/// `SignInAgain`, with no secret read, while the server's rejection of that
/// secret stands (#1814): every JMAP request starts here, and resending a
/// rejected password can get the account locked or the IP blocked, as #766
/// found for IMAP. Sending's flag counts too: a JMAP account sends with the
/// same secret (`compose::send_settings`), so a send's 401 is the same
/// rejection.
pub(crate) fn jmap_auth(store: &Store, account: AccountId) -> Result<Auth, events::SyncErrorKind> {
    jmap_auth_with(store, account, |key| {
        crate::secrets::secret_store_for(store).and_then(|s| s.get(key))
    })
}

/// [`jmap_auth`] with the secret read by `secret`.
fn jmap_auth_with(
    store: &Store,
    account: AccountId,
    secret: impl FnOnce(
        &SecretKey,
    ) -> Result<
        Option<mailcrane_core::secrets::Secret>,
        mailcrane_core::secrets::SecretError,
    >,
) -> Result<Auth, events::SyncErrorKind> {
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
    // The secret and how it signs in, from the same side of an Update
    // password (#1194 self-review).
    let (password, token) = mailcrane_core::account::jmap::read_secret_and_kind(account, || {
        let password = secret(&SecretKey::account_password(account.0))
            .map_err(secret_error_kind)?
            .ok_or(events::SyncErrorKind::Auth)?;
        let token = store
            .jmap_signs_in_with_token(account)
            .map_err(|_| events::SyncErrorKind::Storage)?;
        Ok::<_, events::SyncErrorKind>((password, token))
    })?;
    let password =
        std::str::from_utf8(password.expose()).map_err(|_| events::SyncErrorKind::Auth)?;
    Ok(mailcrane_core::account::jmap::jmap_auth(
        &row.details.username,
        password,
        token,
    ))
}

/// What a failed read of the account's password reports. Secure storage
/// locked for now is temporary, as for no network, never a refused login
/// (#1601). A value that can no longer be decrypted (after a restore) asks
/// for the password again, which fixes it. Any other keystore failure is a
/// storage problem, as for IMAP (`CredentialError::Storage`) and OAuth
/// (#2223); its `reason` is dropped. No wildcard, so a new variant needs a
/// decision here.
fn secret_error_kind(error: mailcrane_core::secrets::SecretError) -> events::SyncErrorKind {
    use mailcrane_core::secrets::SecretError;
    match error {
        SecretError::Unavailable => events::SyncErrorKind::Network,
        SecretError::Invalidated => events::SyncErrorKind::Auth,
        SecretError::Other { .. } => events::SyncErrorKind::Storage,
    }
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
/// failures change nothing. `epoch` was read before the rejected password
/// ([`Store::sign_in_epoch`]): if the user signed in again since, the
/// rejection was of the old password, and nothing is recorded (#1820).
/// Returns the kind to report: `kind`, except
/// [`stored::REPLACED_CREDENTIAL`] for a rejection of a replaced password,
/// so no sign-in prompt shows for it (#1872 review).
pub(crate) fn record_rejection(
    store: &Store,
    account: AccountId,
    kind: events::SyncErrorKind,
    epoch: mailcrane_store::SignInEpoch,
) -> events::SyncErrorKind {
    if kind != events::SyncErrorKind::SignInAgain {
        return kind;
    }
    let mut recorded = false;
    for scope in JMAP_PASSWORD_SCOPES {
        recorded |= stored::record_sign_out_since(store, account, scope, epoch);
    }
    if recorded {
        kind
    } else {
        stored::REPLACED_CREDENTIAL
    }
}

#[cfg(test)]
mod auth_tests {
    use super::*;
    use mailcrane_core::secrets::Secret;
    use mailcrane_store::NewAccount;

    /// #1194: sync, push and prefetch sign in as the account was set up: a
    /// token account sends its secret as a Bearer token, a password account
    /// as Basic. Debug output never shows the secret.
    #[test]
    fn the_stored_kind_picks_bearer_or_basic() {
        let store = Store::open_in_memory().expect("store");
        let account = store
            .insert_jmap_account(
                &NewAccount {
                    display_name: "Ana".into(),
                    email: "ana@example.org".into(),
                    imap_host: String::new(),
                    imap_port: 0,
                    imap_security: Security::Tls,
                    smtp_host: String::new(),
                    smtp_port: 0,
                    smtp_security: Security::Tls,
                    username: "ana@example.org".into(),
                },
                "https://jmap.example.org/session",
            )
            .expect("account");
        let secret = |_: &SecretKey| Ok(Some(Secret::from_string("fake-secret".into())));
        let basic = jmap_auth_with(&store, account, secret).expect("basic");
        assert!(matches!(basic, Auth::Basic { .. }), "{basic:?}");
        store
            .set_jmap_signs_in_with_token(account, true)
            .expect("token");
        let bearer = jmap_auth_with(&store, account, secret).expect("bearer");
        assert!(matches!(bearer, Auth::Bearer(_)), "{bearer:?}");
        assert!(!format!("{bearer:?}{basic:?}").contains("fake-secret"));
        assert_eq!(
            jmap_auth_with(&store, account, |_| Ok(None)).err(),
            Some(events::SyncErrorKind::Auth)
        );
    }

    /// #1601: a secret store that is only locked for now (before the
    /// first unlock) is temporary, as for no network; a store that can't
    /// read the secret for good stays a login problem.
    #[test]
    fn a_locked_secret_store_is_temporary_not_a_refused_login() {
        use mailcrane_core::secrets::SecretError;
        let store = Store::open_in_memory().expect("store");
        let account = store
            .insert_jmap_account(
                &NewAccount {
                    display_name: "Ana".into(),
                    email: "ana@example.org".into(),
                    imap_host: String::new(),
                    imap_port: 0,
                    imap_security: Security::Tls,
                    smtp_host: String::new(),
                    smtp_port: 0,
                    smtp_security: Security::Tls,
                    username: "ana@example.org".into(),
                },
                "https://jmap.example.org/session",
            )
            .expect("account");
        assert_eq!(
            jmap_auth_with(&store, account, |_| Err(SecretError::Unavailable)).err(),
            Some(events::SyncErrorKind::Network)
        );
        assert_eq!(
            jmap_auth_with(&store, account, |_| Err(SecretError::Invalidated)).err(),
            Some(events::SyncErrorKind::Auth)
        );
        // Nothing was recorded as a sign-out.
        for scope in JMAP_PASSWORD_SCOPES {
            assert!(!store.needs_sign_in_for(account, scope).expect("read"));
        }
    }

    /// #2223: any other keystore failure (an exception the platform side
    /// doesn't map) is a storage problem, as for IMAP and OAuth, never a
    /// refused login. Nothing of its reason shows, nothing is recorded as a
    /// sign-out, and the next read that works signs in.
    #[test]
    fn an_unexpected_keystore_failure_is_a_storage_problem_not_a_refused_login() {
        use mailcrane_core::secrets::SecretError;
        let store = Store::open_in_memory().expect("store");
        let account = store
            .insert_jmap_account(
                &NewAccount {
                    display_name: "Ana".into(),
                    email: "ana@example.org".into(),
                    imap_host: String::new(),
                    imap_port: 0,
                    imap_security: Security::Tls,
                    smtp_host: String::new(),
                    smtp_port: 0,
                    smtp_security: Security::Tls,
                    username: "ana@example.org".into(),
                },
                "https://jmap.example.org/session",
            )
            .expect("account");
        for reason in ["boom", "", "password=fake-secret"] {
            let kind = jmap_auth_with(&store, account, |_| {
                Err(SecretError::Other {
                    reason: reason.into(),
                })
            })
            .err();
            assert_eq!(kind, Some(events::SyncErrorKind::Storage), "{reason:?}");
            assert!(!format!("{kind:?}").contains("fake-secret"));
        }
        for scope in JMAP_PASSWORD_SCOPES {
            assert!(!store.needs_sign_in_for(account, scope).expect("read"));
        }
        // The keystore works again: the next sync signs in.
        let auth = jmap_auth_with(&store, account, |_| {
            Ok(Some(Secret::from_string("fake-secret".into())))
        });
        assert!(matches!(auth, Ok(Auth::Basic { .. })), "{auth:?}");
        // A stored sign-out still comes first, before the secret is read.
        store
            .set_sign_in_needed(
                account,
                mailcrane_store::SignInScope::Receiving,
                mailcrane_store::SignInMethod::Password,
                1,
            )
            .expect("signed out");
        assert_eq!(
            jmap_auth_with(&store, account, |_| -> Result<_, SecretError> {
                panic!("the secret is not read while a sign-in is needed")
            })
            .err(),
            Some(events::SyncErrorKind::SignInAgain)
        );
    }
}
