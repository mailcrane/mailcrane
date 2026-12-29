//! #2492: a draft keeps "no choice" and "chosen off" apart (`security_chosen`, 0076) through
//! every save, the outbox, a Delete and its Undo; rows from before it read as chosen only
//! when sign or encrypt was on.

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

fn fields(security: DraftSecurity) -> DraftFields {
    DraftFields {
        subject: "Plans".into(),
        to: vec!["bob@example.org".into()],
        security,
        ..Default::default()
    }
}

fn chosen_off(scheme: SecurityScheme) -> DraftSecurity {
    DraftSecurity {
        chosen: true,
        sign: false,
        encrypt: false,
        scheme,
    }
}

#[test]
fn a_draft_keeps_none_and_chosen_off_apart_through_saves() -> R {
    for scheme in [SecurityScheme::OpenPgp, SecurityScheme::Smime] {
        let store = Store::open_in_memory()?;
        let a = account(&store)?;
        let id = store.create_draft(a, &fields(DraftSecurity::default()), "d1@example.org", NOW)?;
        let none = store.get_draft(id)?.ok_or("draft")?;
        assert!(!none.fields.security.chosen);

        // No choice to a chosen "off" is a change, not a skipped write.
        assert!(store.update_draft(id, &fields(chosen_off(scheme)), NOW + 1)?);
        let off = store.get_draft(id)?.ok_or("draft")?;
        assert_eq!(off.fields.security, chosen_off(scheme), "{scheme:?}");
        assert_eq!(off.version, none.version + 1, "{scheme:?}");

        // The same value again changes nothing.
        assert!(store.update_draft(id, &fields(chosen_off(scheme)), NOW + 2)?);
        assert_eq!(
            store.get_draft(id)?.ok_or("draft")?.version,
            off.version,
            "{scheme:?}"
        );

        // And back to no choice.
        assert!(store.update_draft(id, &fields(DraftSecurity::default()), NOW + 3)?);
        let back = store.get_draft(id)?.ok_or("draft")?;
        assert!(!back.fields.security.chosen, "{scheme:?}");
    }
    Ok(())
}

#[test]
fn an_outbox_message_keeps_chosen_off_through_delete_and_undo() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let id = store.insert_outbox(
        &NewOutboxMessage {
            account_id: a,
            raw: b"Subject: Plans\r\n\r\nplain\r\n".to_vec(),
            envelope_from: "ann@example.org".into(),
            envelope_to: vec!["bob@example.org".into()],
            message_id_header: "m1@example.org".into(),
            fields: fields(chosen_off(SecurityScheme::OpenPgp)),
            not_before: NOW,
            scheduled: false,
            draft_message_id: None,
            draft_server_copy: None,
        },
        NOW,
    )?;
    let queued = store.get_outbox(id)?.ok_or("queued")?;
    assert!(queued.fields.security.chosen);
    let held = store.hold_outbox(id, NOW + 1)?.ok_or("held")?;
    assert!(held.fields.security.chosen);
    assert!(store.restore_outbox(id, NOW + 2, 30)?);
    let back = store.get_outbox(id)?.ok_or("restored")?;
    assert_eq!(back.fields.security, chosen_off(SecurityScheme::OpenPgp));
    Ok(())
}

#[test]
fn a_new_row_without_a_choice_defaults_to_none() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    {
        let store = Store::open(&path)?;
        let a = account(&store)?;
        store.create_draft(a, &DraftFields::default(), "d1@example.org", NOW)?;
    }
    let db = rusqlite::Connection::open(&path)?;
    // The CHECK refuses anything but 0 and 1.
    assert!(db
        .execute("UPDATE drafts SET security_chosen = 2", [])
        .is_err());
    let default: String = db.query_row(
        "SELECT dflt_value FROM pragma_table_info('drafts') WHERE name = 'security_chosen'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(default, "0");
    Ok(())
}

#[test]
fn migration_0076_marks_rows_with_sign_or_encrypt_on_as_chosen() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let (plain, signed, encrypted) = {
        let store = Store::open(&path)?;
        let a = account(&store)?;
        let make = |n: u32| {
            store.create_draft(
                a,
                &DraftFields::default(),
                &format!("d{n}@example.org"),
                NOW,
            )
        };
        (make(1)?, make(2)?, make(3)?)
    };
    {
        let db = rusqlite::Connection::open(&path)?;
        db.execute_batch(
            "ALTER TABLE drafts DROP COLUMN security_chosen;
             ALTER TABLE outbox DROP COLUMN security_chosen;
             ALTER TABLE outbox_deleted DROP COLUMN security_chosen;
             DROP TRIGGER IF EXISTS drafts_upload_leftover;
             ALTER TABLE draft_upload_leftovers DROP COLUMN field_hashes;
             ALTER TABLE outbox DROP COLUMN give_up_from;
             ALTER TABLE outbox_deleted DROP COLUMN give_up_from;
             DROP INDEX idx_messages_text_bytes;
             ALTER TABLE messages DROP COLUMN text_dropped;
             ALTER TABLE messages DROP COLUMN text_bytes;
             DROP TABLE one_time_fixup_failures;
             DROP TABLE one_time_fixups;
             ALTER TABLE drafts DROP COLUMN keep_photo_details;
             ALTER TABLE outbox DROP COLUMN keep_photo_details;
             ALTER TABLE outbox_deleted DROP COLUMN keep_photo_details;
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
             PRAGMA user_version = 75;",
        )?;
        db.execute("UPDATE drafts SET pgp_sign = 1 WHERE id = ?1", [signed.0])?;
        db.execute(
            "UPDATE drafts SET pgp_encrypt = 1 WHERE id = ?1",
            [encrypted.0],
        )?;
    }
    let store = Store::open(&path)?;
    assert_eq!(store.schema_version()?, 92);
    let chosen = |id| -> Result<bool, Box<dyn std::error::Error>> {
        Ok(store.get_draft(id)?.ok_or("draft")?.fields.security.chosen)
    };
    assert!(
        !chosen(plain)?,
        "all off before the column: no choice, as it read"
    );
    assert!(chosen(signed)?);
    assert!(chosen(encrypted)?);
    Ok(())
}
