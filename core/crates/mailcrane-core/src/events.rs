//! Events the core sends to the apps, so they never have to poll.
//!
//! Events carry ids and error kinds only: never message content, addresses
//! or server text.

pub use mailcrane_store::{AccountId, FolderId, MessageId};

/// Why a sync failed, in terms an app can act on. Carries no server text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncErrorKind {
    /// The server could not be reached, or the connection dropped.
    Network,
    /// TLS failed, including an untrusted certificate.
    Tls,
    /// The server refused the credentials.
    Auth,
    /// The provider no longer accepts the account's sign-in: its OAuth
    /// refresh token expired or was revoked (`invalid_grant`, RFC 6749
    /// §5.2; weekly in Google's Testing mode). Nothing retries it; the user
    /// signs in again for the same account (#663).
    SignInAgain,
    /// The server doesn't allow logging in this way at all (`LOGINDISABLED`,
    /// RFC 9051 §7.2.2): a server policy, not the password (#766).
    LoginDisabled,
    /// The server knows the account but won't let it in
    /// (`[AUTHORIZATIONFAILED]`, `[CONTACTADMIN]`, a JMAP `403` on the session
    /// or an API request): the provider has to fix it; a new password won't
    /// (#766). A `403` on one download is [`SyncErrorKind::DownloadRefused`].
    AccountRefused,
    /// The server sent something unexpected, or refused a command.
    Protocol,
    /// The server took too long.
    Timeout,
    /// The local database failed.
    Storage,
    /// The folder, or the account, does not exist (any more). For
    /// [`CoreEvent::ActionFailed`] of a move: the move's destination folder
    /// was deleted, here or on the server, before the move was finished;
    /// its messages show again where they were, and only there (#1430). If
    /// the server had already expunged one, the next sync removes it.
    NotFound,
    /// The message is gone: moved or deleted on the server, or no longer
    /// stored here (#748). Not a folder problem.
    MessageGone,
    /// The server refused to hand over this message's content (a JMAP `403`
    /// on its blob, RFC 8620 §6.2, #814).
    DownloadRefused,
    /// The server answered for this message without its content (an IMAP
    /// `BODY[] NIL`, or only part of it), as a server with a damaged mail
    /// file does every time (#2478). Not a timeout: trying again gets the
    /// same answer until the server is fixed.
    NoBody,
    /// The folder's `UIDVALIDITY` changed; sync the folder again. For
    /// [`CoreEvent::ActionFailed`]: the folder was refreshed from the server
    /// (renumbered, or a JMAP server couldn't say what changed), so a change
    /// queued there was dropped.
    FolderReset,
    /// For [`CoreEvent::ActionFailed`] only (#541): a move or delete was
    /// partly done on the server when its folder was refreshed, and couldn't
    /// be finished. A moved message may now be in both folders, or a deleted
    /// one only marked deleted.
    FolderResetUnfinished,
    /// Another sync was writing to the local database and kept it busy.
    /// Local and passing: nothing is wrong with the server or the account,
    /// and the next sync works. Apps shouldn't show it as an error.
    Busy,
}

/// Which action the server refused, in [`CoreEvent::ActionFailed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionKind {
    /// Mark as read.
    MarkRead,
    /// Mark as unread.
    MarkUnread,
    /// Flag.
    Flag,
    /// Remove the flag.
    Unflag,
    /// Move, archive or move to Trash.
    Move,
    /// Delete for good.
    Delete,
    /// Set or clear a colour flag (#262).
    ColourFlag,
}

/// Something changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreEvent {
    /// The folder itself changed, for example its cache was cleared because
    /// the server renumbered its messages.
    FolderChanged {
        /// The folder.
        folder_id: FolderId,
    },
    /// Messages in the folder were added or changed.
    MessagesChanged {
        /// The folder.
        folder_id: FolderId,
    },
    /// A sync failed. Everything that completed before the failure is kept.
    SyncError {
        /// The account being synced.
        account_id: AccountId,
        /// What kind of failure.
        kind: SyncErrorKind,
    },
    /// A queued message action won't be carried out; tell the user. Either
    /// the server refused it for good (its local change was undone, so the
    /// messages are back as they were), or its folder was refreshed from the
    /// server (`reason` [`SyncErrorKind::FolderReset`], or
    /// [`SyncErrorKind::FolderResetUnfinished`] for a move or delete left
    /// partly done, #541); then the folder's messages come again from the
    /// server.
    ActionFailed {
        /// The messages' account.
        account_id: AccountId,
        /// What was refused.
        action: ActionKind,
        /// The messages it was applied to.
        message_ids: Vec<MessageId>,
        /// Why, as far as can be told without server text.
        reason: SyncErrorKind,
    },
    /// The account's server can't store colour flags (no `\*` in
    /// `PERMANENTFLAGS`, RFC 9051 §7.1), so they're kept on this device only
    /// (#262). Sent once per account, the first time.
    ColourFlagsLocalOnly {
        /// The account.
        account_id: AccountId,
    },
}

/// Receives events. The apps register one; it may be called from any thread
/// and must not block.
pub trait EventListener: Send + Sync {
    /// Called for every event.
    fn on_event(&self, event: CoreEvent);
}

/// A listener that ignores everything.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoListener;

impl EventListener for NoListener {
    fn on_event(&self, _event: CoreEvent) {}
}
