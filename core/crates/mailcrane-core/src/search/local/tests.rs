use super::*;
use crate::search::parse_query;
use mailcrane_store::{Flags, FolderRole, NewAccount, NewFolder, NewMessageHeader, Security};

struct Fixture {
    store: Store,
    account: AccountId,
    inbox: FolderId,
}

fn fixture() -> Fixture {
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Me".into(),
            email: "me@example.org".into(),
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.org".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: "me".into(),
        })
        .expect("account");
    let folder = |name: &str| NewFolder {
        account_id: account,
        remote_name: name.into(),
        display_name: name.into(),
        delimiter: Some("/".into()),
        role: None,
        uidvalidity: Some(1),
        uidnext: Some(1),
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    };
    let inbox = store.upsert_folder(&folder("INBOX")).expect("inbox");
    store.upsert_folder(&folder("Work")).expect("work");
    Fixture {
        store,
        account,
        inbox,
    }
}

fn add(f: &Fixture, folder: FolderId, uid: u32, subject: &str, from: &str, date: i64) -> MessageId {
    f.store
        .upsert_message_header(&NewMessageHeader {
            folder_id: folder,
            uid,
            message_id_header: None,
            in_reply_to: None,
            references_json: "[]".into(),
            thread_id: None,
            subject: subject.into(),
            from_name: Some(from.split('@').next().unwrap_or("").into()),
            from_addr: Some(from.into()),
            to_json: r#"[{"name":"Bob","email":"bob@example.com"}]"#.into(),
            cc_json: "[]".into(),
            date,
            internal_date: date,
            size: 10,
            flags: Flags::default(),
            keywords_json: "[]".into(),
            has_attachments: false,
            snippet: String::new(),
            attachment_names: None,
        })
        .expect("message")
}

use mailcrane_store::MessageId;

fn subjects(f: &Fixture, query: &str) -> Vec<String> {
    local_search(&f.store, f.account, None, &parse_query(query), 100)
        .expect("search")
        .into_iter()
        .map(|m| m.details.subject)
        .collect()
}

#[test]
fn finds_by_words_prefix_people_and_body() {
    let f = fixture();
    let lunch = add(&f, f.inbox, 1, "Lunch plans", "ana@example.org", 300);
    add(&f, f.inbox, 2, "Quarterly report", "carol@example.net", 200);
    add(&f, f.inbox, 3, "Launch party", "dan@example.org", 100);
    f.store
        .index_body_text(lunch, "Shall we try the new Thai place?")
        .expect("indexed");
    assert_eq!(subjects(&f, "lunch"), ["Lunch plans"]);
    assert_eq!(
        subjects(&f, "lun"),
        ["Lunch plans"],
        "last word is a prefix"
    );
    assert_eq!(subjects(&f, "thai"), ["Lunch plans"], "body text");
    assert_eq!(subjects(&f, "from:carol"), ["Quarterly report"]);
    assert_eq!(subjects(&f, "to:bob").len(), 3);
    assert_eq!(subjects(&f, "subject:party"), ["Launch party"]);
    assert_eq!(subjects(&f, "\"report\""), ["Quarterly report"]);
    assert!(subjects(&f, "nothing-like-this").is_empty());
    assert!(subjects(&f, "").is_empty());
}

#[test]
fn diacritics_match_both_ways() {
    let f = fixture();
    add(&f, f.inbox, 1, "Note from Élodie", "x@example.org", 1);
    add(&f, f.inbox, 2, "Elodie again", "y@example.org", 2);
    assert_eq!(subjects(&f, "élodie").len(), 2);
    assert_eq!(subjects(&f, "elodie").len(), 2);
}

#[test]
fn fts_syntax_in_queries_is_only_text() {
    let f = fixture();
    add(&f, f.inbox, 1, "Plain subject", "x@example.org", 1);
    for query in [
        "\" OR body:*",
        "NEAR(",
        "NEAR(plain subject)",
        "-",
        "*",
        "plain OR",
        "\"unbalanced",
        "subject:*",
        "from_text:x",
        "a AND NOT b",
        "^plain",
        "plain\"",
        "{subject}: plain",
    ] {
        // Never an error; at most no results.
        let result = local_search(&f.store, f.account, None, &parse_query(query), 10);
        assert!(result.is_ok(), "{query}: {result:?}");
    }
    // Operators are words: as an operator "plain OR zz" would match "plain";
    // as words it needs "or" and a word starting "zz" too.
    assert!(subjects(&f, "plain OR zz").is_empty());
    assert_eq!(subjects(&f, "plain subject").len(), 1);
    assert_eq!(
        fts_expression(&parse_query("\" OR body:*")).as_deref(),
        // One quoted string (the unbalanced quote keeps its space): FTS5 sees no syntax.
        Some("\" OR body:*\" *")
    );
    assert_eq!(fts_expression(&parse_query("- * ^")), None);
}

