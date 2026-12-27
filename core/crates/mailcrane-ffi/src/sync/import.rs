//! Importing mbox and `.eml` files into a folder from the apps (#3026).
//! The types are in `crate::import`; the core reads and uploads.

use super::*;
use crate::import::{
    ByteSource, CancelToken, ImportFailure, ImportProgress, ImportReport, SourceReader, Watch,
};
use mailcrane_core::import::{import_imap, import_jmap, ImportSource};
use mailcrane_store::Protocol;

/// Where an account's mail is.
enum Server {
    Imap,
    Jmap,
}

#[uniffi::export]
impl SyncEngine {
    /// Imports one mbox file into `folder_id` of `account_id`, keeping each
    /// message's read, answered and flagged state and its date. Messages
    /// already in the folder (same Message-ID) are skipped. The imported
    /// messages show after the folder's next sync. Blocks until done: call
    /// it off the main thread. The account's sync waits meanwhile.
    pub fn import_mbox(
        &self,
        account_id: i64,
        folder_id: i64,
        source: Arc<dyn ByteSource>,
        progress: Arc<dyn ImportProgress>,
        cancel: Arc<CancelToken>,
    ) -> Result<ImportReport, ImportFailure> {
        self.import_files(
            AccountId(account_id),
            FolderId(folder_id),
            move || ImportSource::Mbox(Box::new(SourceReader::new(source))),
            Watch { progress, cancel },
        )
    }

    /// Imports `.eml` files, one message each, as [`Self::import_mbox`]
    /// does. Each is dated by its first `Received:` field, else its `Date:`,
    /// and marked read. A file that isn't mail is counted failed; only if
    /// none is mail is the import refused (`NotMail`).
    pub fn import_eml(
        &self,
        account_id: i64,
        folder_id: i64,
        sources: Vec<Arc<dyn ByteSource>>,
        progress: Arc<dyn ImportProgress>,
        cancel: Arc<CancelToken>,
    ) -> Result<ImportReport, ImportFailure> {
        self.import_files(
            AccountId(account_id),
            FolderId(folder_id),
            move || {
                ImportSource::Eml(
                    sources
                        .into_iter()
                        .map(|s| Box::new(SourceReader::new(s)) as Box<dyn std::io::Read + Send>)
                        .collect(),
                )
            },
            Watch { progress, cancel },
        )
    }
}

impl SyncEngine {
    fn import_server(&self, account: AccountId) -> Result<Server, ImportFailure> {
        let store = self.open_store().map_err(|_| ImportFailure::storage())?;
        match store.get_account(account) {
            Ok(Some(_)) => {}
            Ok(None) => return Err(ImportFailure::NotFound),
            Err(_) => return Err(ImportFailure::storage()),
        }
        if store
            .is_local_account(account)
            .map_err(|_| ImportFailure::storage())?
        {
            return Err(ImportFailure::Unsupported);
        }
        match store.account_protocol(account) {
            Ok(Some(Protocol::Jmap { .. })) => Ok(Server::Jmap),
            Ok(_) => Ok(Server::Imap),
            Err(_) => Err(ImportFailure::storage()),
        }
    }

    /// Runs the import under the account's lock, as a folder change does
    /// (`folder_admin.rs`), on a job thread.
    fn import_files(
        &self,
        account: AccountId,
        folder: FolderId,
        source: impl FnOnce() -> ImportSource<'static> + Send + 'static,
        watch: Watch,
    ) -> Result<ImportReport, ImportFailure> {
        match self.import_server(account)? {
            Server::Jmap => self.import_over_jmap(account, folder, source, watch),
            Server::Imap => self.import_over_imap(account, folder, source, watch),
        }
    }

    fn import_over_imap(
        &self,
        account: AccountId,
        folder: FolderId,
        source: impl FnOnce() -> ImportSource<'static> + Send + 'static,
        watch: Watch,
    ) -> Result<ImportReport, ImportFailure> {
        crate::worker::on_job_thread(|| {
            let lock = self.account_lock(account);
            let runtime = runtime().map_err(ImportFailure::sync)?;
            let Some(_guard) = self.lock_for_user(account, &lock, &runtime, true) else {
                return Err(ImportFailure::sync(events::SyncErrorKind::Timeout));
            };
            let store = self.open_store().map_err(|_| ImportFailure::storage())?;
            runtime.block_on(async {
                lock.show_busy();
                let mut session = self
                    .connect(&store, account)
                    .await
                    .map_err(ImportFailure::sync)?;
                lock.show_heard(session.received_bytes());
                let result =
                    import_imap(&store, &mut session, account, folder, source(), &watch).await;
                session.logout().await;
                Ok(result?.into())
            })
        })
        // `worker::on_job_thread` has logged why (#468).
        .unwrap_or(Err(ImportFailure::sync(events::SyncErrorKind::Network)))
    }

    fn import_over_jmap(
        &self,
        account: AccountId,
        folder: FolderId,
        source: impl FnOnce() -> ImportSource<'static> + Send + 'static,
        watch: Watch,
    ) -> Result<ImportReport, ImportFailure> {
        let ran = self.run_jmap_user(account, move |syncer| {
            Box::pin(
                async move { Ok(import_jmap(syncer, account, folder, source(), &watch).await) },
            )
        });
        match ran {
            Some(Ok(result)) => Ok(result?.into()),
            Some(Err(SyncFailure::Failed { kind })) => Err(ImportFailure::Sync {
                kind,
                report: ImportReport::default(),
            }),
            None => Err(ImportFailure::Unsupported),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct Bytes(Mutex<Vec<u8>>);

    impl ByteSource for Bytes {
        fn read(&self, max: u32) -> Option<Vec<u8>> {
            let mut data = self.0.lock().ok()?;
            let n = data.len().min(max as usize);
            Some(data.drain(..n).collect())
        }
    }

    struct Quiet;

    impl ImportProgress for Quiet {
        fn on_progress(&self, _report: ImportReport, _bytes_read: u64) {}
    }

    struct NoEvents;

    impl crate::sync::CoreEventListener for NoEvents {
        fn on_event(&self, _event: crate::sync::CoreEvent) {}
    }

    #[test]
    fn import_into_an_unknown_account_is_not_found() {
        let dir = tempfile::tempdir().expect("dir");
        let db = dir.path().join("mail.db");
        Store::open(&db).expect("store");
        let engine = SyncEngine::new(db.to_string_lossy().into_owned(), Arc::new(NoEvents));
        let source: Arc<dyn ByteSource> = Arc::new(Bytes(Mutex::new(b"Subject: a\n\n".to_vec())));
        let r = engine.import_mbox(42, 1, source, Arc::new(Quiet), CancelToken::new());
        assert_eq!(r, Err(ImportFailure::NotFound));
    }
}
