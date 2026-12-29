//! JMAP accounts in the store (M3-04).

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

fn account(email: &str) -> NewAccount {
    NewAccount {
        display_name: "Alice".into(),
        email: email.into(),
        imap_host: String::new(),
        imap_port: 0,
        imap_security: Security::Tls,
        smtp_host: String::new(),
        smtp_port: 0,
        smtp_security: Security::Tls,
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
        uidvalidity: None,
        uidnext: None,
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    }
}

fn header(folder_id: FolderId, seen: bool) -> NewMessageHeader {
    NewMessageHeader {
        folder_id,
        uid: 0,
        message_id_header: Some("m1@example.net".into()),
        in_reply_to: None,
        references_json: "[]".into(),
        thread_id: None,
        subject: "Hello".into(),
        from_name: None,
        from_addr: Some("bob@example.net".into()),
        to_json: "[]".into(),
        cc_json: "[]".into(),
        date: 100,
        internal_date: 100,
        size: 10,
        flags: Flags {
            seen,
            ..Flags::default()
        },
        keywords_json: "[]".into(),
        has_attachments: false,
        snippet: String::new(),
        attachment_names: None,
    }
}

#[test]
fn accounts_know_their_protocol() -> R {
    let store = Store::open_in_memory()?;
    let jmap = store.insert_jmap_account(
        &account("a@example.org"),
        "https://jmap.example.org/session",
    )?;
    let imap = store.insert_account(&account("b@example.org"))?;
    assert_eq!(
        store.account_protocol(jmap)?,
        Some(Protocol::Jmap {
            session_url: "https://jmap.example.org/session".into()
        })
    );
    assert_eq!(store.account_protocol(imap)?, Some(Protocol::Imap));
    assert_eq!(store.account_protocol(AccountId(99))?, None);
    Ok(())
}

/// #1194: a JMAP account signs in with its password until told it uses an
/// API token; the kind is kept, the secret isn't stored here.
#[test]
fn jmap_accounts_remember_how_they_sign_in() -> R {
    let store = Store::open_in_memory()?;
    let jmap = store.insert_jmap_account(
        &account("a@example.org"),
        "https://jmap.example.org/session",
    )?;
    assert!(!store.jmap_signs_in_with_token(jmap)?);
    store.set_jmap_signs_in_with_token(jmap, true)?;
    assert!(store.jmap_signs_in_with_token(jmap)?);
    store.set_jmap_signs_in_with_token(jmap, false)?;
    assert!(!store.jmap_signs_in_with_token(jmap)?);
    assert!(!store.jmap_signs_in_with_token(AccountId(99))?);
    Ok(())
}

#[test]
fn emails_get_per_folder_numbers_and_updates_keep_the_row() -> R {
    let store = Store::open_in_memory()?;
    let a = store.insert_jmap_account(&account("a@example.org"), "https://jmap.example.org/s")?;
    let inbox = store.upsert_folder(&folder(a, "Inbox"))?;
    let work = store.upsert_folder(&folder(a, "Work"))?;
    store.set_jmap_mailbox(inbox, "mb-inbox")?;
    store.set_jmap_mailbox(work, "mb-work")?;
    assert_eq!(store.jmap_mailbox(work)?, Some("mb-work".into()));
    assert_eq!(store.jmap_mailboxes(a)?.len(), 2);

    let first = store.upsert_jmap_email(&header(inbox, false), "e1", "b1", Priority::Normal)?;
    let second = store.upsert_jmap_email(&header(inbox, false), "e2", "b2", Priority::Normal)?;
    let in_work = store.upsert_jmap_email(&header(work, false), "e1", "b1", Priority::Normal)?;
    let uids = store.list_uids(inbox)?;
    assert_eq!(uids, vec![1, 2]);
    assert_eq!(store.list_uids(work)?, vec![1]);
    // Storing emails doesn't mark the folder synced (#1327); its first
    // sync does when it's done.
    assert_eq!(
        store.get_folder(inbox)?.map(|f| f.details.uidvalidity),
        Some(None)
    );
    store.mark_folder_synced(inbox)?;
    assert_eq!(
        store.get_folder(inbox)?.map(|f| f.details.uidvalidity),
        Some(Some(1))
    );

    // Updating flags keeps the same row.
    let again = store.upsert_jmap_email(&header(inbox, true), "e1", "b1", Priority::Normal)?;
    assert_eq!(again, first);
    assert!(store
        .get_message_header(first)?
        .map(|h| h.details.flags.seen)
        .unwrap_or(false));

    let rows = store.jmap_rows(a, "e1")?;
    assert_eq!(rows.len(), 2);
    assert_eq!(
        store.jmap_row(second)?.map(|r| r.blob_id),
        Some("b2".into())
    );
    assert_eq!(store.delete_message_rows(&[in_work])?, 1);
    assert_eq!(store.jmap_rows(a, "e1")?.len(), 1);
    assert_eq!(store.count_folder_messages(inbox)?, 2);
    Ok(())
}

