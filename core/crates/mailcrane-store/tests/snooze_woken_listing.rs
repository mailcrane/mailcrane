//! A woken message is listed in its wake destination until its move back
//! lands (#1840). The wake hides its row in Snoozed at once, while the move
//! back waits for a sync: offline, the user was told it was back and found
//! it in no list. Now the destination (its original folder, else the Inbox)
//! lists that hidden row, counts it, and threads it, until the server's copy
//! syncs there.
//!
//! Each expected list and count comes from the fixture the test builds
//! (which rows exist, which were snoozed, the wake time), never from the
//! queries under test.

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

const WAKE: i64 = 1_795_600_000;
const HEADER: &str = "<lunch@example.org>";

fn account(store: &Store, name: &str) -> Result<AccountId, StoreError> {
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

fn folder(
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

/// A synced message in `folder`.
fn row(
    store: &Store,
    folder: FolderId,
    uid: u32,
    header: &str,
    date: i64,
    seen: bool,
    thread: Option<ThreadId>,
) -> Result<MessageId, StoreError> {
    store.upsert_message_header(&NewMessageHeader {
        folder_id: folder,
        uid,
        message_id_header: Some(header.into()),
        in_reply_to: None,
        references_json: "[]".into(),
        thread_id: thread,
        subject: "Lunch on Friday?".into(),
        from_name: Some("Ana".into()),
        from_addr: Some("ana@example.org".into()),
        to_json: "[]".into(),
        cc_json: "[]".into(),
        date,
        internal_date: date,
        size: 100,
        flags: Flags {
            seen,
            ..Flags::default()
        },
        keywords_json: "[]".into(),
        has_attachments: false,
        snippet: String::new(),
        attachment_names: None,
    })
}

/// An IMAP account with an Inbox, a Snoozed folder and a "Work" folder.
struct Fixture {
    store: Store,
    account: AccountId,
    inbox: FolderId,
    snoozed: FolderId,
    work: FolderId,
}

fn fixture() -> Result<Fixture, Box<dyn std::error::Error>> {
    let store = Store::open_in_memory()?;
    let account = account(&store, "a")?;
    let inbox = folder(&store, account, "INBOX", Some(FolderRole::Inbox))?;
    let snoozed = folder(&store, account, "Snoozed", None)?;
    let work = folder(&store, account, "Work", None)?;
    Ok(Fixture {
        store,
        account,
        inbox,
        snoozed,
        work,
    })
}

/// Message `header`, read, snoozed from `from` until `WAKE` and moved to
/// Snoozed on the server, as a sync leaves it: the snooze is `snoozed` and
/// the message's only row is the synced one in Snoozed (uid `uid`).
fn snoozed_on_server(
    f: &Fixture,
    (account, from, snoozed): (AccountId, FolderId, FolderId),
    header: &str,
    uid: u32,
    date: i64,
    thread: Option<ThreadId>,
) -> Result<MessageId, Box<dyn std::error::Error>> {
    let local = row(&f.store, from, 900 + uid, header, date, true, thread)?;
    let id = f
        .store
        .snooze_message(&NewSnooze {
            account_id: account,
            message_id_header: header.into(),
            original_folder_id: Some(from),
            hide_message: Some(local),
            snapshot_from: Some(local),
            wake_at: WAKE,
        })?
        .ok_or("snooze refused")?;
    f.store.finish_snooze(id, true)?;
    Ok(row(&f.store, snoozed, uid, header, date, true, thread)?)
}

fn ids(list: &[MessageHeader]) -> Vec<MessageId> {
    list.iter().map(|m| m.id).collect()
}

/// #1840 criteria 1 and 2, and the thread rows: snoozed from the Inbox,
/// moved to Snoozed, woken with no server call. The Inbox lists it once,
/// unread (the wake marks it so), counts it, and threads it; the Unified
/// Inbox lists and counts it; Snoozed no longer lists it.
#[test]
fn a_woken_message_is_listed_unread_in_the_inbox_before_its_move_back() -> R {
    let f = fixture()?;
    let thread = f.store.create_thread(f.account, "Lunch", WAKE - 3600)?;
    let woken = snoozed_on_server(
        &f,
        (f.account, f.inbox, f.snoozed),
        HEADER,
        7,
        WAKE - 3600,
        Some(thread),
    )?;
    let other = row(
        &f.store,
        f.inbox,
        1,
        "<other@example.org>",
        WAKE - 7200,
        true,
        None,
    )?;
    assert_eq!(ids(&f.store.list_messages(f.inbox, 10, 0)?), [other]);
    assert_eq!(f.store.count_unread(f.inbox)?, 0);

    let due = f.store.take_due_snoozes(WAKE + 60)?;
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].hidden_in, Some(f.snoozed));
    assert_eq!(due[0].back_in, Some(f.inbox), "the Inbox lists it now");

    let inbox = f.store.list_messages(f.inbox, 10, 0)?;
    assert_eq!(ids(&inbox), [woken, other], "once, newest first");
    assert!(!inbox[0].details.flags.seen, "the wake marks it unread");
    assert!(
        !f.store
            .get_message_header(woken)?
            .ok_or("row")?
            .details
            .flags
            .seen,
        "the row itself, so reading it queues a mark read"
    );
    assert_eq!(f.store.count_unread(f.inbox)?, 1);
    assert!(f.store.list_messages(f.snoozed, 10, 0)?.is_empty());
    assert_eq!(f.store.count_unread(f.snoozed)?, 0);

    let unified = f.store.list_unified_inbox(10, 0)?;
    assert_eq!(
        unified.iter().map(|(m, a)| (m.id, *a)).collect::<Vec<_>>(),
        [(woken, f.account), (other, f.account)]
    );
    assert!(!unified[0].0.details.flags.seen);
    assert_eq!(f.store.count_unified_unread()?, 1);

    assert_eq!(
        f.store.still_listed(&[woken, other], Some(f.inbox))?,
        [woken, other]
    );
    assert_eq!(f.store.still_listed(&[woken], None)?, [woken]);
    assert!(f.store.still_listed(&[woken], Some(f.snoozed))?.is_empty());

    let threads = f.store.list_threads(f.inbox, 0, 10)?;
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0].thread_id, thread);
    assert_eq!((threads[0].message_count, threads[0].unread_count), (1, 1));
    assert_eq!(
        f.store.thread_message_ids_in_folder(f.inbox, thread)?,
        [woken]
    );
    assert_eq!(
        ids(&f.store.thread_messages(thread, None, ThreadRead::ALL)?),
        [woken]
    );
    assert!(f.store.list_threads(f.snoozed, 0, 10)?.is_empty());
    Ok(())
}

