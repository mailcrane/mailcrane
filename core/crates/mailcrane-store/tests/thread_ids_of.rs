//! Which conversation an open message is in (#2336): the threads view marks
//! and scrolls to the row of the open message's conversation, whichever of its
//! messages is open, so the app asks the store for each open id's thread.
//!
//! Each expected thread is the one the test assigned with
//! `set_message_thread`, never one read back by the function under test.

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

fn header(folder: FolderId, uid: u32) -> NewMessageHeader {
    NewMessageHeader {
        folder_id: folder,
        uid,
        message_id_header: Some(format!("m{uid}@example.org")),
        in_reply_to: None,
        references_json: "[]".into(),
        thread_id: None,
        subject: "Plans".into(),
        from_name: Some("Bob".into()),
        from_addr: Some("bob@example.org".into()),
        to_json: "[]".into(),
        cc_json: "[]".into(),
        date: 1_000 + i64::from(uid),
        internal_date: 1_000 + i64::from(uid),
        size: 1,
        flags: Flags::default(),
        keywords_json: "[]".into(),
        has_attachments: false,
        snippet: String::new(),
        attachment_names: None,
    }
}

#[test]
fn thread_ids_of_gives_the_assigned_thread_of_each_threaded_message() -> R {
    let store = Store::open_in_memory()?;
    let account = store.insert_account(&NewAccount {
        display_name: "A".into(),
        email: "a@example.org".into(),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: "a@example.org".into(),
    })?;
    let folder = store.upsert_folder(&NewFolder {
        account_id: account,
        remote_name: "INBOX".into(),
        display_name: "Inbox".into(),
        delimiter: None,
        role: Some(FolderRole::Inbox),
        uidvalidity: Some(1),
        uidnext: Some(100),
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    })?;
    // A conversation of 3, one of 1, and a message not threaded yet.
    let long = store.create_thread(account, "Plans", 1_003)?;
    let single = store.create_thread(account, "Other", 1_004)?;
    let mut long_ids = Vec::new();
    for uid in 1..=3 {
        let id = store.upsert_message_header(&header(folder, uid))?;
        store.set_message_thread(id, long, "Plans", 0, 1_000 + i64::from(uid))?;
        long_ids.push(id);
    }
    let lone = store.upsert_message_header(&header(folder, 4))?;
    store.set_message_thread(lone, single, "Other", 0, 1_004)?;
    let unthreaded = store.upsert_message_header(&header(folder, 5))?;
    let missing = MessageId(999_999);

    // An older message of the longer conversation: its thread.
    assert_eq!(
        store.thread_ids_of(&[long_ids[1]])?,
        vec![(long_ids[1], long)]
    );
    // Two ids in different threads: each one's pair, in the order given.
    assert_eq!(
        store.thread_ids_of(&[lone, long_ids[0]])?,
        vec![(lone, single), (long_ids[0], long)]
    );
    // Not threaded yet, or no such message: no pair, no error.
    assert_eq!(store.thread_ids_of(&[unthreaded])?, vec![]);
    assert_eq!(store.thread_ids_of(&[missing])?, vec![]);
    assert_eq!(store.thread_ids_of(&[])?, vec![]);
    // A repeated id: one pair.
    assert_eq!(
        store.thread_ids_of(&[long_ids[2], unthreaded, long_ids[2]])?,
        vec![(long_ids[2], long)]
    );
    // It is a read: the unthreaded message is still unthreaded.
    assert_eq!(store.unthreaded_messages(Some(account))?.len(), 1);
    Ok(())
}
