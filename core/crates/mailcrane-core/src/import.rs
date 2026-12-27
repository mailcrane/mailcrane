//! Importing mail from files into a folder (#3026): one mbox file (RFC
//! 4155) or several `.eml` files, uploaded with IMAP `APPEND` (RFC 9051
//! §6.3.12) or JMAP `Email/import` (RFC 8621 §4.8), keeping read, answered
//! and flagged state and the original dates.
//!
//! The files are hostile bytes: nothing in them is read beyond the header
//! block and the mbox separators, and nothing in them chooses the folder or
//! any flag beyond the three read here. Messages are uploaded as they are
//! (an encrypted one stays encrypted), once each: one the server refuses is
//! counted, never tried again. A message whose Message-ID the folder
//! already holds is skipped (the IMAP server is asked; for JMAP, or when the
//! server can't tell, the store and the server's `alreadyExists`). Over
//! IMAP, importing the same file twice adds only the messages without a
//! Message-ID again (one without angle brackets: once the folder has
//! synced); over JMAP that holds only once the folder has synced
//! in between, as the store knows only synced mail (asking the server is
//! #3136). The imported messages show after the folder's next sync;
//! nothing is written to the store here.

mod eml;
mod mbox;

use std::collections::HashSet;
use std::hash::{BuildHasher, RandomState};
use std::io::{self, BufReader, Read};
use std::time::{Duration, Instant};

use mailcrane_imap::{AppendError, AppendOptions, ChangeError, ImapError, SearchAnswer, Session};
use mailcrane_jmap::{ImportKeywords, Imported, JmapError};
use mailcrane_store::{Folder, FolderRole, Store, StoreError};

use crate::events::{AccountId, FolderId};

use crate::sync::JmapSyncer;

/// The largest message imported (RFC 8620's usual upload limit, the same as
/// [`mailcrane_jmap::MAX_UPLOAD_BYTES`]); a larger one is skipped and
/// counted.
pub const MAX_MESSAGE_BYTES: usize = 50 * 1024 * 1024;

/// The most messages one import reads.
pub const MAX_MESSAGES: u64 = 200_000;

/// The largest header block read: past it, the message isn't mail.
pub const MAX_HEADER_BYTES: usize = 1024 * 1024;

/// Progress is reported at most this often, and once at the end.
const PROGRESS_EVERY: Duration = Duration::from_millis(100);

/// The slowest upload allowed for, in bytes a second (256 kbit/s): a
/// message's upload gets the usual time limit plus its length at this rate,
/// so a 50 MB message has about 27 minutes.
const MIN_UPLOAD_RATE: u64 = 32 * 1024;

/// The flags a message in a file can carry. `deleted` messages are skipped.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct MailFlags {
    pub(crate) seen: bool,
    pub(crate) answered: bool,
    pub(crate) flagged: bool,
    pub(crate) deleted: bool,
}

/// One message read from a file.
#[derive(Debug)]
pub(crate) struct FileMessage {
    /// The bytes as in the file.
    pub(crate) raw: Vec<u8>,
    pub(crate) flags: MailFlags,
    /// The date to give it, Unix seconds.
    pub(crate) date: Option<i64>,
    /// Its Message-ID, without angle brackets.
    pub(crate) message_id: Option<String>,
    /// The Message-ID had no angle brackets in the file.
    pub(crate) bare_id: bool,
}

/// What a file holds next.
#[derive(Debug)]
pub(crate) enum Item {
    Message(FileMessage),
    /// Over [`MAX_MESSAGE_BYTES`].
    TooLarge,
    /// No header block: this message isn't mail.
    NotMail,
    /// The mbox file doesn't start with a separator: none of it is mail.
    NotMbox,
}

