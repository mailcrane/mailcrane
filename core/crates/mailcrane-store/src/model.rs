//! Plain data types stored by the crate.

use crate::error::StoreError;

macro_rules! id_type {
    ($(#[$m:meta])* $name:ident) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub i64);
    };
}

id_type!(
    /// Row id of an account.
    AccountId
);
id_type!(
    /// Row id of a folder.
    FolderId
);
id_type!(
    /// Row id of a thread.
    ThreadId
);
id_type!(
    /// Row id of a message.
    MessageId
);
id_type!(
    /// Row id of an attachment.
    AttachmentId
);

/// Connection security for IMAP and SMTP. Plain text is not an option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Security {
    /// Implicit TLS.
    Tls,
    /// STARTTLS upgrade.
    Starttls,
}

impl Security {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Security::Tls => "tls",
            Security::Starttls => "starttls",
        }
    }
    pub(crate) fn parse(s: &str, column: &'static str) -> Result<Self, StoreError> {
        match s {
            "tls" => Ok(Security::Tls),
            "starttls" => Ok(Security::Starttls),
            _ => Err(StoreError::Corrupt { column }),
        }
    }
}

/// Special-use role of a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderRole {
    /// Inbox.
    Inbox,
    /// Drafts.
    Drafts,
    /// Sent mail.
    Sent,
    /// Archive.
    Archive,
    /// Spam or junk.
    Spam,
    /// Trash.
    Trash,
    /// All mail.
    All,
}

impl FolderRole {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            FolderRole::Inbox => "inbox",
            FolderRole::Drafts => "drafts",
            FolderRole::Sent => "sent",
            FolderRole::Archive => "archive",
            FolderRole::Spam => "spam",
            FolderRole::Trash => "trash",
            FolderRole::All => "all",
        }
    }
    pub(crate) fn parse(s: &str) -> Result<Self, StoreError> {
        Ok(match s {
            "inbox" => FolderRole::Inbox,
            "drafts" => FolderRole::Drafts,
            "sent" => FolderRole::Sent,
            "archive" => FolderRole::Archive,
            "spam" => FolderRole::Spam,
            "trash" => FolderRole::Trash,
            "all" => FolderRole::All,
            _ => return Err(StoreError::Corrupt { column: "role" }),
        })
    }
}

/// An account to insert. Holds no password or token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAccount {
    /// Name shown in the UI.
    pub display_name: String,
    /// Address of the account.
    pub email: String,
    /// IMAP host.
    pub imap_host: String,
    /// IMAP port.
    pub imap_port: u16,
    /// IMAP connection security.
    pub imap_security: Security,
    /// SMTP host.
    pub smtp_host: String,
    /// SMTP port.
    pub smtp_port: u16,
    /// SMTP connection security.
    pub smtp_security: Security,
    /// Login name.
    pub username: String,
}

/// A stored account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// Row id.
    pub id: AccountId,
    /// Account fields.
    pub details: NewAccount,
    /// Unix seconds, UTC.
    pub created_at: i64,
}

/// A virtual folder's kind (#390): a folder whose contents follow from a flag
/// or the server's own judgement, such as Gmail's Starred and Important.
/// Kept apart from [`FolderRole`] on purpose: it only gives the folder a name,
/// an icon and a place among the system folders, and nothing that moves,
/// archives or deletes by role can pick it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VirtualRole {
    /// Starred (flagged) mail, RFC 6154 `\Flagged`.
    Starred,
    /// Gmail's Important, Gmail's own `\Important` attribute.
    Important,
}

impl VirtualRole {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            VirtualRole::Starred => "starred",
            VirtualRole::Important => "important",
        }
    }

    /// The stored text's kind. Unknown text (say, from a newer app) is none,
    /// never an error: the folder just shows as an ordinary one.
    pub(crate) fn parse(s: &str) -> Option<Self> {
        match s {
            "starred" => Some(VirtualRole::Starred),
            "important" => Some(VirtualRole::Important),
            _ => None,
        }
    }
}

