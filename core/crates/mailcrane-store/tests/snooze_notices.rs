//! "Back from snooze" notices wait for the app's acknowledgement (#1350).

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

const WAKE: i64 = 1_795_600_000;

fn account(store: &Store) -> Result<AccountId, StoreError> {
    store.insert_account(&NewAccount {
        display_name: "A".into(),
        email: "a@example.org".into(),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: "a".into(),
    })
}

/// A snooze of `header` on the server, due at `WAKE`.
fn snoozed(
    store: &Store,
    account: AccountId,
    header: &str,
) -> Result<SnoozeId, Box<dyn std::error::Error>> {
    let id = store
        .snooze_message(&NewSnooze {
            account_id: account,
            message_id_header: header.into(),
            original_folder_id: None,
            hide_message: None,
            wake_at: WAKE,
        })?
        .ok_or("snooze refused")?;
    store.finish_snooze(id, true)?;
    Ok(id)
}

fn headers(notices: &[SnoozeNotice]) -> Vec<&str> {
    notices
        .iter()
        .map(|n| n.message_id_header.as_str())
        .collect()
}

#[test]
fn waking_writes_one_notice_per_woken_snooze() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    snoozed(&store, a, "<m2@example.org>")?;
    assert!(
        store.pending_snooze_notices(WAKE)?.is_empty(),
        "none woke yet"
    );
    assert_eq!(store.take_due_snoozes(WAKE)?.len(), 2);
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(headers(&notices), ["<m1@example.org>", "<m2@example.org>"]);
    assert!(notices
        .iter()
        .all(|n| n.account_id == a && n.woken_at == WAKE && n.deliveries == 1));
    // A second take wakes nothing more and writes no more notices.
    assert!(store.take_due_snoozes(WAKE + 60)?.is_empty());
    assert_eq!(store.pending_snooze_notices(WAKE + 60)?.len(), 2);
    Ok(())
}

#[test]
fn a_notice_comes_back_until_acknowledged_at_most_three_times() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    snoozed(&store, a, "<m2@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    let first = store.pending_snooze_notices(WAKE)?;
    assert_eq!(first.len(), 2);
    // m1 is acknowledged; m2 never is.
    assert_eq!(store.ack_snooze_notices(&[first[0].id])?, 1);
    for n in 2..=3 {
        let again = store.pending_snooze_notices(WAKE)?;
        assert_eq!(headers(&again), ["<m2@example.org>"], "delivery {n}");
        assert_eq!(again[0].deliveries, n);
    }
    assert!(store.pending_snooze_notices(WAKE)?.is_empty(), "4th call");
    Ok(())
}

#[test]
fn a_notice_outlives_its_snooze_row_and_keeps_its_message() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let id = snoozed(&store, a, "<m1@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    store.set_snooze_notice_message(a, "<m1@example.org>", MessageId(42))?;
    // The move back finished: the snooze row is gone.
    store.delete_snooze(id, false)?;
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(headers(&notices), ["<m1@example.org>"]);
    assert_eq!(notices[0].local_message_id, Some(MessageId(42)));
    Ok(())
}

#[test]
fn acknowledging_unknown_notices_is_no_error_and_removed_accounts_cascade() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    assert_eq!(store.ack_snooze_notices(&[9_999])?, 0);
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(notices.len(), 1);
    store.delete_account(a)?;
    assert_eq!(store.ack_snooze_notices(&[notices[0].id])?, 0);
    assert!(store.pending_snooze_notices(WAKE)?.is_empty());
    Ok(())
}

#[test]
fn a_notice_is_pruned_after_ninety_days() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    assert!(store
        .pending_snooze_notices(WAKE + 91 * 24 * 3600)?
        .is_empty());
    Ok(())
}

/// A synced message in a folder named "Snoozed", for the notice to point at.
fn snoozed_row(
    store: &Store,
    account: AccountId,
    header: &str,
    from_name: Option<&str>,
) -> Result<MessageId, StoreError> {
    let folder = store.upsert_folder(&NewFolder {
        account_id: account,
        remote_name: "Snoozed".into(),
        display_name: "Snoozed".into(),
        delimiter: Some("/".into()),
        role: None,
        uidvalidity: Some(1),
        uidnext: Some(100),
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    })?;
    store.upsert_message_header(&NewMessageHeader {
        folder_id: folder,
        uid: 7,
        message_id_header: Some(header.into()),
        in_reply_to: None,
        references_json: "[]".into(),
        thread_id: None,
        subject: "Lunch on Friday".into(),
        from_name: from_name.map(Into::into),
        from_addr: Some("bob@example.net".into()),
        to_json: "[]".into(),
        cc_json: "[]".into(),
        date: WAKE - 3600,
        internal_date: WAKE - 3600,
        size: 100,
        flags: Flags::default(),
        keywords_json: "[]".into(),
        has_attachments: false,
        snippet: String::new(),
    })
}

#[test]
fn a_notice_redelivered_after_its_row_is_gone_keeps_its_subject_and_sender() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let id = snoozed(&store, a, "<m1@example.org>")?;
    let row = snoozed_row(&store, a, "<m1@example.org>", Some("Bob"))?;
    store.take_due_snoozes(WAKE)?;
    store.set_snooze_notice_message(a, "<m1@example.org>", row)?;
    let first = store.pending_snooze_notices(WAKE)?;
    assert_eq!(first[0].subject, "Lunch on Friday");
    assert_eq!(first[0].sender, "Bob");
    // Not acknowledged; meanwhile the message is moved back: its Snoozed row
    // and the snooze row are gone.
    store.delete_message_row(row)?;
    store.delete_snooze(id, false)?;
    let again = store.pending_snooze_notices(WAKE)?;
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].id, first[0].id);
    assert_eq!(again[0].subject, "Lunch on Friday");
    assert_eq!(again[0].sender, "Bob");
    Ok(())
}

#[test]
fn a_notice_falls_back_to_the_address_and_is_empty_when_never_synced() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    snoozed(&store, a, "<m2@example.org>")?;
    let row = snoozed_row(&store, a, "<m1@example.org>", None)?;
    store.take_due_snoozes(WAKE)?;
    store.set_snooze_notice_message(a, "<m1@example.org>", row)?;
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(headers(&notices), ["<m1@example.org>", "<m2@example.org>"]);
    assert_eq!(notices[0].sender, "bob@example.net");
    assert_eq!(
        (notices[1].subject.as_str(), notices[1].sender.as_str()),
        ("", "")
    );
    Ok(())
}