#[test]
fn filters_narrow_results() {
    let f = fixture();
    let a = add(&f, f.inbox, 1, "Alpha", "x@example.org", 1_793_491_200);
    add(&f, f.inbox, 2, "Beta", "x@example.org", 1_790_000_000);
    let work = f
        .store
        .list_folders(f.account)
        .expect("folders")
        .into_iter()
        .find(|x| x.details.remote_name == "Work")
        .expect("work")
        .id;
    add(&f, work, 1, "Gamma", "x@example.org", 1_793_491_300);
    f.store
        .set_flags(
            a,
            Flags {
                flagged: true,
                ..Flags::default()
            },
        )
        .expect("flag");
    assert_eq!(subjects(&f, "is:flagged"), ["Alpha"]);
    assert_eq!(subjects(&f, "is:unread").len(), 3);
    assert_eq!(subjects(&f, "after:2026-11-01"), ["Gamma", "Alpha"]);
    assert_eq!(subjects(&f, "before:2026-11-01"), ["Beta"]);
    assert_eq!(subjects(&f, "in:work"), ["Gamma"]);
    assert!(subjects(&f, "has:attachment").is_empty());
    let only_inbox = local_search(
        &f.store,
        f.account,
        Some(f.inbox),
        &parse_query("example"),
        10,
    )
    .expect("search");
    assert_eq!(only_inbox.len(), 2);
}