#[test]
fn state_strings_are_kept_per_type() -> R {
    let store = Store::open_in_memory()?;
    let a = store.insert_jmap_account(&account("a@example.org"), "https://jmap.example.org/s")?;
    assert_eq!(store.jmap_state(a, "Email")?, None);
    store.set_jmap_state(a, "Email", "s1")?;
    store.set_jmap_state(a, "Email", "s2")?;
    store.set_jmap_state(a, "Mailbox", "m1")?;
    assert_eq!(store.jmap_state(a, "Email")?, Some("s2".into()));
    store.clear_jmap_state(a, "Email")?;
    assert_eq!(store.jmap_state(a, "Email")?, None);
    assert_eq!(store.jmap_state(a, "Mailbox")?, Some("m1".into()));
    Ok(())
}

/// #652: an `Email/changes` with the server's old flags doesn't revert a
/// change that is still queued (inside the Undo window, or backing off), as
/// the IMAP path doesn't. Once the op is done, the server's flags apply.
#[test]
fn an_upsert_keeps_a_queued_flag_change_until_its_op_is_done() -> R {
    let store = Store::open_in_memory()?;
    let a = store.insert_jmap_account(&account("a@example.org"), "https://jmap.example.org/s")?;
    let inbox = store.upsert_folder(&folder(a, "Inbox"))?;
    store.set_jmap_mailbox(inbox, "mb-inbox")?;
    let id = store.upsert_jmap_email(&header(inbox, false), "e1", "b1", Priority::Normal)?;
    let uid = store
        .get_message_header(id)?
        .map(|h| h.details.uid)
        .ok_or("row")?;
    let seen = |store: &Store| -> Result<bool, Box<dyn std::error::Error>> {
        Ok(store
            .get_message_header(id)?
            .map(|h| h.details.flags.seen)
            .ok_or("row")?)
    };

    // The user marks it read: shown at once, queued for the server.
    let op = store
        .queue_op(
            a,
            OpKind::MarkRead,
            inbox,
            None,
            &[OpMessage {
                message_id: id,
                uid,
            }],
            100,
        )?
        .ok_or("queued")?;
    assert!(seen(&store)?);
    // The server's state from before the replay arrives: the row stays read,
    // and the caller hears it was held back, so it keeps its Email state.
    let upserted =
        store.upsert_jmap_email_checked(&header(inbox, false), "e1", "b1", Priority::Normal)?;
    assert!(seen(&store)?, "the queued mark-read isn't reverted");
    assert!(upserted.held_back, "reported, so the state isn't advanced");
    // The server already agreeing is held back too: an Undo would still put
    // the row back to unread (#659 oracle).
    assert!(
        store
            .upsert_jmap_email_checked(&header(inbox, true), "e1", "b1", Priority::Normal)?
            .held_back
    );

    // Once the op is done, the server's flags count again.
    store.complete_op(op, false)?;
    let upserted =
        store.upsert_jmap_email_checked(&header(inbox, false), "e1", "b1", Priority::Normal)?;
    assert!(!seen(&store)?, "the server's flags apply after the op");
    assert!(!upserted.held_back);
    Ok(())
}

