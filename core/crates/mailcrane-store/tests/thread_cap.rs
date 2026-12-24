//! A conversation's read is capped at its newest messages (#2905): any
//! sender can grow one thread with the same `References`, and reading it in
//! whole could run a phone out of memory.
//!
//! Each expected list comes from the rows the test inserts (their dates and
//! ids), never from the read under test. The cap is written as a number here,
//! not imported.

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

/// The cap the app reads with, as a number (the FFI's `MAX_THREAD_MESSAGES`).
const CAP: u32 = 500;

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

struct Mailbox {
    store: Store,
    thread: ThreadId,
    inbox: FolderId,
    trash: FolderId,
    all_mail: FolderId,
    next_uid: std::cell::Cell<u32>,
}

impl Mailbox {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let store = Store::open_in_memory()?;
        let account = store.insert_account(&NewAccount {
            display_name: "alice".into(),
            email: "alice@example.org".into(),
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.org".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: "alice".into(),
        })?;
        let inbox = new_folder(&store, account, "INBOX", Some(FolderRole::Inbox))?;
        let trash = new_folder(&store, account, "Trash", Some(FolderRole::Trash))?;
        let all_mail = new_folder(&store, account, "All Mail", Some(FolderRole::All))?;
        let thread = store.create_thread(account, "Flood", 1)?;
        Ok(Self {
            store,
            thread,
            inbox,
            trash,
            all_mail,
            next_uid: std::cell::Cell::new(1),
        })
    }

    /// A message of the conversation in `folder`, as `message_id`, all with
    /// the same `References`.
    fn row(
        &self,
        folder: FolderId,
        message_id: Option<&str>,
        date: i64,
    ) -> Result<MessageId, StoreError> {
        self.arrived(folder, message_id, date, date)
    }

    /// [`Mailbox::row`], dated `date` by its sender, which reached the server
    /// at `arrived`.
    fn arrived(
        &self,
        folder: FolderId,
        message_id: Option<&str>,
        date: i64,
        arrived: i64,
    ) -> Result<MessageId, StoreError> {
        let uid = self.next_uid.get();
        self.next_uid.set(uid + 1);
        let id = self.store.upsert_message_header(&NewMessageHeader {
            folder_id: folder,
            uid,
            message_id_header: message_id.map(Into::into),
            in_reply_to: None,
            references_json: "[\"root@example.org\"]".into(),
            thread_id: None,
            subject: "Re: Flood".into(),
            from_name: Some("Bob".into()),
            from_addr: Some("bob@example.org".into()),
            to_json: "[]".into(),
            cc_json: "[]".into(),
            date,
            internal_date: arrived,
            size: 500,
            flags: Flags::default(),
            keywords_json: "[]".into(),
            has_attachments: false,
            snippet: String::new(),
            attachment_names: None,
        })?;
        self.store
            .set_message_thread(id, self.thread, "flood", 0, date)?;
        Ok(id)
    }

    /// `n` messages in `folder` dated 1..=n (or all on `same_date`), in one
    /// transaction: their ids, oldest first. With no Message-ID, so each is a
    /// message of its own: a row with one takes longer to insert the more
    /// the folder holds, which made 20,000 take minutes in a debug build.
    fn fill(
        &self,
        folder: FolderId,
        n: u32,
        same_date: Option<i64>,
    ) -> Result<Vec<MessageId>, StoreError> {
        self.store.in_transaction(|_| {
            (1..=n)
                .map(|i| {
                    let date = same_date.unwrap_or(i64::from(i));
                    self.row(folder, None, date)
                })
                .collect()
        })
    }

    fn read(&self, origin: Option<FolderId>) -> Result<Vec<MessageId>, StoreError> {
        Ok(self
            .store
            .thread_messages(self.thread, origin, CAP)?
            .iter()
            .map(|h| h.id)
            .collect())
    }
}

/// The newest `CAP` of `ids` (oldest first), oldest first.
fn newest(ids: &[MessageId]) -> Vec<MessageId> {
    let cap = CAP as usize;
    ids[ids.len().saturating_sub(cap)..].to_vec()
}

