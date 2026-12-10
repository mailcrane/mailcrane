//! #1349: the forwarded files the user removed from a forward are kept with
//! the draft, by position, through every save and read.

use mailcrane_store::{AccountId, DraftFields, MessageId, NewAccount, Security, Store};

type R = Result<(), Box<dyn std::error::Error>>;

const NOW: i64 = 1_800_000_000;

fn account(store: &Store) -> Result<AccountId, Box<dyn std::error::Error>> {
    Ok(store.insert_account(&NewAccount {
        display_name: "Ann".into(),
        email: "ann@example.org".into(),
        imap_host: "localhost".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "localhost".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: "ann@example.org".into(),
    })?)
}

fn forward(excluded: Vec<u32>) -> DraftFields {
    DraftFields {
        subject: "Fwd: Plans".into(),
        forward_of: Some(MessageId(42)),
        forward_excluded: excluded,
        ..Default::default()
    }
}

#[test]
fn removed_files_survive_a_save_and_an_update() -> R {
    let store = Store::open_in_memory()?;
    let account = account(&store)?;
    let id = store.create_draft(account, &forward(vec![1]), "f1@example.org", NOW)?;
    let stored = store.get_draft(id)?.ok_or("draft")?;
    assert_eq!(stored.fields.forward_excluded, vec![1]);
    assert_eq!(stored.fields.forward_of, Some(MessageId(42)));

    // Removing a second file is a change: a new version.
    assert!(store.update_draft(id, &forward(vec![0, 1]), NOW + 1)?);
    let after = store.get_draft(id)?.ok_or("draft")?;
    assert_eq!(after.fields.forward_excluded, vec![0, 1]);
    assert_eq!(after.version, stored.version + 1);

    // Saving the same choice again changes nothing.
    assert!(store.update_draft(id, &forward(vec![0, 1]), NOW + 2)?);
    assert_eq!(store.get_draft(id)?.ok_or("draft")?.version, after.version);

    // Putting every file back is stored as nothing left out.
    assert!(store.update_draft(id, &forward(vec![]), NOW + 3)?);
    let back = store.get_draft(id)?.ok_or("draft")?;
    assert!(back.fields.forward_excluded.is_empty());
    assert_eq!(back.version, after.version + 1);
    Ok(())
}

/// The column as an older build or a damaged file leaves it.
fn with_column(column: Option<&str>) -> Result<DraftFields, Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let id = {
        let store = Store::open(&path)?;
        let account = account(&store)?;
        store.create_draft(account, &forward(vec![]), "f1@example.org", NOW)?
    };
    {
        let db = rusqlite::Connection::open(&path)?;
        db.execute(
            "UPDATE drafts SET forward_excluded = ?1",
            rusqlite::params![column],
        )?;
    }
    let store = Store::open(&path)?;
    Ok(store.get_draft(id)?.ok_or("draft")?.fields)
}

#[test]
fn null_and_an_empty_list_leave_nothing_out() -> R {
    for column in [None, Some("[]"), Some(" [ ] ")] {
        let fields = with_column(column)?;
        assert!(fields.forward_excluded.is_empty(), "{column:?}");
        assert_eq!(fields.forward_of, Some(MessageId(42)), "{column:?}");
    }
    let fields = with_column(Some("[2, 0]"))?;
    assert_eq!(fields.forward_excluded, vec![2, 0]);
    Ok(())
}

#[test]
fn a_column_that_does_not_read_forwards_no_file() -> R {
    // Reading it as "nothing left out" would send a file the user removed.
    for column in ["", "[1,", "1,2", "[-1]", "[a]", "[4294967296]", "{\"x\":1}"] {
        let fields = with_column(Some(column))?;
        assert_eq!(fields.forward_of, None, "{column:?}");
        assert!(fields.forward_excluded.is_empty(), "{column:?}");
    }
    Ok(())
}