/// #2905 self-review: in a conversation of more than 500 messages, a woken
/// message the Inbox lists unread is read with the newest 500 though it
/// arrived before them, as the older unread ones are.
#[test]
fn a_woken_message_is_read_with_a_capped_conversation() -> R {
    let f = fixture()?;
    let thread = f.store.create_thread(f.account, "Lunch", WAKE - 3600)?;
    let woken = snoozed_on_server(
        &f,
        (f.account, f.inbox, f.snoozed),
        HEADER,
        7,
        WAKE - 3600,
        Some(thread),
    )?;
    let later = f.store.in_transaction(|s| {
        (0..500u32)
            .map(|i| {
                let header = format!("<later{i}@example.org>");
                row(
                    s,
                    f.inbox,
                    100 + i,
                    &header,
                    WAKE + i64::from(i),
                    true,
                    Some(thread),
                )
            })
            .collect::<Result<Vec<_>, _>>()
    })?;
    f.store.take_due_snoozes(WAKE + 60)?;
    let read = ThreadRead {
        newest: 500,
        older: 250,
        keep: &[],
    };
    let mut expected = vec![woken];
    expected.extend(&later);
    assert_eq!(ids(&f.store.thread_messages(thread, None, read)?), expected);
    Ok(())
}

/// #2150: a woken message whose destination is Spam (snoozed from there) is
/// left out of the conversation read with no origin, as Spam's own rows are,
/// and is in it read from Spam, where its row lists and counts it.
#[test]
fn a_woken_message_bound_for_spam_is_in_the_spam_conversation_only() -> R {
    let f = fixture()?;
    let spam = folder(&f.store, f.account, "Spam", Some(FolderRole::Spam))?;
    let thread = f.store.create_thread(f.account, "Lunch", WAKE - 3600)?;
    let woken = snoozed_on_server(
        &f,
        (f.account, spam, f.snoozed),
        HEADER,
        7,
        WAKE - 3600,
        Some(thread),
    )?;
    let due = f.store.take_due_snoozes(WAKE + 60)?;
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].back_in, Some(spam), "Spam lists it now");
    assert_eq!(f.store.thread_message_ids_in_folder(spam, thread)?, [woken]);
    assert!(f
        .store
        .thread_messages(thread, None, ThreadRead::ALL)?
        .is_empty());
    assert_eq!(
        ids(&f
            .store
            .thread_messages(thread, Some(spam), ThreadRead::ALL)?),
        [woken]
    );
    Ok(())
}

