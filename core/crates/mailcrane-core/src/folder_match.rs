//! One definition each of "the account's Inbox" and "Mailcrane's Snoozed folder" (#653).
//!
//! Before, the Snoozed folder was matched three ways (the whole name, the last segment of any path,
//! and SQL on the whole name), so on a server that keeps personal folders under `INBOX.` the snooze
//! code couldn't find the `INBOX.Snoozed` it had just created. And "the Inbox by role, else by name"
//! was copied in four places. Everything uses these now; the store's SQL uses
//! `mailcrane_store`'s `snoozed_folder_sql!`, which a test keeps equal to [`snoozed`].
//!
//! The Snoozed folder is decided per account, never per folder (#940 review): at most one folder of
//! an account is it, so a second folder with a similar name is never taken for it.

use mailcrane_store::{Folder, FolderRole};

use crate::folder_admin::derive_namespace;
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

/// The account's Snoozed folder among `folders` (all of one account's): `Snoozed` (any case) at
/// the top if there is one; otherwise `INBOX<d>Snoozed`, but only on an account whose personal
/// folders all live under `INBOX<d>` (a Courier-style personal namespace, RFC 9051 §6.3.10, as
/// [`derive_namespace`] reads it from the folder list). On other servers (Dovecot's namespace is
/// `""`) an `INBOX/Snoozed` is the user's own folder, and a `Work/Snoozed` always is.
pub fn snoozed(folders: &[Folder]) -> Option<&Folder> {
    if let Some(top) = folders.iter().find(|f| {
        f.details
            .remote_name
            .eq_ignore_ascii_case(SNOOZED_FOLDER_NAME)
    }) {
        return Some(top);
    }
    let prefix = derive_namespace(folders)?;
    let name = format!("{prefix}{SNOOZED_FOLDER_NAME}");
    folders
        .iter()
        .find(|f| f.details.remote_name.eq_ignore_ascii_case(&name))
}

/// Whether `folder` is its account's Snoozed folder ([`snoozed`] of `folders`, by id).
pub fn is_snoozed(folders: &[Folder], folder: &Folder) -> bool {
    snoozed(folders).is_some_and(|s| s.id == folder.id)
}

