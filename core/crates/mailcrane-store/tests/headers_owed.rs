//! Headers a sync couldn't read, owed a re-read, and the placeholder rows
//! that take their place after the last attempt (#3214).

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

fn setup() -> Result<(Store, FolderId), StoreError> {
    let s = Store::open_in_memory()?;
    let acc = s.insert_account(&NewAccount {
        display_name: "Alice".into(),
        email: "alice@example.org".into(),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 587,
        smtp_security: Security::Starttls,
        username: "alice".into(),
    })?;
    let folder = s.upsert_folder(&NewFolder {
        account_id: acc,
        remote_name: "INBOX".into(),
        display_name: "INBOX".into(),
        delimiter: Some("/".into()),
        role: Some(FolderRole::Inbox),
        uidvalidity: Some(1),
        uidnext: Some(2),
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    })?;
    Ok((s, folder))
}

fn header(folder_id: FolderId, uid: u32, date: i64) -> NewMessageHeader {
    NewMessageHeader {
        folder_id,
        uid,
        message_id_header: Some(format!("<{uid}@example.org>")),
        in_reply_to: None,
        references_json: "[]".into(),
        thread_id: None,
        subject: format!("Message {uid}"),
        from_name: Some("Bob".into()),
        from_addr: Some("bob@example.org".into()),
        to_json: "[]".into(),
        cc_json: "[]".into(),
        date,
        internal_date: date + 1,
        size: 10,
        flags: Flags::default(),
        keywords_json: "[]".into(),
        has_attachments: false,
        snippet: String::new(),
        attachment_names: None,
    }
}

fn owed(s: &Store, folder: FolderId) -> Result<Vec<OwedHeader>, StoreError> {
    s.headers_owed(folder, usize::MAX)
}

fn row(s: &Store, folder: FolderId, uid: u32) -> Result<Option<MessageHeader>, StoreError> {
    Ok(s.list_messages(folder, 1000, 0)?
        .into_iter()
        .find(|m| m.details.uid == uid))
}

#[test]
fn owing_counts_one_attempt_and_keeps_the_count_when_owed_again() -> R {
    let (s, f) = setup()?;
    s.owe_headers(f, &[3, 7], false, 0)?;
    assert_eq!(s.headers_still_unreadable(f, &[3], 0)?, [(3, 2)]);
    // Owed again by another path in the same sync: the count stands.
    s.owe_headers(f, &[3], true, 0)?;
    let all = owed(&s, f)?;
    assert_eq!(
        all,
        [
            OwedHeader {
                uid: 7,
                attempts: 1,
                by_search: false,
                next_attempt_at: 0,
            },
            OwedHeader {
                uid: 3,
                attempts: 2,
                by_search: false,
                next_attempt_at: 0,
            },
        ]
    );
    // A search row's only while every path owing it was a search.
    s.owe_headers(f, &[9], true, 0)?;
    assert!(owed(&s, f)?.iter().any(|o| o.uid == 9 && o.by_search));
    assert_eq!(s.headers_owed(f, 1)?.len(), 1);
    Ok(())
}

/// The longest wait between attempts the tests pass.
const GAP: i64 = 900;

#[test]
fn a_retry_time_set_by_a_clock_that_was_ahead_is_due_at_once() -> R {
    // #3219 review: a clock a year ahead when the read failed, corrected
    // since, mustn't hold the message back for a year.
    let (s, f) = setup()?;
    s.owe_headers(f, &[3], false, 1_000 + GAP)?;
    s.owe_headers(f, &[4], false, 1_000 + GAP + 1)?;
    s.owe_headers(f, &[5], false, 1_000 + 365 * 86_400)?;
    let due: Vec<u32> = s
        .headers_owed_due(f, 1_000, GAP, 10)?
        .iter()
        .map(|o| o.uid)
        .collect();
    assert_eq!(due, [5, 4]);
    Ok(())
}

#[test]
fn an_owed_uid_is_due_only_from_its_retry_time() -> R {
    // #3219 review: syncs back to back mustn't use up every attempt.
    let (s, f) = setup()?;
    s.owe_headers(f, &[3], false, 1_000)?;
    assert!(s.headers_owed_due(f, 999, GAP, 10)?.is_empty());
    assert_eq!(s.headers_owed_due(f, 1_000, GAP, 10)?.len(), 1);
    // Owed again by another path: its time stands.
    s.owe_headers(f, &[3], false, 5_000)?;
    assert_eq!(s.headers_owed_due(f, 1_000, GAP, 10)?.len(), 1);
    // Another attempt that gave nothing: not due before the new time.
    assert_eq!(s.headers_still_unreadable(f, &[3], 2_000)?, [(3, 2)]);
    assert!(s.headers_owed_due(f, 1_999, GAP, 10)?.is_empty());
    assert_eq!(s.headers_owed_due(f, 2_000, GAP, 10)?.len(), 1);
    // Owed, due or not.
    assert_eq!(owed(&s, f)?.len(), 1);
    Ok(())
}