/// #1840 criterion 4 (the store's half) and the dedupe: once the server's
/// copy syncs into the Inbox, the Inbox lists that copy only, and counts it
/// once. Once the snooze row is gone the hidden row is never listed again.
#[test]
fn the_synced_copy_replaces_the_woken_row() -> R {
    let f = fixture()?;
    let woken = snoozed_on_server(
        &f,
        (f.account, f.inbox, f.snoozed),
        HEADER,
        7,
        WAKE - 60,
        None,
    )?;
    f.store.take_due_snoozes(WAKE)?;
    assert_eq!(ids(&f.store.list_messages(f.inbox, 10, 0)?), [woken]);

    let synced = row(&f.store, f.inbox, 40, HEADER, WAKE - 60, false, None)?;
    assert_eq!(ids(&f.store.list_messages(f.inbox, 10, 0)?), [synced]);
    assert_eq!(f.store.count_unread(f.inbox)?, 1);
    assert_eq!(f.store.list_unified_inbox(10, 0)?.len(), 1);
    assert_eq!(f.store.count_unified_unread()?, 1);
    Ok(())
}

/// #1840: snoozed from "Work", it comes back to Work, not the Inbox; with
/// Work deleted since, to the Inbox (criterion 3).
#[test]
fn it_is_listed_in_its_original_folder_else_the_inbox() -> R {
    let f = fixture()?;
    let woken = snoozed_on_server(
        &f,
        (f.account, f.work, f.snoozed),
        HEADER,
        7,
        WAKE - 60,
        None,
    )?;
    let due = f.store.take_due_snoozes(WAKE)?;
    assert_eq!(due[0].back_in, Some(f.work));
    assert_eq!(ids(&f.store.list_messages(f.work, 10, 0)?), [woken]);
    assert!(f.store.list_messages(f.inbox, 10, 0)?.is_empty());
    assert!(f.store.list_unified_inbox(10, 0)?.is_empty());
    assert_eq!(f.store.count_unified_unread()?, 0);

    f.store.delete_folder(f.work)?;
    assert_eq!(ids(&f.store.list_messages(f.inbox, 10, 0)?), [woken]);
    assert_eq!(f.store.count_unread(f.inbox)?, 1);
    Ok(())
}