/// #659 review: a stale queued op (its row deleted by a sync) never holds
/// back another email. Ops are matched by row id, folder and UID; since
/// migration 0027 (#658) row ids aren't reused either, so this holds both
/// ways.
#[test]
fn a_reused_row_id_does_not_inherit_a_stale_queued_op() -> R {
    let store = Store::open_in_memory()?;
    let a = store.insert_jmap_account(&account("a@example.org"), "https://jmap.example.org/s")?;
    let inbox = store.upsert_folder(&folder(a, "Inbox"))?;
    store.set_jmap_mailbox(inbox, "mb-inbox")?;
    let old = store.upsert_jmap_email(&header(inbox, false), "e1", "b1", Priority::Normal)?;
    let old_uid = store
        .get_message_header(old)?
        .map(|h| h.details.uid)
        .ok_or("row")?;
    store
        .queue_op(
            a,
            OpKind::MarkRead,
            inbox,
            None,
            &[OpMessage {
                message_id: old,
                uid: old_uid,
            }],
            100,
        )?
        .ok_or("queued")?;
    // The server removed e1; its row goes, the op stays queued.
    store.delete_message_rows(&[old])?;
    let new = store.upsert_jmap_email(&header(inbox, false), "e2", "b2", Priority::Normal)?;
    // e2 is read elsewhere: nothing of its own is queued, so it applies.
    let upserted =
        store.upsert_jmap_email_checked(&header(inbox, true), "e2", "b2", Priority::Normal)?;
    assert!(!upserted.held_back);
    assert_eq!(
        store.get_message_header(new)?.map(|h| h.details.flags.seen),
        Some(true)
    );
    Ok(())
}

#[test]
fn an_emails_priority_is_written_with_its_row() -> R {
    // #1326: a file store, so a second connection can add a trigger that fails the priority write.
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("mail.db");
    let store = Store::open(&path)?;
    let a = store.insert_jmap_account(&account("a@example.org"), "https://jmap.example.org/s")?;
    let inbox = store.upsert_folder(&folder(a, "Inbox"))?;
    store.set_jmap_mailbox(inbox, "mb-inbox")?;
    let priority = |id| -> Result<Priority, StoreError> {
        Ok(store
            .get_message_header(id)?
            .expect("the row is stored")
            .priority)
    };
    let second = rusqlite::Connection::open(&path)?;
    second.execute_batch(
        "CREATE TRIGGER fail_priority BEFORE UPDATE OF priority ON messages \
         BEGIN SELECT RAISE(FAIL, 'injected'); END;",
    )?;
    // The failed priority write takes the row with it: none is left at Normal.
    assert!(store
        .upsert_jmap_email(&header(inbox, false), "e1", "b1", Priority::High)
        .is_err());
    assert!(store.jmap_rows(a, "e1")?.is_empty());
    // A Normal email needs no priority write.
    let normal = store.upsert_jmap_email(&header(inbox, false), "e2", "b2", Priority::Normal)?;
    second.execute_batch("DROP TRIGGER fail_priority;")?;
    let high = store.upsert_jmap_email(&header(inbox, false), "e1", "b1", Priority::High)?;
    assert_eq!(priority(high)?, Priority::High);
    assert_eq!(priority(normal)?, Priority::Normal);
    // A stored row takes a priority it's given (one an earlier version lost)...
    let again = store.upsert_jmap_email(&header(inbox, true), "e2", "b2", Priority::Low)?;
    assert_eq!(again, normal);
    assert_eq!(priority(normal)?, Priority::Low);
    // ...but Normal, from an `Email/get` missing the header values, doesn't lower it.
    store.upsert_jmap_email(&header(inbox, false), "e1", "b1", Priority::Normal)?;
    assert_eq!(priority(high)?, Priority::High);
    Ok(())
}

#[test]
fn a_new_row_and_its_search_listing_are_written_together() -> R {
    // #2535 review: a file store, so a second connection can fail the listing.
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("mail.db");
    let store = Store::open(&path)?;
    let a = store.insert_jmap_account(&account("a@example.org"), "https://jmap.example.org/s")?;
    let inbox = store.upsert_folder(&folder(a, "Inbox"))?;
    store.set_jmap_mailbox(inbox, "mb-inbox")?;
    let second = rusqlite::Connection::open(&path)?;
    second.execute_batch(
        "CREATE TRIGGER fail_listing BEFORE INSERT ON jmap_search_rows \
         BEGIN SELECT RAISE(FAIL, 'injected'); END;",
    )?;
    // The failed listing takes the row with it: none is left stored but unlisted.
    assert!(store
        .upsert_jmap_email_listed(&header(inbox, false), "e1", "b1", Priority::Normal, true)
        .is_err());
    assert!(store.jmap_rows(a, "e1")?.is_empty());
    second.execute_batch("DROP TRIGGER fail_listing;")?;
    let listed = store.upsert_jmap_email_listed(
        &header(inbox, false),
        "e1",
        "b1",
        Priority::Normal,
        true,
    )?;
    assert_eq!(store.count_jmap_search_rows(inbox)?, 1);
    // A row already there keeps its listing either way.
    store.unmark_jmap_search_rows(&[listed.id])?;
    let again =
        store.upsert_jmap_email_listed(&header(inbox, true), "e1", "b1", Priority::Normal, true)?;
    assert_eq!(again.id, listed.id);
    assert_eq!(store.count_jmap_search_rows(inbox)?, 0);
    store.mark_jmap_search_rows(&[listed.id])?;
    store.upsert_jmap_email_checked(&header(inbox, false), "e1", "b1", Priority::Normal)?;
    assert_eq!(store.count_jmap_search_rows(inbox)?, 1);
    // Without `list_new`, a new row isn't listed.
    store.upsert_jmap_email_listed(&header(inbox, false), "e2", "b2", Priority::Normal, false)?;
    assert_eq!(store.count_jmap_search_rows(inbox)?, 1);
    Ok(())
}

