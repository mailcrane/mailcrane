//! Finding where a message went after it moved on the server (#748).

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

fn account(email: &str) -> NewAccount {
    NewAccount {
        display_name: "Alice".into(),
        email: email.into(),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 587,
        smtp_security: Security::Starttls,
        username: email.into(),
    }
}

fn folder(account_id: AccountId, name: &str, role: Option<FolderRole>) -> NewFolder {
    NewFolder {
        account_id,
        remote_name: name.into(),
        display_name: name.into(),
        delimiter: Some("/".into()),
        role,
        uidvalidity: Some(1),
        uidnext: Some(100),
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    }
}

fn header(
    folder_id: FolderId,
    uid: u32,
    message_id: Option<&str>,
    from: &str,
    date: i64,
) -> NewMessageHeader {
    NewMessageHeader {
        folder_id,
        uid,
        message_id_header: message_id.map(Into::into),
        in_reply_to: None,
        references_json: "[]".into(),
        thread_id: None,
        subject: "Release".into(),
        from_name: None,
        from_addr: Some(from.into()),
        to_json: "[]".into(),
        cc_json: "[]".into(),
        date,
        internal_date: date,
        size: 100,
        flags: Flags::default(),
        keywords_json: "[]".into(),
        has_attachments: false,
        snippet: String::new(),
        attachment_names: Vec::new(),
    }
}

const ID: &str = "<release@example.org>";
const BOB: &str = "bob@example.org";

#[test]
fn a_moved_message_is_found_in_archive_and_never_in_trash() -> R {
    let store = Store::open_in_memory()?;
    let account = store.insert_account(&account("alice@example.org"))?;
    let inbox = store.upsert_folder(&folder(account, "INBOX", Some(FolderRole::Inbox)))?;
    let archive = store.upsert_folder(&folder(account, "Archive", Some(FolderRole::Archive)))?;
    let trash = store.upsert_folder(&folder(account, "Trash", Some(FolderRole::Trash)))?;
    let work = store.upsert_folder(&folder(account, "Work", None))?;
    // The row the search hit points at, now gone from the server's Inbox.
    let gone = store.upsert_message_header(&header(inbox, 1, Some(ID), BOB, 100))?;
    let in_trash = store.upsert_message_header(&header(trash, 5, Some(ID), BOB, 100))?;
    // Only in Trash: not followed there (#962 self-review); it's shown as gone.
    let _ = in_trash;
    assert_eq!(store.moved_copy(gone)?, None);
    // In Work and Archive too (Gmail labels): Archive before another folder, deterministically.
    store.upsert_message_header(&header(work, 9, Some(ID), BOB, 100))?;
    let in_archive = store.upsert_message_header(&header(archive, 3, Some(ID), BOB, 100))?;
    assert_eq!(store.moved_copy(gone)?, Some(in_archive));
    assert_eq!(
        store.moved_copy(gone)?,
        Some(in_archive),
        "the same answer each time"
    );
    Ok(())
}

#[test]
fn a_matching_message_id_from_someone_else_isnt_followed() -> R {
    // A Message-ID is sender-written: a spoof with the same one, but another From or Date,
    // mustn't open in place of the message tapped (#748's threat note).
    let store = Store::open_in_memory()?;
    let account = store.insert_account(&account("alice@example.org"))?;
    let inbox = store.upsert_folder(&folder(account, "INBOX", Some(FolderRole::Inbox)))?;
    let archive = store.upsert_folder(&folder(account, "Archive", Some(FolderRole::Archive)))?;
    let gone = store.upsert_message_header(&header(inbox, 1, Some(ID), BOB, 100))?;
    store.upsert_message_header(&header(archive, 2, Some(ID), "mallory@example.net", 100))?;
    store.upsert_message_header(&header(archive, 3, Some(ID), BOB, 101))?;
    assert_eq!(store.moved_copy(gone)?, None);
    // The From address is compared without regard to case.
    let real =
        store.upsert_message_header(&header(archive, 4, Some(ID), "Bob@Example.org", 100))?;
    assert_eq!(store.moved_copy(gone)?, Some(real));
    Ok(())
}