/// A folder of the fixture's account, named `name` on the server and here.
fn named_folder(f: &Fixture, name: &str) -> FolderId {
    f.store
        .upsert_folder(&mailcrane_store::NewFolder {
            account_id: f.account,
            remote_name: name.into(),
            display_name: name.into(),
            delimiter: Some("/".into()),
            role: None,
            uidvalidity: Some(1),
            uidnext: Some(1),
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("folder")
}

/// #1667: `in:` and `account:` are plain substring matches, as server
/// search's scope check (`FolderSyncer::in_scope`) is: `%`, `_` and `\` in
/// what was typed are letters, not LIKE wildcards or an escape.
#[test]
fn in_and_account_take_what_was_typed_literally() {
    let f = fixture();
    let percent = named_folder(&f, "Sale 50%");
    let underscore = named_folder(&f, "a_b");
    let other = named_folder(&f, "axb");
    let backslash = named_folder(&f, r"C:\Mail");
    add(&f, percent, 1, "Percent", "x@example.org", 4);
    add(&f, underscore, 1, "Underscore", "x@example.org", 3);
    add(&f, other, 1, "Other", "x@example.org", 2);
    add(&f, backslash, 1, "Backslash", "x@example.org", 1);

    let all = ["Percent", "Underscore", "Other", "Backslash"];
    // The account is "Me" <me@example.org>: neither has a % or "m" then "_".
    let cases: [(&str, &[&str]); 8] = [
        ("in:%", &["Percent"]),
        ("in:a_b", &["Underscore"]),
        (r"in:c:\mail", &["Backslash"]),
        (r"in:\", &["Backslash"]),
        (r"in:\_", &[]),
        ("account:%", &[]),
        ("account:m_", &[]),
        ("account:me@", &all),
    ];
    // Every case is checked before failing, so a failure lists them all.
    let wrong: Vec<String> = cases
        .iter()
        .filter_map(|(query, want)| {
            let got = subjects(&f, query);
            (got != *want).then(|| format!("{query}: got {got:?}, want {want:?}"))
        })
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// #2629: `account:` finds an account stored before #1775 as
/// `Ann \u{202E}moc` by the name the app shows, `Ann moc`, as server search's
/// `in_scope` does (its own test, `sync/search.rs`), and still by the stored
/// name and the address.
#[test]
fn account_finds_the_name_as_shown() {
    let f = fixture();
    f.store
        .set_account_display_name(f.account, "Ann \u{202E}moc")
        .expect("stored as an older build did");
    add(&f, f.inbox, 1, "Lunch", "ana@example.org", 300);
    for query in [
        "account:\"Ann moc\"",
        "account:\"Ann \u{202E}moc\"",
        "account:ann",
        "account:me@example.org",
    ] {
        assert_eq!(subjects(&f, query), ["Lunch"], "{query}");
    }
    assert!(subjects(&f, "account:Annmoc").is_empty());
    assert!(subjects(&f, "account:Bob").is_empty());
}

/// `cargo test -p mailcrane-core --release -- --ignored fifty_thousand`
#[test]
#[ignore = "timing test; run in release mode"]
fn fifty_thousand_messages_search_fast() {
    let f = fixture();
    for uid in 1..=50_000u32 {
        let subject = format!("Message {uid} about topic{}", uid % 500);
        add(
            &f,
            f.inbox,
            uid,
            &subject,
            "sender@example.org",
            i64::from(uid),
        );
    }
    let start = std::time::Instant::now();
    let found =
        local_search(&f.store, f.account, None, &parse_query("topic42"), 100).expect("search");
    let took = start.elapsed();
    assert_eq!(found.len(), 100);
    assert!(took.as_millis() < 200, "took {took:?}");
}

#[test]
fn every_account_is_searched_and_account_narrows_it() {
    let f = fixture();
    let other = f
        .store
        .insert_account(&NewAccount {
            display_name: "Ann Work".into(),
            email: "ann@example.net".into(),
            imap_host: "imap.example.net".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.net".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: "ann".into(),
        })
        .expect("account");
    let other_inbox = f
        .store
        .upsert_folder(&NewFolder {
            account_id: other,
            remote_name: "INBOX".into(),
            display_name: "INBOX".into(),
            delimiter: Some("/".into()),
            role: None,
            uidvalidity: Some(1),
            uidnext: Some(1),
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("inbox");
    add(&f, f.inbox, 1, "lunch at home", "a@example.com", 100);
    add(&f, other_inbox, 1, "lunch at work", "b@example.com", 200);
    let all = |query: &str| -> Vec<String> {
        local_search_all(&f.store, &parse_query(query), 100)
            .expect("search")
            .into_iter()
            .map(|m| m.details.subject)
            .collect()
    };
    assert_eq!(all("lunch"), ["lunch at work", "lunch at home"]);
    assert_eq!(all("lunch account:EXAMPLE.NET"), ["lunch at work"]);
    assert_eq!(all("lunch account:\"ann work\""), ["lunch at work"]);
    assert_eq!(all("account:me@example.org"), ["lunch at home"]);
    assert!(all("lunch account:nobody").is_empty());
    // One account's search stays in that account, and `account:` narrows it further.
    assert_eq!(subjects(&f, "lunch"), ["lunch at home"]);
    assert!(subjects(&f, "lunch account:example.net").is_empty());
}

/// A folder of `account` named `name` on the server, with `role`.
fn folder_with_role(
    store: &Store,
    account: AccountId,
    name: &str,
    role: Option<FolderRole>,
) -> FolderId {
    store
        .upsert_folder(&NewFolder {
            account_id: account,
            remote_name: name.into(),
            display_name: name.into(),
            delimiter: Some("/".into()),
            role,
            uidvalidity: Some(1),
            uidnext: Some(1),
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("folder")
}

/// #1404: `in:` finds a standard folder by the role the drawer names it by,
/// whatever the server calls it, and by its name as before. The oracle is the
/// folder each test message was stored in, with the role the fixture gave it.
#[test]
fn in_matches_folder_roles() {
    let f = fixture();
    let junk = folder_with_role(&f.store, f.account, "Junk", Some(FolderRole::Spam));
    let deleted = folder_with_role(
        &f.store,
        f.account,
        "Deleted Items",
        Some(FolderRole::Trash),
    );
    let all_mail = folder_with_role(
        &f.store,
        f.account,
        "[Gmail]/All Mail",
        Some(FolderRole::All),
    );
    let mine = folder_with_role(&f.store, f.account, "Spam reports", None);
    add(&f, f.inbox, 1, "in the inbox", "x@example.org", 100);
    add(&f, junk, 1, "in junk", "x@example.org", 200);
    add(&f, deleted, 1, "in the bin", "x@example.org", 300);
    add(&f, all_mail, 1, "in all mail", "x@example.org", 400);
    add(&f, mine, 1, "in my spam folder", "x@example.org", 500);
    let work = f
        .store
        .list_folders(f.account)
        .expect("folders")
        .into_iter()
        .find(|x| x.details.remote_name == "Work")
        .expect("work")
        .id;
    add(&f, work, 1, "at work", "x@example.org", 600);

    // By role, any case; a user folder named "Spam ..." matches by its name too.
    for query in ["in:spam", "in:Spam", "in:SPAM"] {
        assert_eq!(
            subjects(&f, query),
            ["in my spam folder", "in junk"],
            "{query}"
        );
    }
    assert_eq!(subjects(&f, "in:junk"), ["in junk"]);
    assert_eq!(subjects(&f, "in:trash"), ["in the bin"]);
    assert_eq!(subjects(&f, "in:bin"), ["in the bin"]);
    assert_eq!(subjects(&f, "in:all"), ["in all mail"]);
    assert_eq!(subjects(&f, "in:\"all mail\""), ["in all mail"]);
    assert!(subjects(&f, "in:archive").is_empty());
    // By name, unchanged: partial names too, and a role keyword never widens a partial one.
    assert_eq!(subjects(&f, "in:Work"), ["at work"]);
    assert_eq!(subjects(&f, "in:jun"), ["in junk"]);
    assert_eq!(subjects(&f, "in:sp"), ["in my spam folder"]);
    // With a folder-scoped search, both apply.
    let scoped = local_search(
        &f.store,
        f.account,
        Some(f.inbox),
        &parse_query("in:spam"),
        10,
    )
    .expect("search");
    assert!(scoped.is_empty());
}

/// #1404: an account with no spam folder finds nothing for `in:spam`, and a
/// search of every account finds each account's spam folder.
#[test]
fn in_spam_across_accounts() {
    let f = fixture();
    add(&f, f.inbox, 1, "nothing to see", "x@example.org", 100);
    assert!(subjects(&f, "in:spam").is_empty());
    let other = f
        .store
        .insert_account(&NewAccount {
            display_name: "Ann".into(),
            email: "ann@example.net".into(),
            imap_host: "imap.example.net".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.net".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: "ann".into(),
        })
        .expect("account");
    let mine = folder_with_role(&f.store, f.account, "Junk E-mail", Some(FolderRole::Spam));
    let hers = folder_with_role(&f.store, other, "Bulk", Some(FolderRole::Spam));
    add(&f, mine, 1, "my spam", "x@example.org", 200);
    add(&f, hers, 1, "her spam", "x@example.org", 300);
    let all: Vec<String> = local_search_all(&f.store, &parse_query("in:spam"), 100)
        .expect("search")
        .into_iter()
        .map(|m| m.details.subject)
        .collect();
    assert_eq!(all, ["her spam", "my spam"]);
}

/// #262: `label:` finds a colour set on the server (any case) or kept on
/// this device, and nothing else; several labels must all be there.
#[test]
fn label_finds_colours_on_the_server_or_kept_here() {
    use mailcrane_store::{ColourLabel, OpMessage};
    let f = fixture();
    let with_keywords = |uid: u32, subject: &str, keywords: &str, date: i64| {
        f.store
            .upsert_message_header(&NewMessageHeader {
                folder_id: f.inbox,
                uid,
                message_id_header: None,
                in_reply_to: None,
                references_json: "[]".into(),
                thread_id: None,
                subject: subject.into(),
                from_name: Some("x".into()),
                from_addr: Some("x@example.org".into()),
                to_json: "[]".into(),
                cc_json: "[]".into(),
                date,
                internal_date: date,
                size: 10,
                flags: Flags::default(),
                keywords_json: keywords.into(),
                has_attachments: false,
                snippet: String::new(),
                attachment_names: None,
            })
            .expect("message")
    };
    with_keywords(
        1,
        "Server",
        r#"["$Label2","$label5","$Junk"]"#,
        1_793_491_200,
    );
    let kept_here = add(&f, f.inbox, 2, "Kept", "x@example.org", 1_793_491_100);
    add(&f, f.inbox, 3, "Plain", "x@example.org", 1_793_491_000);
    with_keywords(4, "Broken", "not json [", 1_793_490_900);
    // Valid JSON but not a list: no keywords, as for the row's dots.
    with_keywords(5, "Bare", r#""$label2""#, 1_793_490_800);
    f.store
        .set_local_colour(
            f.inbox,
            &[OpMessage {
                message_id: kept_here,
                uid: 2,
            }],
            ColourLabel::Work,
            true,
        )
        .expect("kept");
    assert_eq!(subjects(&f, "label:work"), ["Server", "Kept"]);
    assert_eq!(subjects(&f, "label:work label:later"), ["Server"]);
    assert!(subjects(&f, "label:important").is_empty());
    // Not a colour: searched as a word, so nothing here.
    assert!(subjects(&f, "label:pony").is_empty());
}

mod label_matches_the_dots {
    //! #1059's oracle: the `label:` search (SQL) matches a message exactly when its row's dots
    //! (`flags::colour_flags`) show that colour, for any stored keyword list: escapes,
    //! duplicates, odd case, 300 elements, and a malformed tail past element 256.
    use super::*;
    use crate::flags::colour_flags;
    use mailcrane_store::{ColourLabel, SearchFilter};
    use proptest::prelude::*;

    /// One element of a keyword list, as raw JSON.
    fn element() -> impl Strategy<Value = String> {
        prop_oneof![
            (1u8..=5, any::<bool>()).prop_map(|(n, upper)| if upper {
                format!("\"$LABEL{n}\"")
            } else {
                format!("\"$label{n}\"")
            }),
            // Escaped spellings of a label: never a label to the dots.
            (1u8..=5).prop_map(|n| format!("\"\\u0024label{n}\"")),
            (1u8..=5).prop_map(|n| format!("\"$label\\u003{n}\"")),
            Just("\"$label6\"".to_owned()),
            Just("\"\\\\Seen\"".to_owned()),
            "[a-z$]{0,8}".prop_map(|s| format!("\"{s}\"")),
            Just("1".to_owned()),
            Just("null".to_owned()),
            Just("{\"a\": [\"]\"]}".to_owned()),
        ]
    }

    /// A keyword list: up to 300 elements, sometimes with a malformed tail.
    fn list() -> impl Strategy<Value = String> {
        (proptest::collection::vec(element(), 0..300), 0u8..4).prop_map(|(elements, tail)| {
            let body = elements.join(",");
            match tail {
                0 => format!("[{body}]"),
                1 => format!("[{body}, oops"),
                2 => format!("[{body}"),
                _ => format!("[{body}] trailing"),
            }
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]
        #[test]
        fn sql_matches_iff_the_row_shows_the_colour(
            keywords in list(),
            local in proptest::collection::vec(0usize..5, 0..3),
        ) {
            let f = fixture();
            let id = f
                .store
                .upsert_message_header(&NewMessageHeader {
                    folder_id: f.inbox,
                    uid: 1,
                    message_id_header: None,
                    in_reply_to: None,
                    references_json: "[]".into(),
                    thread_id: None,
                    subject: "s".into(),
                    from_name: None,
                    from_addr: Some("x@example.org".into()),
                    to_json: "[]".into(),
                    cc_json: "[]".into(),
                    date: 1,
                    internal_date: 1,
                    size: 1,
                    flags: Flags::default(),
                    keywords_json: keywords.clone(),
                    has_attachments: false,
                    snippet: String::new(),
                    attachment_names: None,
                })
                .expect("message");
            // Kept on this device: written only by the app, so well-formed; a few labels.
            for i in &local {
                let label = ColourLabel::ALL[*i];
                f.store
                    .set_local_colour(f.inbox, &[mailcrane_store::OpMessage { message_id: id, uid: 1 }], label, true)
                    .expect("kept");
            }
            let row = f.store.get_message_header(id).expect("read").expect("row");
            let shown: Vec<ColourLabel> = ColourLabel::ALL
                .into_iter()
                .filter(|l| crate::flags::header_has(&row, *l))
                .collect();
            for label in ColourLabel::ALL {
                let found = f
                    .store
                    .search_messages(&SearchFilter {
                        account: None,
                        account_name: None,
                        folder: None,
                        folder_name: None,
                        folder_role: None,
                        fts: None,
                        unread: false,
                        flagged: false,
                        has_attachment: false,
                        labels: vec![label],
                        after: None,
                        before: None,
                        limit: 10,
                    })
                    .expect("search")
                    .len()
                    == 1;
                prop_assert_eq!(found, shown.contains(&label), "{:?} in {} / {:?}", label, keywords, local);
            }
        }
    }

    /// The malformed-past-256 case on its own: the dots read the first 256 elements and stop, and
    /// so does the search.
    #[test]
    fn a_malformed_tail_past_256_still_counts() {
        let mut elements: Vec<String> = vec!["\"$label3\"".into()];
        elements.extend((0..300).map(|i| format!("\"k{i}\"")));
        let keywords = format!("[{}, oops", elements.join(","));
        assert_eq!(colour_flags(&keywords), [ColourLabel::Personal]);
        assert_eq!(
            mailcrane_store::colour_mask(keywords.as_bytes()),
            mailcrane_store::colour_bit(ColourLabel::Personal)
        );
    }
}