/// #1840 criterion 5: 3 woken rows and 10 normal ones, in pages of 4: 13
/// distinct ids in `date DESC, id DESC` order, in the folder list and the
/// Unified Inbox alike. Dates interleave, and two share a date.
#[test]
fn pages_mixing_woken_and_normal_rows_have_no_duplicates_or_gaps() -> R {
    let f = fixture()?;
    let mut expected: Vec<(i64, MessageId)> = Vec::new();
    for n in 0..10_u32 {
        let date = WAKE - 1000 + i64::from(n) * 100;
        let id = row(
            &f.store,
            f.inbox,
            n + 1,
            &format!("<n{n}@example.org>"),
            date,
            true,
            None,
        )?;
        expected.push((date, id));
    }
    for (n, date) in [(0_u32, WAKE - 950), (1, WAKE - 500), (2, WAKE - 100)] {
        let id = snoozed_on_server(
            &f,
            (f.account, f.inbox, f.snoozed),
            &format!("<w{n}@example.org>"),
            50 + n,
            date,
            None,
        )?;
        expected.push((date, id));
    }
    f.store.take_due_snoozes(WAKE)?;
    expected.sort_by(|a, b| b.cmp(a));
    let expected: Vec<MessageId> = expected.into_iter().map(|(_, id)| id).collect();

    let mut paged = Vec::new();
    let mut unified = Vec::new();
    for page in 0..4_u32 {
        paged.extend(ids(&f.store.list_messages(f.inbox, 4, page * 4)?));
        unified.extend(
            f.store
                .list_unified_inbox(4, page * 4)?
                .into_iter()
                .map(|(m, _)| m.id),
        );
    }
    assert_eq!(paged, expected);
    assert_eq!(unified, expected);
    assert_eq!(f.store.count_unread(f.inbox)?, 3);
    Ok(())
}

/// #1840 criterion 6, folded into the wake: a flag change on the woken row
/// is taken (read since, it shows read and stops counting). A move or
/// delete of it from the list it shows in is queued as for any message; the
/// destination stops listing it, and the wake stays at step 0, where
/// `sync_snoozes` waits for the queued action and then finds Snoozed empty
/// (#459). Nothing is refused, so nothing stays locked (G6).
#[test]
fn a_user_action_on_the_woken_row_replaces_the_wake() -> R {
    let f = fixture()?;
    let moved = snoozed_on_server(
        &f,
        (f.account, f.inbox, f.snoozed),
        HEADER,
        7,
        WAKE - 60,
        None,
    )?;
    let deleted = snoozed_on_server(
        &f,
        (f.account, f.inbox, f.snoozed),
        "<tea@example.org>",
        8,
        WAKE - 120,
        None,
    )?;
    assert_eq!(f.store.take_due_snoozes(WAKE)?.len(), 2);
    let one = |id: MessageId, uid: u32| {
        [OpMessage {
            message_id: id,
            uid,
        }]
    };

    f.store
        .queue_op(
            f.account,
            OpKind::MarkRead,
            f.snoozed,
            None,
            &one(moved, 7),
            WAKE + 1,
        )?
        .ok_or("mark read queued")?;
    let inbox = f.store.list_messages(f.inbox, 10, 0)?;
    assert_eq!(ids(&inbox), [moved, deleted]);
    assert!(inbox[0].details.flags.seen, "read since the wake");
    assert!(!inbox[1].details.flags.seen);
    assert_eq!(f.store.count_unread(f.inbox)?, 1);
    assert_eq!(f.store.count_unified_unread()?, 1);

    f.store
        .queue_op(
            f.account,
            OpKind::Move,
            f.snoozed,
            Some(f.work),
            &one(moved, 7),
            WAKE + 2,
        )?
        .ok_or("move queued")?;
    f.store
        .queue_op(
            f.account,
            OpKind::Expunge,
            f.snoozed,
            None,
            &one(deleted, 8),
            WAKE + 2,
        )?
        .ok_or("delete queued")?;
    assert!(f.store.list_messages(f.inbox, 10, 0)?.is_empty());
    assert!(f.store.list_unified_inbox(10, 0)?.is_empty());
    assert_eq!(f.store.count_unread(f.inbox)?, 0);
    assert_eq!(f.store.count_unified_unread()?, 0);
    let left: Vec<(SnoozeState, u8)> = f
        .store
        .list_snoozes(Some(f.account))?
        .into_iter()
        .map(|s| (s.state, s.step))
        .collect();
    assert_eq!(
        left,
        [(SnoozeState::ToWake, 0), (SnoozeState::ToWake, 0)],
        "the wakes wait for the queued actions"
    );
    Ok(())
}

