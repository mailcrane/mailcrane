//! #2205: where a draft's unfinished uploads began. Written before each
//! APPEND, kept across edits, cleared by a finished upload; a draft deleted
//! with one unfinished leaves it for the next upload to clean up.

use mailcrane_store::{
    AccountId, DraftFields, DraftUploadFloor, FolderId, FolderRole, NewAccount, NewFolder,
    Security, Store,
};

type R = Result<(), Box<dyn std::error::Error>>;

const NOW: i64 = 1_800_000_000;

fn fixture() -> Result<(Store, AccountId, FolderId), Box<dyn std::error::Error>> {
    fixture_in(Store::open_in_memory()?)
}

fn fixture_in(store: Store) -> Result<(Store, AccountId, FolderId), Box<dyn std::error::Error>> {
    let account = store.insert_account(&NewAccount {
        display_name: "Ann".into(),
        email: "ann@example.org".into(),
        imap_host: "localhost".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "localhost".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: "ann@example.org".into(),
    })?;
    let drafts = store.upsert_folder(&NewFolder {
        account_id: account,
        remote_name: "Drafts".into(),
        display_name: "Drafts".into(),
        delimiter: Some("/".into()),
        role: Some(FolderRole::Drafts),
        uidvalidity: Some(1),
        uidnext: Some(100),
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    })?;
    Ok((store, account, drafts))
}

fn fields(body: &str) -> DraftFields {
    DraftFields {
        subject: "Plans".into(),
        body: body.into(),
        ..Default::default()
    }
}

fn floor(folder: FolderId, version: i64) -> DraftUploadFloor {
    DraftUploadFloor {
        folder,
        uidvalidity: u32::MAX,
        first_uidnext: 40,
        uidnext: u32::MAX,
        version,
        hashes: vec![[1; 32], [2; 32]],
        field_hashes: vec![[3; 32]],
    }
}

#[test]
fn the_floor_round_trips_survives_an_edit_and_an_upload_clears_it() -> R {
    let (store, account, drafts) = fixture()?;
    let id = store.create_draft(account, &fields("One"), "a@example.org", NOW)?;
    assert_eq!(store.draft_upload_floor(id)?, None, "none on a new draft");
    let written = floor(drafts, 1);
    store.set_draft_upload_floor(id, Some(&written))?;
    assert_eq!(store.draft_upload_floor(id)?, Some(written.clone()));
    store.set_draft_upload_floor(id, None)?;
    assert_eq!(
        store.draft_upload_floor(id)?,
        None,
        "a refused APPEND clears it"
    );
    store.set_draft_upload_floor(id, Some(&written))?;

    store.update_draft(id, &fields("Two"), NOW + 1)?;
    assert_eq!(
        store.draft_upload_floor(id)?,
        Some(written.clone()),
        "an edit keeps it: the older version's leftover is still ours"
    );

    store.draft_uploaded(id, 2, drafts, Some(50))?;
    assert_eq!(store.draft_upload_floor(id)?, None);
    assert!(store.draft_upload_leftovers(account)?.is_empty());
    store.delete_draft(id)?;
    assert!(
        store.draft_upload_leftovers(account)?.is_empty(),
        "nothing left to clean up"
    );
    Ok(())
}

#[test]
fn a_draft_deleted_with_an_upload_unfinished_leaves_its_floor() -> R {
    let (store, account, drafts) = fixture()?;
    let id = store.create_draft(account, &fields("One"), "a@example.org", NOW)?;
    store.set_draft_upload_floor(id, Some(&floor(drafts, 1)))?;
    store.delete_draft(id)?;

    let left = store.draft_upload_leftovers(account)?;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].folder, drafts);
    assert_eq!(left[0].uidvalidity, u32::MAX);
    assert_eq!(left[0].first_uidnext, 40);
    assert_eq!(left[0].message_id_header, "a@example.org");
    assert_eq!(left[0].hashes, vec![[1; 32], [2; 32]]);
    assert_eq!(
        left[0].field_hashes,
        vec![[3; 32]],
        "the trigger keeps them (#2823)"
    );
    store.forget_draft_upload_leftover(left[0].id)?;
    assert!(store.draft_upload_leftovers(account)?.is_empty());
    Ok(())
}