/// A folder to insert or update, keyed by `(account, remote_name)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewFolder {
    /// Owning account.
    pub account_id: AccountId,
    /// Name exactly as on the server.
    pub remote_name: String,
    /// Decoded name for display.
    pub display_name: String,
    /// Hierarchy delimiter.
    pub delimiter: Option<String>,
    /// Special-use role.
    pub role: Option<FolderRole>,
    /// IMAP UIDVALIDITY.
    pub uidvalidity: Option<i64>,
    /// IMAP UIDNEXT.
    pub uidnext: Option<i64>,
    /// IMAP HIGHESTMODSEQ.
    pub highestmodseq: Option<i64>,
    /// Whether the folder is subscribed.
    pub is_subscribed: bool,
    /// Whether the folder can be opened. `false` for a `\Noselect` folder
    /// (RFC 9051 §7.3.1) such as Gmail's `[Gmail]` parent: it only holds
    /// other folders and is never `SELECT`ed.
    pub selectable: bool,
    /// A virtual folder's kind, such as Gmail's Starred (#390). Such a
    /// folder has no [`NewFolder::role`].
    pub virtual_role: Option<VirtualRole>,
}

/// A stored folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    /// Row id.
    pub id: FolderId,
    /// Folder fields.
    pub details: NewFolder,
}

/// System flags of a message.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Flags {
    /// `\Seen`.
    pub seen: bool,
    /// `\Flagged`.
    pub flagged: bool,
    /// `\Answered`.
    pub answered: bool,
    /// `\Draft`.
    pub draft: bool,
    /// `\Deleted`.
    pub deleted: bool,
}

/// A message header to insert or update, keyed by `(folder, uid)`.
/// The `*_json` fields hold JSON text produced by the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMessageHeader {
    /// Folder holding the message.
    pub folder_id: FolderId,
    /// IMAP UID.
    pub uid: u32,
    /// `Message-ID` header.
    pub message_id_header: Option<String>,
    /// `In-Reply-To` header.
    pub in_reply_to: Option<String>,
    /// JSON array of referenced ids.
    pub references_json: String,
    /// Thread, if assigned.
    pub thread_id: Option<ThreadId>,
    /// Subject.
    pub subject: String,
    /// Sender display name.
    pub from_name: Option<String>,
    /// Sender address.
    pub from_addr: Option<String>,
    /// JSON array of recipients.
    pub to_json: String,
    /// JSON array of Cc recipients.
    pub cc_json: String,
    /// Header date, unix seconds UTC.
    pub date: i64,
    /// Server arrival date, unix seconds UTC.
    pub internal_date: i64,
    /// Size in bytes.
    pub size: i64,
    /// System flags.
    pub flags: Flags,
    /// JSON array of keywords.
    pub keywords_json: String,
    /// Whether the message has attachments.
    pub has_attachments: bool,
    /// Short preview text.
    pub snippet: String,
    /// The attachment file names the server reported with the header (IMAP
    /// `BODYSTRUCTURE`, JMAP `attachments`; #1441), for search. Written to
    /// the search index only while the message has no downloaded body: the
    /// body's own attachment list wins over what the server said. `None`
    /// when the server didn't say (no `BODYSTRUCTURE` in its answer): the
    /// names already indexed stay.
    pub attachment_names: Option<Vec<String>>,
}

/// The flags the server now reports for a stored message, keyed by
/// `(folder, uid)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFlags {
    /// IMAP UID.
    pub uid: u32,
    /// System flags.
    pub flags: Flags,
    /// JSON array of keywords.
    pub keywords_json: String,
}