/// #1347: which of some ids a folder holds, in chunks past SQLite's variable limit, and only
/// that folder's.
#[test]
fn jmap_ids_in_folder_tells_which_emails_the_folder_holds() -> R {
    let store = Store::open_in_memory()?;
    let a = store.insert_jmap_account(&account("a@example.org"), "https://jmap.example.org/s")?;
    let inbox = store.upsert_folder(&folder(a, "Inbox"))?;
    let work = store.upsert_folder(&folder(a, "Work"))?;
    store.upsert_jmap_email(&header(inbox, false), "e1", "b1", Priority::Normal)?;
    store.upsert_jmap_email(&header(work, false), "e2", "b2", Priority::Normal)?;
    let mut ids: Vec<String> = (0..1200).map(|n| format!("x{n}")).collect();
    ids.push("e1".into());
    ids.push("e2".into());
    let held = store.jmap_ids_in_folder(inbox, &ids)?;
    assert_eq!(held, ["e1".to_string()].into_iter().collect());
    assert!(store.jmap_ids_in_folder(inbox, &[])?.is_empty());
    Ok(())
}

/// #2524: every JMAP row of the account is owed a re-read, in every folder, and no other
/// account's; owing it again adds nothing. The ready rows come oldest first, `limit` at a time.
#[test]
fn flags_owed_for_a_jmap_account_cover_its_rows_only() -> R {
    let store = Store::open_in_memory()?;
    let a = store.insert_jmap_account(&account("a@example.org"), "https://jmap.example.org/s")?;
    let b = store.insert_jmap_account(&account("b@example.org"), "https://jmap.example.org/t")?;
    let inbox = store.upsert_folder(&folder(a, "Inbox"))?;
    let work = store.upsert_folder(&folder(a, "Work"))?;
    let other = store.upsert_folder(&folder(b, "Inbox"))?;
    let e1 = store.upsert_jmap_email(&header(inbox, false), "e1", "b1", Priority::Normal)?;
    let e2 = store.upsert_jmap_email(&header(work, false), "e2", "b2", Priority::Normal)?;
    let e3 = store.upsert_jmap_email(&header(inbox, true), "e3", "b3", Priority::Normal)?;
    let theirs = store.upsert_jmap_email(&header(other, false), "e1", "b1", Priority::Normal)?;
    assert_eq!(store.owe_jmap_account_flags(a)?, 3);
    assert_eq!(store.owe_jmap_account_flags(a)?, 0, "owed already");
    for row in [e1, e2, e3] {
        assert!(store.owes_flags(row)?);
    }
    assert!(!store.owes_flags(theirs)?);
    assert_eq!(
        store.flags_owed_ready_jmap(a, 2)?,
        [(e1, "e1".to_string()), (e2, "e2".to_string())]
    );
    assert_eq!(store.flags_owed_ready_jmap(a, 10)?.len(), 3);
    assert!(store.flags_owed_ready_jmap(b, 10)?.is_empty());
    Ok(())
}

