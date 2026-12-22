//! Recipient suggestions for the apps (M2-08). The apps merge in device
//! contacts themselves; those never reach the core.

use crate::actions::now;
use mailcrane_core::contacts;
use mailcrane_store::{AccountId, Store};

/// A suggested recipient from past correspondence.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ContactSuggestion {
    /// Lower-case address.
    pub email: String,
    /// Display name; empty when there is none, it shows nothing, or it claims
    /// another organisation's address than `email` (#2660).
    pub name: String,
    /// [`Self::email`] as the suggestion shows it: each control, bidi
    /// control or invisible character, such as a zero-width space, as a
    /// visible U+FFFD (`address_line`, #1696, #2561): a harvested address is
    /// the sender's, and must not look like a clean, different one.
    /// Picking the suggestion fills `email`, the stored address, unchanged.
    pub shown_email: String,
}

/// Why suggestions couldn't be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum ContactsFailure {
    /// The local database failed.
    #[error("storage failure")]
    Storage,
}

/// Up to `limit` (at most 50) people matching `prefix` (start of the name,
/// any word of it, or the start of the address; case and accents ignored),
/// best first, from `account_id`'s mail (`None`: every account's).
#[uniffi::export]
pub fn suggest_contacts(
    db_path: String,
    account_id: Option<i64>,
    prefix: String,
    limit: u32,
) -> Result<Vec<ContactSuggestion>, ContactsFailure> {
    let store = Store::open(&db_path).map_err(|_| ContactsFailure::Storage)?;
    let limit = usize::try_from(limit)
        .unwrap_or(contacts::MAX_SUGGESTIONS)
        .min(contacts::MAX_SUGGESTIONS);
    let query = contacts::fold(prefix.trim());
    // A name that isn't shown (it claims another organisation's address,
    // #2660 self-review) doesn't match either: typing "security@yourb" must
    // not offer the attacker's address with no name beside it, as if it
    // completed what was typed. They're dropped before the list is cut, so
    // they can't push real contacts out of it (#2666 review).
    let found = contacts::suggest_where(
        &store,
        account_id.map(AccountId),
        &prefix,
        limit,
        now(),
        |s| {
            // An address that claims a domain by itself is no contact to
            // offer (#2672): it would show as that organisation's.
            mailcrane_core::phishing::self_claim(&s.email).is_none()
                && (!crate::sender::shown_sender_name(&s.name, &s.email).is_empty()
                    || contacts::fold(&s.email).starts_with(&query))
        },
    )
    .map_err(|_| ContactsFailure::Storage)?;
    Ok(found
        .into_iter()
        .map(|s| ContactSuggestion {
            // As every address the app shows (#2561 self-review): a hidden
            // character is a visible U+FFFD, never dropped into a clean
            // look-alike of another address.
            shown_email: crate::messages::address_line(&s.email),
            // "" for a name that shows nothing (#2625) or that claims another
            // organisation's address than this one (#2660), so the address
            // shows alone, as in the message list.
            name: crate::sender::shown_sender_name(&s.name, &s.email),
            email: s.email,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_prefix_suggests_nothing_and_a_bad_path_fails() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("m.db").to_string_lossy().into_owned();
        assert_eq!(suggest_contacts(path, None, "  ".into(), 8), Ok(Vec::new()));
        let bad = dir.path().join("no").join("such").join("m.db");
        assert_eq!(
            suggest_contacts(bad.to_string_lossy().into_owned(), None, "a".into(), 8),
            Err(ContactsFailure::Storage)
        );
    }

    /// A database whose one account has received a message from each
    /// `(name, address)`.
    fn received_from(senders: &[(&str, &str)]) -> (tempfile::TempDir, String) {
        use mailcrane_store::{Flags, NewAccount, NewFolder, NewMessageHeader, Security};
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("m.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = store
            .insert_account(&NewAccount {
                display_name: "Alice".into(),
                email: "alice@example.org".into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 587,
                smtp_security: Security::Starttls,
                username: "alice@example.org".into(),
            })
            .expect("account");
        let folder = store
            .upsert_folder(&NewFolder {
                account_id: account,
                remote_name: "INBOX".into(),
                display_name: "Inbox".into(),
                delimiter: Some("/".into()),
                role: None,
                uidvalidity: None,
                uidnext: None,
                highestmodseq: None,
                is_subscribed: true,
                selectable: true,
                virtual_role: None,
            })
            .expect("folder");
        for (uid, (name, addr)) in (1..).zip(senders) {
            store
                .upsert_message_header(&NewMessageHeader {
                    folder_id: folder,
                    uid,
                    message_id_header: None,
                    in_reply_to: None,
                    references_json: "[]".into(),
                    thread_id: None,
                    subject: "Hello".into(),
                    from_name: Some((*name).into()),
                    from_addr: Some((*addr).into()),
                    to_json: "[]".into(),
                    cc_json: "[]".into(),
                    date: now(),
                    internal_date: now(),
                    size: 10,
                    flags: Flags::default(),
                    keywords_json: "[]".into(),
                    has_attachments: false,
                    snippet: String::new(),
                    attachment_names: None,
                })
                .expect("header");
        }
        (dir, path)
    }

    /// #2660: a sender-written name that claims another organisation's
    /// address is no name, so the suggestion shows the real address alone,
    /// as the message list does (#1466); ordinary names, and a name that is
    /// the sender's own address, still show.
    #[test]
    fn a_name_claiming_another_address_is_no_name() {
        for (name, addr, prefix, want) in [
            ("security@yourbank.example", "x@attacker.example", "x@", ""),
            ("SECURITY@YourBank.Example", "y@attacker.example", "y@", ""),
            (
                "security@b\u{fc}cher.example",
                "z@attacker.example",
                "z@",
                "",
            ),
            (
                "support at yourbank.example",
                "w@attacker.example",
                "sup",
                "support at yourbank.example",
            ),
            ("Alice Example", "alice@example.com", "ali", "Alice Example"),
            ("می\u{200c}خواهم", "m@example.com", "m@", "می\u{200c}خواهم"),
            (
                "\u{5e9}\u{5dc}\u{5d5}\u{5dd}",
                "s@example.com",
                "s@",
                "\u{5e9}\u{5dc}\u{5d5}\u{5dd}",
            ),
            (
                "own@example.net",
                "own@example.net",
                "own",
                "own@example.net",
            ),
        ] {
            let (_dir, path) = received_from(&[(name, addr)]);
            let found = suggest_contacts(path, None, prefix.into(), 8).expect("suggest");
            let [one] = found.as_slice() else {
                panic!("one suggestion for {name:?}: {found:?}");
            };
            assert_eq!(one.email, addr, "{name:?}");
            assert_eq!(one.name, want, "{name:?}");
        }
    }

    /// #2672: an address that claims a domain by itself is not offered; an
    /// ordinary one is.
    #[test]
    fn an_address_claiming_a_domain_by_itself_is_not_offered() {
        let (_dir, path) = received_from(&[
            ("Yourbank", "yourbank.example"),
            ("Your Bank", "security@yourbank.example@x"),
            ("Your Bank", "yourbank.example@"),
            // A hidden character after the last `@` (#2672 review).
            (
                "Your Bank",
                "security@yourbank.example@yourbank.example\u{AD}",
            ),
            ("", "yourbank@example.org"),
        ]);
        let emails: Vec<String> = suggest_contacts(path, None, "y".into(), 8)
            .expect("suggest")
            .into_iter()
            .map(|s| s.email)
            .collect();
        assert_eq!(emails, ["yourbank@example.org"]);
    }

    /// #2660 self-review: a name that isn't shown doesn't match either, so
    /// typing the address it claims offers nothing, while the real address
    /// and an ordinary name still match.
    #[test]
    fn a_name_that_is_not_shown_does_not_match() {
        let (_dir, path) = received_from(&[
            ("security@yourbank.example", "x@attacker.example"),
            ("Your Bank", "help@yourbank.example"),
        ]);
        let emails = |prefix: &str| -> Vec<String> {
            suggest_contacts(path.clone(), None, prefix.into(), 8)
                .expect("suggest")
                .into_iter()
                .map(|s| s.email)
                .collect()
        };
        assert!(emails("security@yourb").is_empty());
        assert!(emails("yourbank").is_empty());
        assert_eq!(emails("bank"), ["help@yourbank.example"]);
        assert_eq!(emails("x@att"), ["x@attacker.example"]);
        assert_eq!(emails("your"), ["help@yourbank.example"]);
    }

    /// #2666 review: more than 50 senders whose name isn't shown, each seen
    /// more often than the real contact, don't push it out of the list: they
    /// are dropped before it is cut.
    #[test]
    fn many_hidden_names_do_not_push_a_real_contact_out() {
        let fakes: Vec<String> = (0..60).map(|i| format!("x{i}@attacker.example")).collect();
        let mut senders: Vec<(&str, &str)> = Vec::new();
        for fake in &fakes {
            senders.push(("security@yourbank.example", fake));
            senders.push(("security@yourbank.example", fake));
        }
        senders.push(("Bank Security", "help@yourbank.example"));
        let (_dir, path) = received_from(&senders);
        let found = suggest_contacts(path, None, "secur".into(), 8).expect("suggest");
        let emails: Vec<String> = found.into_iter().map(|s| s.email).collect();
        assert_eq!(emails, ["help@yourbank.example"]);
    }
}