/// Where the messages come from. Each reader is read once, front to back.
pub enum ImportSource<'a> {
    /// One mbox file.
    Mbox(Box<dyn Read + Send + 'a>),
    /// `.eml` files, one message each.
    Eml(Vec<Box<dyn Read + Send + 'a>>),
}

/// What an import did. Every message read is in exactly one count, except
/// `without_message_id`, which tells how many of the imported ones had
/// nothing to guard against importing them again.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImportReport {
    /// Uploaded.
    pub imported: u64,
    /// Already in the folder (or earlier in the same file).
    pub skipped_duplicate: u64,
    /// Over [`MAX_MESSAGE_BYTES`] or the server's limit.
    pub skipped_too_large: u64,
    /// Marked deleted in the file (mbox `X-Status: D`, Thunderbird's
    /// expunged bit).
    pub skipped_deleted: u64,
    /// Refused by the server, or not mail.
    pub failed: u64,
    /// Imported without a Message-ID.
    pub without_message_id: u64,
    /// Stopped by the user; what came before stays imported.
    pub cancelled: bool,
}

/// Why an import stopped, or never started.
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    /// The file isn't mail (a picture, an empty file): nothing was uploaded.
    #[error("not a mail file")]
    NotMail,
    /// Mail can't be imported into that folder (Trash, Drafts, Snoozed, a
    /// virtual folder, one that can't hold messages, another account's).
    #[error("mail can't be imported into this folder")]
    BadTarget,
    /// The account has no server (local-only).
    #[error("the account has no server")]
    Unsupported,
    /// Reading the file failed.
    #[error("the file can't be read")]
    Unreadable,
    /// More than [`MAX_MESSAGES`] messages.
    #[error("too many messages")]
    TooMany,
    /// The folder was deleted on the server.
    #[error("the folder is gone")]
    FolderGone,
    /// The server refuses mail into the folder for now: the account is over
    /// its quota, or the server is busy or at a limit (RFC 5530 §3). Every
    /// later message would get the same answer.
    #[error("the server refuses mail for now")]
    ServerRefused,
    /// The local database failed.
    #[error("store error: {0}")]
    Store(#[from] StoreError),
    /// The IMAP connection failed: whether the message then being sent was
    /// stored is unknown, and it isn't sent again.
    #[error("IMAP error: {0}")]
    Imap(#[from] ImapError),
    /// The JMAP server failed.
    #[error("JMAP error: {0}")]
    Jmap(#[from] JmapError),
}

/// An import that stopped, with what it did before.
#[derive(Debug, thiserror::Error)]
#[error("{error}")]
pub struct ImportStopped {
    /// Why (boxed: the protocol errors are large).
    pub error: Box<ImportError>,
    /// What was done until then.
    pub report: ImportReport,
}

impl From<ImportError> for ImportStopped {
    fn from(error: ImportError) -> Self {
        Self {
            error: Box::new(error),
            report: ImportReport::default(),
        }
    }
}

/// Watches an import: told the progress, asked between messages whether to
/// stop.
pub trait ImportWatch {
    /// What was done so far, and how many bytes of the files were read.
    /// At most every 100 ms, and once at the end.
    fn progress(&self, report: &ImportReport, bytes_read: u64);
    /// Whether to stop before the next message.
    fn cancelled(&self) -> bool;
}

/// The folder to import into, checked: one of `account`'s real folders
/// that holds messages, not Trash, Drafts, Snoozed or a virtual folder.
pub fn check_target(
    store: &Store,
    account: AccountId,
    folder: FolderId,
) -> Result<Folder, ImportError> {
    let Some(target) = store.get_folder(folder)? else {
        return Err(ImportError::BadTarget);
    };
    let details = &target.details;
    let bad = details.account_id != account
        || !details.selectable
        || details.virtual_role.is_some()
        || matches!(details.role, Some(FolderRole::Trash | FolderRole::Drafts))
        || crate::folder_match::is_snoozed(&store.list_folders(account)?, &target);
    if bad {
        return Err(ImportError::BadTarget);
    }
    Ok(target)
}

/// Imports `source` into `folder` over an IMAP session, all in one go. The
/// folder is checked first ([`check_target`]), and a source that isn't
/// mail is refused before anything is sent. A caller that holds the
/// account's lock uses [`ImportRun::imap_batch`] instead, to let sync run
/// between batches.
pub async fn import_imap(
    store: &Store,
    session: &mut Session,
    account: AccountId,
    folder: FolderId,
    source: ImportSource<'_>,
    watch: &dyn ImportWatch,
) -> Result<ImportReport, ImportStopped> {
    let mut run = ImportRun::new(source);
    loop {
        if let Batch::Done(report) = run
            .imap_batch(store, session, account, folder, watch)
            .await?
        {
            return Ok(report);
        }
    }
}

/// Imports `source` into `folder` of the syncer's JMAP account, as
/// [`import_imap`] does.
pub async fn import_jmap(
    syncer: &mut JmapSyncer<'_>,
    account: AccountId,
    folder: FolderId,
    source: ImportSource<'_>,
    watch: &dyn ImportWatch,
) -> Result<ImportReport, ImportStopped> {
    let mut run = ImportRun::new(source);
    loop {
        if let Batch::Done(report) = run.jmap_batch(syncer, account, folder, watch).await? {
            return Ok(report);
        }
    }
}

/// How many messages of a file one batch reads (#3131 review): a caller
/// takes the account's lock for each batch, not for the whole import, so
/// the account's sync runs between two.
pub const BATCH_MESSAGES: u64 = 200;

/// Where a batch left the import.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Batch {
    /// [`BATCH_MESSAGES`] were read and the file goes on.
    More,
    /// The import is over (the end of the files, or cancelled).
    Done(ImportReport),
}

/// An import under way, carried from one batch to the next: what is left
/// of the files and what was done so far.
pub struct ImportRun<'a> {
    items: Items<'a>,
    report: ImportReport,
    /// Hashes of the Message-IDs sent in this run, so memory stays small.
    ids: HashSet<u64>,
    /// The keys of those hashes, random for each run so a crafted file
    /// can't make two Message-IDs collide (#3131 review).
    keys: RandomState,
    /// Messages read so far.
    read: u64,
    /// Of them, not mail.
    not_mail: u64,
    last_progress: Option<Instant>,
    /// Messages one batch reads: [`BATCH_MESSAGES`], fewer in tests.
    batch_size: u64,
}