/// #2524 self-review: an owed row the server no longer has is deleted, unless an action was
/// queued on it since it was listed as ready; that one stays, still owed.
#[test]
fn an_owed_row_gone_from_the_server_keeps_a_queued_action() -> R {
    let store = Store::open_in_memory()?;
    let a = store.insert_jmap_account(&account("a@example.org"), "https://jmap.example.org/s")?;
    let inbox = store.upsert_folder(&folder(a, "Inbox"))?;
    let gone = store.upsert_jmap_email(&header(inbox, false), "e1", "b1", Priority::Normal)?;
    let acted = store.upsert_jmap_email(&header(inbox, false), "e2", "b2", Priority::Normal)?;
    store.owe_jmap_account_flags(a)?;
    let uid = store
        .get_message_header(acted)?
        .map(|h| h.details.uid)
        .ok_or("row")?;
    store
        .queue_op(
            a,
            OpKind::MarkRead,
            inbox,
            None,
            &[OpMessage {
                message_id: acted,
                uid,
            }],
            100,
        )?
        .ok_or("queued")?;
    assert_eq!(store.delete_owed_gone(&[gone, acted])?, [gone]);
    assert!(store.get_message_header(gone)?.is_none());
    assert!(store.get_message_header(acted)?.is_some());
    assert!(store.owes_flags(acted)?);
    Ok(())
}

/// #1347: failures are counted per folder, a completed first sync and a forgotten folder start
/// the count again, and a new folder starts at 0.
#[test]
fn first_sync_failures_count_and_reset() -> R {
    let store = Store::open_in_memory()?;
    let a = store.insert_jmap_account(&account("a@example.org"), "https://jmap.example.org/s")?;
    let inbox = store.upsert_folder(&folder(a, "Inbox"))?;
    let work = store.upsert_folder(&folder(a, "Work"))?;
    assert_eq!(store.first_sync_failures(inbox)?, 0);
    assert_eq!(store.bump_first_sync_failures(inbox)?, 1);
    assert_eq!(store.bump_first_sync_failures(inbox)?, 2);
    assert_eq!(store.first_sync_failures(work)?, 0);
    store.mark_folder_synced(inbox)?;
    assert_eq!(store.first_sync_failures(inbox)?, 0);
    assert_eq!(store.bump_first_sync_failures(inbox)?, 1);
    store.reset_first_sync_failures(inbox)?;
    assert_eq!(store.first_sync_failures(inbox)?, 0);
    assert_eq!(store.bump_first_sync_failures(inbox)?, 1);
    store.forget_folder(inbox)?;
    assert_eq!(store.first_sync_failures(inbox)?, 0);
    Ok(())
}

/// #2548: where a folder's paging reached is kept per folder, the oldest
/// date of the rows it holds for a page is read, and forgetting or deleting
/// the folder drops the paging.
#[test]
fn a_folders_paging_is_kept_until_it_is_forgotten() -> R {
    let store = Store::open_in_memory()?;
    let a = store.insert_jmap_account(&account("a@example.org"), "https://jmap.example.org/s")?;
    let inbox = store.upsert_folder(&folder(a, "Inbox"))?;
    let work = store.upsert_folder(&folder(a, "Work"))?;
    assert_eq!(store.jmap_paging(inbox)?, None);
    let at = |date| NewMessageHeader {
        internal_date: date,
        ..header(inbox, false)
    };
    store.upsert_jmap_email(&at(300), "e1", "b1", Priority::Normal)?;
    store.upsert_jmap_email(&at(200), "e2", "b2", Priority::Normal)?;
    store.upsert_jmap_email(&header(work, false), "e3", "b3", Priority::Normal)?;
    let ids = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    assert_eq!(
        store.jmap_oldest_date_of(inbox, &ids(&["e1", "e2"]))?,
        Some(200)
    );
    assert_eq!(
        store.jmap_oldest_date_of(inbox, &ids(&["e1", "gone"]))?,
        Some(300)
    );
    // e3 is Work's, not Inbox's.
    assert_eq!(store.jmap_oldest_date_of(inbox, &ids(&["e3"]))?, None);
    assert_eq!(store.jmap_oldest_date_of(inbox, &[])?, None);

    let paging = JmapPaging {
        anchor: Some("e2".into()),
        received_at: Some(200),
        at_end: false,
    };
    store.set_jmap_paging(inbox, &paging)?;
    assert_eq!(store.jmap_paging(inbox)?, Some(paging));
    let ended = JmapPaging {
        at_end: true,
        ..JmapPaging::default()
    };
    store.set_jmap_paging(inbox, &ended)?;
    store.set_jmap_paging(work, &ended)?;
    assert_eq!(store.jmap_paging(inbox)?, Some(ended.clone()));
    store.forget_folder(inbox)?;
    assert_eq!(store.jmap_paging(inbox)?, None);
    assert_eq!(store.jmap_paging(work)?, Some(ended));
    store.delete_folder(work)?;
    assert_eq!(store.jmap_paging(work)?, None);
    Ok(())
}

