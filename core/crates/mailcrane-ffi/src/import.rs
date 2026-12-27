//! Importing mail files into a folder (#3026): the types the apps pass and
//! get back. `SyncEngine::import_mbox` and `SyncEngine::import_eml` do the
//! work (`sync/import.rs`); the core reads the files and uploads them
//! (`mailcrane_core::import`).

use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use mailcrane_core::import as core;

use crate::sync::SyncErrorKind;

/// The largest read asked of an [`ImportByteSource`].
const READ_BYTES: u32 = 256 * 1024;

/// A file the app opened, read front to back from the core's thread.
#[uniffi::export(with_foreign)]
pub trait ImportByteSource: Send + Sync {
    /// Up to `max` of the next bytes: empty at the end of the file, `None`
    /// when reading failed (the import then stops, `Unreadable`).
    fn read(&self, max: u32) -> Option<Vec<u8>>;
}

/// Told how an import is going: at most every 100 ms, and once at the end.
#[uniffi::export(with_foreign)]
pub trait ImportProgress: Send + Sync {
    /// What was done so far, and how many bytes of the files were read
    /// (for a progress bar against their sizes).
    fn on_progress(&self, report: ImportReport, bytes_read: u64);
}

/// Stops an import between two messages: what came before stays imported.
#[derive(Debug, Default, uniffi::Object)]
pub struct ImportCancelToken {
    cancelled: AtomicBool,
}

#[uniffi::export]
impl ImportCancelToken {
    /// A token not yet cancelled.
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Asks the import to stop before its next message.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// Whether [`Self::cancel`] was called.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// What an import did. Every message read is in one count, except
/// `without_message_id`, which tells how many imported ones had no
/// Message-ID (so importing the file again would add them again).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, uniffi::Record)]
pub struct ImportReport {
    /// Uploaded. They show after the folder's next sync.
    pub imported: u64,
    /// Already in the folder, or twice in the files.
    pub skipped_duplicate: u64,
    /// Larger than 50 MB, or than the server takes.
    pub skipped_too_large: u64,
    /// Marked deleted in the file.
    pub skipped_deleted: u64,
    /// Refused by the server, or not mail.
    pub failed: u64,
    /// Imported without a Message-ID.
    pub without_message_id: u64,
    /// Stopped with the [`ImportCancelToken`].
    pub cancelled: bool,
}

impl From<core::ImportReport> for ImportReport {
    fn from(r: core::ImportReport) -> Self {
        Self {
            imported: r.imported,
            skipped_duplicate: r.skipped_duplicate,
            skipped_too_large: r.skipped_too_large,
            skipped_deleted: r.skipped_deleted,
            failed: r.failed,
            without_message_id: r.without_message_id,
            cancelled: r.cancelled,
        }
    }
}

/// Why an import didn't finish. The first five come before anything is
/// uploaded; the others carry what was done before it stopped, which stays
/// imported.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum ImportFailure {
    /// The file isn't mail (a picture, an empty file).
    #[error("not a mail file")]
    NotMail,
    /// Mail can't be imported into that folder: Trash, Drafts, Snoozed, a
    /// folder that holds only folders, or another account's.
    #[error("not a folder to import into")]
    BadTarget,
    /// A local-only account: it has no server to import to.
    #[error("the account has no server")]
    Unsupported,
    /// The account or folder doesn't exist.
    #[error("not found")]
    NotFound,
    /// The local database failed.
    #[error("storage failed")]
    Storage {
        /// Done before it stopped.
        report: ImportReport,
    },
    /// Reading the file failed.
    #[error("the file can't be read")]
    Unreadable {
        /// Done before it stopped.
        report: ImportReport,
    },
    /// More than 200,000 messages.
    #[error("too many messages")]
    TooMany {
        /// Done before it stopped.
        report: ImportReport,
    },
    /// The folder was deleted on the server.
    #[error("the folder is gone")]
    FolderGone {
        /// Done before it stopped.
        report: ImportReport,
    },
    /// Connecting or talking to the server failed. The message being sent
    /// when it failed may or may not have arrived. Also `Protocol` when the
    /// server refuses mail for now (over quota, at a limit).
    #[error("sync failed: {kind:?}")]
    Sync {
        /// How.
        kind: SyncErrorKind,
        /// Done before it stopped.
        report: ImportReport,
    },
}

impl ImportFailure {
    /// A connection failure before anything was done.
    pub(crate) fn sync(kind: mailcrane_core::events::SyncErrorKind) -> Self {
        Self::Sync {
            kind: kind.into(),
            report: ImportReport::default(),
        }
    }

    pub(crate) fn storage() -> Self {
        Self::Storage {
            report: ImportReport::default(),
        }
    }
}

