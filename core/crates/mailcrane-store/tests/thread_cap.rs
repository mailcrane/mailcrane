//! A conversation's read is capped at its newest messages (#2905): any
//! sender can grow one thread with the same `References`, and reading it in
//! whole could run a phone out of memory.
//!
//! Each expected list comes from the rows the test inserts (their dates and
//! ids), never from the read under test. The bounds are written as numbers
//! here, not imported. Rows are read (`\Seen`) unless a test says otherwise,
//! so the second bound, on older unread ones, only shows where a test asks.

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

/// The cap the app reads with, as a number (the FFI's `MAX_THREAD_MESSAGES`).
const CAP: u32 = 500;

/// The older unread (or shown) messages the app also reads, as a number (the
/// FFI's `MAX_OLDER`, #2905 review).
const OLDER_UNREAD: u32 = 250;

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
    account: AccountId,
    thread: ThreadId,
    inbox: FolderId,
    trash: FolderId,
    all_mail: FolderId,
    next_uid: std::cell::Cell<u32>,
    /// Whether the rows inserted next are read.
    seen: std::cell::Cell<bool>,
}

impl Mailbox {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        Self::with(Store::open_in_memory()?)
    }

    /// [`Mailbox::new`] in `store`.
    fn with(store: Store) -> Result<Self, Box<dyn std::error::Error>> {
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
            account,
            thread,
            inbox,
            trash,
            all_mail,
            next_uid: std::cell::Cell::new(1),
            seen: std::cell::Cell::new(true),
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
            flags: Flags {
                seen: self.seen.get(),
                ..Flags::default()
            },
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
        self.read_keeping(origin, &[])
    }

    /// [`Mailbox::read`] by a screen that already shows `keep`.
    fn read_keeping(
        &self,
        origin: Option<FolderId>,
        keep: &[MessageId],
    ) -> Result<Vec<MessageId>, StoreError> {
        let read = ThreadRead {
            newest: CAP,
            older: OLDER_UNREAD,
            keep,
        };
        Ok(self
            .store
            .thread_messages(self.thread, origin, read)?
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

/// 20,000 messages in one conversation: the read returns the newest 500.
/// Read again by a screen showing 750, the most the app passes (#2905
/// review), each of the 750 oldest is kept with the newest 500: the keep list
/// is resolved once, not once per row (about 15M lookups). One test, so the
/// 20,000 rows are inserted once and no second fill runs beside the timing.
///
/// The bounds (#3133): shared runners vary by 2–3x, so each sits at least 3x
/// above the fast path and at least 3x below the slow one. Measured in the
/// debug build the tests run in: each read takes about 0.9 s (1.1 s on the
/// slow runner of the 27 Dec nightly); resolving the keep list per row takes
/// 15.5 s keeping 750 and 97 s keeping 5,750. A read with no keep list has
/// no per-row lookups to lose (an uncapped read takes 1.2 s), so its 4 s bound
/// only catches a read gone pathological; the `assert_eq!` checks the cap.
#[test]
fn a_20000_message_conversation_reads_500_quickly() -> R {
    let m = Mailbox::new()?;
    let ids = m.fill(m.inbox, 20_000, None)?;
    let started = std::time::Instant::now();
    let got = m.read(None)?;
    let took = started.elapsed();
    assert_eq!(got, newest(&ids));
    assert!(
        took < std::time::Duration::from_secs(4),
        "read took {took:?}"
    );

    let keep = &ids[..750];
    let started = std::time::Instant::now();
    let got = m.read_keeping(None, keep)?;
    let took = started.elapsed();
    let mut expected = keep.to_vec();
    expected.extend(newest(&ids));
    assert_eq!(got, expected, "the 750 kept, then the newest 500");
    assert!(
        took < std::time::Duration::from_secs(5),
        "read keeping 750 took {took:?}"
    );

    // #2931: a screen paged to its ceiling keeps 5,750 ids (the newest
    // here): the read returns them, counts the rest and stays bounded.
    let keep = &ids[ids.len() - 5_750..];
    let started = std::time::Instant::now();
    let read = m.counted(None, keep)?;
    let took = started.elapsed();
    assert_eq!(read.messages.len(), 5_750);
    assert_eq!(read.left_out, 20_000 - 5_750);
    assert_eq!(read.next, Some(key(20_000 - 5_750 + 1, keep[0])));
    assert!(
        took < std::time::Duration::from_secs(10),
        "read keeping 5,750 took {took:?}"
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

/// #2905 review: an early `Date:` (a wrong clock, 1970, a hostile sender)
/// never keeps a reply that arrived last out of the read; the oldest arrival
/// is left out instead. `Date:` still orders what is shown.
#[test]
fn an_early_date_never_keeps_a_new_reply_out() -> R {
    let m = Mailbox::new()?;
    const DAY: i64 = 86_400;
    let now = 1_800_000_000;
    let flood = m.store.in_transaction(|_| {
        (0..500)
            .map(|i| m.arrived(m.inbox, None, now + i, now + i))
            .collect::<Result<Vec<_>, _>>()
    })?;
    m.seen.set(false);
    let y2000 = 946_684_800;
    let reply = m.arrived(m.inbox, None, y2000, now + DAY)?;
    let zero = m.arrived(m.inbox, None, 0, now + 2 * DAY)?;

    let read = m.read(None)?;
    assert_eq!(read.len(), CAP as usize);
    // Dated first, so shown first, though they arrived last.
    assert_eq!(read[..2], [zero, reply]);
    // The two that arrived first make room for them.
    assert_eq!(read[2..], flood[2..]);
    Ok(())
}

/// #2905 review: a message whose server arrival time isn't known (0) ranks by
/// its `Date:`.
#[test]
fn no_arrival_time_ranks_by_date() -> R {
    let m = Mailbox::new()?;
    let ids = m.fill(m.inbox, 500, None)?;
    let undated = m.arrived(m.inbox, None, 0, 0)?;
    let late = m.arrived(m.inbox, None, 10_000, 0)?;
    let read = m.read(None)?;
    assert!(
        !read.contains(&undated),
        "dated 0 and no arrival: the oldest"
    );
    assert_eq!(read.last(), Some(&late));
    assert_eq!(read[..499], ids[1..]);
    Ok(())
}

/// #2905 review: unread messages older than the newest 500 are read too, so
/// the ones the conversation row counts can be opened.
#[test]
fn older_unread_ones_are_read_with_the_newest() -> R {
    let m = Mailbox::new()?;
    let old = m.fill(m.inbox, 100, None)?;
    m.seen.set(false);
    let unread: Vec<MessageId> = (0..10)
        .map(|i| m.row(m.inbox, None, 200 + i))
        .collect::<Result<_, _>>()?;
    m.seen.set(true);
    let newest = m.store.in_transaction(|_| {
        (0..500)
            .map(|i| m.row(m.inbox, None, 1_000 + i))
            .collect::<Result<Vec<_>, _>>()
    })?;

    let read = m.read(None)?;
    let mut expected = unread.clone();
    expected.extend(&newest);
    assert_eq!(
        read, expected,
        "the 10 older unread ones, then the newest 500"
    );
    assert!(
        old.iter().all(|id| !read.contains(id)),
        "older read ones stay out"
    );
    Ok(())
}

/// #2905 review: the older unread ones have a bound too: the newest 250 of
/// them come, the oldest are left out.
#[test]
fn older_unread_ones_stop_at_their_bound() -> R {
    let m = Mailbox::new()?;
    m.seen.set(false);
    let unread = m.fill(m.inbox, 400, None)?;
    m.seen.set(true);
    let newest = m.store.in_transaction(|_| {
        (0..500)
            .map(|i| m.row(m.inbox, None, 1_000 + i))
            .collect::<Result<Vec<_>, _>>()
    })?;

    let read = m.read(None)?;
    assert_eq!(read.len(), (CAP + OLDER_UNREAD) as usize);
    let mut expected = unread[unread.len() - OLDER_UNREAD as usize..].to_vec();
    expected.extend(&newest);
    assert_eq!(read, expected);
    Ok(())
}

/// #2905 review: an unread message among the newest 500 counts toward them,
/// not toward the older unread ones' bound.
#[test]
fn unread_ones_among_the_newest_count_once() -> R {
    let m = Mailbox::new()?;
    m.seen.set(false);
    let ids = m.fill(m.inbox, 800, None)?;
    let read = m.read(None)?;
    assert_eq!(read, ids[800 - 750..], "500 newest, then 250 older unread");
    Ok(())
}

/// #2905 self-review: an older unread message the screen shows stays in the
/// read once it is read, while the screen keeps it; one not kept leaves, and
/// a kept one flagged `\Deleted` leaves too.
#[test]
fn a_shown_older_message_stays_once_read() -> R {
    let m = Mailbox::new()?;
    m.seen.set(false);
    let unread = m.fill(m.inbox, 3, None)?;
    m.seen.set(true);
    let newest = m.store.in_transaction(|_| {
        (0..500)
            .map(|i| m.row(m.inbox, None, 1_000 + i))
            .collect::<Result<Vec<_>, _>>()
    })?;
    let shown = m.read(None)?;
    assert_eq!(shown[..3], unread[..]);

    let read = Flags {
        seen: true,
        ..Flags::default()
    };
    m.store.set_flags(unread[0], read)?;
    assert!(
        !m.read(None)?.contains(&unread[0]),
        "read, and not kept: out"
    );
    let kept = m.read_keeping(None, &shown)?;
    assert_eq!(kept, shown, "read, but shown: it stays");

    let deleted = Flags {
        deleted: true,
        ..Flags::default()
    };
    m.store.set_flags(unread[1], deleted)?;
    let kept = m.read_keeping(None, &shown)?;
    assert!(
        !kept.contains(&unread[1]),
        "flagged \\Deleted: out, kept or not"
    );
    assert_eq!(kept.len(), 502);
    assert!(kept.ends_with(&newest));
    Ok(())
}

/// #2905 self-review: kept messages have their own allowance. Read ones the
/// screen shows, pushed out of the newest by new mail, all stay, and never
/// take the place of older unread ones, which are all read too.
#[test]
fn kept_ones_never_take_older_unread_ones_place() -> R {
    let m = Mailbox::new()?;
    let rows = |from: i64, n: i64| {
        m.store.in_transaction(|_| {
            (from..from + n)
                .map(|date| m.row(m.inbox, None, date))
                .collect::<Result<Vec<_>, _>>()
        })
    };
    m.seen.set(false);
    let unread = rows(1, 300)?;
    m.seen.set(true);
    let shown = rows(1_000, 500)?;
    // 250 new ones push 250 of the shown out of the newest 500.
    let new = rows(2_000, 250)?;
    let read = m.read_keeping(None, &shown)?;
    let mut expected = unread[300 - 250..].to_vec();
    expected.extend(&shown);
    expected.extend(&new);
    assert_eq!(
        read, expected,
        "the newest 250 unread, the 500 shown, the 250 new"
    );
    Ok(())
}

/// #2905 self-review: a kept message is kept by any of its copies, so the
/// copy shown in its place once its body is downloaded doesn't leave.
#[test]
fn a_kept_message_is_kept_by_its_copy() -> R {
    let m = Mailbox::new()?;
    let label = new_folder(&m.store, m.account, "Label", None)?;
    let old = m.row(m.inbox, Some("<old@example.org>"), 1)?;
    let copy = m.row(label, Some("<old@example.org>"), 1)?;
    m.store.in_transaction(|_| {
        (10..510)
            .map(|date| m.row(m.inbox, None, date))
            .collect::<Result<Vec<_>, _>>()
    })?;
    assert_eq!(m.read(None)?.len(), 500, "read: left out unless kept");
    assert!(m.read_keeping(None, &[old])?.contains(&old));
    m.store
        .store_body(copy, b"Subject: Re: Flood\r\n\r\nHi\r\n", 1)?;
    let read = m.read_keeping(None, &[old])?;
    assert!(
        read.contains(&copy),
        "the copy shown now, kept by the row shown before"
    );
    assert_eq!(read.len(), 501);
    Ok(())
}

/// The page of older messages the app reads at once, as a number (the FFI's
/// `OLDER_PAGE`, #2931).
const PAGE: u32 = 250;

impl Mailbox {
    /// The first read, counted (#2935), by a screen showing `keep`.
    fn counted(
        &self,
        origin: Option<FolderId>,
        keep: &[MessageId],
    ) -> Result<ThreadMessages, StoreError> {
        self.store.read_thread(
            self.thread,
            origin,
            ThreadRead {
                newest: CAP,
                older: OLDER_UNREAD,
                keep,
            },
        )
    }

    /// The page before `before` (#2931), by a screen showing `keep`.
    fn page(
        &self,
        origin: Option<FolderId>,
        before: ArrivalKey,
        keep: &[MessageId],
    ) -> Result<ThreadMessages, StoreError> {
        self.store
            .thread_messages_before(self.thread, origin, before, PAGE, keep)
    }

    /// Reads the conversation as the app does: the first read, then a page
    /// at a time from its `next`, each with every id shown so far kept,
    /// until nothing is left out. Every id shown, in the order shown, and
    /// each page's length.
    fn page_all(
        &self,
        origin: Option<FolderId>,
    ) -> Result<(Vec<MessageId>, Vec<usize>), StoreError> {
        let first = self.counted(origin, &[])?;
        let mut shown: Vec<MessageId> = first.messages.iter().map(|h| h.id).collect();
        let mut pages = Vec::new();
        let mut next = first.next;
        while let Some(before) = next {
            let page = self.page(origin, before, &shown)?;
            pages.push(page.messages.len());
            shown.extend(page.messages.iter().map(|h| h.id));
            next = page.next;
            assert!(pages.len() <= 1_000, "paging never ends");
        }
        Ok((shown, pages))
    }
}

/// The place of the message `id` inserted by [`Mailbox::row`] on `date`,
/// arrived then.
fn key(date: i64, id: MessageId) -> ArrivalKey {
    ArrivalKey { arrival: date, id }
}

/// #2935: a read counts exactly what it left out, so a conversation of
/// exactly 500 has nothing left out and one of 501 has one. `next` is the
/// oldest of the newest 500 while anything is left out.
#[test]
fn a_read_counts_what_it_left_out() -> R {
    for n in [0u32, 1, 500, 501, 750, 751] {
        let m = Mailbox::new()?;
        let ids = m.fill(m.inbox, n, None)?;
        let read = m.counted(None, &[])?;
        let left = n.saturating_sub(CAP);
        assert_eq!(read.left_out, left, "{n} messages");
        assert_eq!(read.messages.len() as u32, n - left, "{n} messages");
        let floor = (n > CAP).then(|| {
            let i = (n - CAP) as usize;
            key(i as i64 + 1, ids[i])
        });
        assert_eq!(read.next, floor, "{n} messages");
    }
    Ok(())
}

/// #2935: an older unread message read in is not left out; 251 older unread
/// ones leave the oldest out.
#[test]
fn older_unread_ones_read_in_are_not_left_out() -> R {
    let m = Mailbox::new()?;
    m.seen.set(false);
    m.row(m.inbox, None, 1)?;
    m.seen.set(true);
    m.store.in_transaction(|_| {
        (0..500)
            .map(|i| m.row(m.inbox, None, 1_000 + i))
            .collect::<Result<Vec<_>, _>>()
    })?;
    let read = m.counted(None, &[])?;
    assert_eq!((read.messages.len(), read.left_out), (501, 0));
    assert_eq!(read.next, None);

    let m = Mailbox::new()?;
    m.seen.set(false);
    let unread = m.fill(m.inbox, 251, None)?;
    m.seen.set(true);
    let newest: Vec<MessageId> = m.store.in_transaction(|_| {
        (0..500)
            .map(|i| m.row(m.inbox, None, 1_000 + i))
            .collect::<Result<_, _>>()
    })?;
    let read = m.counted(None, &[])?;
    assert_eq!(read.messages.len(), 750);
    assert_eq!(read.left_out, 1, "the oldest unread one");
    assert!(!read.messages.iter().any(|h| h.id == unread[0]));
    // Whole from the newest down to the oldest unread one read in: the one
    // left out is older.
    assert_eq!(read.next, Some(key(2, unread[1])));
    assert_eq!(read.messages.first().map(|h| h.id), Some(unread[1]));
    assert_eq!(read.messages.last().map(|h| h.id), newest.last().copied());
    Ok(())
}

/// #2935: kept ones are not left out; copies count once; Trash, Spam and
/// hidden ones not at all, with or without a Trash origin.
#[test]
fn kept_copies_and_trash_are_not_left_out() -> R {
    let m = Mailbox::new()?;
    let ids = m.fill(m.inbox, 600, None)?;
    assert_eq!(m.counted(None, &[])?.left_out, 100);
    let read = m.counted(None, &ids[..100])?;
    assert_eq!((read.messages.len(), read.left_out), (600, 0));
    assert_eq!(read.next, None);

    let m = Mailbox::new()?;
    m.store.in_transaction(|_| {
        for i in 1..=500i64 {
            let id = format!("m{i}@example.org");
            m.row(m.inbox, Some(&id), i)?;
            if i % 100 == 0 {
                m.row(m.all_mail, Some(&id), i)?;
            }
        }
        Ok(())
    })?;
    let read = m.counted(None, &[])?;
    assert_eq!((read.messages.len(), read.left_out), (500, 0));

    // 10 in Trash and one hidden beside the 500: not counted.
    m.fill(m.trash, 10, None)?;
    let hidden = m.row(m.inbox, None, 5_000)?;
    m.store.set_message_hidden(hidden, true)?;
    let read = m.counted(None, &[])?;
    assert_eq!((read.messages.len(), read.left_out), (500, 0));
    let read = m.counted(Some(m.trash), &[])?;
    assert_eq!((read.messages.len(), read.left_out), (10, 0));
    Ok(())
}

/// #2935: after a read of 501, paging the 501st in (or deleting it) leaves
/// nothing out.
#[test]
fn the_501st_paged_in_or_gone_leaves_nothing_out() -> R {
    let m = Mailbox::new()?;
    let ids = m.fill(m.inbox, 501, None)?;
    let read = m.counted(None, &[])?;
    assert_eq!(read.left_out, 1);
    let shown: Vec<MessageId> = read.messages.iter().map(|h| h.id).collect();
    let page = m.page(None, read.next.ok_or("a next page")?, &shown)?;
    assert_eq!(
        page.messages.iter().map(|h| h.id).collect::<Vec<_>>(),
        [ids[0]]
    );
    assert_eq!((page.left_out, page.next), (0, None));
    let mut all = shown.clone();
    all.push(ids[0]);
    assert_eq!(m.counted(None, &all)?.left_out, 0);

    m.store.delete_message_rows(&[ids[0]])?;
    assert_eq!(m.counted(None, &shown)?.left_out, 0);
    assert_eq!(m.counted(None, &[])?.left_out, 0);
    Ok(())
}

/// #2931: 1,200 messages, read and unread mixed: the first read is at most
/// 750, each page at most 250, three pages reach every message once, and
/// nothing is left out after.
#[test]
fn paging_reaches_all_of_1200_once() -> R {
    let m = Mailbox::new()?;
    let ids: Vec<MessageId> = m.store.in_transaction(|_| {
        (1..=1_200i64)
            .map(|i| {
                m.seen.set(i % 7 != 0);
                m.row(m.inbox, None, i)
            })
            .collect::<Result<_, _>>()
    })?;
    let first = m.counted(None, &[])?;
    assert!(first.messages.len() <= 750);
    assert_eq!(first.left_out as usize, 1_200 - first.messages.len());
    let (shown, pages) = m.page_all(None)?;
    assert!(pages.len() <= 3, "{pages:?}");
    assert!(pages.iter().all(|&p| p <= PAGE as usize), "{pages:?}");
    let mut sorted = shown.clone();
    sorted.sort_unstable_by_key(|id| id.0);
    sorted.dedup();
    assert_eq!(sorted.len(), shown.len(), "no message twice");
    assert_eq!(sorted, ids, "every message");
    let all = m.counted(None, &shown)?;
    assert_eq!((all.messages.len(), all.left_out), (1_200, 0));
    assert_eq!(
        all.messages.iter().map(|h| h.id).collect::<Vec<_>>(),
        ids,
        "oldest first"
    );
    Ok(())
}

/// #2931: a page is the slice after its place, newest first: 1,000 read
/// messages page as ids 251..=500, then 1..=250, each returned oldest first.
#[test]
fn a_page_is_the_next_slice_down() -> R {
    let m = Mailbox::new()?;
    let ids = m.fill(m.inbox, 1_000, None)?;
    let first = m.counted(None, &[])?;
    assert_eq!(first.next, Some(key(501, ids[500])));
    let shown: Vec<MessageId> = first.messages.iter().map(|h| h.id).collect();
    let page = m.page(None, key(501, ids[500]), &shown)?;
    assert_eq!(
        page.messages.iter().map(|h| h.id).collect::<Vec<_>>(),
        ids[250..500]
    );
    assert_eq!(page.left_out, 250);
    assert_eq!(page.next, Some(key(251, ids[250])));
    let last = m.page(None, key(251, ids[250]), &[])?;
    assert_eq!(
        last.messages.iter().map(|h| h.id).collect::<Vec<_>>(),
        ids[..250]
    );
    assert_eq!((last.left_out, last.next), (0, None));
    Ok(())
}

/// #2931: arrival ties across a page edge (an import, all at one time):
/// the id breaks them, and no message is missed or doubled.
#[test]
fn ties_across_a_page_edge_are_broken_by_id() -> R {
    let m = Mailbox::new()?;
    let ids = m.fill(m.inbox, 1_001, Some(7))?;
    let (shown, pages) = m.page_all(None)?;
    assert_eq!(pages, [250, 250, 1]);
    let mut sorted = shown.clone();
    sorted.sort_unstable_by_key(|id| id.0);
    assert_eq!(sorted, ids);
    Ok(())
}

/// #2931: a message arriving between pages is newer than the place, so the
/// next page is the same; and a place whose message was deleted meanwhile
/// still marks the same position.
#[test]
fn a_page_holds_while_mail_comes_and_goes() -> R {
    let m = Mailbox::new()?;
    let ids = m.fill(m.inbox, 800, None)?;
    let first = m.counted(None, &[])?;
    let before = first.next.ok_or("a next page")?;
    assert_eq!(before, key(301, ids[300]));
    m.row(m.inbox, Some("late@example.org"), 10_000)?;
    m.store.delete_message_rows(&[ids[300]])?;
    let page = m.page(None, before, &[])?;
    assert_eq!(
        page.messages.iter().map(|h| h.id).collect::<Vec<_>>(),
        ids[50..300]
    );
    assert_eq!(page.left_out, 50);
    Ok(())
}

/// #2931: from a Trash row, pages are that folder's messages only, as its
/// first read; with no origin, Trash is never paged in.
#[test]
fn a_trash_origin_pages_its_own_messages() -> R {
    let m = Mailbox::new()?;
    let trash = m.fill(m.trash, 600, None)?;
    let inbox = m.fill(m.inbox, 100, None)?;
    let (shown, pages) = m.page_all(Some(m.trash))?;
    assert_eq!(pages, [100]);
    let mut sorted = shown.clone();
    sorted.sort_unstable_by_key(|id| id.0);
    assert_eq!(sorted, trash);
    let (shown, pages) = m.page_all(None)?;
    assert!(pages.is_empty());
    assert_eq!(shown, inbox);
    Ok(())
}

/// #2940: a shown message that moves to another folder of the conversation
/// (its row deleted, a new row stored for it there) stays in a capped read
/// that still keeps it by its old id: the screen showed it, so it mustn't
/// drop out because it is read and older than the newest 500.
#[test]
fn a_shown_message_moved_to_another_folder_stays() -> R {
    let m = Mailbox::new()?;
    let shown = m.row(m.inbox, Some("old@example.org"), 0)?;
    let newer = m.fill(m.inbox, 600, None)?;
    assert_eq!(m.read_keeping(None, &[shown])?.first(), Some(&shown));

    // Moved by another client: expunged from the Inbox, stored in All Mail.
    let applied = m.store.apply_remote_changes(m.inbox, &[1], &[])?;
    assert_eq!(applied.changed, 1, "the old row is deleted");
    let moved = m.row(m.all_mail, Some("old@example.org"), 0)?;
    assert_ne!(moved, shown);

    let got = m.read_keeping(None, &[shown])?;
    let mut expected = vec![moved];
    expected.extend(newest(&newer));
    assert_eq!(got, expected, "the moved copy is kept, then the newest 500");
    Ok(())
}

/// #2940: what a deleted message was is kept with its folder only, so
/// removing the folder or the account leaves none of it behind.
#[test]
fn a_gone_message_is_forgotten_with_its_folder_and_account() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let m = Mailbox::with(Store::open(&path)?)?;
    let gone = || -> Result<i64, rusqlite::Error> {
        rusqlite::Connection::open(&path)?
            .query_row("SELECT COUNT(*) FROM gone_copies", [], |r| r.get(0))
    };

    let _ = m.row(m.inbox, Some("a@example.org"), 1)?;
    let _ = m.row(m.inbox, None, 2)?;
    m.store.apply_remote_changes(m.inbox, &[1, 2], &[])?;
    assert_eq!(gone()?, 1, "only the message with a Message-ID is kept");
    assert!(m.store.delete_folder(m.inbox)?);
    assert_eq!(gone()?, 0, "gone with its folder");

    let _ = m.row(m.trash, Some("b@example.org"), 3)?;
    m.store.apply_remote_changes(m.trash, &[3], &[])?;
    let _ = m.row(m.all_mail, Some("c@example.org"), 4)?;
    assert_eq!(gone()?, 1);
    assert!(m.store.delete_account(m.account)?);
    assert_eq!(gone()?, 0, "gone with the account");
    Ok(())
}
