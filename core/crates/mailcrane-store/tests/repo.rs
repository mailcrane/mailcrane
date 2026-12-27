//! Repository behaviour.

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

fn account() -> NewAccount {
    NewAccount {
        display_name: "Alice".into(),
        email: "alice@example.org".into(),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 587,
        smtp_security: Security::Starttls,
        username: "alice".into(),
    }
}

fn folder(account_id: AccountId, name: &str) -> NewFolder {
    NewFolder {
        account_id,
        remote_name: name.into(),
        display_name: name.into(),
        delimiter: Some("/".into()),
        role: None,
        uidvalidity: Some(1),
        uidnext: Some(2),
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    }
}

#[test]
fn upsert_folders_is_all_or_nothing() -> R {
    let s = Store::open_in_memory()?;
    let acc = s.insert_account(&account())?;
    let ids = s.upsert_folders(&[folder(acc, "INBOX"), folder(acc, "Sent")])?;
    assert_eq!(ids.len(), 2);
    // The second folder belongs to an account that does not exist, so the
    // foreign key fails and the first one must not be saved either.
    let err = s.upsert_folders(&[folder(acc, "Drafts"), folder(AccountId(9999), "X")]);
    assert!(err.is_err());
    let names: Vec<String> = s
        .list_folders(acc)?
        .into_iter()
        .map(|f| f.details.remote_name)
        .collect();
    assert_eq!(names, ["INBOX", "Sent"]);
    Ok(())
}

fn header(folder_id: FolderId, uid: u32, date: i64) -> NewMessageHeader {
    NewMessageHeader {
        folder_id,
        uid,
        message_id_header: Some(format!("<{uid}@example.org>")),
        in_reply_to: None,
        references_json: "[]".into(),
        thread_id: None,
        subject: "Hello".into(),
        from_name: Some("Bob".into()),
        from_addr: Some("bob@example.org".into()),
        to_json: "[]".into(),
        cc_json: "[]".into(),
        date,
        internal_date: date,
        size: 10,
        flags: Flags::default(),
        keywords_json: "[]".into(),
        has_attachments: false,
        snippet: String::new(),
        attachment_names: None,
    }
}

fn attachment() -> NewAttachment {
    NewAttachment {
        part_id: "2".into(),
        filename: Some("a.txt".into()),
        mime_type: "text/plain".into(),
        size: 3,
        content_id: None,
        is_inline: false,
    }
}

#[test]
fn account_roundtrip_and_delete() -> R {
    let s = Store::open_in_memory()?;
    let id = s.insert_account(&account())?;
    let got = s.get_account(id)?.ok_or("missing")?;
    assert_eq!(got.details, account());
    assert_eq!(s.list_accounts()?.len(), 1);
    assert!(s.delete_account(id)?);
    assert!(s.get_account(id)?.is_none());
    assert!(!s.delete_account(id)?);
    Ok(())
}

#[test]
fn deleting_account_cascades() -> R {
    let s = Store::open_in_memory()?;
    let acc = s.insert_account(&account())?;
    let f = s.upsert_folder(&folder(acc, "INBOX"))?;
    let m = s.upsert_message_header(&header(f, 1, 100))?;
    s.store_body(m, b"Subject: x\r\n\r\nhi", 5)?;
    s.insert_attachments(m, &[attachment()])?;

    assert!(s.delete_account(acc)?);
    assert!(s.list_folders(acc)?.is_empty());
    assert!(s.get_message_header(m)?.is_none());
    assert!(s.get_body(m)?.is_none());
    assert!(s.list_attachments(m)?.is_empty());
    Ok(())
}

#[test]
fn folder_upsert_keeps_id() -> R {
    let s = Store::open_in_memory()?;
    let acc = s.insert_account(&account())?;
    let a = s.upsert_folder(&folder(acc, "INBOX"))?;
    let mut f = folder(acc, "INBOX");
    f.role = Some(FolderRole::Inbox);
    f.uidnext = Some(50);
    let b = s.upsert_folder(&f)?;
    assert_eq!(a, b);
    let list = s.list_folders(acc)?;
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].details.role, Some(FolderRole::Inbox));
    assert_eq!(list[0].details.uidnext, Some(50));
    Ok(())
}

