//! A placeholder row (#3214) read at last counts its sender as a
//! correspondent, as an ordinary insert would, so deleting it later takes
//! back only what it added (#3229).

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

fn setup(role: Option<FolderRole>) -> Result<(Store, AccountId, FolderId), StoreError> {
    let s = Store::open_in_memory()?;
    let acc = s.insert_account(&NewAccount {
        display_name: "Bob".into(),
        email: "bob@example.org".into(),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 587,
        smtp_security: Security::Starttls,
        username: "bob".into(),
    })?;
    let folder = s.upsert_folder(&NewFolder {
        account_id: acc,
        remote_name: "INBOX".into(),
        display_name: "INBOX".into(),
        delimiter: Some("/".into()),
        role,
        uidvalidity: Some(1),
        uidnext: Some(10),
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    })?;
    Ok((s, acc, folder))
}

fn header(folder_id: FolderId, uid: u32, from: &str) -> NewMessageHeader {
    NewMessageHeader {
        folder_id,
        uid,
        message_id_header: Some(format!("<{uid}@example.org>")),
        in_reply_to: None,
        references_json: "[]".into(),
        thread_id: None,
        subject: format!("Message {uid}"),
        from_name: Some("Alice".into()),
        from_addr: Some(from.into()),
        to_json: "[]".into(),
        cc_json: "[]".into(),
        date: 1_000 + i64::from(uid),
        internal_date: 1_000 + i64::from(uid),
        size: 10,
        flags: Flags::default(),
        keywords_json: "[]".into(),
        has_attachments: false,
        snippet: String::new(),
        attachment_names: None,
    }
}

fn received(s: &Store, acc: AccountId, email: &str) -> Result<u32, StoreError> {
    Ok(s.list_correspondents(Some(acc))?
        .into_iter()
        .find(|c| c.email == email)
        .map_or(0, |c| c.received_from_count))
}

/// Stores `uid` as a placeholder, then reads its header at last.
fn placeholder_read_at_last(s: &Store, f: FolderId, uid: u32, from: &str) -> R {
    s.owe_headers(f, &[uid], false, 0)?;
    assert_eq!(s.store_unreadable_placeholders(f, &[uid], 0)?, [uid]);
    s.upsert_message_headers(&[header(f, uid, from)])?;
    Ok(())
}

#[test]
fn a_placeholder_read_at_last_counts_its_sender_and_its_delete_leaves_the_other() -> R {
    let (s, acc, f) = setup(None)?;
    s.upsert_message_headers(&[header(f, 1, "alice@example.org")])?;
    assert_eq!(received(&s, acc, "alice@example.org")?, 1);

    placeholder_read_at_last(&s, f, 2, "alice@example.org")?;
    assert_eq!(received(&s, acc, "alice@example.org")?, 2);

    s.apply_remote_changes(f, &[2], &[])?;
    assert_eq!(received(&s, acc, "alice@example.org")?, 1);
    Ok(())
}

#[test]
fn a_placeholder_read_at_last_adds_a_new_correspondent_with_its_name_and_date() -> R {
    let (s, acc, f) = setup(None)?;
    placeholder_read_at_last(&s, f, 3, " Carol@Example.org ")?;
    let all = s.list_correspondents(Some(acc))?;
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].email, "carol@example.org");
    assert_eq!(all[0].name, "Alice");
    assert_eq!(all[0].received_from_count, 1);
    assert_eq!(all[0].last_seen_at, 1_003);
    Ok(())
}

#[test]
fn a_placeholder_read_at_last_is_counted_once_and_a_later_read_adds_nothing() -> R {
    let (s, acc, f) = setup(None)?;
    placeholder_read_at_last(&s, f, 4, "alice@example.org")?;
    // An ordinary re-read of the same row (it is no placeholder any more).
    s.upsert_message_headers(&[header(f, 4, "alice@example.org")])?;
    assert_eq!(received(&s, acc, "alice@example.org")?, 1);
    Ok(())
}

#[test]
fn a_placeholder_read_at_last_skips_what_an_insert_skips() -> R {
    // A no-reply sender, an address with no '@' and an empty one in the inbox.
    let (s, acc, f) = setup(None)?;
    placeholder_read_at_last(&s, f, 5, "noreply@example.org")?;
    placeholder_read_at_last(&s, f, 6, "not-an-address")?;
    placeholder_read_at_last(&s, f, 7, "  ")?;
    assert!(s.list_correspondents(Some(acc))?.is_empty());

    // Any sender in a folder that doesn't count (Sent, Drafts, Trash, Spam, All).
    for role in [
        FolderRole::Sent,
        FolderRole::Drafts,
        FolderRole::Trash,
        FolderRole::Spam,
        FolderRole::All,
    ] {
        let (s, acc, f) = setup(Some(role))?;
        placeholder_read_at_last(&s, f, 8, "alice@example.org")?;
        assert!(
            s.list_correspondents(Some(acc))?.is_empty(),
            "{role:?} counted"
        );
    }
    Ok(())
}