/// A live draft's floor goes to the leftovers when its upload finishes with
/// copies the server wouldn't send, or when the upload waits on them
/// (#2476 review), in one write each.
#[test]
fn a_live_drafts_floor_moves_to_the_leftovers_in_one_write() -> R {
    let (store, account, drafts) = fixture()?;
    let id = store.create_draft(account, &fields("One"), "a@example.org", NOW)?;
    store.set_draft_upload_floor(id, Some(&floor(drafts, 1)))?;
    store.draft_uploaded_leaving_leftovers(id, 1, drafts, 7)?;

    assert_eq!(store.draft_upload_floor(id)?, None);
    let draft = store.get_draft(id)?.ok_or("kept")?;
    assert!(!draft.dirty);
    assert_eq!(draft.server_uid, Some(7));
    let left = store.draft_upload_leftovers(account)?;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].folder, drafts);
    assert_eq!(left[0].first_uidnext, 40);
    assert_eq!(left[0].message_id_header, "a@example.org");
    assert_eq!(left[0].hashes, vec![[1; 32], [2; 32]]);
    assert_eq!(left[0].field_hashes, vec![[3; 32]]);

    store.forget_draft_upload_leftover(left[0].id)?;
    store.set_draft_upload_floor(id, Some(&floor(drafts, 1)))?;
    store.leave_draft_upload_leftovers(id)?;
    assert_eq!(store.draft_upload_floor(id)?, None);
    assert_eq!(store.draft_upload_leftovers(account)?.len(), 1);
    assert_eq!(
        store.draft_upload_leftovers(account)?[0].field_hashes,
        vec![[3; 32]],
        "leave_draft_upload_leftovers keeps them (#2823)"
    );
    // No floor, no row.
    store.leave_draft_upload_leftovers(id)?;
    assert_eq!(store.draft_upload_leftovers(account)?.len(), 1);
    Ok(())
}

/// #2484: an upload whose copy's UID is unknown records the upload but
/// keeps the floor, the only record of that copy; a delete then leaves it
/// to the leftovers, so the copy isn't orphaned.
#[test]
fn an_upload_with_its_copy_unknown_keeps_the_floor() -> R {
    let (store, account, drafts) = fixture()?;
    let id = store.create_draft(account, &fields("One"), "a@example.org", NOW)?;
    let written = floor(drafts, 1);
    store.set_draft_upload_floor(id, Some(&written))?;
    store.draft_uploaded_copy_unknown(id, 1, drafts)?;

    let draft = store.get_draft(id)?.ok_or("kept")?;
    assert!(!draft.dirty, "the version sent is the one stored");
    assert_eq!(draft.server_folder_id, Some(drafts));
    assert_eq!(draft.server_uid, None);
    assert_eq!(store.draft_upload_floor(id)?, Some(written.clone()));
    assert!(store.draft_upload_leftovers(account)?.is_empty());

    // Edited after the version sent: it stays to upload.
    store.update_draft(id, &fields("Two"), NOW + 1)?;
    store.draft_uploaded_copy_unknown(id, 1, drafts)?;
    assert!(store.get_draft(id)?.ok_or("kept")?.dirty);

    store.delete_draft(id)?;
    let left = store.draft_upload_leftovers(account)?;
    assert_eq!(left.len(), 1, "the unknown copy is still cleaned up");
    assert_eq!(left[0].first_uidnext, written.first_uidnext);
    assert_eq!(left[0].hashes, written.hashes);
    Ok(())
}

