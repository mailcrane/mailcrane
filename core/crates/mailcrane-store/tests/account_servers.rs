//! Moving an account to new servers (#1460): a guarded write, and a new
//! incoming server treated as a new mailbox.

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

fn account(user: &str) -> NewAccount {
    NewAccount {
        display_name: "Alice".into(),
        email: format!("{user}@example.org"),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: user.into(),
    }
}

fn folder(account_id: AccountId, name: &str) -> NewFolder {
    NewFolder {
        account_id,
        remote_name: name.into(),
        display_name: name.into(),
        delimiter: Some("/".into()),
        role: (name == "INBOX").then_some(FolderRole::Inbox),
        uidvalidity: Some(1),
        uidnext: Some(10),
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    }
}

fn header(folder_id: FolderId, uid: u32) -> NewMessageHeader {
    NewMessageHeader {
        folder_id,
        uid,
        message_id_header: Some(format!("<{folder_id:?}-{uid}@example.org>")),
        in_reply_to: None,
        references_json: "[]".into(),
        thread_id: None,
        subject: "Hello".into(),
        from_name: Some("Bob".into()),
        from_addr: Some("bob@example.org".into()),
        to_json: "[]".into(),
        cc_json: "[]".into(),
        date: 1_700_000_000,
        internal_date: 1_700_000_000,
        size: 10,
        flags: Flags::default(),
        keywords_json: "[]".into(),
        has_attachments: false,
        snippet: String::new(),
        attachment_names: None,
    }
}

const NOW: i64 = 1_700_000_100;

struct Fixture {
    store: Store,
    id: AccountId,
    other: AccountId,
    inbox: FolderId,
    archive: FolderId,
    other_inbox: FolderId,
}

/// Two accounts, each with cached mail and a queued action; the first has a
/// primed new-mail baseline and a server rules row.
fn fixture() -> Result<Fixture, Box<dyn std::error::Error>> {
    let store = Store::open_in_memory()?;
    let id = store.insert_account(&account("alice"))?;
    let other = store.insert_account(&account("bob"))?;
    let inbox = store.upsert_folder(&folder(id, "INBOX"))?;
    let archive = store.upsert_folder(&folder(id, "Archive"))?;
    let other_inbox = store.upsert_folder(&folder(other, "INBOX"))?;
    for f in [inbox, archive, other_inbox] {
        for uid in [1, 2] {
            store.upsert_message_header(&header(f, uid))?;
        }
    }
    for (account, f) in [(id, inbox), (id, archive), (other, other_inbox)] {
        let message_id = store.upsert_message_header(&header(f, 3))?;
        store
            .queue_op(
                account,
                OpKind::MarkRead,
                f,
                None,
                &[OpMessage { message_id, uid: 3 }],
                NOW,
            )?
            .ok_or("queued")?;
    }
    // First look: the baseline is recorded and nothing is notified.
    assert!(store
        .take_new_mail(id, inbox, "alice@example.org", 0, NOW, 10)?
        .is_empty());
    store.save_server_rules(&ServerRules {
        account_id: id,
        state: ServerRulesState::Unavailable,
        host: Some("imap.example.org".into()),
        port: Some(4190),
        extensions: Vec::new(),
        other_script: None,
        script_hash: None,
        checked_at: NOW,
        switch_requested: false,
        deployed: Vec::new(),
    })?;
    Ok(Fixture {
        store,
        id,
        other,
        inbox,
        archive,
        other_inbox,
    })
}

impl Fixture {
    fn count(&self, folder: FolderId) -> Result<usize, StoreError> {
        Ok(self.store.list_messages(folder, 100, 0)?.len())
    }
}

