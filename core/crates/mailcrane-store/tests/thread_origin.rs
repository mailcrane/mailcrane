//! A conversation opened from a conversation row of Trash or Spam (#2150).
//! The row counts that folder's messages of the thread; the conversation read
//! left Trash and Spam out, so a conversation held only there read back empty
//! and closed at once. Read with that folder as its origin, it shows the
//! folder's messages; every other read is unchanged.
//!
//! Each expected list comes from the rows the test inserts (which folder,
//! which role), never from the read under test.

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

fn new_account(store: &Store, name: &str) -> Result<AccountId, StoreError> {
    store.insert_account(&NewAccount {
        display_name: name.into(),
        email: format!("{name}@example.org"),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: name.into(),
    })
}

fn new_folder(
    store: &Store,
    account: AccountId,
    name: &str,
    role: Option<FolderRole>,
) -> Result<FolderId, StoreError> {
    store.upsert_folder(&NewFolder {
        account_id: account,
        remote_name: name.into(),
        display_name: name.into(),
        delimiter: Some("/".into()),
        role,
        uidvalidity: Some(1),
        uidnext: Some(100),
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    })
}

/// An account with every special folder, and one conversation to fill.
struct Mailbox {
    store: Store,
    account: AccountId,
    thread: ThreadId,
    inbox: FolderId,
    trash: FolderId,
    spam: FolderId,
    archive: FolderId,
    sent: FolderId,
    drafts: FolderId,
    all_mail: FolderId,
    next_uid: std::cell::Cell<u32>,
}

impl Mailbox {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let store = Store::open_in_memory()?;
        let account = new_account(&store, "alice")?;
        let inbox = new_folder(&store, account, "INBOX", Some(FolderRole::Inbox))?;
        let trash = new_folder(&store, account, "Trash", Some(FolderRole::Trash))?;
        let spam = new_folder(&store, account, "Spam", Some(FolderRole::Spam))?;
        let archive = new_folder(&store, account, "Archive", Some(FolderRole::Archive))?;
        let sent = new_folder(&store, account, "Sent", Some(FolderRole::Sent))?;
        let drafts = new_folder(&store, account, "Drafts", Some(FolderRole::Drafts))?;
        let all_mail = new_folder(&store, account, "All Mail", Some(FolderRole::All))?;
        let thread = store.create_thread(account, "Plans", 100)?;
        Ok(Self {
            store,
            account,
            thread,
            inbox,
            trash,
            spam,
            archive,
            sent,
            drafts,
            all_mail,
            next_uid: std::cell::Cell::new(1),
        })
    }

    /// A message of the conversation in `folder`, with its own Message-ID.
    fn message(&self, folder: FolderId, date: i64) -> Result<MessageId, StoreError> {
        let uid = self.next_uid.get();
        self.next_uid.set(uid + 1);
        self.row(folder, uid, &format!("m{uid}@example.org"), date, false)
    }

    fn row(
        &self,
        folder: FolderId,
        uid: u32,
        message_id: &str,
        date: i64,
        deleted: bool,
    ) -> Result<MessageId, StoreError> {
        let id = self.store.upsert_message_header(&NewMessageHeader {
            folder_id: folder,
            uid,
            message_id_header: Some(message_id.into()),
            in_reply_to: None,
            references_json: "[]".into(),
            thread_id: None,
            subject: "Plans".into(),
            from_name: Some("Bob".into()),
            from_addr: Some("bob@example.org".into()),
            to_json: "[]".into(),
            cc_json: "[]".into(),
            date,
            internal_date: date,
            size: 500,
            flags: Flags {
                deleted,
                ..Flags::default()
            },
            keywords_json: "[]".into(),
            has_attachments: false,
            snippet: String::new(),
            attachment_names: None,
        })?;
        self.store
            .set_message_thread(id, self.thread, "Plans", 0, date)?;
        Ok(id)
    }

    fn read(&self, origin: Option<FolderId>) -> Result<Vec<MessageId>, StoreError> {
        Ok(self
            .store
            .thread_messages(self.thread, origin, ThreadRead::ALL)?
            .iter()
            .map(|h| h.id)
            .collect())
    }

    /// What the folder's conversation row stands for.
    fn row_ids(&self, folder: FolderId) -> Result<Vec<MessageId>, StoreError> {
        let mut ids = self
            .store
            .thread_message_ids_in_folder(folder, self.thread)?;
        ids.reverse();
        Ok(ids)
    }
}

/// Criterion 1: a 3-message conversation wholly in Trash shows its 3
/// messages, the ones its row counts, from Trash. Read with no origin, it is
/// still empty (unchanged).
#[test]
fn a_conversation_wholly_in_trash_opens_from_trash() -> R {
    let m = Mailbox::new()?;
    let a = m.message(m.trash, 100)?;
    let b = m.message(m.trash, 200)?;
    let c = m.message(m.trash, 300)?;
    assert_eq!(m.read(Some(m.trash))?, [a, b, c]);
    assert_eq!(m.read(Some(m.trash))?, m.row_ids(m.trash)?);
    assert!(m.read(None)?.is_empty());
    Ok(())
}