#[test]
fn a_floor_keeps_only_the_newest_hashes() -> R {
    let (store, account, drafts) = fixture()?;
    let id = store.create_draft(account, &fields("One"), "a@example.org", NOW)?;
    let mut many = floor(drafts, 1);
    many.hashes = (0..20u8).map(|n| [n; 32]).collect();
    store.set_draft_upload_floor(id, Some(&many))?;
    let kept = store.draft_upload_floor(id)?.map(|f| f.hashes);
    assert_eq!(kept, Some((4..20u8).map(|n| [n; 32]).collect()));
    Ok(())
}

#[test]
fn removing_the_account_leaves_nothing_behind() -> R {
    let (store, account, drafts) = fixture()?;
    let kept = store.create_draft(account, &fields("One"), "a@example.org", NOW)?;
    store.set_draft_upload_floor(kept, Some(&floor(drafts, 1)))?;
    let deleted = store.create_draft(account, &fields("Two"), "b@example.org", NOW)?;
    store.set_draft_upload_floor(deleted, Some(&floor(drafts, 1)))?;
    store.delete_draft(deleted)?;

    assert!(store.delete_account(account)?);
    assert!(store.draft_upload_leftovers(account)?.is_empty());
    Ok(())
}

/// #2517: a pass counts only a spacing after the last counted one; a row at
/// `unread_last_at` 0 counts at once, a clock gone back or a huge `now` never
/// panics or counts wrongly.
#[test]
fn an_unread_pass_counts_only_a_spacing_after_the_last() -> R {
    let (store, account, drafts) = fixture_in(Store::open_in_memory()?)?;
    let deleted = store.create_draft(account, &fields("One"), "a@example.org", NOW)?;
    store.set_draft_upload_floor(deleted, Some(&floor(drafts, 1)))?;
    store.delete_draft(deleted)?;
    let id = store.draft_upload_leftovers(account)?[0].id;
    assert_eq!(
        store.note_draft_upload_leftover_unread(id, 10_000, 3600)?,
        1
    );
    assert_eq!(
        store.note_draft_upload_leftover_unread(id, 10_001, 3600)?,
        1
    );
    assert_eq!(
        store.note_draft_upload_leftover_unread(id, 13_599, 3600)?,
        1
    );
    assert_eq!(
        store.note_draft_upload_leftover_unread(id, 13_600, 3600)?,
        2
    );
    assert_eq!(
        store.note_draft_upload_leftover_unread(id, 5, 3600)?,
        2,
        "clock back"
    );
    assert_eq!(
        store.note_draft_upload_leftover_unread(id, i64::MAX, 3600)?,
        3,
        "a huge now counts once"
    );
    assert_eq!(
        store.note_draft_upload_leftover_unread(id, i64::MAX, 3600)?,
        3
    );
    // The last time is now far in the future: it is taken as now, so the
    // count isn't frozen until the clock catches up.
    assert_eq!(
        store.note_draft_upload_leftover_unread(id, 20_000, 3600)?,
        3,
        "the future time becomes now, no count"
    );
    assert_eq!(
        store.note_draft_upload_leftover_unread(id, 23_600, 3600)?,
        4,
        "counts a spacing later"
    );
    Ok(())
}