#[test]
fn a_stored_uid_is_never_owed_and_storing_one_pays_it() -> R {
    let (s, f) = setup()?;
    s.store_header_batch(f, &[header(f, 1, 100)], &[], &[])?;
    s.owe_headers(f, &[1, 2], false, 0)?;
    assert_eq!(owed(&s, f)?.iter().map(|o| o.uid).collect::<Vec<_>>(), [2]);
    s.store_header_batch(f, &[header(f, 2, 200)], &[], &[])?;
    assert!(owed(&s, f)?.is_empty());
    // An unknown UID counts nothing.
    assert!(s.headers_still_unreadable(f, &[5], 0)?.is_empty());
    Ok(())
}

#[test]
fn dropping_an_owed_uid_stores_nothing() -> R {
    let (s, f) = setup()?;
    s.owe_headers(f, &[4], false, 0)?;
    s.drop_headers_owed(f, &[4])?;
    assert!(owed(&s, f)?.is_empty());
    assert!(s.list_uids(f)?.is_empty());
    Ok(())
}

#[test]
fn a_placeholder_takes_its_neighbours_dates_and_a_real_read_replaces_it() -> R {
    let (s, f) = setup()?;
    s.store_header_batch(f, &[header(f, 2, 200), header(f, 9, 900)], &[], &[])?;
    s.owe_headers(f, &[1, 5, 12], false, 0)?;
    assert_eq!(
        s.store_unreadable_placeholders(f, &[1, 5, 12], 5_000)?,
        [1, 5, 12]
    );
    assert!(owed(&s, f)?.is_empty());
    let dates = |uid| -> Result<(i64, i64, bool, bool), StoreError> {
        let m = row(&s, f, uid)?.ok_or(StoreError::Invalid { field: "row" })?;
        Ok((
            m.details.date,
            m.details.internal_date,
            m.unreadable,
            m.details.flags.seen,
        ))
    };
    // Below none: the one above. Between: the one below. Above all: below.
    assert_eq!(dates(1)?, (200, 201, true, true));
    assert_eq!(dates(5)?, (200, 201, true, true));
    assert_eq!(dates(12)?, (900, 901, true, true));
    let p = row(&s, f, 5)?.ok_or(StoreError::Invalid { field: "row" })?;
    assert_eq!(
        (p.details.subject.as_str(), p.details.thread_id),
        ("", None)
    );
    // A UID with a row by now keeps it.
    assert!(s.store_unreadable_placeholders(f, &[9], 5_000)?.is_empty());
    assert!(
        !row(&s, f, 9)?
            .ok_or(StoreError::Invalid { field: "row" })?
            .unreadable
    );

    // Read at last: the real row replaces the placeholder.
    s.store_header_batch(f, &[header(f, 5, 500)], &[], &[])?;
    let m = row(&s, f, 5)?.ok_or(StoreError::Invalid { field: "row" })?;
    assert!(!m.unreadable);
    assert_eq!(
        (m.details.subject.as_str(), m.details.date),
        ("Message 5", 500)
    );
    Ok(())
}

#[test]
fn a_placeholder_in_an_empty_folder_is_dated_now() -> R {
    let (s, f) = setup()?;
    s.owe_headers(f, &[3], false, 0)?;
    s.store_unreadable_placeholders(f, &[3], 5_000)?;
    let m = row(&s, f, 3)?.ok_or(StoreError::Invalid { field: "row" })?;
    assert_eq!((m.details.date, m.details.internal_date), (5_000, 5_000));
    Ok(())
}

#[test]
fn resetting_the_folder_clears_what_it_owed() -> R {
    let (s, f) = setup()?;
    s.owe_headers(f, &[3], false, 0)?;
    s.reset_folder(f, 2, 1)?;
    assert!(owed(&s, f)?.is_empty());
    Ok(())
}