/// What [`Store::apply_remote_changes`] did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RemoteApplied {
    /// Rows deleted or whose flags were overwritten.
    pub changed: usize,
    /// Flag changes left out because the message has a queued action (its
    /// local state wins until the action is done), counted even when they
    /// agree with it: an Undo can still move the row away (#659). The caller
    /// mustn't record
    /// the server's state as fully applied: keep the old `HIGHESTMODSEQ`, so
    /// the change is asked for again (#632).
    pub held_back: usize,
    /// The messages whose change was held back, for when the cursor must
    /// move on anyway and owes them a re-read (#708).
    pub held_ids: Vec<MessageId>,
}

/// Whether the raw body is cached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyState {
    /// Not downloaded.
    None,
    /// Cached in `message_bodies`.
    Fetched,
}

/// What search has seen of a message's text (#2052): the
/// `messages.text_state` column of migration 0060.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextState {
    /// Not searched: no body downloaded and no text part indexed yet.
    NotSearched,
    /// Indexed from the whole downloaded body.
    WholeBody,
    /// Indexed from the text part only; the body is not downloaded.
    TextPart,
    /// Tried, and there is no text to index (no text part, over the cap,
    /// undecodable).
    NoText,
}

impl TextState {
    /// The value stored in `messages.text_state`.
    pub fn code(self) -> i64 {
        match self {
            Self::NotSearched => 0,
            Self::WholeBody => 1,
            Self::TextPart => 2,
            Self::NoText => 3,
        }
    }
}

/// A stored message header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageHeader {
    /// Row id.
    pub id: MessageId,
    /// Header fields.
    pub details: NewMessageHeader,
    /// Body cache state.
    pub body_state: BodyState,
    /// Colour flags kept on this device only, as a JSON array of keywords:
    /// set where the server couldn't store them (#262). Sync never writes it.
    pub local_keywords_json: String,
    /// The sender's priority (#264), set at header sync.
    pub priority: Priority,
    /// A placeholder for a message whose headers couldn't be read (#3214):
    /// no sender, subject or thread. No sync asks for its headers again; a
    /// header read that stores the same UID anyway writes over it.
    pub unreadable: bool,
}

/// How much of a conversation [`crate::Store::thread_messages`] reads
/// (#2905): any sender can grow one thread with the same `References`, so it
/// is never read in whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThreadRead<'a> {
    /// Most messages read, the newest by [`MessageHeader::arrival`].
    pub newest: u32,
    /// Most unread messages older than those also read, the newest of them
    /// (#2905 review).
    pub older: u32,
    /// Messages the caller already shows, all kept in the read while they are
    /// in the conversation, so one read meanwhile never leaves (#2905
    /// review). The caller bounds how many.
    pub keep: &'a [MessageId],
}

impl ThreadRead<'static> {
    /// Every message (tests and tools).
    pub const ALL: Self = Self {
        newest: u32::MAX,
        older: 0,
        keep: &[],
    };
}

/// A place in a conversation's arrival order (#2931): newest first by
/// [`MessageHeader::arrival`], then by id, as [`crate::Store::thread_messages`]
/// ranks it. A page of older messages starts strictly after it. A position,
/// not a row: the message it was taken from may have gone since.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArrivalKey {
    pub arrival: i64,
    pub id: MessageId,
}

impl ArrivalKey {
    /// `header`'s place.
    pub fn of(header: &MessageHeader) -> Self {
        Self {
            arrival: header.arrival(),
            id: header.id,
        }
    }
}

/// A bounded read of a conversation ([`crate::Store::read_thread`]) or a page
/// of its older messages ([`crate::Store::thread_messages_before`]), #2931.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadMessages {
    /// Oldest first by date, as [`crate::Store::thread_messages`] returns them.
    pub messages: Vec<MessageHeader>,
    /// How many messages of the conversation the read left out (#2935): not
    /// in it and not among the ones the caller keeps. Copies counted once,
    /// Trash, Spam and hidden ones not at all, as the read counts. Saturates.
    pub left_out: u32,
    /// Where the next page of older ones starts, while any is left out: every
    /// message newer than it is in the read or kept, and each one left out is
    /// older.
    pub next: Option<ArrivalKey>,
}