impl<'a> ImportRun<'a> {
    /// An import of `source` that hasn't started.
    pub fn new(source: ImportSource<'a>) -> Self {
        Self::with_batch(source, BATCH_MESSAGES)
    }

    /// [`Self::new`] with batches of `batch` messages (at least one).
    pub fn with_batch(source: ImportSource<'a>, batch: u64) -> Self {
        Self {
            items: Items::new(source),
            report: ImportReport::default(),
            ids: HashSet::new(),
            keys: RandomState::new(),
            read: 0,
            not_mail: 0,
            last_progress: None,
            batch_size: batch.max(1),
        }
    }

    /// What was done so far.
    pub fn report(&self) -> ImportReport {
        self.report
    }

    /// Imports the next batch into `folder` over an IMAP session. The
    /// folder is checked first ([`check_target`]), at every batch, and a
    /// source that isn't mail is refused before anything is sent.
    pub async fn imap_batch(
        &mut self,
        store: &Store,
        session: &mut Session,
        account: AccountId,
        folder: FolderId,
        watch: &dyn ImportWatch,
    ) -> Result<Batch, ImportStopped> {
        let target = check_target(store, account, folder).map_err(|e| self.target_stop(e))?;
        let mut upload = ImapUpload {
            session,
            name: target.details.remote_name,
            searchable: None,
        };
        self.batch(store, folder, &mut upload, watch).await
    }

