//! New-mail notifications (M4-05): which messages deserve one.
//!
//! The rules live in the store query (`Store::take_new_mail`): in the inbox,
//! unread, not a draft, not from the account's own address, not snoozed,
//! recent, and not acknowledged before (#1350). The first look at an account only
//! records what is there. This module adds the policy: how recent, how many
//! at once, and which folder is the inbox.

use mailcrane_store::{Account, AccountId, FolderId, NewMail, Store, StoreError};
use std::collections::HashMap;

/// Messages that arrived longer ago than this are never notified: an old
/// unread message turning up after a long time offline is not "new mail".
pub const MAX_AGE_SECS: i64 = 2 * 24 * 60 * 60;

/// At most this many notifications per account at a time; the rest are
/// returned by the next call.
pub const MAX_PER_ACCOUNT: u32 = 20;

/// The account's inbox: the folder with the inbox role, otherwise the one
/// named `INBOX` in any case (RFC 9051 §5.1). `None` before its folders are
/// known.
pub fn inbox_of(store: &Store, account: &Account) -> Result<Option<FolderId>, StoreError> {
    inbox_of_id(store, account.id)
}

fn inbox_of_id(store: &Store, account: AccountId) -> Result<Option<FolderId>, StoreError> {
    Ok(crate::folder_match::inbox(&store.list_folders(account)?).map(|f| f.id))
}

/// Of the new-mail notifications the app shows, each named by its account
/// and key ([`NewMail::key`]), the ones whose message is known to be no
/// longer new (#1454), as indexes into `shown`, ascending. The app withdraws
/// those.
///
/// A message is no longer new when it has stored copies in its account and
/// none of them is unread, not deleted, not hidden by a queued move or
/// delete, not a draft, not snoozed, and in the account's inbox by the same
/// rule as [`take_new_mail`] ([`inbox_of`]). A key with no stored copy is
/// kept (#1548): its folder may be downloaded again under new rows (a new
/// UIDVALIDITY), and its notification stays until the message is known read,
/// moved or deleted. So is every key of an account whose inbox isn't known.
/// Read-only.
pub fn no_longer_new(store: &Store, shown: &[(AccountId, &str)]) -> Result<Vec<usize>, StoreError> {
    let mut inboxes: HashMap<AccountId, Option<FolderId>> = HashMap::new();
    let mut gone = Vec::new();
    for (index, (account, key)) in shown.iter().enumerate() {
        let inbox = match inboxes.get(account) {
            Some(inbox) => *inbox,
            None => {
                let inbox = inbox_of_id(store, *account)?;
                inboxes.insert(*account, inbox);
                inbox
            }
        };
        let Some(inbox) = inbox else { continue };
        let copies = store.copies_of_key(*account, key)?;
        if !copies.is_empty() && !copies.iter().any(|&(f, new)| new && f == inbox) {
            gone.push(index);
        }
    }
    Ok(gone)
}

/// New mail to notify for `account` now (unix seconds `now`). Each message is
/// returned again until [`ack_new_mail`] (at most 3 times). Empty until the
/// inbox has been synced at least once.
pub fn take_new_mail(
    store: &Store,
    account: &Account,
    now: i64,
) -> Result<Vec<NewMail>, StoreError> {
    let Some(inbox) = inbox_of(store, account)? else {
        return Ok(Vec::new());
    };
    store.take_new_mail(
        account.id,
        inbox,
        &account.details.email,
        now.saturating_sub(MAX_AGE_SECS),
        now,
        MAX_PER_ACCOUNT,
    )
}