/// #1840 criterion 8: an unsnooze ("bring back now"), offline, lists it in
/// the Inbox the same way, read (an unsnooze doesn't mark it unread).
#[test]
fn an_unsnoozed_message_is_listed_before_its_move_back() -> R {
    let f = fixture()?;
    let woken = snoozed_on_server(
        &f,
        (f.account, f.inbox, f.snoozed),
        HEADER,
        7,
        WAKE - 60,
        None,
    )?;
    assert!(f.store.request_unsnooze(f.account, HEADER, WAKE - 3000)?);
    // `snooze::unsnooze` hides the row in Snoozed, as the wake does.
    f.store.set_message_hidden(woken, true)?;
    let inbox = f.store.list_messages(f.inbox, 10, 0)?;
    assert_eq!(ids(&inbox), [woken]);
    assert!(inbox[0].details.flags.seen);
    assert_eq!(f.store.count_unread(f.inbox)?, 0);
    assert!(f.store.list_messages(f.snoozed, 10, 0)?.is_empty());
    Ok(())
}

/// #1840 tricky inputs: two accounts snoozing the same Message-ID each list
/// only their own; a `\Deleted` woken row is not listed; a snooze with no row
/// in Snoozed lists nothing; snoozed again before the move ran, it leaves
/// the Inbox at once.
#[test]
fn per_account_deleted_missing_and_snoozed_again() -> R {
    let f = fixture()?;
    let b = account(&f.store, "b")?;
    let b_inbox = folder(&f.store, b, "INBOX", Some(FolderRole::Inbox))?;
    let b_snoozed = folder(&f.store, b, "Snoozed", None)?;
    let a_row = snoozed_on_server(
        &f,
        (f.account, f.inbox, f.snoozed),
        HEADER,
        7,
        WAKE - 60,
        None,
    )?;
    let b_row = snoozed_on_server(&f, (b, b_inbox, b_snoozed), HEADER, 8, WAKE - 60, None)?;
    // Learnt from a keyword elsewhere, Snoozed never synced here.
    assert!(f
        .store
        .learn_snooze(f.account, "<elsewhere@example.org>", WAKE - 10, None)?);
    f.store.take_due_snoozes(WAKE)?;
    assert_eq!(ids(&f.store.list_messages(f.inbox, 10, 0)?), [a_row]);
    assert_eq!(ids(&f.store.list_messages(b_inbox, 10, 0)?), [b_row]);
    assert_eq!(f.store.list_unified_inbox(10, 0)?.len(), 2);
    assert_eq!(f.store.count_unified_unread()?, 2);

    f.store.set_flags(
        b_row,
        Flags {
            seen: true,
            deleted: true,
            ..Flags::default()
        },
    )?;
    assert!(f.store.list_messages(b_inbox, 10, 0)?.is_empty());
    assert_eq!(f.store.count_unread(b_inbox)?, 0);

    // Snoozed again before the move back ran.
    let again = f.store.snooze_messages(&[NewSnooze {
        account_id: f.account,
        message_id_header: HEADER.into(),
        original_folder_id: Some(f.inbox),
        hide_message: None,
        snapshot_from: Some(a_row),
        wake_at: WAKE + 86_400,
    }])?;
    assert!(matches!(again, Snoozing::Done(_)), "{again:?}");
    assert!(f.store.list_messages(f.inbox, 10, 0)?.is_empty());
    assert_eq!(f.store.count_unified_unread()?, 0);
    // Snoozed again: the wake stops, and the row stays hidden, listed by
    // the snoozed view as before (the fault table's step0/re-snooze cell).
    let s = f.store.get_snooze(f.account, HEADER)?.ok_or("snooze")?;
    assert_eq!((s.state, s.wake_at), (SnoozeState::ToSnooze, WAKE + 86_400));
    Ok(())
}