    /// Imports the next batch into `folder` of the syncer's JMAP account,
    /// as [`Self::imap_batch`] does.
    pub async fn jmap_batch(
        &mut self,
        syncer: &mut JmapSyncer<'_>,
        account: AccountId,
        folder: FolderId,
        watch: &dyn ImportWatch,
    ) -> Result<Batch, ImportStopped> {
        let store = syncer.import_store();
        check_target(store, account, folder).map_err(|e| self.target_stop(e))?;
        let mailbox = store
            .jmap_mailbox(folder)
            .map_err(ImportError::from)
            .and_then(|m| m.ok_or(ImportError::BadTarget))
            .map_err(|e| self.target_stop(e))?;
        let mut upload = JmapUpload { syncer, mailbox };
        self.batch(store, folder, &mut upload, watch).await
    }

    /// [`Self::stop`] for a folder check that failed. A folder that was
    /// fine for an earlier batch and isn't now was deleted or changed by
    /// the sync between two: [`ImportError::FolderGone`], which carries
    /// what was done.
    fn target_stop(&self, error: ImportError) -> ImportStopped {
        match error {
            ImportError::BadTarget if self.read > 0 => self.stop(ImportError::FolderGone),
            e => self.stop(e),
        }
    }

    fn stop(&self, error: ImportError) -> ImportStopped {
        ImportStopped {
            error: Box::new(error),
            report: self.report,
        }
    }

    async fn batch(
        &mut self,
        store: &Store,
        folder: FolderId,
        upload: &mut impl Upload,
        watch: &dyn ImportWatch,
    ) -> Result<Batch, ImportStopped> {
        let mut taken = 0u64;
        loop {
            if taken == self.batch_size {
                return Ok(Batch::More);
            }
            if watch.cancelled() {
                self.report.cancelled = true;
                break;
            }
            // Here, so a run of skipped messages is shown too.
            if self
                .last_progress
                .is_none_or(|at| at.elapsed() >= PROGRESS_EVERY)
            {
                watch.progress(&self.report, self.items.bytes_read());
                self.last_progress = Some(Instant::now());
            }
            let item = match self.items.next_item() {
                Ok(Some(item)) => item,
                Ok(None) => break,
                Err(_) => return Err(self.stop(ImportError::Unreadable)),
            };
            if self.read == MAX_MESSAGES {
                return Err(self.stop(ImportError::TooMany));
            }
            self.read = self.read.saturating_add(1);
            taken = taken.saturating_add(1);
            self.message(store, folder, upload, item).await?;
        }
        // Nothing but non-mail: nothing was sent.
        if self.read > 0 && self.not_mail == self.read {
            return Err(self.stop(ImportError::NotMail));
        }
        watch.progress(&self.report, self.items.bytes_read());
        Ok(Batch::Done(self.report))
    }

    /// Handles one item read from the files: counts it, and uploads it
    /// unless it is skipped.
    async fn message(
        &mut self,
        store: &Store,
        folder: FolderId,
        upload: &mut impl Upload,
        item: Item,
    ) -> Result<(), ImportStopped> {
        let report = &mut self.report;
        match item {
            Item::NotMbox => return Err(self.stop(ImportError::NotMail)),
            Item::NotMail => {
                self.not_mail = self.not_mail.saturating_add(1);
                report.failed = report.failed.saturating_add(1);
            }
            Item::TooLarge => {
                report.skipped_too_large = report.skipped_too_large.saturating_add(1);
            }
            Item::Message(message) if message.flags.deleted => {
                report.skipped_deleted = report.skipped_deleted.saturating_add(1);
            }
            Item::Message(message) => {
                // A Message-ID's hash, kept instead of the text: 200,000 IDs
                // of up to 998 bytes would be 200 MB.
                let id = message.message_id.as_deref().map(|i| self.keys.hash_one(i));
                if let Some(id_text) = &message.message_id {
                    let search = !message.bare_id;
                    let sent = id.is_some_and(|h| self.ids.contains(&h));
                    match known(store, folder, upload, id_text, search, sent).await {
                        Ok(true) => {
                            report.skipped_duplicate = report.skipped_duplicate.saturating_add(1);
                            return Ok(());
                        }
                        Ok(false) => {}
                        Err(e) => return Err(self.stop(e)),
                    }
                }
                match upload.upload(message).await {
                    Ok(Uploaded::Done) => {
                        report.imported = report.imported.saturating_add(1);
                        match id {
                            Some(id) => {
                                self.ids.insert(id);
                            }
                            None => {
                                report.without_message_id =
                                    report.without_message_id.saturating_add(1);
                            }
                        }
                    }
                    Ok(Uploaded::AlreadyThere) => {
                        report.skipped_duplicate = report.skipped_duplicate.saturating_add(1);
                        self.ids.extend(id);
                    }
                    Ok(Uploaded::TooLarge) => {
                        report.skipped_too_large = report.skipped_too_large.saturating_add(1);
                    }
                    Ok(Uploaded::Refused) => {
                        report.failed = report.failed.saturating_add(1);
                    }
                    Err(e) => return Err(self.stop(e)),
                }
            }
        }
        Ok(())
    }
}

