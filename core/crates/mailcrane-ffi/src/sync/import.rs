//! Importing mbox and `.eml` files into a folder from the apps (#3026).
//! The types are in `crate::import`; the core reads and uploads.

use super::jmap::{JobError, JobStop};
use super::*;
use crate::import::{
    ImportByteSource, ImportCancelToken, ImportFailure, ImportProgress, ImportReport, SourceReader,
    Watch,
};
use mailcrane_core::import::{
    Batch, ImportError, ImportReport as CoreImportReport, ImportRun, ImportSource, ImportStopped,
    BATCH_MESSAGES,
};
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
    /// it off the main thread. The account's sync waits for each batch of
    /// 200 messages and runs between two.
    pub fn import_mbox(
        &self,
        account_id: i64,
        folder_id: i64,
        source: Arc<dyn ImportByteSource>,
        progress: Arc<dyn ImportProgress>,
        cancel: Arc<ImportCancelToken>,
    ) -> Result<ImportReport, ImportFailure> {
        self.import_files(
            AccountId(account_id),
            FolderId(folder_id),
            move || ImportSource::Mbox(Box::new(SourceReader::new(source))),
            Watch { progress, cancel },
            BATCH_MESSAGES,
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
        sources: Vec<Arc<dyn ImportByteSource>>,
        progress: Arc<dyn ImportProgress>,
        cancel: Arc<ImportCancelToken>,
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
            BATCH_MESSAGES,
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

    /// Runs the import a batch at a time ([`BATCH_MESSAGES`]), each under
    /// the account's lock, as a folder change does (`folder_admin.rs`), on
    /// a job thread. The lock is let go between two batches, so the
    /// account's sync isn't held up by a long import (#3131 review).
    fn import_files(
        &self,
        account: AccountId,
        folder: FolderId,
        source: impl FnOnce() -> ImportSource<'static> + Send + 'static,
        watch: Watch,
        batch: u64,
    ) -> Result<ImportReport, ImportFailure> {
        match self.import_server(account)? {
            Server::Jmap => self.import_over_jmap(
                account,
                folder,
                ImportRun::with_batch(source(), batch),
                watch,
            ),
            Server::Imap => self.import_over_imap(account, folder, source, watch, batch),
        }
    }

    /// Each batch on a connection of its own: one kept open while the lock
    /// is let go could be dropped by the server before the next batch.
    fn import_over_imap(
        &self,
        account: AccountId,
        folder: FolderId,
        source: impl FnOnce() -> ImportSource<'static> + Send + 'static,
        watch: Watch,
        batch: u64,
    ) -> Result<ImportReport, ImportFailure> {
        crate::worker::on_job_thread(|| {
            let lock = self.account_lock(account);
            let runtime = runtime().map_err(ImportFailure::sync)?;
            let store = self.open_store().map_err(|_| ImportFailure::storage())?;
            let mut run = ImportRun::with_batch(source(), batch);
            loop {
                let Some(_guard) = self.lock_for_user(account, &lock, &runtime, true) else {
                    return Err(stopped(events::SyncErrorKind::Timeout, run.report()));
                };
                let batch = runtime.block_on(async {
                    lock.show_busy();
                    let mut session = self
                        .connect(&store, account)
                        .await
                        .map_err(|kind| stopped(kind, run.report()))?;
                    lock.show_heard(session.received_bytes());
                    let batch = run
                        .imap_batch(&store, &mut session, account, folder, &watch)
                        .await;
                    session.logout().await;
                    batch.map_err(ImportFailure::from)
                })?;
                if let Batch::Done(report) = batch {
                    return Ok(report.into());
                }
            }
        })
        // `worker::on_job_thread` has logged why (#468).
        .unwrap_or(Err(ImportFailure::sync(events::SyncErrorKind::Network)))
    }

    fn import_over_jmap(
        &self,
        account: AccountId,
        folder: FolderId,
        mut run: ImportRun<'static>,
        watch: Watch,
    ) -> Result<ImportReport, ImportFailure> {
        loop {
            let report = run.report();
            let batch_watch = watch.clone();
            // A stop is the job's error, so a rejected password in it is
            // recorded as for any other JMAP call (#3218).
            let ran = self.run_jmap_user_job(account, move |syncer| {
                Box::pin(async move {
                    let batch = run
                        .jmap_batch(syncer, account, folder, &batch_watch)
                        .await?;
                    Ok((run, batch))
                })
            });
            match ran {
                Some(Ok(Ok((_, Batch::Done(report))))) => return Ok(report.into()),
                Some(Ok(Ok((next, Batch::More)))) => run = next,
                Some(Ok(Err(stop))) => return Err(stop_failure(stop)),
                Some(Err(SyncFailure::Failed { kind })) => {
                    return Err(ImportFailure::Sync {
                        kind,
                        report: report.into(),
                    })
                }
                None => return Err(ImportFailure::Unsupported),
            }
        }
    }
}

/// What an import stopped by its own error reports: the stop's failure,
/// with a rejected password's kind as `jmap_inner` recorded it (#3218).
fn stop_failure(stop: JobStop<ImportStopped>) -> ImportFailure {
    let mut failure = ImportFailure::from(stop.error);
    if let (Some(rejection), ImportFailure::Sync { kind, .. }) = (stop.rejection, &mut failure) {
        *kind = rejection.into();
    }
    failure
}

impl JobError for ImportStopped {
    fn rejects_password(&self) -> bool {
        match &*self.error {
            ImportError::Jmap(e) => CoreSyncError::Jmap(e.clone()).rejects_password(),
            // Not the JMAP server's answer to the password.
            _ => false,
        }
    }
}

/// A connection failure after `report` was done.
fn stopped(kind: events::SyncErrorKind, report: CoreImportReport) -> ImportFailure {
    ImportFailure::Sync {
        kind: kind.into(),
        report: report.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct Bytes(Mutex<Vec<u8>>);

    impl ImportByteSource for Bytes {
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
        let source: Arc<dyn ImportByteSource> =
            Arc::new(Bytes(Mutex::new(b"Subject: a\n\n".to_vec())));
        let r = engine.import_mbox(42, 1, source, Arc::new(Quiet), ImportCancelToken::new());
        assert_eq!(r, Err(ImportFailure::NotFound));
    }

    /// On its first call, under the account's lock in the first batch,
    /// starts a call that waits for the lock and waits until it is in the
    /// lock's queue. Each call notes whether that call has had the lock.
    struct LockWatcher {
        gate: Arc<super::super::prefetch::AccountGate>,
        /// `gate.queued()` before the import.
        base: usize,
        waiter: Mutex<Option<std::thread::JoinHandle<()>>>,
        /// The waiting call has had the lock.
        had_it: Arc<std::sync::atomic::AtomicBool>,
        /// `had_it` at the last call: the one at the end of the import.
        had_it_at_last: std::sync::atomic::AtomicBool,
    }

    impl ImportProgress for LockWatcher {
        fn on_progress(&self, _report: ImportReport, _bytes_read: u64) {
            use std::sync::atomic::Ordering;
            let mut waiter = self.waiter.lock().unwrap_or_else(|p| p.into_inner());
            if waiter.is_none() {
                let gate = self.gate.clone();
                let had_it = self.had_it.clone();
                *waiter = Some(std::thread::spawn(move || {
                    let _guard = gate.lock();
                    had_it.store(true, Ordering::SeqCst);
                }));
                let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
                while self.gate.queued() <= self.base {
                    assert!(std::time::Instant::now() < until, "the call never queued");
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }
            self.had_it_at_last
                .store(self.had_it.load(Ordering::SeqCst), Ordering::SeqCst);
        }
    }

    /// The lock is let go between two batches (#3131 review): a call that
    /// queued for it during the first batch has it before the import ends,
    /// and the import then goes on to the end.
    #[test]
    fn import_lets_the_account_lock_go_between_batches() {
        use super::super::prefetch_tests::{imap_engine, runtime_for_fakes};
        use mailcrane_testkit::FakeImap;
        use std::sync::atomic::{AtomicBool, Ordering};

        let runtime = runtime_for_fakes();
        let imap = runtime.block_on(async {
            FakeImap::builder()
                .user("alice@example.org", "pw")
                .folder("INBOX", Vec::new())
                .start()
                .await
                .expect("fake imap")
        });
        let dir = tempfile::tempdir().expect("tempdir");
        let (_lease, engine, path, inbox) = imap_engine(&dir, &imap);
        let account = Store::open(&path)
            .expect("store")
            .get_folder(inbox)
            .expect("read")
            .expect("folder")
            .details
            .account_id;
        let gate = engine.account_lock(account);
        let watcher = Arc::new(LockWatcher {
            base: gate.queued(),
            gate,
            waiter: Mutex::new(None),
            had_it: Arc::new(AtomicBool::new(false)),
            had_it_at_last: AtomicBool::new(false),
        });
        let file = b"From a@example.org Mon Jan  1 10:00:00 2024\n\
            Message-ID: <i1@example.org>\nSubject: one\n\nOne\n\n\
            From a@example.org Mon Jan  1 10:01:00 2024\n\
            Message-ID: <i2@example.org>\nSubject: two\n\nTwo\n\n\
            From a@example.org Mon Jan  1 10:02:00 2024\n\
            Message-ID: <i3@example.org>\nSubject: three\n\nThree\n";
        let source: Arc<dyn ImportByteSource> = Arc::new(Bytes(Mutex::new(file.to_vec())));
        let report = engine.import_files(
            account,
            inbox,
            move || ImportSource::Mbox(Box::new(SourceReader::new(source))),
            Watch {
                progress: watcher.clone(),
                cancel: ImportCancelToken::new(),
            },
            1,
        );
        let waiter = watcher
            .waiter
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        waiter.expect("the waiting call").join().expect("joined");
        assert_eq!(report.map(|r| r.imported), Ok(3));
        assert!(
            watcher.had_it_at_last.load(Ordering::SeqCst),
            "the waiting call had the lock before the import ended"
        );
    }
}