#[test]
fn message_upsert_flags_unread_and_body() -> R {
    let s = Store::open_in_memory()?;
    let acc = s.insert_account(&account())?;
    let f = s.upsert_folder(&folder(acc, "INBOX"))?;
    let a = s.upsert_message_header(&header(f, 1, 10))?;
    let b = s.upsert_message_header(&header(f, 2, 20))?;
    assert_eq!(s.count_unread(f)?, 2);

    let seen = Flags {
        seen: true,
        ..Flags::default()
    };
    assert!(s.set_flags(a, seen)?);
    assert_eq!(s.count_unread(f)?, 1);
    assert!(!s.set_flags(MessageId(9999), seen)?);

    assert!(s.store_body(b, b"raw", 7)?);
    assert_eq!(s.get_body(b)?.as_deref(), Some(&b"raw"[..]));
    // Re-upserting a header keeps the body state.
    s.upsert_message_header(&header(f, 2, 20))?;
    let h = s.get_message_header(b)?.ok_or("missing")?;
    assert_eq!(h.body_state, BodyState::Fetched);
    assert!(!s.store_body(MessageId(9999), b"x", 1)?);
    assert!(s.get_body(a)?.is_none());
    Ok(())
}

#[test]
fn listing_orders_and_paginates_with_equal_dates() -> R {
    let s = Store::open_in_memory()?;
    let acc = s.insert_account(&account())?;
    let f = s.upsert_folder(&folder(acc, "INBOX"))?;
    let mut ids = Vec::new();
    for uid in 1..=7u32 {
        // Mostly equal dates, one newer and one older.
        let date = match uid {
            3 => 200,
            6 => 50,
            _ => 100,
        };
        ids.push(s.upsert_message_header(&header(f, uid, date))?);
    }
    let all = s.list_messages(f, 100, 0)?;
    let keys: Vec<(i64, i64)> = all.iter().map(|m| (m.details.date, m.id.0)).collect();
    let mut sorted = keys.clone();
    sorted.sort_by(|a, b| b.cmp(a));
    assert_eq!(keys, sorted);

    let mut paged = Vec::new();
    let mut offset = 0;
    loop {
        let page = s.list_messages(f, 3, offset)?;
        if page.is_empty() {
            break;
        }
        offset += 3;
        paged.extend(page.into_iter().map(|m| m.id));
    }
    assert_eq!(paged, all.iter().map(|m| m.id).collect::<Vec<_>>());
    assert_eq!(paged.len(), 7);
    Ok(())
}

#[test]
fn attachments_roundtrip() -> R {
    let s = Store::open_in_memory()?;
    let acc = s.insert_account(&account())?;
    let f = s.upsert_folder(&folder(acc, "INBOX"))?;
    let m = s.upsert_message_header(&header(f, 1, 1))?;
    s.insert_attachments(m, &[attachment(), attachment()])?;
    let list = s.list_attachments(m)?;
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].details, attachment());
    Ok(())
}

#[test]
fn attachments_for_missing_message_insert_nothing_and_error() -> R {
    let s = Store::open_in_memory()?;
    let r = s.insert_attachments(MessageId(42), &[attachment()]);
    assert!(r.is_err());
    Ok(())
}

#[test]
fn upsert_message_headers_is_all_or_nothing() -> R {
    let s = Store::open_in_memory()?;
    let acc = s.insert_account(&account())?;
    let f = s.upsert_folder(&folder(acc, "INBOX"))?;
    // The second header names a folder that does not exist.
    let bad = s.upsert_message_headers(&[header(f, 1, 100), header(FolderId(999), 2, 100)]);
    assert!(bad.is_err());
    assert!(s.list_uids(f)?.is_empty());
    let ids = s.upsert_message_headers(&[header(f, 2, 100), header(f, 1, 100)])?;
    assert_eq!(ids.len(), 2);
    assert_eq!(s.list_uids(f)?, [1, 2]);
    assert_eq!(s.oldest_uid(f)?, Some(1));
    assert_eq!(s.oldest_uid(FolderId(999))?, None);
    Ok(())
}