/// What the server did with one message.
enum Uploaded {
    Done,
    /// The server says it has it already.
    AlreadyThere,
    TooLarge,
    Refused,
}

/// Sends one message to the server.
trait Upload {
    /// Whether the folder on the server has a message with Message-ID `id`
    /// (without angle brackets), or `None` when the server can't tell: the
    /// store is asked then.
    async fn has(&mut self, id: &str) -> Result<Option<bool>, ImportError>;

    async fn upload(&mut self, message: FileMessage) -> Result<Uploaded, ImportError>;
}

struct ImapUpload<'s> {
    session: &'s mut Session,
    /// The folder's raw name.
    name: String,
    /// Whether the folder is selected for searching: `None` before the
    /// first search, `Some(false)` when the `SELECT` was refused.
    searchable: Option<bool>,
}

impl Upload for ImapUpload<'_> {
    /// `UID SEARCH HEADER Message-ID` among the messages not deleted (RFC
    /// 9051 §6.4.4): the server, not the store, knows what an import that
    /// stopped half way already sent, and messages outside the synced
    /// window.
    async fn has(&mut self, id: &str) -> Result<Option<bool>, ImportError> {
        if self.searchable.is_none() {
            // A refused SELECT (a folder gone shows at the APPEND) or one
            // without the UID fields leaves the store to tell.
            self.searchable = match self.session.select(&self.name).await {
                Ok(_) => Some(true),
                Err(ImapError::CommandFailed | ImapError::Protocol) => Some(false),
                Err(e) => return Err(ImportError::Imap(e)),
            };
        }
        if self.searchable != Some(true) {
            return Ok(None);
        }
        match self.session.uid_search_live_message_id(id).await {
            Ok(SearchAnswer::Hits(hits)) => Ok(Some(!hits.is_empty())),
            Ok(SearchAnswer::Unknown) | Err(ChangeError::Refused { .. }) => Ok(None),
            Err(ChangeError::Imap(e)) => Err(ImportError::Imap(e)),
        }
    }

    async fn upload(&mut self, message: FileMessage) -> Result<Uploaded, ImportError> {
        // A literal can't carry NUL (RFC 9051 §4.3): the server could
        // never take it.
        if message.raw.contains(&0) {
            return Ok(Uploaded::Refused);
        }
        let raw = crlf(message.raw);
        let options = AppendOptions {
            seen: message.flags.seen,
            answered: message.flags.answered,
            flagged: message.flags.flagged,
            draft: false,
            internal_date: message.date,
            min_upload_rate: Some(MIN_UPLOAD_RATE),
        };
        match self.session.append_with(&self.name, &options, &raw).await {
            Ok(_) => Ok(Uploaded::Done),
            Err(AppendError::TooBig) => Ok(Uploaded::TooLarge),
            // Over quota or refused only for now (`LIMIT`, `UNAVAILABLE`...):
            // every later message would be refused the same way.
            Err(AppendError::OverQuota | AppendError::Refused { transient: true }) => {
                Err(ImportError::ServerRefused)
            }
            Err(AppendError::Refused { transient: false }) => Ok(Uploaded::Refused),
            Err(AppendError::NoFolder) => Err(ImportError::FolderGone),
            Err(AppendError::Imap(e)) => Err(ImportError::Imap(e)),
        }
    }
}