/// 0, 1, 500 and 501 messages: each reads at most the newest 500, oldest
/// first; at 501 the oldest is left out.
#[test]
fn a_conversation_reads_at_most_its_newest_500() -> R {
    for n in [0, 1, 500, 501] {
        let m = Mailbox::new()?;
        let ids = m.fill(m.inbox, n, None)?;
        let got = m.read(None)?;
        assert_eq!(got, newest(&ids), "{n} messages");
        assert_eq!(got.len(), (n as usize).min(500), "{n} messages");
        if n == 501 {
            assert!(!got.contains(&ids[0]), "the oldest of 501 is left out");
        }
    }
    Ok(())
}

/// All on one date: `id` breaks the tie, so the same 500 come every read.
#[test]
fn one_date_for_all_picks_the_same_newest_by_id() -> R {
    let m = Mailbox::new()?;
    let ids = m.fill(m.inbox, 501, Some(7))?;
    let first = m.read(None)?;
    assert_eq!(first, newest(&ids));
    assert_eq!(m.read(None)?, first, "a second read picks the same ones");
    Ok(())
}

/// Each message also has a copy in All Mail: copies are folded before the
/// cap, so 500 rows are 500 messages, not 250 messages twice.
#[test]
fn copies_are_one_before_the_cap_counts() -> R {
    let m = Mailbox::new()?;
    let ids = m.store.in_transaction(|_| {
        (1..=501i64)
            .map(|i| {
                let id = format!("m{i}@example.org");
                let inbox = m.row(m.inbox, Some(&id), i)?;
                let all = m.row(m.all_mail, Some(&id), i)?;
                Ok((inbox, all))
            })
            .collect::<Result<Vec<_>, StoreError>>()
    })?;
    let got = m.read(None)?;
    assert_eq!(got.len(), 500);
    // One copy of each of the newest 500 (the Inbox one: a copy outside All
    // Mail ranks first), never the oldest message.
    let expected: Vec<MessageId> = ids[1..].iter().map(|(inbox, _)| *inbox).collect();
    assert_eq!(got, expected);
    Ok(())
}

/// Opened from its Trash row (#2150): the cap applies to Trash's messages of
/// the thread; with no origin, Trash is still left out.
#[test]
fn from_a_trash_row_the_cap_applies_to_trash() -> R {
    let m = Mailbox::new()?;
    let ids = m.fill(m.trash, 501, None)?;
    assert_eq!(m.read(Some(m.trash))?, newest(&ids));
    assert!(m.read(None)?.is_empty());
    Ok(())
}

/// A message arriving later is among the newest, so it is read.
#[test]
fn a_new_message_shows_in_a_capped_read() -> R {
    let m = Mailbox::new()?;
    let mut ids = m.fill(m.inbox, 500, None)?;
    ids.push(m.row(m.inbox, Some("late@example.org"), 10_000)?);
    let got = m.read(None)?;
    assert_eq!(got.last(), ids.last());
    assert_eq!(got, newest(&ids));
    Ok(())
}

/// 20,000 messages in one conversation: the read takes under a second and
/// returns the newest 500.
#[test]
fn a_20000_message_conversation_reads_500_quickly() -> R {
    let m = Mailbox::new()?;
    let ids = m.fill(m.inbox, 20_000, None)?;
    let started = std::time::Instant::now();
    let got = m.read(None)?;
    let took = started.elapsed();
    assert_eq!(got, newest(&ids));
    assert!(
        took < std::time::Duration::from_secs(1),
        "read took {took:?}"
    );
    Ok(())
}

/// #2905 self-review: the sender writes `Date:`. 500 messages dated far in
/// the future never push out a reply that reached the server after them.
#[test]
fn a_future_date_never_pushes_a_later_reply_out() -> R {
    let m = Mailbox::new()?;
    const DAY: i64 = 86_400;
    const Y2099: i64 = 4_070_908_800;
    let now = 1_800_000_000;
    let earlier = m.arrived(m.inbox, None, now - DAY, now - DAY)?;
    let flood = m.store.in_transaction(|_| {
        (0..500)
            .map(|i| m.arrived(m.inbox, None, Y2099 + i, now + i))
            .collect::<Result<Vec<_>, _>>()
    })?;
    let reply = m.arrived(m.inbox, None, now + DAY, now + DAY)?;

    let read = m.read(None)?;
    assert_eq!(read.len(), CAP as usize);
    assert!(read.contains(&reply), "the reply that arrived last shows");
    assert!(!read.contains(&earlier), "the oldest arrival is left out");
    // Still in date order: the reply first, then the flood its sender dated later.
    assert_eq!(read[0], reply);
    assert_eq!(read[1..], flood[1..]);
    Ok(())
}