/// Acknowledges new mail the app has notified, or decided not to (#1350):
/// [`take_new_mail`] doesn't return those messages again. Acknowledged by
/// account and key ([`NewMail::ack_key`]), so a row deleted or replaced since
/// the take doesn't matter. Unknown keys are ignored.
pub fn ack_new_mail<'a>(
    store: &Store,
    keys: impl IntoIterator<Item = (AccountId, &'a str)>,
) -> Result<(), StoreError> {
    store.ack_new_mail(keys).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailcrane_store::{
        Flags, FolderRole, MessageId, NewAccount, NewFolder, NewMessageHeader, NewSnooze, Security,
    };

    type R = Result<(), Box<dyn std::error::Error>>;

    fn account(store: &Store, email: &str) -> Result<AccountId, StoreError> {
        store.insert_account(&NewAccount {
            display_name: "Me".into(),
            email: email.into(),
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.org".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: email.into(),
        })
    }

    fn folder(
        store: &Store,
        account_id: AccountId,
        name: &str,
        role: Option<FolderRole>,
    ) -> Result<FolderId, StoreError> {
        store.upsert_folder(&NewFolder {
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
        })
    }

    /// The key, and Message-ID, of `message(store, folder, uid)`.
    fn key(folder: FolderId, uid: u32) -> String {
        format!("<{}-{uid}@example.net>", folder.0)
    }

    fn message(store: &Store, folder_id: FolderId, uid: u32) -> Result<MessageId, StoreError> {
        store.upsert_message_header(&header(folder_id, uid))
    }

    fn header(folder_id: FolderId, uid: u32) -> NewMessageHeader {
        NewMessageHeader {
            folder_id,
            uid,
            message_id_header: Some(key(folder_id, uid)),
            in_reply_to: None,
            references_json: "[]".into(),
            thread_id: None,
            subject: format!("Message {uid}"),
            from_name: Some("Bob".into()),
            from_addr: Some("bob@example.net".into()),
            to_json: "[]".into(),
            cc_json: "[]".into(),
            date: 1_800_000_000,
            internal_date: 1_800_000_000,
            size: 100,
            flags: Flags::default(),
            keywords_json: "[]".into(),
            has_attachments: false,
            snippet: String::new(),
            attachment_names: Vec::new(),
        }
    }

    /// #1454: what is withdrawn is mail known to be no longer unread in its
    /// account's inbox, by the same rule as `take_new_mail`, also for an
    /// inbox without a role; a key with no copy is kept (#1548).
    #[test]
    fn only_mail_known_to_be_no_longer_new_is_withdrawn() -> R {
        let store = Store::open_in_memory()?;
        let a = account(&store, "a@example.org")?;
        let inbox = folder(&store, a, "INBOX", Some(FolderRole::Inbox))?;
        let archive = folder(&store, a, "Archive", Some(FolderRole::Archive))?;
        // The second account's inbox has no role, only its name, in lower case.
        let b = account(&store, "b@example.org")?;
        let roleless = folder(&store, b, "inbox", None)?;
        let b_other = folder(&store, b, "Work", None)?;

        message(&store, inbox, 1)?;
        let read = message(&store, inbox, 2)?;
        store.set_flags(
            read,
            Flags {
                seen: true,
                ..Flags::default()
            },
        )?;
        let hidden = message(&store, inbox, 3)?;
        store.set_message_hidden(hidden, true)?;
        let deleted = message(&store, inbox, 4)?;
        store.set_flags(
            deleted,
            Flags {
                deleted: true,
                ..Flags::default()
            },
        )?;
        let snoozed = message(&store, inbox, 5)?;
        store.snooze_message(&NewSnooze {
            account_id: a,
            message_id_header: format!("<{}-5@example.net>", inbox.0),
            original_folder_id: Some(inbox),
            hide_message: Some(snoozed),
            snapshot_from: Some(snoozed),
            wake_at: 1_900_000_000,
        })?;
        message(&store, archive, 6)?;
        message(&store, roleless, 7)?;
        message(&store, b_other, 8)?;
        // An account whose folders aren't known yet.
        let c = account(&store, "c@example.org")?;

        let k = key;
        let shown = [
            (b, k(roleless, 7)),                      // 0 kept: roleless inbox
            (a, k(inbox, 2)),                         // 1 read
            (a, k(inbox, 3)),                         // 2 hidden
            (a, "<unknown@example.net>".to_string()), // 3 kept: no copy
            (a, k(inbox, 4)),                         // 4 deleted
            (a, k(inbox, 5)),                         // 5 snoozed
            (a, k(archive, 6)),                       // 6 archived
            (b, k(b_other, 8)),                       // 7 elsewhere
            (a, k(inbox, 1)),                         // 8 kept: unread in the inbox
            (b, k(inbox, 1)),                         // 9 kept: no copy in account b
            (c, "<c@example.net>".to_string()),       // 10 kept: no inbox known
        ];
        let shown: Vec<(AccountId, &str)> = shown.iter().map(|(a, k)| (*a, k.as_str())).collect();
        assert_eq!(no_longer_new(&store, &shown)?, vec![1, 2, 4, 5, 6, 7]);
        // A second look with nothing changed gives the same.
        assert_eq!(no_longer_new(&store, &shown)?, vec![1, 2, 4, 5, 6, 7]);
        assert!(no_longer_new(&store, &[])?.is_empty());
        Ok(())
    }

    /// #1548: a folder downloaded again (a new UIDVALIDITY) withdraws
    /// nothing while its rows are gone, nor after they're back unread under
    /// new rows; a copy back read is withdrawn.
    #[test]
    fn a_folder_downloaded_again_keeps_its_notifications() -> R {
        let store = Store::open_in_memory()?;
        let a = account(&store, "a@example.org")?;
        let inbox = folder(&store, a, "INBOX", Some(FolderRole::Inbox))?;
        message(&store, inbox, 1)?;
        message(&store, inbox, 2)?;
        let (one, two) = (key(inbox, 1), key(inbox, 2));
        let shown = [(a, one.as_str()), (a, two.as_str())];
        assert!(no_longer_new(&store, &shown)?.is_empty());

        store.reset_folder(inbox, 2, 100)?;
        assert!(no_longer_new(&store, &shown)?.is_empty());

        // Back under new rows and UIDs, with the same Message-IDs; the
        // second was read on another device meanwhile.
        let back = |uid: u32, id: &str, seen: bool| NewMessageHeader {
            message_id_header: Some(id.to_string()),
            flags: Flags {
                seen,
                ..Flags::default()
            },
            ..header(inbox, uid)
        };
        store.upsert_message_header(&back(11, &one, false))?;
        store.upsert_message_header(&back(12, &two, true))?;
        assert_eq!(no_longer_new(&store, &shown)?, vec![1]);
        Ok(())
    }
}