struct JmapUpload<'s, 'a> {
    syncer: &'s JmapSyncer<'a>,
    mailbox: String,
}

impl Upload for JmapUpload<'_, '_> {
    /// The store is asked: `Email/import` itself may also answer
    /// `alreadyExists`.
    async fn has(&mut self, _id: &str) -> Result<Option<bool>, ImportError> {
        Ok(None)
    }

    async fn upload(&mut self, message: FileMessage) -> Result<Uploaded, ImportError> {
        let (session, auth, config) = self.syncer.import_parts();
        let mut slow = config.clone();
        let len = u64::try_from(message.raw.len()).unwrap_or(u64::MAX);
        slow.timeout = config
            .timeout
            .saturating_add(Duration::from_secs(len / MIN_UPLOAD_RATE));
        // A message is CRLF-ended (RFC 5322 §2.1, RFC 8621 §4.8); mbox
        // files are mostly LF.
        let raw = crlf(message.raw);
        let blob = match mailcrane_jmap::upload(session, auth, &slow, raw, "message/rfc822").await {
            Ok(blob) => blob,
            Err(JmapError::TooLarge) => return Ok(Uploaded::TooLarge),
            Err(JmapError::BlobForbidden) => return Ok(Uploaded::Refused),
            Err(e) => return Err(e.into()),
        };
        let keywords = ImportKeywords {
            seen: message.flags.seen,
            answered: message.flags.answered,
            flagged: message.flags.flagged,
        };
        match mailcrane_jmap::import_email(
            session,
            auth,
            config,
            &blob,
            &self.mailbox,
            keywords,
            message.date,
        )
        .await
        {
            Ok(Imported::Created(_)) => Ok(Uploaded::Done),
            Ok(Imported::AlreadyExists(_)) => Ok(Uploaded::AlreadyThere),
            // A SetError for this message (RFC 8620 §5.3, RFC 8621 §4.8).
            // The mailbox was deleted on the server.
            Ok(Imported::NoMailbox) => Err(ImportError::FolderGone),
            Ok(Imported::NotCreated(kind)) => Ok(match kind.as_str() {
                "tooLarge" => Uploaded::TooLarge,
                // Every later message would be refused the same way.
                "overQuota" | "rateLimit" | "forbidden" => {
                    return Err(ImportError::Jmap(JmapError::Method(kind)))
                }
                _ => Uploaded::Refused,
            }),
            // An error for the whole call (accountReadOnly, serverFail...):
            // stop rather than send every message to the same answer.
            Err(e) => Err(e.into()),
        }
    }
}

/// Bare LF line ends as CRLF, as a message in an IMAP literal must have
/// (RFC 9051 §6.3.12, RFC 5322 §2.1). Nothing else changes.
fn crlf(raw: Vec<u8>) -> Vec<u8> {
    let bare = raw
        .iter()
        .enumerate()
        .filter(|&(i, &b)| b == b'\n' && (i == 0 || raw.get(i - 1) != Some(&b'\r')))
        .count();
    if bare == 0 {
        return raw;
    }
    let mut out = Vec::with_capacity(raw.len().saturating_add(bare));
    let mut previous = 0u8;
    for b in raw {
        if b == b'\n' && previous != b'\r' {
            out.push(b'\r');
        }
        out.push(b);
        previous = b;
    }
    out
}