#[test]
fn a_port_or_security_change_keeps_every_folder_message_and_action() -> R {
    let f = fixture()?;
    let mut new = account("alice");
    new.imap_port = 143;
    new.imap_security = Security::Starttls;
    new.smtp_port = 587;
    new.smtp_security = Security::Starttls;

    assert!(f
        .store
        .update_account_servers(f.id, &account("alice"), &new, false)?);

    assert_eq!(f.store.get_account(f.id)?.ok_or("account")?.details, new);
    assert_eq!(f.count(f.inbox)?, 3);
    assert_eq!(f.count(f.archive)?, 3);
    assert_eq!(f.store.pending_ops(f.id)?.len(), 2);
    assert!(f.store.server_rules(f.id)?.is_some());
    let inbox = f.store.get_folder(f.inbox)?.ok_or("inbox")?;
    assert_eq!(inbox.details.uidvalidity, Some(1));
    Ok(())
}

#[test]
fn a_new_incoming_server_resets_every_folder_of_that_account_only() -> R {
    let f = fixture()?;
    let mut new = account("alice");
    new.imap_host = "mail.example.net".into();

    assert!(f
        .store
        .update_account_servers(f.id, &account("alice"), &new, true)?);

    assert_eq!(f.store.get_account(f.id)?.ok_or("account")?.details, new);
    for folder in [f.inbox, f.archive] {
        assert_eq!(f.count(folder)?, 0, "cached mail goes");
        let row = f.store.get_folder(folder)?.ok_or("folder rows stay")?;
        assert_eq!(row.details.uidvalidity, None, "downloaded again");
        assert_eq!(row.details.uidnext, None);
    }
    assert!(f.store.pending_ops(f.id)?.is_empty(), "queued actions go");
    assert!(f.store.server_rules(f.id)?.is_none(), "Sieve probed again");
    // The other account keeps everything.
    assert_eq!(f.count(f.other_inbox)?, 3);
    assert_eq!(f.store.pending_ops(f.other)?.len(), 1);
    Ok(())
}

#[test]
fn the_first_sync_from_a_new_incoming_server_notifies_nothing() -> R {
    let f = fixture()?;
    let mut new = account("alice");
    new.imap_host = "mail.example.net".into();
    assert!(f
        .store
        .update_account_servers(f.id, &account("alice"), &new, true)?);

    // The first sync from the new server: its numbering, then its whole inbox.
    assert!(f.store.reset_folder(f.inbox, 77, 50)?);
    for uid in 1..=40 {
        f.store.upsert_message_header(&header(f.inbox, uid))?;
    }
    assert!(
        f.store
            .take_new_mail(f.id, f.inbox, "alice@example.org", 0, NOW, 100)?
            .is_empty(),
        "a downloaded inbox is not new mail"
    );
    // Mail that arrives after that is.
    f.store.upsert_message_header(&header(f.inbox, 41))?;
    assert_eq!(
        f.store
            .take_new_mail(f.id, f.inbox, "alice@example.org", 0, NOW, 100)?
            .len(),
        1
    );
    Ok(())
}

#[test]
fn a_stale_expected_config_writes_nothing() -> R {
    // Two saves racing (#1460): the second was checked against servers that
    // are no longer the stored ones.
    let f = fixture()?;
    let mut first = account("alice");
    first.imap_host = "mail.example.net".into();
    let mut second = account("alice");
    second.smtp_port = 587;
    second.smtp_security = Security::Starttls;
    assert!(f
        .store
        .update_account_servers(f.id, &account("alice"), &first, true)?);
    f.store.upsert_message_header(&header(f.inbox, 9))?;

    assert!(!f
        .store
        .update_account_servers(f.id, &account("alice"), &second, true)?);

    assert_eq!(
        f.store.get_account(f.id)?.ok_or("account")?.details,
        first,
        "exactly one config, never a mix"
    );
    assert_eq!(f.count(f.inbox)?, 1, "no second reset");
    Ok(())
}

#[test]
fn a_missing_or_local_account_is_never_written() -> R {
    let store = Store::open_in_memory()?;
    let local = store.insert_local_account(&account("alice"))?;
    let mut new = account("alice");
    new.imap_host = "mail.example.net".into();
    for id in [local, AccountId(99)] {
        assert!(!store.update_account_servers(id, &account("alice"), &new, true)?);
    }
    assert_eq!(
        store.get_account(local)?.ok_or("account")?.details,
        account("alice")
    );
    Ok(())
}
