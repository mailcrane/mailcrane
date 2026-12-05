//! New-mail notifications (M4-05): which messages deserve one.
//!
//! The rules live in the store query (`Store::take_new_mail`): in the inbox,
//! unread, not a draft, not from the account's own address, not snoozed,
//! recent, and not acknowledged before (#1350). The first look at an account only
//! records what is there. This module adds the policy: how recent, how many
//! at once, and which folder is the inbox.

use mailcrane_store::{Account, AccountId, FolderId, MessageId, NewMail, Store, StoreError};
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

/// Of the messages `ids` the app shows a new-mail notification for, the ones
/// that still deserve it (#1454), in the order given: unread, not deleted,
/// not hidden by a queued move or delete, not a draft, not snoozed, and in
/// its account's inbox by the same rule as [`take_new_mail`] ([`inbox_of`]:
/// the inbox role, else the folder named `INBOX` in any case). Unknown ids
/// are left out. Read-only.
pub fn still_notifiable(store: &Store, ids: &[MessageId]) -> Result<Vec<MessageId>, StoreError> {
    let rows = store.unread_in_folders(ids)?;
    let mut inboxes: HashMap<AccountId, Option<FolderId>> = HashMap::new();
    let mut kept = Vec::with_capacity(rows.len());
    for (message, account, folder) in rows {
        let inbox = match inboxes.get(&account) {
            Some(inbox) => *inbox,
            None => {
                let inbox = inbox_of_id(store, account)?;
                inboxes.insert(account, inbox);
                inbox
            }
        };
        if inbox == Some(folder) {
            kept.push(message);
        }
    }
    Ok(kept)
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
        Flags, FolderRole, NewAccount, NewFolder, NewMessageHeader, NewSnooze, Security,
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

    fn message(store: &Store, folder_id: FolderId, uid: u32) -> Result<MessageId, StoreError> {
        store.upsert_message_header(&NewMessageHeader {
            folder_id,
            uid,
            message_id_header: Some(format!("<{}-{uid}@example.net>", folder_id.0)),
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
        })
    }

    /// #1454: what stays notified is unread mail in its account's inbox, by
    /// the same rule as `take_new_mail`, also for an inbox without a role.
    #[test]
    fn only_unread_inbox_mail_stays_notifiable() -> R {
        let store = Store::open_in_memory()?;
        let a = account(&store, "a@example.org")?;
        let inbox = folder(&store, a, "INBOX", Some(FolderRole::Inbox))?;
        let archive = folder(&store, a, "Archive", Some(FolderRole::Archive))?;
        // The second account's inbox has no role, only its name, in lower case.
        let b = account(&store, "b@example.org")?;
        let roleless = folder(&store, b, "inbox", None)?;
        let b_other = folder(&store, b, "Work", None)?;

        let unread_inbox = message(&store, inbox, 1)?;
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
        let in_archive = message(&store, archive, 6)?;
        let roleless_inbox = message(&store, roleless, 7)?;
        let elsewhere = message(&store, b_other, 8)?;
        let unknown = MessageId(9_999);

        let ids = [
            roleless_inbox,
            read,
            hidden,
            unknown,
            deleted,
            snoozed,
            in_archive,
            elsewhere,
            unread_inbox,
        ];
        assert_eq!(
            still_notifiable(&store, &ids)?,
            vec![roleless_inbox, unread_inbox]
        );
        // A second look with nothing changed keeps the same.
        assert_eq!(
            still_notifiable(&store, &ids)?,
            vec![roleless_inbox, unread_inbox]
        );
        assert!(still_notifiable(&store, &[])?.is_empty());
        Ok(())
    }
}