#[test]
fn another_accounts_copy_and_a_missing_message_id_arent_followed() -> R {
    let store = Store::open_in_memory()?;
    let alice = store.insert_account(&account("alice@example.org"))?;
    let other = store.insert_account(&account("carol@example.org"))?;
    let inbox = store.upsert_folder(&folder(alice, "INBOX", Some(FolderRole::Inbox)))?;
    let elsewhere = store.upsert_folder(&folder(other, "INBOX", Some(FolderRole::Inbox)))?;
    let gone = store.upsert_message_header(&header(inbox, 1, Some(ID), BOB, 100))?;
    store.upsert_message_header(&header(elsewhere, 1, Some(ID), BOB, 100))?;
    assert_eq!(
        store.moved_copy(gone)?,
        None,
        "only within the same account"
    );
    let no_id = store.upsert_message_header(&header(inbox, 2, None, BOB, 100))?;
    store.upsert_message_header(&header(inbox, 3, Some(" "), BOB, 100))?;
    assert_eq!(
        store.moved_copy(no_id)?,
        None,
        "no Message-ID, no following"
    );
    Ok(())
}

#[test]
fn a_copy_deleted_here_or_another_in_the_same_folder_isnt_preferred() -> R {
    // #962 review: a hidden row (deleted or moved here, still queued) is never followed, and a duplicate in the
    // gone row's own folder (also stale) comes after a copy elsewhere.
    let store = Store::open_in_memory()?;
    let account = store.insert_account(&account("alice@example.org"))?;
    let inbox = store.upsert_folder(&folder(account, "INBOX", Some(FolderRole::Inbox)))?;
    let archive = store.upsert_folder(&folder(account, "Archive", Some(FolderRole::Archive)))?;
    let work = store.upsert_folder(&folder(account, "Work", None))?;
    let gone = store.upsert_message_header(&header(inbox, 1, Some(ID), BOB, 100))?;
    let deleted_here = store.upsert_message_header(&header(work, 2, Some(ID), BOB, 100))?;
    store.set_message_hidden(deleted_here, true)?;
    assert_eq!(
        store.moved_copy(gone)?,
        None,
        "the hidden copy isn't followed"
    );
    let duplicate = store.upsert_message_header(&header(inbox, 3, Some(ID), BOB, 100))?;
    assert_eq!(
        store.moved_copy(gone)?,
        Some(duplicate),
        "only the duplicate is left"
    );
    let in_archive = store.upsert_message_header(&header(archive, 4, Some(ID), BOB, 100))?;
    assert_eq!(
        store.moved_copy(gone)?,
        Some(in_archive),
        "elsewhere before the same folder"
    );
    Ok(())
}

#[test]
fn a_copy_of_another_size_isnt_followed() -> R {
    // #962 self-review: Message-ID, From and Date can be copied by anyone who saw the message; the size is the
    // server's.
    let store = Store::open_in_memory()?;
    let account = store.insert_account(&account("alice@example.org"))?;
    let inbox = store.upsert_folder(&folder(account, "INBOX", Some(FolderRole::Inbox)))?;
    let archive = store.upsert_folder(&folder(account, "Archive", Some(FolderRole::Archive)))?;
    let gone = store.upsert_message_header(&header(inbox, 1, Some(ID), BOB, 100))?;
    let mut spoof = header(archive, 2, Some(ID), BOB, 100);
    spoof.size = 999;
    store.upsert_message_header(&spoof)?;
    assert_eq!(store.moved_copy(gone)?, None);
    Ok(())
}