#[test]
fn placeholders_are_owed_again_once_per_parser_revision() -> R {
    // #3222: a parser fix may read what an older one couldn't.
    let (s, f) = setup()?;
    s.store_header_batch(f, &[header(f, 2, 200)], &[], &[])?;
    s.owe_headers(f, &[3], true, 0)?;
    s.owe_headers(f, &[5], false, 0)?;
    s.store_unreadable_placeholders(f, &[3, 5], 5_000)?;
    assert!(owed(&s, f)?.is_empty());

    assert_eq!(s.reowe_placeholders_once(1, 6_000)?, 2);
    let again = |by_search_3| {
        vec![
            OwedHeader {
                uid: 5,
                attempts: 0,
                by_search: false,
                next_attempt_at: 6_000,
            },
            OwedHeader {
                uid: 3,
                attempts: 0,
                by_search: by_search_3,
                next_attempt_at: 6_000,
            },
        ]
    };
    // Nothing counted yet, and a search row's placeholder is owed as one.
    assert_eq!(owed(&s, f)?, again(true));
    // The real rows are untouched, and the placeholders stay listed.
    assert!(!owed(&s, f)?.iter().any(|o| o.uid == 2));
    assert!(row(&s, f, 3)?.is_some_and(|m| m.unreadable));

    // Once per revision: the same one again owes nothing.
    s.drop_headers_owed(f, &[3, 5])?;
    assert_eq!(s.reowe_placeholders_once(1, 7_000)?, 0);
    assert!(owed(&s, f)?.is_empty());

    // A sync never owes a placeholder; the next revision does.
    s.owe_headers(f, &[5], false, 0)?;
    assert!(owed(&s, f)?.is_empty());
    assert_eq!(s.reowe_placeholders_once(2, 6_000)?, 2);
    assert_eq!(s.headers_still_unreadable(f, &[5], 0)?, [(5, 1)]);
    assert_eq!(s.reowe_placeholders_once(2, 6_000)?, 0);
    assert_eq!(owed(&s, f)?.first().map(|o| o.attempts), Some(1));
    // One still owed when a later revision comes starts its count again.
    assert_eq!(s.reowe_placeholders_once(3, 8_000)?, 2);
    assert_eq!(owed(&s, f)?, {
        let mut a = again(true);
        for o in &mut a {
            o.next_attempt_at = 8_000;
        }
        a
    });
    Ok(())
}

#[test]
fn a_database_without_placeholders_marks_the_revision_done() -> R {
    let (s, f) = setup()?;
    assert_eq!(s.reowe_placeholders_once(1, 0)?, 0);
    s.owe_headers(f, &[3], false, 0)?;
    s.store_unreadable_placeholders(f, &[3], 5_000)?;
    // Made under this revision: already read by its parser.
    assert_eq!(s.reowe_placeholders_once(1, 0)?, 0);
    assert!(owed(&s, f)?.is_empty());
    Ok(())
}

#[test]
fn a_placeholder_read_at_last_meets_the_rules_and_keeps_a_queued_flag() -> R {
    // #3222 review: a placeholder's empty sender met the rules already, and
    // the user may have changed its flags while it was one.
    let (s, f) = setup()?;
    let acc = s.list_accounts()?[0].id;
    s.owe_headers(f, &[3, 5], false, 0)?;
    s.store_unreadable_placeholders(f, &[3, 5], 5_000)?;
    for (m, _) in s.take_rules_pending(acc)? {
        s.mark_rules_done(acc, m.id, None)?;
    }
    assert!(s.take_rules_pending(acc)?.is_empty());
    let id3 = row(&s, f, 3)?
        .ok_or(StoreError::Invalid { field: "row" })?
        .id;
    s.queue_op(
        acc,
        OpKind::MarkUnread,
        f,
        None,
        &[OpMessage {
            message_id: id3,
            uid: 3,
        }],
        1,
    )?;

    let read = |uid| NewMessageHeader {
        flags: Flags {
            seen: true,
            ..Flags::default()
        },
        ..header(f, uid, 100 * i64::from(uid))
    };
    s.store_header_batch(f, &[read(3), read(5)], &[], &[])?;
    let seen = |uid| -> Result<bool, StoreError> {
        Ok(row(&s, f, uid)?
            .ok_or(StoreError::Invalid { field: "row" })?
            .details
            .flags
            .seen)
    };
    // The queued change stands until it is replayed, and the server's flags
    // are owed a read again (#3227 review); the other takes them now.
    assert!(!seen(3)?);
    assert!(seen(5)?);
    assert!(s.owes_flags(id3)?);
    let id5 = row(&s, f, 5)?
        .ok_or(StoreError::Invalid { field: "row" })?
        .id;
    assert!(!s.owes_flags(id5)?);
    // The rules look at both again, by their real sender.
    let pending: Vec<(u32, Option<String>)> = s
        .take_rules_pending(acc)?
        .into_iter()
        .map(|(m, _)| (m.details.uid, m.details.from_addr))
        .collect();
    let bob = Some("bob@example.org".to_owned());
    assert_eq!(pending, [(3, bob.clone()), (5, bob)]);

    // A real row read again keeps its rules mark and takes the server's flags.
    for (m, _) in s.take_rules_pending(acc)? {
        s.mark_rules_done(acc, m.id, None)?;
    }
    s.store_header_batch(f, &[header(f, 5, 500)], &[], &[])?;
    assert!(s.take_rules_pending(acc)?.is_empty());
    assert!(!seen(5)?);
    Ok(())
}