/// #3116: rows a server search stored are left out of the paging floor until
/// a sync or a load of older mail stores them in their own turn.
#[test]
fn search_rows_stay_out_of_the_paging_floor_until_stored_in_their_turn() -> R {
    let s = Store::open_in_memory()?;
    let acc = s.insert_account(&account())?;
    let f = s.upsert_folder(&folder(acc, "INBOX"))?;
    assert_eq!(s.paging_floor_uid(f)?, None);
    s.store_header_batch(f, &[header(f, 90, 900), header(f, 100, 1000)], &[], &[])?;
    s.store_search_header_batch(f, &[header(f, 5, 50)], &[], &[])?;
    assert_eq!(s.oldest_uid(f)?, Some(5), "the search row is stored");
    assert_eq!(
        s.paging_floor_uid(f)?,
        Some(90),
        "but doesn't move the floor"
    );
    // A load of older mail stores UIDs 80 and 5 in their own turn.
    s.store_header_batch(f, &[header(f, 5, 50), header(f, 80, 800)], &[], &[])?;
    assert_eq!(s.paging_floor_uid(f)?, Some(5));
    // A folder holding only search rows has no floor yet.
    let g = s.upsert_folder(&folder(acc, "Archive"))?;
    s.store_search_header_batch(g, &[header(g, 7, 70)], &[], &[])?;
    assert_eq!(s.paging_floor_uid(g)?, None);
    Ok(())
}

#[test]
fn store_header_batch_writes_list_ids_and_priorities_with_the_rows() -> R {
    let s = Store::open_in_memory()?;
    let acc = s.insert_account(&account())?;
    let f = s.upsert_folder(&folder(acc, "INBOX"))?;
    // A bad header rolls back the List-Ids and priorities too (#1326).
    let bad = s.store_header_batch(
        f,
        &[header(f, 1, 100), header(FolderId(999), 2, 100)],
        &[(1, "news.example.org".into())],
        &[(1, Priority::High)],
    );
    assert!(bad.is_err());
    assert!(s.list_uids(f)?.is_empty());
    let one = s.upsert_message_header(&header(f, 1, 100))?;
    // UID 1 is already stored (the search path), UID 2 is new, UID 3 has neither.
    let ids = s.store_header_batch(
        f,
        &[header(f, 1, 100), header(f, 2, 200), header(f, 3, 300)],
        &[(1, "news.example.org".into()), (2, "deals.example".into())],
        &[(2, Priority::Low)],
    )?;
    assert_eq!(ids[0], one);
    assert_eq!(
        s.message_list_id(ids[0])?.as_deref(),
        Some("news.example.org")
    );
    assert_eq!(s.message_list_id(ids[1])?.as_deref(), Some("deals.example"));
    assert_eq!(s.message_list_id(ids[2])?, None);
    let priority = |id| -> Result<Priority, StoreError> {
        Ok(s.get_message_header(id)?
            .expect("the row is stored")
            .priority)
    };
    assert_eq!(priority(ids[0])?, Priority::Normal);
    assert_eq!(priority(ids[1])?, Priority::Low);
    assert_eq!(priority(ids[2])?, Priority::Normal);
    Ok(())
}

#[test]
fn reset_folder_clears_messages_and_sets_uid_state() -> R {
    let s = Store::open_in_memory()?;
    let acc = s.insert_account(&account())?;
    let f = s.upsert_folder(&folder(acc, "INBOX"))?;
    let m = s.upsert_message_header(&header(f, 1, 100))?;
    s.store_body(m, b"x", 5)?;
    s.insert_attachments(m, &[attachment()])?;

    assert!(s.reset_folder(f, 7, 9)?);
    assert!(s.list_uids(f)?.is_empty());
    assert!(s.get_body(m)?.is_none());
    assert!(s.list_attachments(m)?.is_empty());
    let got = s.get_folder(f)?.ok_or("missing")?;
    assert_eq!(
        (got.details.uidvalidity, got.details.uidnext),
        (Some(7), Some(9))
    );

    // An unknown folder changes nothing.
    let other = s.upsert_folder(&folder(acc, "Sent"))?;
    s.upsert_message_header(&header(other, 1, 100))?;
    assert!(!s.reset_folder(FolderId(999), 1, 1)?);
    assert_eq!(s.list_uids(other)?, [1]);
    Ok(())
}

#[test]
fn store_parsed_body_replaces_attachments_and_is_atomic() -> R {
    let s = Store::open_in_memory()?;
    let acc = s.insert_account(&account())?;
    let f = s.upsert_folder(&folder(acc, "INBOX"))?;
    let m = s.upsert_message_header(&header(f, 1, 100))?;

    assert!(s.store_parsed_body(
        m,
        b"raw",
        5,
        "snip",
        Some(BodyFiles::all_listed(&[attachment()]))
    )?);
    assert!(s.store_parsed_body(
        m,
        b"raw",
        6,
        "snip",
        Some(BodyFiles::all_listed(&[attachment()]))
    )?);
    let got = s.get_message_header(m)?.ok_or("missing")?;
    assert_eq!(got.body_state, BodyState::Fetched);
    assert_eq!(got.details.snippet, "snip");
    assert!(got.details.has_attachments);
    assert_eq!(s.list_attachments(m)?.len(), 1);

    // An unknown message stores nothing.
    assert!(!s.store_parsed_body(
        MessageId(999),
        b"raw",
        5,
        "x",
        Some(BodyFiles::all_listed(&[]))
    )?);
    Ok(())
}

