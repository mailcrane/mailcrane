//! #3013: Compose's "Keep photo details" (`keep_photo_details`, 0081) survives
//! every save, the outbox, a Delete and its Undo; rows from before remove the
//! details, as a new draft does.

use mailcrane_store::{
    AccountId, DraftFields, NewAccount, NewOutboxMessage, Security, Store, StoreError,
};

type R = Result<(), Box<dyn std::error::Error>>;

const NOW: i64 = 1_800_000_000;

fn account(store: &Store) -> Result<AccountId, StoreError> {
    store.insert_account(&NewAccount {
        display_name: "Ann".into(),
        email: "ann@example.org".into(),
        imap_host: "localhost".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "localhost".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: "ann@example.org".into(),
    })
}

fn fields(keep: bool) -> DraftFields {
    DraftFields {
        subject: "Holiday photos".into(),
        to: vec!["bob@example.org".into()],
        keep_photo_details: keep,
        ..Default::default()
    }
}

#[test]
fn keep_photo_details_a_draft_keeps_the_choice_through_saves() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    assert!(
        !DraftFields::default().keep_photo_details,
        "removed by default"
    );
    let plain = store.create_draft(a, &fields(false), "d0@example.org", NOW)?;
    assert!(
        !store
            .get_draft(plain)?
            .ok_or("draft")?
            .fields
            .keep_photo_details
    );

    let id = store.create_draft(a, &fields(true), "d1@example.org", NOW)?;
    let stored = store.get_draft(id)?.ok_or("draft")?;
    assert!(stored.fields.keep_photo_details);

    assert!(store.update_draft(id, &fields(false), NOW + 1)?);
    let back = store.get_draft(id)?.ok_or("draft")?;
    assert!(!back.fields.keep_photo_details);
    assert_eq!(back.version, stored.version + 1, "the choice is a change");
    Ok(())
}

#[test]
fn keep_photo_details_an_outbox_message_keeps_the_choice_through_delete_and_undo() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let id = store.insert_outbox(
        &NewOutboxMessage {
            account_id: a,
            raw: b"Subject: Holiday photos\r\n\r\nhi\r\n".to_vec(),
            envelope_from: "ann@example.org".into(),
            envelope_to: vec!["bob@example.org".into()],
            message_id_header: "m1@example.org".into(),
            fields: fields(true),
            not_before: NOW,
            scheduled: false,
            draft_message_id: None,
            draft_server_copy: None,
        },
        NOW,
    )?;
    assert!(
        store
            .get_outbox(id)?
            .ok_or("queued")?
            .fields
            .keep_photo_details
    );
    let held = store.hold_outbox(id, NOW + 1)?.ok_or("held")?;
    assert!(held.fields.keep_photo_details);
    assert!(store.restore_outbox(id, NOW + 2, 30)?);
    assert!(
        store
            .get_outbox(id)?
            .ok_or("restored")?
            .fields
            .keep_photo_details
    );
    Ok(())
}

#[test]
fn keep_photo_details_rows_from_before_remove_the_details() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    drop(Store::open(&path)?);
    let db = rusqlite::Connection::open(&path)?;
    // Rows from before 0081, and an INSERT that names no value, get the
    // default: 0, remove them.
    for table in ["drafts", "outbox", "outbox_deleted"] {
        let default: String = db.query_row(
            "SELECT dflt_value FROM pragma_table_info(?1) WHERE name = 'keep_photo_details'",
            [table],
            |r| r.get(0),
        )?;
        assert_eq!(default, "0", "{table}");
    }
    // The CHECK refuses anything but 0 and 1.
    let a = account(&Store::open(&path)?)?;
    db.execute(
        "INSERT INTO drafts (account_id, message_id_header, updated_at) VALUES (?1, 'd1@example.org', 0)",
        [a.0],
    )?;
    assert!(db
        .execute("UPDATE drafts SET keep_photo_details = 2", [])
        .is_err());
    Ok(())
}
