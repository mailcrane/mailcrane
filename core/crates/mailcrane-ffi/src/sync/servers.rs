//! Moving a password account to new servers (#1460), from the engine, so the
//! save waits for the account's syncs and its connections move with it.

use super::{pool::CloseReason, ListenerAdapter, SyncEngine};
use crate::account::{AddAccountError, ServerConfig};
use mailcrane_core::account::setup::SetupOptions;
use mailcrane_core::account::stored::{self, ServerMove};
use mailcrane_core::secrets::{Secret, SecretStore};
use mailcrane_store::{AccountId, Store};

#[uniffi::export]
impl SyncEngine {
    /// Moves password account `account_id` to new incoming and outgoing
    /// servers (#1460), once both accept a login as in setup: see
    /// `mailcrane_core::account::stored::update_servers`. A host change
    /// needs `password` typed again; with only a port or security change,
    /// `None` checks with the stored one, so a password only ever goes to a
    /// server the user typed or confirmed. A typed password replaces the
    /// stored one once saved. A refusal changes nothing.
    ///
    /// Once checked, the save waits for the account's running sync and
    /// holds off new ones, so nothing from the old server is stored after
    /// it. Live updates stop for the save and start again afterwards if they
    /// were wanted (running, or ended by a refused sign-in the save may have
    /// fixed), on the new servers; the account's reused connection closes.
    /// Other accounts keep theirs. Folders a new incoming server reset are
    /// reported as a `UIDVALIDITY` reset is. Blocks for the check (up to the
    /// setup timeout) and about 2 seconds while live updates stop: call it
    /// off the main thread.
    pub fn update_account_servers(
        &self,
        account_id: i64,
        incoming: ServerConfig,
        outgoing: ServerConfig,
        password: Option<String>,
    ) -> Result<(), AddAccountError> {
        let secrets = crate::secrets::secret_store_at(&self.db_path)
            .map_err(|_| AddAccountError::NotReady)?;
        let options = SetupOptions {
            extra_root_certs: self.extra_root_cert().into_iter().collect(),
            ..SetupOptions::default()
        };
        self.update_account_servers_using(
            secrets.as_ref(),
            account_id,
            incoming,
            outgoing,
            password,
            &options,
        )
    }
}

impl SyncEngine {
    /// [`Self::update_account_servers`] with the secret store and setup
    /// options given (tests). Never on the caller's stack (#462).
    pub(crate) fn update_account_servers_using(
        &self,
        secrets: &dyn SecretStore,
        account_id: i64,
        incoming: ServerConfig,
        outgoing: ServerConfig,
        password: Option<String>,
        options: &SetupOptions,
    ) -> Result<(), AddAccountError> {
        crate::worker::on_job_thread(|| {
            let account = AccountId(account_id);
            let password = password.map(Secret::from_string);
            let planned = {
                let store = Store::open(&self.db_path).map_err(|_| AddAccountError::SaveFailed)?;
                stored::plan_server_move(
                    &store,
                    secrets,
                    account,
                    incoming.into(),
                    outgoing.into(),
                    password.as_ref(),
                )?
            };
            let Some(planned) = planned else {
                return Ok(());
            };
            let runtime = super::runtime().map_err(|_| AddAccountError::NotReady)?;
            runtime.block_on(stored::check_server_move(&planned, options))?;
            drop(runtime);
            self.apply_server_move(secrets, account, &planned)
        })
        .unwrap_or(Err(AddAccountError::NotReady))
    }

    /// Saves a checked server move for `account` and moves its connections
    /// (#1460): the part of [`Self::update_account_servers`] after the
    /// check.
    pub(crate) fn apply_server_move(
        &self,
        secrets: &dyn SecretStore,
        account: AccountId,
        planned: &ServerMove,
    ) -> Result<(), AddAccountError> {
        // Wanted: started by the app and not stopped since. A thread that
        // ended by itself (a refused sign-in) counts: the save may fix it.
        let restart = self
            .live
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&account.0)
            .is_some_and(|running| !running.stopping);
        // A thread that is slow to stop may still be syncing: it holds the
        // account's writer lock while it does, and the save waits for it.
        self.stop_live_updates(account.0);
        // A thread that ignored the stop is still syncing, and a start
        // would wait only a moment for it, so a save that gave up would
        // leave the live updates off (#2386 review). Behind such a thread
        // the save waits as before: its sync ends by its own limits.
        let stuck = self
            .live
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&account.0)
            .is_some_and(|running| running.stopping && !running.thread.is_finished());
        // The runtime failing is not the wait giving up.
        let Ok(waiter) = super::runtime() else {
            if restart {
                let _ = self.start_live_updates(account.0);
            }
            return Err(AddAccountError::NotReady);
        };
        let saved = {
            let gate = self.account_lock(account);
            // Bounded (#2386): the user waits on the sign-in screen. Given
            // up on behind a silent holder, nothing is saved, and the live
            // updates stopped above start again below.
            let held = self.lock_for_user(account, &gate, &waiter, !stuck);
            let saved = if held.is_none() {
                tracing::debug!("a server move gave up on a silent write lock");
                None
            } else {
                Some(
                    Store::open(&self.db_path)
                        .map_err(|_| mailcrane_core::account::setup::AddAccountError::SaveFailed)
                        .and_then(|store| stored::save_server_move(&store, secrets, planned)),
                )
            };
            if saved.as_ref().is_some_and(Result::is_ok) {
                // Under the lock, so no sync is using it, and the next call
                // connects to the new servers. A body fetch doesn't take this
                // lock (`fetch_body`): one already running can still finish
                // on the old server, and closing waits for its connection.
                // No `LOGOUT` wait: the old server may be gone.
                self.pool
                    .close_account(account, CloseReason::NetworkChanged);
            }
            saved
        };
        // Started again either way: a refused save changed nothing.
        if restart {
            if let Err(e) = self.start_live_updates(account.0) {
                tracing::warn!(account = account.0, ?e, "live updates didn't start again");
            }
        }
        // The server never answered the save's wait: a timeout, as setup's
        // checks report one, not an unexpected error (#2386 review).
        let Some(saved) = saved else {
            return Err(AddAccountError::Timeout {
                server: mailcrane_core::account::setup::Protocol::Imap.into(),
            });
        };
        let resets = saved?;
        stored::report_server_move(&ListenerAdapter(self.listener.clone()), account, resets);
        Ok(())
    }
}
