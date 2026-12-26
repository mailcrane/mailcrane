//! #668: the scheme a draft or an outbox message is protected with (`security_scheme`, 0068)
//! survives every save, the outbox, a Delete and its Undo; rows from before default to OpenPGP,
//! and a value that isn't one is an error, never read as OpenPGP.

use mailcrane_store::{
    AccountId, DraftFields, DraftSecurity, NewAccount, NewOutboxMessage, Security, SecurityScheme,
    Store, StoreError,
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

fn fields(scheme: SecurityScheme) -> DraftFields {
    DraftFields {
        subject: "Plans".into(),
        to: vec!["bob@example.org".into()],
        security: DraftSecurity {
            chosen: true,
            sign: true,
            encrypt: false,
            scheme,
        },
        ..Default::default()
    }
}

#[test]
fn a_draft_keeps_its_scheme_through_saves() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let id = store.create_draft(a, &fields(SecurityScheme::Smime), "d1@example.org", NOW)?;
    let stored = store.get_draft(id)?.ok_or("draft")?;
    assert_eq!(stored.fields.security.scheme, SecurityScheme::Smime);

    assert!(store.update_draft(id, &fields(SecurityScheme::OpenPgp), NOW + 1)?);
    let back = store.get_draft(id)?.ok_or("draft")?;
    assert_eq!(back.fields.security.scheme, SecurityScheme::OpenPgp);
    assert_eq!(
        back.version,
        stored.version + 1,
        "a scheme change is a change"
    );
    Ok(())
}

#[test]
fn an_outbox_message_keeps_its_scheme_through_delete_and_undo() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let id = store.insert_outbox(
        &NewOutboxMessage {
            account_id: a,
            raw: b"Subject: Plans\r\n\r\nsigned\r\n".to_vec(),
            envelope_from: "ann@example.org".into(),
            envelope_to: vec!["bob@example.org".into()],
            message_id_header: "m1@example.org".into(),
            fields: fields(SecurityScheme::Smime),
            not_before: NOW,
            scheduled: false,
            draft_message_id: None,
            draft_server_copy: None,
        },
        NOW,
    )?;
    let queued = store.get_outbox(id)?.ok_or("queued")?;
    assert_eq!(queued.fields.security.scheme, SecurityScheme::Smime);

    let held = store.hold_outbox(id, NOW + 1)?.ok_or("held")?;
    assert_eq!(held.fields.security.scheme, SecurityScheme::Smime);
    assert!(store.restore_outbox(id, NOW + 2, 30)?);
    let back = store.get_outbox(id)?.ok_or("restored")?;
    assert_eq!(back.fields.security.scheme, SecurityScheme::Smime);
    Ok(())
}

#[test]
fn rows_without_a_scheme_are_openpgp_and_a_bad_value_is_an_error() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let id = {
        let store = Store::open(&path)?;
        let a = account(&store)?;
        let id = store.create_draft(a, &DraftFields::default(), "d1@example.org", NOW)?;
        assert_eq!(
            store.get_draft(id)?.ok_or("draft")?.fields.security.scheme,
            SecurityScheme::OpenPgp
        );
        id
    };
    let db = rusqlite::Connection::open(&path)?;
    // The CHECK refuses anything but 0 and 1.
    assert!(db
        .execute("UPDATE drafts SET security_scheme = 2", [])
        .is_err());
    // A column default: an INSERT that names no scheme stores 0 (OpenPGP).
    let default: i64 = db.query_row(
        "SELECT dflt_value FROM pragma_table_info('drafts') WHERE name = 'security_scheme'",
        [],
        |r| r.get::<_, String>(0).map(|v| v.parse().unwrap_or(-1)),
    )?;
    assert_eq!(default, 0);
    // With the CHECK out of the way (as a damaged file might be), it doesn't read as OpenPGP.
    db.execute_batch("PRAGMA ignore_check_constraints = ON")?;
    db.execute("UPDATE drafts SET security_scheme = 7", [])?;
    drop(db);
    let store = Store::open(&path)?;
    assert!(matches!(
        store.get_draft(id),
        Err(StoreError::Corrupt {
            column: "security_scheme"
        })
    ));
    Ok(())
}