impl From<core::ImportStopped> for ImportFailure {
    fn from(stopped: core::ImportStopped) -> Self {
        use mailcrane_core::sync::SyncError;
        let report = stopped.report.into();
        match *stopped.error {
            core::ImportError::NotMail => Self::NotMail,
            core::ImportError::BadTarget => Self::BadTarget,
            core::ImportError::Unsupported => Self::Unsupported,
            core::ImportError::Unreadable => Self::Unreadable { report },
            core::ImportError::TooMany => Self::TooMany { report },
            core::ImportError::FolderGone => Self::FolderGone { report },
            core::ImportError::ServerRefused => Self::Sync {
                kind: SyncErrorKind::Protocol,
                report,
            },
            core::ImportError::Store(_) => Self::Storage { report },
            core::ImportError::Imap(e) => Self::Sync {
                kind: SyncError::from(e).kind().into(),
                report,
            },
            core::ImportError::Jmap(e) => Self::Sync {
                kind: SyncError::from(e).kind().into(),
                report,
            },
        }
    }
}

/// An [`ImportByteSource`] as [`Read`].
pub(crate) struct SourceReader {
    source: Arc<dyn ImportByteSource>,
    chunk: Vec<u8>,
    at: usize,
    ended: bool,
}

impl SourceReader {
    pub(crate) fn new(source: Arc<dyn ImportByteSource>) -> Self {
        Self {
            source,
            chunk: Vec::new(),
            at: 0,
            ended: false,
        }
    }
}

impl Read for SourceReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.at >= self.chunk.len() {
            if self.ended {
                return Ok(0);
            }
            let Some(chunk) = self.source.read(READ_BYTES) else {
                return Err(io::Error::other("the app couldn't read the file"));
            };
            // More than asked for is a broken source: memory stays bounded.
            if chunk.len() > READ_BYTES as usize {
                return Err(io::Error::other("the app sent more than asked for"));
            }
            self.ended = chunk.is_empty();
            self.chunk = chunk;
            self.at = 0;
        }
        let rest = self.chunk.get(self.at..).unwrap_or_default();
        let n = rest.len().min(buf.len());
        if let (Some(to), Some(from)) = (buf.get_mut(..n), rest.get(..n)) {
            to.copy_from_slice(from);
        }
        self.at = self.at.saturating_add(n);
        Ok(n)
    }
}

/// The app's progress callback and cancel token, as the core's watch.
#[derive(Clone)]
pub(crate) struct Watch {
    pub(crate) progress: Arc<dyn ImportProgress>,
    pub(crate) cancel: Arc<ImportCancelToken>,
}

impl core::ImportWatch for Watch {
    fn progress(&self, report: &core::ImportReport, bytes_read: u64) {
        self.progress.on_progress((*report).into(), bytes_read);
    }

    fn cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Hands out `data` in pieces of at most `piece` bytes, then fails if
    /// `fail` is set.
    struct Pieces {
        data: Mutex<Vec<u8>>,
        piece: usize,
        fail: bool,
    }

    impl ImportByteSource for Pieces {
        fn read(&self, max: u32) -> Option<Vec<u8>> {
            let mut data = self.data.lock().ok()?;
            if data.is_empty() && self.fail {
                return None;
            }
            let n = data.len().min(self.piece).min(max as usize);
            Some(data.drain(..n).collect())
        }
    }

    fn source(data: &[u8], piece: usize, fail: bool) -> Arc<dyn ImportByteSource> {
        Arc::new(Pieces {
            data: Mutex::new(data.to_vec()),
            piece,
            fail,
        })
    }

    #[test]
    fn import_source_reader_reads_every_piece_then_ends() {
        let mut out = Vec::new();
        SourceReader::new(source(b"From x Mon Jan  1 10:00:00 2024\n", 3, false))
            .read_to_end(&mut out)
            .expect("read");
        assert_eq!(out, b"From x Mon Jan  1 10:00:00 2024\n");
    }

    #[test]
    fn import_source_reader_fails_when_the_app_cant_read() {
        let mut out = Vec::new();
        let r = SourceReader::new(source(b"abc", 2, true)).read_to_end(&mut out);
        assert!(r.is_err());
    }

    #[test]
    fn import_cancel_token_and_failures() {
        let token = ImportCancelToken::new();
        assert!(!token.is_cancelled());
        token.cancel();
        assert!(token.is_cancelled());
        let stopped = core::ImportStopped {
            error: Box::new(core::ImportError::FolderGone),
            report: core::ImportReport {
                imported: 2,
                ..core::ImportReport::default()
            },
        };
        assert_eq!(
            ImportFailure::from(stopped),
            ImportFailure::FolderGone {
                report: ImportReport {
                    imported: 2,
                    ..ImportReport::default()
                }
            }
        );
    }
}