/// #2478: a leftover's unread passes start at 0, from the trigger and from
/// `leave_draft_upload_leftovers` alike, count up one a call, and stay
/// across a reopen of the file. A leftover already gone counts nothing.
#[test]
fn a_leftovers_unread_passes_count_up_and_are_kept() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let (store, account, drafts) = fixture_in(Store::open(&path)?)?;
    let deleted = store.create_draft(account, &fields("One"), "a@example.org", NOW)?;
    store.set_draft_upload_floor(deleted, Some(&floor(drafts, 1)))?;
    store.delete_draft(deleted)?;
    let live = store.create_draft(account, &fields("Two"), "b@example.org", NOW)?;
    store.set_draft_upload_floor(live, Some(&floor(drafts, 1)))?;
    store.leave_draft_upload_leftovers(live)?;
    let left = store.draft_upload_leftovers(account)?;
    assert_eq!(
        left.iter().map(|l| l.unread_passes).collect::<Vec<_>>(),
        vec![0, 0]
    );

    assert_eq!(
        store.note_draft_upload_leftover_unread(left[0].id, 1000, 3600)?,
        1
    );
    assert_eq!(
        store.note_draft_upload_leftover_unread(left[0].id, 5000, 3600)?,
        2
    );
    drop(store);
    let store = Store::open(&path)?;
    let again = store.draft_upload_leftovers(account)?;
    assert_eq!(
        again.iter().map(|l| l.unread_passes).collect::<Vec<_>>(),
        vec![2, 0],
        "kept, and only that one's"
    );
    assert_eq!(
        store.note_draft_upload_leftover_unread(left[0].id, 9000, 3600)?,
        3
    );

    store.forget_draft_upload_leftover(left[0].id)?;
    assert_eq!(
        store.note_draft_upload_leftover_unread(left[0].id, 99_000, 3600)?,
        0
    );
    assert_eq!(store.draft_upload_leftovers(account)?.len(), 1);
    Ok(())
}

/// #2514 review: a copy whose UID is unknown is recorded in a folder, or as
/// nowhere; a draft whose copy's UID is known keeps its record.
#[test]
fn a_copy_with_its_uid_unknown_is_recorded_or_forgotten() -> R {
    let (store, account, drafts) = fixture()?;
    let id = store.create_draft(account, &fields("One"), "a@example.org", NOW)?;
    store.draft_copy_uid_unknown(id, Some(drafts))?;
    let draft = store.get_draft(id)?.ok_or("kept")?;
    assert_eq!(
        (draft.server_folder_id, draft.server_uid),
        (Some(drafts), None)
    );
    store.draft_copy_uid_unknown(id, None)?;
    let draft = store.get_draft(id)?.ok_or("kept")?;
    assert_eq!((draft.server_folder_id, draft.server_uid), (None, None));

    store.draft_uploaded(id, 1, drafts, Some(50))?;
    store.draft_copy_uid_unknown(id, None)?;
    let draft = store.get_draft(id)?.ok_or("kept")?;
    assert_eq!(
        (draft.server_folder_id, draft.server_uid),
        (Some(drafts), Some(50))
    );
    Ok(())
}

/// #2823, migration 0078: a leftover row from before it has no digests, and
/// both ways a leftover is written fill the column afterwards.
#[test]
fn migration_0078_gives_old_leftovers_empty_field_hashes_and_new_ones_the_digests() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let (account, drafts) = {
        let (_store, account, drafts) = fixture_in(Store::open(&path)?)?;
        (account, drafts)
    };
    {
        let db = rusqlite::Connection::open(&path)?;
        db.execute_batch(
            "DROP TRIGGER drafts_upload_leftover;
             ALTER TABLE draft_upload_leftovers DROP COLUMN field_hashes;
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
             DROP TABLE blocked_senders;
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
             PRAGMA user_version = 77;",
        )?;
        db.execute(
            "INSERT INTO draft_upload_leftovers \
             (account_id, folder_id, uidvalidity, first_uidnext, message_id_header, hashes) \
             VALUES (?1, ?2, 1, 40, 'old@example.org', x'01')",
            rusqlite::params![account.0, drafts.0],
        )?;
    }
    let store = Store::open(&path)?;
    assert_eq!(store.schema_version()?, 92);
    let left = store.draft_upload_leftovers(account)?;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].message_id_header, "old@example.org");
    assert!(left[0].field_hashes.is_empty(), "what it had");

    let id = store.create_draft(account, &fields("One"), "a@example.org", NOW)?;
    store.set_draft_upload_floor(id, Some(&floor(drafts, 1)))?;
    store.delete_draft(id)?;
    let left = store.draft_upload_leftovers(account)?;
    assert_eq!(left.len(), 2);
    assert_eq!(left[1].field_hashes, vec![[3; 32]], "the trigger");
    Ok(())
}