/// Criterion 2: the same for Spam.
#[test]
fn a_conversation_wholly_in_spam_opens_from_spam() -> R {
    let m = Mailbox::new()?;
    let a = m.message(m.spam, 100)?;
    let b = m.message(m.spam, 200)?;
    let c = m.message(m.spam, 300)?;
    assert_eq!(m.read(Some(m.spam))?, [a, b, c]);
    assert_eq!(m.read(Some(m.spam))?, m.row_ids(m.spam)?);
    assert!(m.read(None)?.is_empty());
    Ok(())
}

/// Criteria 3 and 4: 2 messages in the Inbox and 1 in Trash. From the Inbox
/// (or with no origin: the Unified Inbox, search) the 2; from Trash the 1. A
/// reply anyone could thread onto a trashed conversation lands in the Inbox,
/// and Trash never shows it.
#[test]
fn a_mixed_conversation_shows_the_origin_folders_messages() -> R {
    let m = Mailbox::new()?;
    let first = m.message(m.inbox, 100)?;
    let trashed = m.message(m.trash, 200)?;
    let reply = m.message(m.inbox, 300)?;
    assert_eq!(m.read(None)?, [first, reply]);
    assert_eq!(m.read(Some(m.inbox))?, [first, reply]);
    assert_eq!(m.read(Some(m.trash))?, [trashed]);
    Ok(())
}

/// Tricky input: a conversation split over Trash and Spam. From Trash only
/// the Trash rows, from Spam only the Spam ones.
#[test]
fn a_conversation_split_over_trash_and_spam_shows_one_folder() -> R {
    let m = Mailbox::new()?;
    let in_trash = m.message(m.trash, 100)?;
    let in_spam = m.message(m.spam, 200)?;
    assert_eq!(m.read(Some(m.trash))?, [in_trash]);
    assert_eq!(m.read(Some(m.spam))?, [in_spam]);
    assert!(m.read(None)?.is_empty());
    Ok(())
}

/// Tricky input: one message copied into both the Inbox and Trash (Gmail
/// labels). From Trash it shows once, by its Trash copy, though the Inbox copy
/// is older and would be the one kept across folders.
#[test]
fn a_copy_in_inbox_and_trash_shows_once_from_trash() -> R {
    let m = Mailbox::new()?;
    let in_inbox = m.row(m.inbox, 50, "copy@example.org", 100, false)?;
    let in_trash = m.row(m.trash, 60, "copy@example.org", 100, false)?;
    assert_eq!(m.read(None)?, [in_inbox]);
    assert_eq!(m.read(Some(m.trash))?, [in_trash]);
    Ok(())
}

/// Tricky input: a row a queued move hides, and one flagged `\Deleted`, stay
/// out of a Trash conversation.
#[test]
fn hidden_and_deleted_rows_stay_out_from_trash() -> R {
    let m = Mailbox::new()?;
    let kept = m.message(m.trash, 100)?;
    let moving = m.message(m.trash, 200)?;
    m.row(m.trash, 70, "gone@example.org", 300, true)?;
    let uid = m
        .store
        .get_message_header(moving)?
        .ok_or("row")?
        .details
        .uid;
    m.store.queue_op(
        m.account,
        OpKind::Move,
        m.trash,
        Some(m.inbox),
        &[OpMessage {
            message_id: moving,
            uid,
        }],
        1,
    )?;
    assert_eq!(m.read(Some(m.trash))?, [kept]);
    assert_eq!(m.read(Some(m.trash))?, m.row_ids(m.trash)?);
    Ok(())
}

/// Tricky input: an origin that isn't a folder (removed by a sync), or is
/// another account's Trash, reads as with none: never an error, never empty
/// where the default read isn't (#785).
#[test]
fn an_unknown_or_foreign_origin_reads_as_none() -> R {
    let m = Mailbox::new()?;
    let first = m.message(m.inbox, 100)?;
    m.message(m.trash, 200)?;
    let other = new_account(&m.store, "bob")?;
    let other_trash = new_folder(&m.store, other, "Trash", Some(FolderRole::Trash))?;
    assert_eq!(m.read(Some(FolderId(987_654)))?, [first]);
    assert_eq!(m.read(Some(other_trash))?, [first]);
    Ok(())
}

/// Tricky input: a thread of one message in Trash (a plain row in the list)
/// reads as that message from Trash.
#[test]
fn a_single_message_in_trash_reads_from_trash() -> R {
    let m = Mailbox::new()?;
    let only = m.message(m.trash, 100)?;
    assert_eq!(m.read(Some(m.trash))?, [only]);
    Ok(())
}

/// Same root cause elsewhere: Archive, Sent, Drafts and All Mail were never
/// left out. A conversation wholly in each opens from it, as it did before,
/// with or without the origin.
#[test]
fn other_special_folders_open_as_before() -> R {
    for pick in 0..4 {
        let m = Mailbox::new()?;
        let folder = [m.archive, m.sent, m.drafts, m.all_mail][pick];
        let a = m.message(folder, 100)?;
        let b = m.message(folder, 200)?;
        assert_eq!(m.read(None)?, [a, b], "folder {pick}");
        assert_eq!(m.read(Some(folder))?, [a, b], "folder {pick}");
    }
    Ok(())
}