/// #1912: marking a folder marked already, as a first sync run again does,
/// keeps its count, which then counts its catch-ups that make no progress.
#[test]
fn marking_a_marked_folder_again_keeps_its_failure_count() -> R {
    let store = Store::open_in_memory()?;
    let a = store.insert_jmap_account(&account("a@example.org"), "https://jmap.example.org/s")?;
    let inbox = store.upsert_folder(&folder(a, "Inbox"))?;
    store.mark_folder_synced(inbox)?;
    assert_eq!(store.bump_first_sync_failures(inbox)?, 1);
    assert_eq!(store.bump_first_sync_failures(inbox)?, 2);
    store.mark_folder_synced(inbox)?;
    assert_eq!(store.first_sync_failures(inbox)?, 2);
    Ok(())
}

/// #1347, #1348: rows stored below the folder's newest message are recorded as seen by the
/// notifications, those above it and read ones are not.
#[test]
fn ack_filled_gap_covers_only_older_unread_rows() -> R {
    let store = Store::open_in_memory()?;
    let a = store.insert_jmap_account(&account("a@example.org"), "https://jmap.example.org/s")?;
    let inbox = store.upsert_folder(&folder(a, "Inbox"))?;
    let at = |id: &str, date: i64, seen: bool| {
        let mut h = header(inbox, seen);
        h.message_id_header = Some(format!("{id}@example.net"));
        h.internal_date = date;
        h
    };
    store.upsert_jmap_email(&at("held", 500, false), "e0", "b0", Priority::Normal)?;
    let mark = store.folder_mark(inbox)?.expect("a row");
    assert_eq!(mark.1, 500);
    store.upsert_jmap_email(&at("older", 400, false), "e1", "b1", Priority::Normal)?;
    store.upsert_jmap_email(&at("older-read", 300, true), "e2", "b2", Priority::Normal)?;
    store.upsert_jmap_email(&at("newer", 600, false), "e3", "b3", Priority::Normal)?;
    // Received in the same second as the newest held row: still a gap row.
    store.upsert_jmap_email(&at("same-second", 500, false), "e4", "b4", Priority::Normal)?;
    assert_eq!(store.ack_filled_gap(a, inbox, mark, 1_000)?, 2);
    assert_eq!(store.folder_mark(FolderId(9999))?, None);
    Ok(())
}

