//! The table of what deleted messages were (#2940): its row cap (#3119
//! review). A test file of its own, so its 10,050-row fill never runs beside
//! thread_cap's timed reads.

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

/// A folder-wide delete (a reset, a large expunge) remembers at most the
/// last 10000 gone messages; the first ones deleted make way.
#[test]
fn gone_messages_are_capped_at_the_last_10000() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let store = Store::open(&path)?;
    let account = store.insert_account(&NewAccount {
        display_name: "alice".into(),
        email: "alice@example.org".into(),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: "alice".into(),
    })?;
    let inbox = store.upsert_folder(&NewFolder {
        account_id: account,
        remote_name: "INBOX".into(),
        display_name: "INBOX".into(),
        delimiter: Some("/".into()),
        role: Some(FolderRole::Inbox),
        uidvalidity: Some(1),
        uidnext: Some(100),
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    })?;
    let ids: Vec<MessageId> = store.in_transaction(|_| {
        (1..=10_050u32)
            .map(|uid| {
                store.upsert_message_header(&NewMessageHeader {
                    folder_id: inbox,
                    uid,
                    message_id_header: Some(format!("m{uid}@example.org")),
                    in_reply_to: None,
                    references_json: "[]".into(),
                    thread_id: None,
                    subject: "Hello".into(),
                    from_name: None,
                    from_addr: Some("bob@example.org".into()),
                    to_json: "[]".into(),
                    cc_json: "[]".into(),
                    date: i64::from(uid),
                    internal_date: i64::from(uid),
                    size: 500,
                    flags: Flags::default(),
                    keywords_json: "[]".into(),
                    has_attachments: false,
                    snippet: String::new(),
                    attachment_names: None,
                })
            })
            .collect()
    })?;
    let uids: Vec<u32> = (1..=10_050).collect();
    assert_eq!(
        store.apply_remote_changes(inbox, &uids, &[])?.changed,
        10_050
    );

    let conn = rusqlite::Connection::open(&path)?;
    let (count, oldest): (i64, i64) =
        conn.query_row("SELECT COUNT(*), MIN(id) FROM gone_copies", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    assert_eq!(count, 10_000);
    assert_eq!(oldest, ids[50].0, "the first 50 deleted made way");
    let newest: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM gone_copies WHERE id = ?1)",
        [ids[10_049].0],
        |r| r.get(0),
    )?;
    assert!(newest, "the last one deleted is kept");
    Ok(())
}