/// The name to create the Snoozed folder as: under the personal namespace (`INBOX.Snoozed` on a
/// Courier-style server, which refuses a top-level `Snoozed`), else at the top. `namespace` is the
/// server's NAMESPACE answer when it gave one, else what the folder list suggests.
pub fn snoozed_name_for(namespace: Option<&str>) -> String {
    format!("{}{SNOOZED_FOLDER_NAME}", namespace.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailcrane_store::{AccountId, FolderId, NewAccount, NewFolder, Security, Store};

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

    /// An account as its folders (name, delimiter), and the Snoozed folder it has.
    type Account = (
        &'static [(&'static str, &'static str)],
        Option<&'static str>,
    );

    /// Accounts and the Snoozed folder each has.
    const ACCOUNTS: [Account; 12] = [
        // A top-level Snoozed.
        (&[("INBOX", "/"), ("Snoozed", "/")], Some("Snoozed")),
        (&[("INBOX", "/"), ("snoozed", "/")], Some("snoozed")),
        // Courier-style: everything under INBOX.
        (
            &[("INBOX", "."), ("INBOX.Sent", "."), ("INBOX.Snoozed", ".")],
            Some("INBOX.Snoozed"),
        ),
        (
            &[("INBOX", "."), ("INBOX.snoozed", ".")],
            Some("INBOX.snoozed"),
        ),
        // Both: only the top-level one is Mailcrane's.
        (
            &[("INBOX", "."), ("Snoozed", "."), ("INBOX.Snoozed", ".")],
            Some("Snoozed"),
        ),
        // Dovecot-style (namespace ""): INBOX/Snoozed is the user's.
        (
            &[("INBOX", "/"), ("INBOX/Snoozed", "/"), ("Work", "/")],
            None,
        ),
        // Elsewhere, or deeper: the user's.
        (&[("INBOX", "/"), ("Work/Snoozed", "/")], None),
        (&[("INBOX", "."), ("INBOX.Work.Snoozed", ".")], None),
        (&[("INBOX", "/")], None),
        // #1002: another namespace in the list (`user.bob.Shared`, RFC 2342 §5). The special-use
        // folders (Sent) are all under INBOX., so INBOX.Snoozed is Mailcrane's.
        (
            &[
                ("INBOX", "."),
                ("INBOX.Sent", "."),
                ("user.bob.Shared", "."),
                ("INBOX.Snoozed", "."),
            ],
            Some("INBOX.Snoozed"),
        ),
        // A special-use folder at the top: not Courier-style, so INBOX/Snoozed is the user's.
        (
            &[("INBOX", "/"), ("Sent", "/"), ("INBOX/Snoozed", "/")],
            None,
        ),
        // No special-use folder to go by: every folder must be under INBOX.
        (
            &[
                ("INBOX", "."),
                ("user.bob.Shared", "."),
                ("INBOX.Snoozed", "."),
            ],
            None,
        ),
    ];

    fn list(names: &[(&str, &str)]) -> Vec<Folder> {
        names
            .iter()
            .zip(1..)
            .map(|((n, d), id)| {
                // Special use by name, as a server would mark it (RFC 6154).
                let role = match n.rsplit(['.', '/']).next() {
                    Some("Sent") => Some(FolderRole::Sent),
                    Some("Trash") => Some(FolderRole::Trash),
                    _ => None,
                };
                folder(id, n, Some(d), role)
            })
            .collect()
    }

    #[test]
    fn the_snoozed_folder_of_each_account() {
        for (names, want) in ACCOUNTS {
            let folders = list(names);
            let got = snoozed(&folders).map(|f| f.details.remote_name.as_str());
            assert_eq!(got, want, "{names:?}");
            // Exactly that one folder counts.
            for f in &folders {
                let expected = Some(f.details.remote_name.as_str()) == want;
                assert_eq!(is_snoozed(&folders, f), expected, "{names:?}");
            }
        }
    }

    /// The store's SQL (`snoozed_folder_sql!`) picks the same folder as [`snoozed`] in every account.
    #[test]
    fn the_stores_sql_matches_the_same_folders() {
        let store = Store::open_in_memory().expect("store");
        for (i, (names, _)) in ACCOUNTS.iter().enumerate() {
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
            for f in list(names) {
                let mut details = f.details;
                details.account_id = account;
                store.upsert_folder(&details).expect("folder");
            }
            let stored = store.list_folders(account).expect("folders");
            let want: Vec<FolderId> = snoozed(&stored).map(|f| f.id).into_iter().collect();
            assert_eq!(
                store.snoozed_folder_ids(account).expect("query"),
                want,
                "{names:?}"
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
    fn the_name_to_create_follows_the_namespace() {
        assert_eq!(snoozed_name_for(None), "Snoozed");
        assert_eq!(snoozed_name_for(Some("")), "Snoozed");
        assert_eq!(snoozed_name_for(Some("INBOX.")), "INBOX.Snoozed");
    }

    /// The bug behind #653: on a server that keeps personal folders under `INBOX.`, the Snoozed
    /// folder Mailcrane creates is `INBOX.Snoozed`, and the snooze code looked for `Snoozed` alone.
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
        let mut id = None;
        for name in ["INBOX", "INBOX.Sent", "INBOX.Snoozed"] {
            let mut f = folder(0, name, Some("."), None);
            f.details.account_id = account;
            let got = store.upsert_folder(&f.details).expect("folder");
            if name == "INBOX.Snoozed" {
                id = Some(got);
            }
        }
        let found = crate::snooze::snoozed_folder(&store, account).expect("read");
        assert_eq!(found.map(|f| f.id), id);
        let folders = store.list_folders(account).expect("folders");
        let row = folders.iter().find(|f| Some(f.id) == id).expect("stored");
        assert!(crate::folder_admin::is_system_folder(&folders, row));
    }
}