/// Migration 0050 (#1347, #1348): every JMAP folder runs its first sync again, an IMAP one is
/// left as it was, and all start with no failed first syncs.
#[test]
fn migration_0050_clears_the_synced_mark_of_jmap_folders_only() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let (jmap_folder, imap_folder) = {
        let store = Store::open(&path)?;
        let j =
            store.insert_jmap_account(&account("a@example.org"), "https://jmap.example.org/s")?;
        let i = store.insert_account(&account("b@example.org"))?;
        let mut jf = folder(j, "Inbox");
        jf.uidvalidity = Some(1);
        let jf = store.upsert_folder(&jf)?;
        store.set_jmap_mailbox(jf, "mb-inbox")?;
        let mut imf = folder(i, "INBOX");
        imf.uidvalidity = Some(77);
        (jf, store.upsert_folder(&imf)?)
    };
    {
        let db = rusqlite::Connection::open(&path)?;
        db.execute_batch(
            "DROP TRIGGER drafts_upload_leftover;
             DROP TABLE jmap_search_rows;
             DROP TABLE templates;
             DROP TABLE imap_search_rows;
             DROP TRIGGER gone_copies_remember;
             DROP TABLE gone_copies;
             ALTER TABLE accounts DROP COLUMN own_domains;
             ALTER TABLE accounts DROP COLUMN outside_note_enabled;
             ALTER TABLE accounts DROP COLUMN reply_all_threshold;
             ALTER TABLE pending_op_messages DROP COLUMN copied_uid;
             DROP TRIGGER copy_claims_release;
             DROP TABLE copy_claims;
             DROP TABLE headers_owed;
             DROP TRIGGER correspondents_received_placeholder;
             ALTER TABLE messages DROP COLUMN unreadable;
             DROP TABLE meta;
             DROP TABLE blocked_senders;
             DROP TABLE jmap_paging;
             DROP TABLE draft_upload_leftovers;
             ALTER TABLE drafts DROP COLUMN upload_folder_id;
             ALTER TABLE drafts DROP COLUMN upload_uidvalidity;
             ALTER TABLE drafts DROP COLUMN upload_first_uidnext;
             ALTER TABLE drafts DROP COLUMN upload_uidnext;
             ALTER TABLE drafts DROP COLUMN upload_version;
             ALTER TABLE drafts DROP COLUMN upload_hashes;
             DROP TABLE one_time_fixup_failures;
             DROP TABLE one_time_fixups;
             ALTER TABLE drafts DROP COLUMN upload_field_hashes;
             ALTER TABLE drafts DROP COLUMN keep_photo_details;
             ALTER TABLE outbox DROP COLUMN keep_photo_details;
             ALTER TABLE outbox_deleted DROP COLUMN keep_photo_details;
             ALTER TABLE pending_ops DROP COLUMN target_uidnext;
             ALTER TABLE pending_ops DROP COLUMN target_uidvalidity;
             ALTER TABLE autocrypt_peers DROP COLUMN previous_fingerprint;
             ALTER TABLE autocrypt_peers DROP COLUMN key_changed_at;
             ALTER TABLE accounts DROP COLUMN pgp_require_screen_lock;
             DROP INDEX idx_messages_text_state;
             ALTER TABLE messages DROP COLUMN text_state;
             ALTER TABLE accounts DROP COLUMN read_receipts;
             ALTER TABLE drafts DROP COLUMN request_read_receipt;
             ALTER TABLE outbox DROP COLUMN request_read_receipt;
             ALTER TABLE outbox DROP COLUMN receipt;
             ALTER TABLE outbox_deleted DROP COLUMN request_read_receipt;
             ALTER TABLE outbox_deleted DROP COLUMN receipt;
             ALTER TABLE accounts DROP COLUMN schedule_recheck_at;
             ALTER TABLE accounts DROP COLUMN schedule_recheck_failures;
             ALTER TABLE drafts DROP COLUMN forward_excluded;
             ALTER TABLE accounts DROP COLUMN jmap_bearer;
             DROP TABLE jmap_identities;
             DROP TABLE jmap_identity_state;
             ALTER TABLE drafts DROP COLUMN identity_id;
             ALTER TABLE drafts DROP COLUMN identity_email;
             ALTER TABLE outbox DROP COLUMN identity_id;
             ALTER TABLE outbox DROP COLUMN identity_email;
             ALTER TABLE outbox_deleted DROP COLUMN identity_id;
             ALTER TABLE outbox_deleted DROP COLUMN identity_email;
             ALTER TABLE drafts DROP COLUMN retired_by_op;
             DROP TABLE moved_into_unsynced; DROP TABLE moved_bodies;
             DROP TABLE snippet_repairs;
             ALTER TABLE folders DROP COLUMN first_sync_failures;
             ALTER TABLE drafts DROP COLUMN security_scheme;
             ALTER TABLE drafts DROP COLUMN security_chosen;
             ALTER TABLE outbox DROP COLUMN security_scheme;
             ALTER TABLE outbox DROP COLUMN security_chosen;
             ALTER TABLE outbox_deleted DROP COLUMN security_scheme;
             ALTER TABLE outbox_deleted DROP COLUMN security_chosen;
             ALTER TABLE outbox DROP COLUMN give_up_from;
             ALTER TABLE outbox_deleted DROP COLUMN give_up_from;
             DROP INDEX idx_messages_text_bytes;
             ALTER TABLE messages DROP COLUMN text_dropped;
             ALTER TABLE messages DROP COLUMN text_bytes;
             DROP TABLE smime_cert_addresses; DROP TABLE smime_certs;
             PRAGMA user_version = 49;",
        )?;
    }
    let store = Store::open(&path)?;
    let uidvalidity = |f| {
        store
            .get_folder(f)
            .map(|f| f.and_then(|f| f.details.uidvalidity))
    };
    assert_eq!(uidvalidity(jmap_folder)?, None);
    assert_eq!(uidvalidity(imap_folder)?, Some(77));
    assert_eq!(store.first_sync_failures(jmap_folder)?, 0);
    assert_eq!(store.first_sync_failures(imap_folder)?, 0);
    Ok(())
}