#[test]
fn remote_changes_delete_and_reflag_only_stored_messages() -> R {
    let s = Store::open_in_memory()?;
    let acc = s.insert_account(&account())?;
    let f = s.upsert_folder(&folder(acc, "INBOX"))?;
    s.upsert_message_headers(&[header(f, 1, 10), header(f, 2, 20), header(f, 3, 30)])?;
    assert_eq!(s.newest_uid(f)?, Some(3));

    let seen = RemoteFlags {
        uid: 2,
        flags: Flags {
            seen: true,
            ..Flags::default()
        },
        keywords_json: "[\"$x\"]".into(),
    };
    let unchanged = RemoteFlags {
        uid: 3,
        flags: Flags::default(),
        keywords_json: "[]".into(),
    };
    let unknown = RemoteFlags {
        uid: 99,
        ..unchanged.clone()
    };
    // UID 1 and 98 are gone; 98 was never stored.
    let applied = s.apply_remote_changes(f, &[1, 98], &[seen, unchanged, unknown])?;
    assert_eq!(applied.changed, 2);
    assert_eq!(applied.held_back, 0);
    assert_eq!(s.list_uids(f)?, [2, 3]);
    let two = s
        .list_messages(f, 10, 0)?
        .into_iter()
        .find(|m| m.details.uid == 2)
        .ok_or("uid 2")?;
    assert!(two.details.flags.seen);
    assert_eq!(two.details.keywords_json, "[\"$x\"]");

    assert!(s.set_folder_sync_state(f, 4, Some(77))?);
    let stored = s.get_folder(f)?.ok_or("folder")?;
    assert_eq!(
        (stored.details.uidnext, stored.details.highestmodseq),
        (Some(4), Some(77))
    );
    assert!(!s.set_folder_sync_state(FolderId(999), 1, None)?);
    Ok(())
}

/// #1510: only `highestmodseq` goes; `uidnext` and `uidvalidity` stay.
#[test]
fn forget_folder_modseq_clears_only_the_modseq() -> R {
    let s = Store::open_in_memory()?;
    let acc = s.insert_account(&account())?;
    let f = s.upsert_folder(&folder(acc, "INBOX"))?;
    let other = s.upsert_folder(&folder(acc, "Archive"))?;
    assert!(s.set_folder_sync_state(f, 40, Some(77))?);
    assert!(s.set_folder_sync_state(other, 9, Some(5))?);

    assert!(s.forget_folder_modseq(f)?);
    let stored = s.get_folder(f)?.ok_or("folder")?;
    assert_eq!(
        (
            stored.details.uidvalidity,
            stored.details.uidnext,
            stored.details.highestmodseq
        ),
        (Some(1), Some(40), None)
    );
    // Another folder keeps its own.
    let kept = s.get_folder(other)?.ok_or("other")?;
    assert_eq!(kept.details.highestmodseq, Some(5));
    assert!(!s.forget_folder_modseq(FolderId(999))?);
    Ok(())
}

#[test]
fn prefetch_candidates_keep_to_the_newest_recent_small_uncached() -> R {
    let s = Store::open_in_memory()?;
    let acc = s.insert_account(&account())?;
    let f = s.upsert_folder(&folder(acc, "INBOX"))?;
    let other = s.upsert_folder(&folder(acc, "Archive"))?;
    // uid n arrives at time 100 + n.
    let mut ids = Vec::new();
    for uid in 1..=6 {
        ids.push(s.upsert_message_header(&header(f, uid, 100 + i64::from(uid)))?);
    }
    s.upsert_message_header(&header(other, 7, 200))?;
    let mut big = header(f, 8, 50);
    big.size = 2_000;
    s.upsert_message_header(&big)?;
    // uid 6 already has its body.
    assert!(s.store_body(ids[5], b"raw", 1)?);

    // Newest first, cached and other folders left out.
    let all = s.prefetch_candidates(f, 0, 200, 1_000)?;
    let uids: Vec<u32> = all.iter().map(|(_, uid)| *uid).collect();
    assert_eq!(uids, [5, 4, 3, 2, 1]);
    assert_eq!(all.first().map(|(id, _)| *id), Some(ids[4]));
    // Too old.
    let uids: Vec<u32> = s
        .prefetch_candidates(f, 103, 200, 1_000)?
        .iter()
        .map(|(_, uid)| *uid)
        .collect();
    assert_eq!(uids, [5, 4, 3]);
    // Only the newest 3 messages count, the cached one among them.
    let uids: Vec<u32> = s
        .prefetch_candidates(f, 0, 3, 1_000)?
        .iter()
        .map(|(_, uid)| *uid)
        .collect();
    assert_eq!(uids, [5, 4]);
    // The big one only when the size limit allows it.
    let uids: Vec<u32> = s
        .prefetch_candidates(f, 0, 200, 5_000)?
        .iter()
        .map(|(_, uid)| *uid)
        .collect();
    assert_eq!(uids, [5, 4, 3, 2, 1, 8]);
    Ok(())
}