/// Counts the bytes read through it.
struct Counted<R> {
    inner: R,
    read: u64,
}

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read = self
            .read
            .saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
        Ok(n)
    }
}

/// The messages of an [`ImportSource`], in order.
enum Items<'a> {
    Mbox(mbox::MboxReader<BufReader<Counted<Box<dyn Read + Send + 'a>>>>),
    Eml {
        files: std::vec::IntoIter<Box<dyn Read + Send + 'a>>,
        read: u64,
    },
}

impl<'a> Items<'a> {
    fn new(source: ImportSource<'a>) -> Self {
        match source {
            // A large buffer: the file comes over a platform callback.
            ImportSource::Mbox(r) => Self::Mbox(mbox::MboxReader::new(BufReader::with_capacity(
                256 * 1024,
                Counted { inner: r, read: 0 },
            ))),
            ImportSource::Eml(files) => Self::Eml {
                files: files.into_iter(),
                read: 0,
            },
        }
    }

    fn next_item(&mut self) -> io::Result<Option<Item>> {
        match self {
            Self::Mbox(reader) => reader.next_item(),
            Self::Eml { files, read } => {
                let Some(file) = files.next() else {
                    return Ok(None);
                };
                let mut counted = Counted {
                    inner: file,
                    read: 0,
                };
                let item = eml::read_eml(&mut counted);
                *read = read.saturating_add(counted.read);
                item.map(Some)
            }
        }
    }

    fn bytes_read(&self) -> u64 {
        match self {
            Self::Mbox(reader) => reader.input().get_ref().read,
            Self::Eml { read, .. } => *read,
        }
    }
}

/// Whether a message with Message-ID `id` is already in the folder: sent
/// earlier in this run (`sent`), on the server, or,
/// when the server can't tell, in the store and not deleted there. The
/// server is asked only when `search`: its search looks for `<id>`, which
/// misses an id written without angle brackets.
async fn known(
    store: &Store,
    folder: FolderId,
    upload: &mut impl Upload,
    id: &str,
    search: bool,
    sent: bool,
) -> Result<bool, ImportError> {
    if sent {
        return Ok(true);
    }
    if search {
        if let Some(on_server) = upload.has(id).await? {
            return Ok(on_server);
        }
    }
    // The first row is a live one when there is one.
    let Some(row) = store.find_message_by_header(folder, id)? else {
        return Ok(false);
    };
    Ok(store
        .get_message_header(row)?
        .is_some_and(|m| !m.details.flags.deleted))
}

/// What the header block says.
#[derive(Debug, Default)]
pub(crate) struct HeaderFound {
    pub(crate) flags: MailFlags,
    pub(crate) message_id: Option<String>,
    /// The Message-ID had no angle brackets.
    pub(crate) bare_id: bool,
}

/// The header block of `message` without the blank line ending it, or
/// `None` if it doesn't start with one: every line a field (`name:`) or a
/// folded continuation, the first a field, ended by a blank line or the end
/// within [`MAX_HEADER_BYTES`] (RFC 5322 §2.2).
pub(crate) fn header_block(message: &[u8]) -> Option<&[u8]> {
    let mut at = 0usize;
    loop {
        let rest = message.get(at..)?;
        if rest.is_empty() {
            return (at > 0 && at <= MAX_HEADER_BYTES)
                .then(|| message.get(..at))
                .flatten();
        }
        let end = rest
            .iter()
            .position(|&b| b == b'\n')
            .map_or(rest.len(), |i| i.saturating_add(1));
        let line = rest.get(..end)?;
        let text = line.strip_suffix(b"\n").unwrap_or(line);
        let text = text.strip_suffix(b"\r").unwrap_or(text);
        if text.is_empty() {
            return (at > 0 && at <= MAX_HEADER_BYTES)
                .then(|| message.get(..at))
                .flatten();
        }
        let folded = matches!(text.first(), Some(b' ' | b'\t'));
        if (folded && at == 0) || (!folded && !is_field(text)) || text.contains(&0) {
            return None;
        }
        at = at.saturating_add(end);
        if at > MAX_HEADER_BYTES {
            return None;
        }
    }
}

