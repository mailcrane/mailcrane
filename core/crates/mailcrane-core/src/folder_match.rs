//! One definition each of "the account's Inbox" and "Mailcrane's Snoozed folder" (#653).
//!
//! Before, the Snoozed folder was matched three ways (the whole name, the last segment of any path,
//! and SQL on the whole name), so on a server that puts personal folders under `INBOX.` the snooze
//! code couldn't find the `INBOX.Snoozed` it had just created. And "the Inbox by role, else by name"
//! was copied in four places. Everything uses these now; the store's SQL uses
//! `mailcrane_store`'s `snoozed_folder_sql!`, which a test keeps equal to [`is_snoozed`].

use mailcrane_store::{Folder, FolderRole};

use crate::snooze::SNOOZED_FOLDER_NAME;

/// The account's Inbox among `folders`: the one with the Inbox role, otherwise the one named
/// `INBOX` in any case (RFC 9051 §5.1). `None` before its folders are known.
pub fn inbox(folders: &[Folder]) -> Option<&Folder> {
    folders
        .iter()
        .find(|f| f.details.role == Some(FolderRole::Inbox))
        .or_else(|| {
            folders
                .iter()
                .find(|f| f.details.remote_name.eq_ignore_ascii_case("INBOX"))
        })
}

/// Whether `folder` is Mailcrane's Snoozed folder: see [`is_snoozed_name`].
pub fn is_snoozed(folder: &Folder) -> bool {
    is_snoozed_name(
        &folder.details.remote_name,
        folder.details.delimiter.as_deref(),
    )
}

/// Whether a server name is Mailcrane's Snoozed folder: `Snoozed` (any case) at the top, or directly
/// under `INBOX` on servers that keep personal folders there (`INBOX.Snoozed`, `INBOX/Snoozed`;
/// RFC 9051 §5.1, the personal namespace). A folder called Snoozed anywhere else (`Work/Snoozed`) is
/// the user's own.
pub fn is_snoozed_name(remote_name: &str, delimiter: Option<&str>) -> bool {
    if remote_name.eq_ignore_ascii_case(SNOOZED_FOLDER_NAME) {
        return true;
    }
    // One character, as RFC 9051 §6.3.9 defines the hierarchy delimiter.
    let Some(d) = delimiter.filter(|d| d.chars().count() == 1) else {
        return false;
    };
    remote_name.split_once(d).is_some_and(|(parent, child)| {
        parent.eq_ignore_ascii_case("INBOX") && child.eq_ignore_ascii_case(SNOOZED_FOLDER_NAME)
    })
}