#[test]
fn write_transactions_wait_for_urgent_writes_to_finish() -> R {
    // Issue #294: a write the user waits for gets the next turn.
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("u.db");
    let s = Store::open(&path)?;
    let acc = s.insert_account(&account())?;
    let f = s.upsert_folder(&folder(acc, "INBOX"))?;
    let (inside_tx, inside) = std::sync::mpsc::channel();
    let (release_tx, release) = std::sync::mpsc::channel::<()>();
    let urgent_path = path.clone();
    let key = path.to_string_lossy().into_owned();
    let urgent = std::thread::spawn(move || {
        urgent_writes(&key, || {
            let store = Store::open(&urgent_path).expect("store");
            let _ = inside_tx.send(());
            let _ = release.recv_timeout(std::time::Duration::from_secs(10));
            // Its own writes are never held up.
            store
                .upsert_message_header(&header(f, 1, 10))
                .expect("urgent write");
            std::time::Instant::now()
        })
    });
    inside.recv()?;
    let started = std::time::Instant::now();
    let release_after = std::time::Duration::from_millis(300);
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(release_after);
        let _ = release_tx.send(());
    });
    // Another thread's write transaction (as a sync's batches are) waits
    // until the urgent one is done.
    s.upsert_message_headers(&[header(f, 2, 20)])?;
    let ordinary_done = std::time::Instant::now();
    let urgent_done = urgent.join().map_err(|_| "urgent thread")?;
    releaser.join().map_err(|_| "releaser")?;
    assert!(started.elapsed() >= release_after);
    assert!(urgent_done <= ordinary_done, "the urgent write went first");
    // Nothing is held up once no urgent write runs.
    let quick = std::time::Instant::now();
    s.upsert_message_headers(&[header(f, 3, 30)])?;
    assert!(quick.elapsed() < std::time::Duration::from_secs(1));
    Ok(())
}