/// `name:` with a field name of printable ASCII (RFC 5322 §3.6.8),
/// allowing spaces before the colon (§4.5.3, obsolete syntax).
fn is_field(line: &[u8]) -> bool {
    let name_len = line
        .iter()
        .take_while(|&&b| (33..=126).contains(&b) && b != b':')
        .count();
    name_len > 0
        && line
            .get(name_len..)
            .unwrap_or_default()
            .iter()
            .find(|&&b| b != b' ' && b != b'\t')
            == Some(&b':')
}

/// The unfolded values of every `name` field in `header`, in order.
pub(crate) fn field_values(header: &[u8], name: &[u8]) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = Vec::new();
    let mut current: Option<Vec<u8>> = None;
    for line in header.split(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if matches!(line.first(), Some(b' ' | b'\t')) {
            if let Some(value) = current.as_mut() {
                value.extend_from_slice(line);
            }
            continue;
        }
        out.extend(current.take());
        let Some(colon) = line.iter().position(|&b| b == b':') else {
            continue;
        };
        let field = line.get(..colon).unwrap_or_default();
        if field.trim_ascii_end().eq_ignore_ascii_case(name) {
            current = Some(
                line.get(colon.saturating_add(1)..)
                    .unwrap_or_default()
                    .to_vec(),
            );
        }
    }
    out.extend(current);
    out
}

/// The flags and Message-ID in `message`'s header block, or `None` if it
/// has none. `Status: R` is read; `X-Status` `A` answered, `F` flagged,
/// `D` deleted; `X-Mozilla-Status` bits 0x1 read, 0x2 replied, 0x4 marked,
/// 0x8 expunged. Other letters, and Dovecot's `X-Keywords`, are ignored.
pub(crate) fn header_flags(message: &[u8]) -> Option<HeaderFound> {
    let header = header_block(message)?;
    let mut flags = MailFlags::default();
    for value in field_values(header, b"Status") {
        flags.seen |= value.contains(&b'R');
    }
    for value in field_values(header, b"X-Status") {
        flags.answered |= value.contains(&b'A');
        flags.flagged |= value.contains(&b'F');
        flags.deleted |= value.contains(&b'D');
    }
    for value in field_values(header, b"X-Mozilla-Status") {
        let bits = std::str::from_utf8(value.trim_ascii())
            .ok()
            .filter(|v| v.len() == 4)
            .and_then(|v| u16::from_str_radix(v, 16).ok());
        if let Some(bits) = bits {
            flags.seen |= bits & 0x1 != 0;
            flags.answered |= bits & 0x2 != 0;
            flags.flagged |= bits & 0x4 != 0;
            flags.deleted |= bits & 0x8 != 0;
        }
    }
    let found = field_values(header, b"Message-ID")
        .into_iter()
        .next()
        .and_then(|v| message_id(&v));
    let bare_id = found.as_ref().is_some_and(|&(_, bare)| bare);
    Some(HeaderFound {
        flags,
        message_id: found.map(|(id, _)| id),
        bare_id,
    })
}

/// A Message-ID value without its angle brackets (RFC 5322 §3.6.4), as the
/// store keeps it.
fn message_id(value: &[u8]) -> Option<(String, bool)> {
    let value = value.trim_ascii();
    let (inner, bare) = match (
        value.iter().position(|&b| b == b'<'),
        value.iter().position(|&b| b == b'>'),
    ) {
        (Some(open), Some(close)) if open < close => {
            (value.get(open.saturating_add(1)..close)?, false)
        }
        _ => (value, true),
    };
    let id = String::from_utf8_lossy(inner).trim().to_string();
    (!id.is_empty() && id.len() <= 998).then_some((id, bare))
}

#[cfg(test)]
mod tests;