/// The account's Snoozed folder among `folders`: the top-level one if there is one, else the one
/// under `INBOX`.
pub fn snoozed(folders: &[Folder]) -> Option<&Folder> {
    folders
        .iter()
        .find(|f| {
            f.details
                .remote_name
                .eq_ignore_ascii_case(SNOOZED_FOLDER_NAME)
        })
        .or_else(|| folders.iter().find(|f| is_snoozed(f)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailcrane_store::{AccountId, FolderId, NewAccount, NewFolder, Security, Store};

    const NAMES: [(&str, Option<&str>, bool); 14] = [
        ("Snoozed", Some("/"), true),
        ("snoozed", None, true),
        ("SNOOZED", Some("."), true),
        ("INBOX.Snoozed", Some("."), true),
        ("INBOX/Snoozed", Some("/"), true),
        ("inbox.snoozed", Some("."), true),
        // Not Mailcrane's: deeper, another parent, the wrong delimiter, or no delimiter at all.
        ("Work/Snoozed", Some("/"), false),
        ("INBOX/Work/Snoozed", Some("/"), false),
        ("INBOX.Snoozed", Some("/"), false),
        ("INBOX.Snoozed", None, false),
        ("INBOXSnoozed", None, false),
        ("Snoozed2", Some("/"), false),
        ("INBOX", Some("/"), false),
        ("Snoozed.Old", Some("."), false),
    ];

    fn folder(id: i64, remote: &str, delimiter: Option<&str>, role: Option<FolderRole>) -> Folder {
        Folder {
            id: FolderId(id),
            details: NewFolder {
                account_id: AccountId(1),
                remote_name: remote.to_owned(),
                display_name: remote.to_owned(),
                delimiter: delimiter.map(str::to_owned),
                role,
                uidvalidity: None,
                uidnext: None,
                highestmodseq: None,
                is_subscribed: true,
                selectable: true,
                virtual_role: None,
            },
        }
    }

    #[test]
    fn snoozed_names() {
        for (name, delimiter, want) in NAMES {
            assert_eq!(
                is_snoozed_name(name, delimiter),
                want,
                "{name} {delimiter:?}"
            );
        }
    }

    /// The store's SQL (`snoozed_folder_sql!`) says the same as [`is_snoozed`] for every name. Each
    /// name gets its own account: some appear with several delimiters, and a name is unique per account.
    #[test]
    fn the_stores_sql_matches_the_same_folders() {
        let store = Store::open_in_memory().expect("store");
        for (i, (name, delimiter, is)) in NAMES.iter().enumerate() {
            let email = format!("a{i}@example.org");
            let account = store
                .insert_account(&NewAccount {
                    display_name: "A".into(),
                    email: email.clone(),
                    imap_host: "localhost".into(),
                    imap_port: 993,
                    imap_security: Security::Tls,
                    smtp_host: "localhost".into(),
                    smtp_port: 465,
                    smtp_security: Security::Tls,
                    username: email,
                })
                .expect("account");
            let mut f = folder(0, name, *delimiter, None);
            f.details.account_id = account;
            let id = store.upsert_folder(&f.details).expect("folder");
            let want = if *is { vec![id] } else { Vec::new() };
            assert_eq!(
                store.snoozed_folder_ids(account).expect("query"),
                want,
                "{name} {delimiter:?}"
            );
            assert_eq!(
                is_snoozed(&Folder {
                    id,
                    details: f.details
                }),
                *is,
                "{name} {delimiter:?}"
            );
        }
    }

    #[test]
    fn the_inbox_is_by_role_then_by_name() {
        let by_role = [
            folder(1, "INBOX", Some("/"), None),
            folder(2, "Posteingang", Some("/"), Some(FolderRole::Inbox)),
        ];
        assert_eq!(inbox(&by_role).map(|f| f.id), Some(FolderId(2)));
        let by_name = [
            folder(1, "Archive", Some("/"), None),
            folder(2, "inbox", Some("/"), None),
        ];
        assert_eq!(inbox(&by_name).map(|f| f.id), Some(FolderId(2)));
        assert!(inbox(&[folder(1, "Archive", None, None)]).is_none());
    }

    #[test]
    fn the_top_level_snoozed_folder_wins() {
        let both = [
            folder(1, "INBOX.Snoozed", Some("."), None),
            folder(2, "Snoozed", Some("."), None),
        ];
        assert_eq!(snoozed(&both).map(|f| f.id), Some(FolderId(2)));
        let nested = [
            folder(1, "Work.Snoozed", Some("."), None),
            folder(2, "INBOX.Snoozed", Some("."), None),
        ];
        assert_eq!(snoozed(&nested).map(|f| f.id), Some(FolderId(2)));
    }

    /// The bug behind #653: on a server that keeps personal folders under `INBOX.`, the Snoozed folder
    /// Mailcrane creates is `INBOX.Snoozed`, and the snooze code looked for `Snoozed` alone.
    #[test]
    fn snooze_finds_its_folder_under_inbox() {
        let store = Store::open_in_memory().expect("store");
        let account = store
            .insert_account(&NewAccount {
                display_name: "A".into(),
                email: "a@example.org".into(),
                imap_host: "localhost".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "localhost".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: "a@example.org".into(),
            })
            .expect("account");
        let mut f = folder(0, "INBOX.Snoozed", Some("."), None);
        f.details.account_id = account;
        let id = store.upsert_folder(&f.details).expect("folder");
        let found = crate::snooze::snoozed_folder(&store, account).expect("read");
        assert_eq!(found.map(|f| f.id), Some(id));
        assert!(crate::folder_admin::is_system_folder(&Folder {
            id,
            details: f.details
        }));
    }
}