#[test]
fn urgent_writes_on_one_database_never_delay_another() -> R {
    let dir = tempfile::tempdir()?;
    let other = Store::open(dir.path().join("other.db"))?;
    let acc = other.insert_account(&account())?;
    let f = other.upsert_folder(&folder(acc, "INBOX"))?;
    // A first write to a new file pays for creating it (and, on Windows, a virus scan): not what's tested.
    other.upsert_message_headers(&[header(f, 1, 10)])?;
    let urgent_key = dir.path().join("urgent.db").to_string_lossy().into_owned();
    let (inside_tx, inside) = std::sync::mpsc::channel();
    let (done_tx, done) = std::sync::mpsc::channel::<()>();
    // Whether the urgent write let go by itself: only after its whole hold, never while the test waits.
    let gave_up = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let urgent_gave_up = std::sync::Arc::clone(&gave_up);
    let urgent = std::thread::spawn(move || {
        urgent_writes(&urgent_key, || {
            let _ = inside_tx.send(());
            if done
                .recv_timeout(std::time::Duration::from_secs(10))
                .is_err()
            {
                urgent_gave_up.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        })
    });
    inside.recv()?;
    // Ordering, not a time bound (#673): the write on the other database is done while the urgent
    // write still holds, since only the test lets it go, after this. The bounded yield itself (at most
    // URGENT_WAIT) is checked without a clock by the unit test `an_urgent_write_marks_only_its_own_database`.
    other.upsert_message_headers(&[header(f, 2, 20)])?;
    let _ = done_tx.send(());
    urgent.join().map_err(|_| "urgent thread")?;
    assert!(
        !gave_up.load(std::sync::atomic::Ordering::SeqCst),
        "the write on another database waited for the urgent write"
    );
    Ok(())
}

/// #519: a message flagged `\Deleted` (by another client, or the original a
/// move leaves on a server without MOVE or UIDPLUS) stays on the server
/// until someone expunges it. It isn't listed or counted.
#[test]
fn messages_flagged_deleted_are_not_listed_or_counted() -> R {
    let s = Store::open_in_memory()?;
    let acc = s.insert_account(&account())?;
    let f = s.upsert_folder(&folder(acc, "INBOX"))?;
    let kept = s.upsert_message_header(&header(f, 1, 10))?;
    let mut gone = header(f, 2, 20);
    gone.flags.deleted = true;
    s.upsert_message_header(&gone)?;
    let listed: Vec<MessageId> = s
        .list_messages(f, 50, 0)?
        .into_iter()
        .map(|m| m.id)
        .collect();
    assert_eq!(listed, [kept]);
    assert_eq!(s.count_unread(f)?, 1);

    // Flagged later, as a flag sync does: gone from the list too.
    let deleted = Flags {
        deleted: true,
        ..Flags::default()
    };
    assert!(s.set_flags(kept, deleted)?);
    assert!(s.list_messages(f, 50, 0)?.is_empty());
    assert_eq!(s.count_unread(f)?, 0);
    Ok(())
}

#[test]
fn still_listed_asks_about_the_ids_themselves() -> R {
    // #580: whether an open message's neighbours are still in its folder, or
    // in any inbox for the Unified Inbox, however much newer mail there is.
    let store = Store::open_in_memory()?;
    let account = store.insert_account(&account())?;
    let inbox = store.upsert_folder(&NewFolder {
        role: Some(FolderRole::Inbox),
        ..folder(account, "INBOX")
    })?;
    let work = store.upsert_folder(&folder(account, "Work"))?;
    let old = store.upsert_message_header(&header(inbox, 1, 100))?;
    let moving = store.upsert_message_header(&header(inbox, 2, 200))?;
    for uid in 3..80 {
        store.upsert_message_header(&header(inbox, uid, 1_000 + i64::from(uid)))?;
    }
    let elsewhere = store.upsert_message_header(&header(work, 1, 300))?;
    // A queued move hides it: gone from the list, though the row is there.
    store.queue_op(
        account,
        OpKind::Move,
        inbox,
        Some(work),
        &[OpMessage {
            message_id: moving,
            uid: 2,
        }],
        0,
    )?;
    let asked = [old, moving, elsewhere, MessageId(9_999)];
    assert_eq!(store.still_listed(&asked, Some(inbox))?, [old]);
    assert_eq!(store.still_listed(&asked, Some(work))?, [elsewhere]);
    assert_eq!(
        store.still_listed(&asked, None)?,
        [old],
        "the Unified Inbox: inboxes only"
    );
    assert!(store.still_listed(&[], None)?.is_empty());
    Ok(())
}

/// A copy of `m` (same Message-ID, date and size, as `one_copy_each` matches
/// them) in another folder, with `flags`.
fn copy_in(folder_id: FolderId, uid: u32, m: &NewMessageHeader, flags: Flags) -> NewMessageHeader {
    NewMessageHeader {
        folder_id,
        uid,
        flags,
        ..m.clone()
    }
}

#[test]
fn draft_to_edit_is_the_drafts_copy() -> R {
    // #1043: a message in the Drafts folder, or flagged `\Draft` with a copy
    // there, opens that Drafts copy in compose from every entry point; others
    // open to read.
    let store = Store::open_in_memory()?;
    let alice = store.insert_account(&account())?;
    let inbox = store.upsert_folder(&NewFolder {
        role: Some(FolderRole::Inbox),
        ..folder(alice, "INBOX")
    })?;
    let drafts = store.upsert_folder(&NewFolder {
        role: Some(FolderRole::Drafts),
        ..folder(alice, "Drafts")
    })?;
    let draft_flag = Flags {
        draft: true,
        ..Flags::default()
    };
    let in_drafts = store.upsert_message_header(&header(drafts, 1, 100))?;
    let plain = store.upsert_message_header(&header(inbox, 2, 300))?;
    assert_eq!(
        store.draft_to_edit(in_drafts)?,
        Some(in_drafts),
        "in the Drafts folder"
    );
    assert_eq!(store.draft_to_edit(plain)?, None);
    assert_eq!(store.draft_to_edit(MessageId(9_999))?, None, "unknown id");

    // #1245 review: flagged `\Draft` in the Inbox with no copy in Drafts opens
    // to read. Editing it would expunge it from the Inbox on send or discard.
    let alone = store.upsert_message_header(&NewMessageHeader {
        flags: draft_flag,
        ..header(inbox, 3, 200)
    })?;
    assert_eq!(
        store.draft_to_edit(alone)?,
        None,
        "\\Draft outside Drafts, no copy there"
    );

    // Gmail: one draft, a row per label. Every copy but Trash and Spam edits
    // the Drafts one, so the save replaces it and the send expunges it (#1245
    // review: Starred, a label and All mail).
    let gmail = header(drafts, 10, 500);
    let original = store.upsert_message_header(&NewMessageHeader {
        flags: draft_flag,
        ..gmail.clone()
    })?;
    let starred = store.upsert_folder(&NewFolder {
        virtual_role: Some(VirtualRole::Starred),
        ..folder(alice, "[Gmail]/Starred")
    })?;
    let label = store.upsert_folder(&folder(alice, "Work"))?;
    let all = store.upsert_folder(&NewFolder {
        role: Some(FolderRole::All),
        ..folder(alice, "[Gmail]/All Mail")
    })?;
    for (f, name) in [
        (inbox, "Inbox"),
        (starred, "Starred"),
        (label, "a label"),
        (all, "All mail"),
    ] {
        let copy = store.upsert_message_header(&copy_in(f, 11, &gmail, draft_flag))?;
        assert_eq!(
            store.draft_to_edit(copy)?,
            Some(original),
            "the {name} copy"
        );
    }
    // A copy without `\Draft` is a message copied there, not a draft.
    let unflagged = store.upsert_message_header(&copy_in(label, 12, &gmail, Flags::default()))?;
    assert_eq!(
        store.draft_to_edit(unflagged)?,
        None,
        "copy not flagged \\Draft"
    );
    // Same Message-ID, another size: a different message, not a copy.
    let other = store.upsert_message_header(&NewMessageHeader {
        size: 99,
        ..copy_in(label, 13, &gmail, draft_flag)
    })?;
    assert_eq!(store.draft_to_edit(other)?, None, "another size");
    // A deleted draft in Trash, and one in Spam, open to read.
    for (n, role) in [FolderRole::Trash, FolderRole::Spam]
        .into_iter()
        .enumerate()
    {
        let f = store.upsert_folder(&NewFolder {
            role: Some(role),
            ..folder(alice, &format!("F{n}"))
        })?;
        let m = store.upsert_message_header(&copy_in(f, 14, &gmail, draft_flag))?;
        assert_eq!(store.draft_to_edit(m)?, None, "flagged \\Draft in {role:?}");
    }
    // Two Drafts copies (a duplicate upload): the newest row is edited.
    let twice = header(drafts, 30, 700);
    store.upsert_message_header(&NewMessageHeader {
        flags: draft_flag,
        ..twice.clone()
    })?;
    let newer = store.upsert_message_header(&copy_in(drafts, 31, &twice, draft_flag))?;
    let in_label = store.upsert_message_header(&copy_in(label, 32, &twice, draft_flag))?;
    assert_eq!(
        store.draft_to_edit(in_label)?,
        Some(newer),
        "the newest Drafts copy"
    );
    // Another account's Drafts copy is not this one's draft.
    let elsewhere = store.insert_account(&NewAccount {
        email: "carol@example.org".into(),
        ..account()
    })?;
    let their_inbox = store.upsert_folder(&NewFolder {
        role: Some(FolderRole::Inbox),
        ..folder(elsewhere, "INBOX")
    })?;
    let theirs = store.upsert_message_header(&copy_in(their_inbox, 15, &gmail, draft_flag))?;
    assert_eq!(store.draft_to_edit(theirs)?, None, "another account");

    // Flagged \Deleted in Drafts: gone from the lists, so not one to edit,
    // nor the Drafts copy of another row.
    let gone = header(drafts, 20, 600);
    let deleted = store.upsert_message_header(&NewMessageHeader {
        flags: Flags {
            deleted: true,
            ..draft_flag
        },
        ..gone.clone()
    })?;
    assert_eq!(store.draft_to_edit(deleted)?, None, "flagged \\Deleted");
    let beside = store.upsert_message_header(&copy_in(inbox, 21, &gone, draft_flag))?;
    assert_eq!(
        store.draft_to_edit(beside)?,
        None,
        "its Drafts copy is \\Deleted"
    );
    Ok(())
}

/// #1054 (a debug tool for QA): downloaded bodies are forgotten, per folder or all, so the next
/// open fetches again; a local-only account's are kept, having no server to fetch from.
#[test]
fn downloaded_bodies_can_be_forgotten_except_local_ones() -> R {
    let s = Store::open_in_memory()?;
    let acc = s.insert_account(&account())?;
    let inbox = s.upsert_folder(&folder(acc, "INBOX"))?;
    let work = s.upsert_folder(&folder(acc, "Work"))?;
    let mut local_account = account();
    local_account.email = "fixtures@example.org".into();
    let local = s.insert_local_account(&local_account)?;
    let local_inbox = s.upsert_folder(&folder(local, "INBOX"))?;
    let a = s.upsert_message_header(&header(inbox, 1, 10))?;
    let b = s.upsert_message_header(&header(work, 1, 10))?;
    let c = s.upsert_message_header(&header(local_inbox, 1, 10))?;
    let never = s.upsert_message_header(&header(inbox, 2, 20))?;
    for id in [a, b, c] {
        assert!(s.store_body(id, b"raw", 7)?);
    }
    // #1056 review: the body's words leave the search index with it.
    assert!(s.index_body_text(a, "zebracrossing")?);
    let finds = |s: &Store| -> Result<usize, Box<dyn std::error::Error>> {
        Ok(s.search_messages(&SearchFilter {
            account: Some(acc),
            account_name: None,
            folder: None,
            folder_name: None,
            folder_role: None,
            fts: Some("zebracrossing".into()),
            unread: false,
            flagged: false,
            has_attachment: false,
            labels: Vec::new(),
            after: None,
            before: None,
            limit: 10,
        })?
        .len())
    };
    assert_eq!(finds(&s)?, 1, "found by its body before");
    let state = |id| -> Result<BodyState, Box<dyn std::error::Error>> {
        Ok(s.get_message_header(id)?.ok_or("missing")?.body_state)
    };

    assert_eq!(s.forget_downloaded_bodies(Some(work))?, 1, "one folder");
    assert_eq!(state(b)?, BodyState::None);
    assert!(s.get_body(b)?.is_none());
    assert_eq!(state(a)?, BodyState::Fetched, "other folders keep theirs");

    assert_eq!(s.forget_downloaded_bodies(None)?, 1, "the rest");
    assert_eq!(finds(&s)?, 0, "not found by words it no longer holds");
    assert_eq!(state(a)?, BodyState::None);
    assert!(s.get_body(a)?.is_none());
    assert_eq!(state(never)?, BodyState::None);
    assert_eq!(
        state(c)?,
        BodyState::Fetched,
        "a local-only account keeps its bodies"
    );
    assert_eq!(s.get_body(c)?.as_deref(), Some(&b"raw"[..]));
    assert_eq!(
        s.forget_downloaded_bodies(None)?,
        0,
        "nothing left to forget"
    );
    Ok(())
}

/// #441: which accounts are Gmail for the sender check: signed in with Google, or on Gmail's
/// IMAP host; never a local-only account.
#[test]
fn gmail_accounts_are_recognised_for_the_sender_check() -> R {
    let s = Store::open_in_memory()?;
    let mut gmail = account();
    gmail.imap_host = "IMAP.gmail.com.".into();
    let by_host = s.insert_account(&gmail)?;
    let mut other = account();
    other.email = "b@example.org".into();
    let plain = s.insert_account(&other)?;
    let mut google = account();
    google.email = "c@example.org".into();
    let by_oauth = s.insert_account(&google)?;
    s.set_oauth_provider(by_oauth, Some("google"))?;
    let message = |acc| -> Result<MessageId, Box<dyn std::error::Error>> {
        let f = s.upsert_folder(&folder(acc, "INBOX"))?;
        Ok(s.upsert_message_header(&header(f, 1, 10))?)
    };
    assert!(s.is_gmail_for_message(message(by_host)?)?);
    assert!(s.is_gmail_for_message(message(by_oauth)?)?);
    assert!(!s.is_gmail_for_message(message(plain)?)?);
    assert!(!s.is_gmail_for_message(MessageId(9999))?);
    // A local-only account is never Gmail, even with Gmail's host.
    let mut local = account();
    local.email = "fixtures@example.org".into();
    local.imap_host = "imap.gmail.com".into();
    let local = s.insert_local_account(&local)?;
    assert!(!s.is_gmail_for_message(message(local)?)?);
    Ok(())
}