impl MessageHeader {
    /// When the message arrived (#2905 review): the server's arrival time
    /// (`internal_date`) when known, else the `Date:` header. The order a
    /// conversation read picks its newest messages by
    /// ([`crate::Store::thread_messages`]); the sender writes `Date:`, so it
    /// only orders what is shown.
    pub fn arrival(&self) -> i64 {
        if self.details.internal_date > 0 {
            self.details.internal_date
        } else {
            self.details.date
        }
    }
}

/// How urgent the sender marked a message (#264), as stored in `messages.priority`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Priority {
    /// Urgent.
    High,
    /// No priority given, or normal.
    #[default]
    Normal,
    /// Not urgent.
    Low,
}

impl Priority {
    /// The name stored in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Normal => "normal",
            Self::Low => "low",
        }
    }

    /// From the stored name; anything else is normal.
    pub fn parse(s: &str) -> Self {
        match s {
            "high" => Self::High,
            "low" => Self::Low,
            _ => Self::Normal,
        }
    }
}

/// The message a row must still hold for a delayed write keyed by its id to
/// apply (#503). Row ids are reused once a row is deleted (`INTEGER PRIMARY
/// KEY`), so a write that started for one message could otherwise land on
/// another that took the id meanwhile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowIdentity<'a> {
    /// An IMAP message: its folder, the folder's `UIDVALIDITY` and its UID
    /// (RFC 9051 §2.3.1.1).
    Imap {
        folder: FolderId,
        uidvalidity: i64,
        uid: u32,
    },
    /// A JMAP email: its account and its Email id (RFC 8621 §4.1.1).
    Jmap {
        account: AccountId,
        email_id: &'a str,
    },
}

/// A downloaded message ready to store: the raw bytes and what was parsed
/// from them.
#[derive(Debug, Clone, Copy)]
pub struct FetchedBody<'a> {
    pub raw: &'a [u8],
    /// Unix seconds.
    pub fetched_at: i64,
    pub snippet: &'a str,
    /// `None` for a body that couldn't be parsed: the stored attachment
    /// list, the searchable names and the paperclip stay (#1438).
    pub attachments: Option<BodyFiles<'a>>,
    /// Text indexed for search.
    pub body_text: &'a str,
}

/// A parsed body's files: every part, for the attachments table, and
/// whether the reader lists any of them, which is the paperclip
/// (`has_attachments`, #1405). Whether a part is listed can depend on the
/// body's HTML (`mailcrane_mime::listed`), so the parser decides it.
#[derive(Debug, Clone, Copy)]
pub struct BodyFiles<'a> {
    pub parts: &'a [NewAttachment],
    /// Whether the reader lists at least one of `parts`.
    pub listed: bool,
}

impl<'a> BodyFiles<'a> {
    /// `parts`, every one of them listed. Only for parts known to hold no
    /// inline image the body shows, as in tests: a downloaded body's
    /// paperclip comes from `mailcrane_mime::listed_part_ids`.
    #[must_use]
    pub fn all_listed(parts: &'a [NewAttachment]) -> Self {
        Self {
            parts,
            listed: !parts.is_empty(),
        }
    }
}

/// Attachment metadata to insert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAttachment {
    /// MIME part path.
    pub part_id: String,
    /// File name, if any.
    pub filename: Option<String>,
    /// Content type.
    pub mime_type: String,
    /// Size in bytes.
    pub size: i64,
    /// Content-ID, if any.
    pub content_id: Option<String>,
    /// Whether the part is inline.
    pub is_inline: bool,
}

/// Stored attachment metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentMeta {
    /// Row id.
    pub id: AttachmentId,
    /// Owning message.
    pub message_id: MessageId,
    /// Attachment fields.
    pub details: NewAttachment,
}