#[test]
fn a_row_with_no_size_still_follows() -> R {
    // #980 self-review: a server that sent no RFC822.SIZE leaves 0, which isn't compared.
    let store = Store::open_in_memory()?;
    let account = store.insert_account(&account("alice@example.org"))?;
    let inbox = store.upsert_folder(&folder(account, "INBOX", Some(FolderRole::Inbox)))?;
    let archive = store.upsert_folder(&folder(account, "Archive", Some(FolderRole::Archive)))?;
    let mut original = header(inbox, 1, Some(ID), BOB, 100);
    original.size = 0;
    let gone = store.upsert_message_header(&original)?;
    let copy = store.upsert_message_header(&header(archive, 2, Some(ID), BOB, 100))?;
    assert_eq!(store.moved_copy(gone)?, Some(copy));
    Ok(())
}

#[test]
fn with_no_size_only_a_single_candidate_is_followed() -> R {
    // #986: a size of 0 turns the size check off, so among several copies there's no telling which is real.
    let store = Store::open_in_memory()?;
    let account = store.insert_account(&account("alice@example.org"))?;
    let inbox = store.upsert_folder(&folder(account, "INBOX", Some(FolderRole::Inbox)))?;
    let archive = store.upsert_folder(&folder(account, "Archive", Some(FolderRole::Archive)))?;
    let work = store.upsert_folder(&folder(account, "Work", None))?;
    let mut original = header(inbox, 1, Some(ID), BOB, 100);
    original.size = 0;
    let gone = store.upsert_message_header(&original)?;
    let first = store.upsert_message_header(&header(archive, 2, Some(ID), BOB, 100))?;
    assert_eq!(store.moved_copy(gone)?, Some(first));
    store.upsert_message_header(&header(work, 3, Some(ID), BOB, 100))?;
    assert_eq!(
        store.moved_copy(gone)?,
        None,
        "two candidates, no size to tell them apart"
    );
    Ok(())
}

#[test]
fn an_exact_size_beats_unknown_ones() -> R {
    // #986: with the gone row's size known, a copy of that size is taken even beside one of unknown size.
    let store = Store::open_in_memory()?;
    let account = store.insert_account(&account("alice@example.org"))?;
    let inbox = store.upsert_folder(&folder(account, "INBOX", Some(FolderRole::Inbox)))?;
    let archive = store.upsert_folder(&folder(account, "Archive", Some(FolderRole::Archive)))?;
    let work = store.upsert_folder(&folder(account, "Work", None))?;
    let gone = store.upsert_message_header(&header(inbox, 1, Some(ID), BOB, 100))?;
    let mut unknown = header(archive, 2, Some(ID), BOB, 100);
    unknown.size = 0;
    store.upsert_message_header(&unknown)?;
    let exact = store.upsert_message_header(&header(work, 3, Some(ID), BOB, 100))?;
    assert_eq!(store.moved_copy(gone)?, Some(exact));
    Ok(())
}

#[test]
fn an_unknown_size_copy_is_never_tried_beside_an_exact_one() -> R {
    // #1058 review: Message-ID, From and Date are sender-written, so a copy of unknown size is tried only when no
    // copy's size confirms it; otherwise it could open while the real copy is offline.
    let store = Store::open_in_memory()?;
    let account = store.insert_account(&account("alice@example.org"))?;
    let inbox = store.upsert_folder(&folder(account, "INBOX", Some(FolderRole::Inbox)))?;
    let archive = store.upsert_folder(&folder(account, "Archive", Some(FolderRole::Archive)))?;
    let work = store.upsert_folder(&folder(account, "Work", None))?;
    let from = store.upsert_message_header(&header(archive, 1, Some(ID), BOB, 100))?;
    let exact = store.upsert_message_header(&header(inbox, 2, Some(ID), BOB, 100))?;
    let mut unsized_copy = header(work, 3, Some(ID), BOB, 100);
    unsized_copy.size = 0;
    store.upsert_message_header(&unsized_copy)?;
    assert_eq!(store.moved_copies(from)?, vec![exact]);
    Ok(())
}
