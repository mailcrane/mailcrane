//! Compose's recipient checks against a real database (#3020): the stored
//! settings and how many people a Reply all reaches.

#![cfg(test)]

use mailcrane_core::compose::recipient_check::*;
use mailcrane_store::{
    AccountId, Flags, IdentityChange, MessageId, NewAccount, NewFolder, NewMessageHeader, Security,
    Store, StoredIdentity,
};

fn store_with(email: &str) -> (Store, AccountId) {
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Ann".into(),
            email: email.into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: email.into(),
        })
        .expect("account");
    (store, account)
}

/// A message to `others` (and the account) in To and `cc` in Cc.
fn message(store: &Store, account: AccountId, to: &[String], cc: &[String]) -> MessageId {
    let folder = store
        .upsert_folder(&NewFolder {
            account_id: account,
            remote_name: "INBOX".into(),
            display_name: "INBOX".into(),
            delimiter: Some("/".into()),
            role: None,
            uidvalidity: Some(1),
            uidnext: Some(2),
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("folder");
    let json = |list: &[String]| {
        let items: Vec<String> = list
            .iter()
            .map(|e| format!("{{\"name\":null,\"email\":\"{e}\"}}"))
            .collect();
        format!("[{}]", items.join(","))
    };
    store
        .upsert_message_header(&NewMessageHeader {
            folder_id: folder,
            uid: 1,
            message_id_header: Some("m1@example.net".into()),
            in_reply_to: None,
            references_json: "[]".into(),
            thread_id: None,
            subject: "Plans".into(),
            from_name: None,
            from_addr: Some("bob@example.net".into()),
            to_json: json(to),
            cc_json: json(cc),
            date: 1_795_516_920,
            internal_date: 1_795_516_920,
            size: 100,
            flags: Flags::default(),
            keywords_json: "[]".into(),
            has_attachments: false,
            snippet: String::new(),
            attachment_names: None,
        })
        .expect("message")
}

fn raw(to: &[String], cc: &[String]) -> Vec<u8> {
    format!(
        "From: bob@example.net\r\nTo: {}\r\nCc: {}\r\nSubject: Plans\r\n\
         Message-ID: <m1@example.net>\r\n\r\nHi\r\n",
        to.join(", "),
        cc.join(", ")
    )
    .into_bytes()
}

fn people(n: usize, tag: &str) -> Vec<String> {
    (0..n).map(|i| format!("{tag}{i}@example.com")).collect()
}

#[test]
fn settings_start_from_the_defaults_and_save() {
    let (store, account) = store_with("ann@corp.example");
    let checks = recipient_checks(&store, account)
        .expect("read")
        .expect("account");
    assert_eq!(
        checks,
        RecipientChecks {
            own_domains: vec!["corp.example".into()],
            own_domains_default: true,
            outside_note: true,
            reply_all_threshold: DEFAULT_REPLY_ALL_THRESHOLD,
        }
    );

    let saved = set_own_domains(
        &store,
        account,
        Some(&["Corp.example".into(), "Bücher.example".into()]),
    )
    .expect("saved");
    assert_eq!(saved.own_domains, ["corp.example", "xn--bcher-kva.example"]);
    assert!(!saved.own_domains_default);
    assert_eq!(
        set_own_domains(&store, account, Some(&["no".into()])),
        Err(OwnDomainsError::NotADomain(0))
    );
    assert!(store.set_outside_note(account, false).expect("note"));
    assert!(store
        .set_reply_all_threshold(account, 0)
        .expect("threshold"));
    assert!(store.set_reply_all_threshold(account, 1001).is_err());

    let checks = recipient_checks(&store, account)
        .expect("read")
        .expect("account");
    assert!(!checks.outside_note);
    assert_eq!(checks.reply_all_threshold, 0);
    assert_eq!(
        checks.own_domains,
        ["corp.example", "xn--bcher-kva.example"]
    );

    // Back to the default.
    let back = set_own_domains(&store, account, None).expect("default");
    assert!(back.own_domains_default);
    assert_eq!(back.own_domains, ["corp.example"]);

    let missing = AccountId(account.0 + 1);
    assert!(recipient_checks(&store, missing).expect("read").is_none());
    assert!(!store.set_outside_note(missing, true).expect("no row"));
    assert_eq!(
        set_own_domains(&store, missing, None),
        Err(OwnDomainsError::NotFound)
    );
}

#[test]
fn a_free_mail_account_has_no_default_domains() {
    let (store, account) = store_with("ann@gmail.com");
    let checks = recipient_checks(&store, account)
        .expect("read")
        .expect("account");
    assert!(checks.own_domains.is_empty() && checks.own_domains_default);
}

/// The sender, the other To and the Cc, less the account: 9 others ask at
/// no threshold of 10, 10 others do; the count is the same before and after
/// the body is downloaded.
#[test]
fn reply_all_reach_counts_everyone_but_the_account() {
    for (others, asks) in [(9, false), (10, true)] {
        let (store, account) = store_with("ann@corp.example");
        // The sender is one; the rest split over To and Cc, with the
        // account and a repeat of the sender in other case.
        let mut to = people(others / 2, "t");
        to.push("Ann@Corp.Example".into());
        let mut cc = people(others - 1 - others / 2, "c");
        cc.push("BOB@example.net".into());
        let id = message(&store, account, &to, &cc);

        let before = reply_all_reach(&store, id).expect("header count");
        assert_eq!(before, others, "before the body");
        store.store_body(id, &raw(&to, &cc), 0).expect("body");
        let after = reply_all_reach(&store, id).expect("draft count");
        assert_eq!(after, others, "from the draft");
        assert_eq!(
            needs_reply_all_confirm(after, DEFAULT_REPLY_ALL_THRESHOLD),
            asks
        );
        assert!(!needs_reply_all_confirm(after, 0));
        assert_eq!(
            reply_all_to_confirm(&store, id).expect("confirm"),
            asks.then_some(others)
        );
        assert!(store.set_reply_all_threshold(account, 0).expect("never"));
        assert_eq!(reply_all_to_confirm(&store, id).expect("confirm"), None);
    }
}

/// #3130 review: before the body is downloaded, the estimate leaves out the
/// account's JMAP identities too, a wildcard one included, as the draft does.
#[test]
fn the_header_estimate_leaves_out_the_identities() {
    let (store, account) = store_with("ann@corp.example");
    let identity = |id: &str, email: &str| StoredIdentity {
        identity_id: id.into(),
        name: "Ann".into(),
        email: email.into(),
        ..StoredIdentity::default()
    };
    assert!(store
        .apply_jmap_identities(
            account,
            &IdentityChange::Full(vec![
                identity("i1", "ann.alias@corp.example"),
                identity("i2", "*@ann.example"),
            ]),
            "s1",
        )
        .expect("identities"));
    let to = vec![
        "Ann.Alias@corp.example".to_owned(),
        "dan@example.net".to_owned(),
    ];
    let cc = vec!["sales@ann.example".to_owned(), "eve@example.net".to_owned()];
    let id = message(&store, account, &to, &cc);
    // The sender, Dan and Eve.
    assert_eq!(reply_all_reach(&store, id).expect("header count"), 3);
}

#[test]
fn reply_all_reach_of_a_missing_message_is_not_found() {
    let (store, _) = store_with("ann@corp.example");
    assert_eq!(
        reply_all_reach(&store, MessageId(42)),
        Err(mailcrane_core::compose::ReplyError::NotFound)
    );
    assert_eq!(
        reply_all_to_confirm(&store, MessageId(42)),
        Err(mailcrane_core::compose::ReplyError::NotFound)
    );
}

/// The most domains the core allows, each as long as DNS allows, save:
/// the store's size limit never refuses a list the core accepts (#3020 review).
#[test]
fn the_longest_allowed_list_saves() {
    let (store, account) = store_with("ann@corp.example");
    let label = "a".repeat(63);
    let domains: Vec<String> = (0..MAX_OWN_DOMAINS)
        .map(|i| {
            format!(
                "{i:03}{}.{label}.{label}.{}.example",
                &label[3..],
                &label[..53]
            )
        })
        .collect();
    assert!(
        domains.iter().all(|d| d.len() == 253),
        "{}",
        domains[0].len()
    );
    let saved = set_own_domains(&store, account, Some(&domains)).expect("saved");
    assert_eq!(saved.own_domains.len(), MAX_OWN_DOMAINS);
}
