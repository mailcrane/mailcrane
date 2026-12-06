//! #1300: search finds the drafts saved on this device, matching words as
//! message search does.

use super::*;
use crate::search::parse_query;
use mailcrane_store::{
    DraftFields, DraftId, Flags, NewAccount, NewFolder, NewMessageHeader, Security, ServerCopy,
};

const NOW: i64 = 1_800_000_000;

struct Fixture {
    store: Store,
    ann: AccountId,
    ben: AccountId,
    drafts: FolderId,
}

fn account(store: &Store, name: &str, email: &str) -> AccountId {
    store
        .insert_account(&NewAccount {
            display_name: name.into(),
            email: email.into(),
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.org".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: email.into(),
        })
        .expect("account")
}

fn fixture() -> Fixture {
    let store = Store::open_in_memory().expect("store");
    let ann = account(&store, "Ann", "ann@example.org");
    let ben = account(&store, "Ben", "ben@example.com");
    let drafts = store
        .upsert_folder(&NewFolder {
            account_id: ann,
            remote_name: "Drafts".into(),
            display_name: "Drafts".into(),
            delimiter: Some("/".into()),
            role: Some(mailcrane_store::FolderRole::Drafts),
            uidvalidity: Some(1),
            uidnext: Some(100),
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("drafts");
    Fixture {
        store,
        ann,
        ben,
        drafts,
    }
}

fn fields(subject: &str, body: &str, to: &[&str]) -> DraftFields {
    DraftFields {
        to: to.iter().map(|t| (*t).to_owned()).collect(),
        subject: subject.into(),
        body: body.into(),
        ..Default::default()
    }
}

impl Fixture {
    /// A draft saved on this device and never uploaded, changed at `NOW + at`.
    fn draft(&self, account: AccountId, f: &DraftFields, at: i64) -> DraftId {
        let mid = format!(
            "{}.{at}@example.org",
            self.store.list_drafts(account).expect("list").len()
        );
        self.store
            .create_draft(account, f, &format!("{}-{mid}", account.0), NOW + at)
            .expect("draft")
    }

    /// A message in Drafts with `subject` and `body` indexed, at `uid`.
    fn message(&self, uid: u32, subject: &str, body: &str, to_json: &str) -> MessageId {
        let id = self
            .store
            .upsert_message_header(&NewMessageHeader {
                folder_id: self.drafts,
                uid,
                message_id_header: Some(format!("m{uid}@example.org")),
                in_reply_to: None,
                references_json: "[]".into(),
                thread_id: None,
                subject: subject.into(),
                from_name: Some("Ann".into()),
                from_addr: Some("ann@example.org".into()),
                to_json: to_json.into(),
                cc_json: "[]".into(),
                date: NOW,
                internal_date: NOW,
                size: 10,
                flags: Flags::default(),
                keywords_json: "[]".into(),
                has_attachments: false,
                snippet: String::new(),
                attachment_names: None,
            })
            .expect("message");
        assert!(self.store.index_body_text(id, body).expect("index"));
        id
    }

    fn found(&self, account: Option<AccountId>, query: &str, shown: &[MessageId]) -> Vec<DraftId> {
        search_drafts(&self.store, account, &parse_query(query), shown, 50)
            .expect("search")
            .iter()
            .map(|d| d.id)
            .collect()
    }
}

#[test]
fn drafts_match_words_phrases_prefixes_and_columns() {
    let f = fixture();
    let both = f.draft(
        f.ann,
        &fields(
            "Zebra",
            "meet at the café with the lion",
            &["bob@example.net"],
        ),
        1,
    );
    let zebra = f.draft(f.ann, &fields("Zebra crossing", "", &[]), 2);
    let other = f.draft(
        f.ann,
        &fields("Groceries", "milk, zebra cakes", &["carol@example.com"]),
        3,
    );
    let none: &[DraftId] = &[];
    let cases: &[(&str, &[DraftId])] = &[
        ("zebra", &[other, zebra, both]),
        ("Zeb", &[other, zebra, both]),
        ("\"zebra\"", &[other, zebra, both]),
        ("subject:zebra", &[zebra, both]),
        ("cafe", &[both]),
        ("café", &[both]),
        ("CAFÉ", &[both]),
        ("to:bob", &[both]),
        ("bob", &[both]),
        ("to:carol", &[other]),
        ("zebra lion", &[both]),
        ("lion zebra", &[both]),
        ("\"zebra lion\"", none),
        ("\"the lion\"", &[both]),
        ("crossing", &[zebra]),
        ("cross", &[zebra]),
        ("cros zebra", none),
        ("nothing-like-this", none),
    ];
    let mut wrong = Vec::new();
    for (query, want) in cases {
        let got = f.found(Some(f.ann), query, &[]);
        if got != *want {
            wrong.push(format!("{query}: got {got:?}, want {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The oracle the spec asks for: a message holding the same text is found by
/// message search for exactly the queries that find the draft.
#[test]
fn a_draft_matches_when_a_message_with_its_text_would() {
    let f = fixture();
    f.draft(
        f.ann,
        &fields(
            "Zebra",
            "meet at the café with the lion",
            &["bob@example.net"],
        ),
        1,
    );
    f.message(
        1,
        "Zebra",
        "meet at the café with the lion",
        r#"[{"name":"","email":"bob@example.net"}]"#,
    );
    let mut wrong = Vec::new();
    for query in [
        "cafe",
        "café",
        "Zeb",
        "\"zebra lion\"",
        "subject:zebra",
        "to:bob",
        "zebra lion",
        "lion zebra",
        "subject:lion",
        "to:zebra",
        "Ünïcödé",
        "日本",
    ] {
        let q = parse_query(query);
        let message = !local_search(&f.store, f.ann, None, &q, 50)
            .expect("messages")
            .is_empty();
        let draft = !f.found(Some(f.ann), query, &[]).is_empty();
        if message != draft {
            wrong.push(format!("{query}: message {message}, draft {draft}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn non_ascii_text_matches_as_in_messages() {
    let f = fixture();
    let d = f.draft(f.ann, &fields("Ünïcödé 日本", "", &[]), 1);
    let mut wrong = Vec::new();
    for query in ["unicode", "Ünïcödé", "日本"] {
        if f.found(Some(f.ann), query, &[]) != [d] {
            wrong.push(query);
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[test]
fn filters_a_draft_cannot_meet_find_no_drafts() {
    let f = fixture();
    f.draft(f.ann, &fields("Zebra", "zebra", &["bob@example.net"]), 1);
    let mut wrong = Vec::new();
    for query in [
        "in:inbox zebra",
        "in:Drafts",
        "is:unread zebra",
        "is:flagged zebra",
        "has:attachment zebra",
        "label:work zebra",
        "before:2099-01-01 zebra",
        "after:2000-01-01 zebra",
        "is:unread",
        "",
        "   ",
    ] {
        let got = f.found(Some(f.ann), query, &[]);
        if !got.is_empty() {
            wrong.push(format!("{query:?}: {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn fts_syntax_in_a_query_is_only_text() {
    let f = fixture();
    let near = f.draft(f.ann, &fields("NEAR plain OR text", "", &[]), 1);
    let mut wrong = Vec::new();
    for (query, want) in [
        ("\" OR body:*", None),
        ("NEAR(", Some(near)),
        ("NEAR(plain subject)", None),
        ("-", None),
        ("*", None),
        (":", None),
        ("\"", None),
        ("\"\" * - : ( )", None),
        ("plain OR", Some(near)),
        ("\"unbalanced", None),
        ("subject:*", None),
        ("body_text:plain", None),
        ("from_text:ann", None),
    ] {
        match search_drafts(&f.store, Some(f.ann), &parse_query(query), &[], 50) {
            Ok(found) => {
                let got: Vec<_> = found.iter().map(|d| d.id).collect();
                if got != want.into_iter().collect::<Vec<_>>() {
                    wrong.push(format!("{query}: got {got:?}, want {want:?}"));
                }
            }
            Err(e) => wrong.push(format!("{query}: {e}")),
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn account_scope_matches_message_search() {
    let f = fixture();
    let ann = f.draft(f.ann, &fields("Zebra", "", &[]), 1);
    let ben = f.draft(f.ben, &fields("Zebra", "", &[]), 2);
    let none: &[DraftId] = &[];
    let cases: &[(Option<AccountId>, &str, &[DraftId])] = &[
        (Some(f.ann), "zebra", &[ann]),
        (Some(f.ben), "zebra", &[ben]),
        (None, "zebra", &[ben, ann]),
        (None, "account:ben zebra", &[ben]),
        (None, "account:example.org zebra", &[ann]),
        (None, "account:EXAMPLE zebra", &[ben, ann]),
        (Some(f.ann), "account:ben zebra", none),
        (None, "account:% zebra", none),
        (None, "account:_ zebra", none),
    ];
    let mut wrong = Vec::new();
    for (account, query, want) in cases {
        let got = f.found(*account, query, &[]);
        if got != *want {
            wrong.push(format!("{account:?} {query}: got {got:?}, want {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_draft_already_shown_as_a_message_is_left_out() {
    let f = fixture();
    let copy = f.message(7, "Zebra", "", "[]");
    let elsewhere = f.message(8, "Zebra", "", "[]");
    let draft = f
        .store
        .import_draft(
            f.ann,
            &fields("Zebra", "", &[]),
            "m7@example.org",
            ServerCopy {
                folder: f.drafts,
                uid: 7,
            },
            false,
            NOW,
        )
        .expect("import");
    let local = f.draft(f.ann, &fields("Zebra", "", &[]), -1);
    let mut wrong = Vec::new();
    for (shown, want) in [
        (vec![], vec![draft, local]),
        (vec![elsewhere], vec![draft, local]),
        (vec![copy], vec![local]),
        (vec![elsewhere, copy], vec![local]),
    ] {
        let got = f.found(Some(f.ann), "zebra", &shown);
        if got != want {
            wrong.push(format!("{shown:?}: got {got:?}, want {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn at_most_fifty_drafts_newest_first() {
    let f = fixture();
    let ids: Vec<DraftId> = (0..60)
        .map(|i| f.draft(f.ann, &fields("Zebra", "", &[]), i))
        .collect();
    let newest: Vec<DraftId> = ids.iter().rev().take(50).copied().collect();
    let got = |limit| {
        search_drafts(&f.store, Some(f.ann), &parse_query("zebra"), &[], limit)
            .expect("search")
            .iter()
            .map(|d| d.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(got(500), newest);
    assert_eq!(got(3), newest[..3]);
    assert!(got(0).is_empty());
}

#[test]
fn drafts_with_empty_fields_are_found_by_what_they_hold() {
    let f = fixture();
    let no_subject = f.draft(f.ann, &fields("", "zebra", &[]), 1);
    let no_body = f.draft(f.ann, &fields("Zebra", "", &[]), 2);
    let only_to = f.draft(f.ann, &fields("", "", &["zebra@example.net"]), 3);
    let blank = f.draft(f.ann, &fields("", "", &[]), 4);
    let got = f.found(Some(f.ann), "zebra", &[]);
    assert_eq!(got, [only_to, no_body, no_subject]);
    assert!(!got.contains(&blank));
}

/// #1300 self-review: `in:` keeps a draft when it would keep a message in
/// its account's Drafts folder: by the role's keyword, or by part of that
/// folder's name (Ann's is "Drafts"; Ben has none, so only the keyword).
#[test]
fn in_drafts_keeps_the_drafts() {
    let f = fixture();
    let d = f.draft(f.ann, &fields("Zebra", "zebra", &[]), 1);
    let b = f.draft(f.ben, &fields("Zebra", "zebra", &[]), 2);
    let none: &[DraftId] = &[];
    let mut wrong = Vec::new();
    for (query, want) in [
        ("in:drafts zebra", &[b, d][..]),
        ("in:Drafts zebra", &[b, d]),
        ("in:draft zebra", &[b, d]),
        ("in:draf zebra", &[d]),
        ("in:RAFTS zebra", &[d]),
        ("in:inbox zebra", none),
        ("in:work zebra", none),
        ("in:% zebra", none),
        ("in:drafts", none),
    ] {
        let got = f.found(None, query, &[]);
        if got != want {
            wrong.push(format!("{query}: got {got:?}, want {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// #1300 self-review: a draft's file names and the identity it is sent from
/// are searched, as a message's attachment names and sender are.
#[test]
fn file_names_and_the_identity_address_are_searched() {
    let f = fixture();
    let mut with_file = fields("Zebra", "", &[]);
    with_file.attachments = vec![mailcrane_store::DraftAttachment {
        filename: "budget-2027.pdf".into(),
        mime_type: "application/pdf".into(),
        bytes: b"%PDF".to_vec(),
    }];
    let file = f.draft(f.ann, &with_file, 1);
    let mut as_sales = fields("Zebra", "", &[]);
    as_sales.identity_email = Some("sales@shop.example.org".into());
    let sales = f.draft(f.ann, &as_sales, 2);
    let plain = f.draft(f.ann, &fields("Zebra", "", &[]), 3);
    let none: &[DraftId] = &[];
    let mut wrong = Vec::new();
    for (query, want) in [
        ("budget", &[file][..]),
        ("budget-2027.pdf", &[file]),
        ("sales", &[sales]),
        ("shop", &[sales]),
        ("ann zebra", &[plain, sales, file]),
        ("subject:budget", none),
        // #1740 review: `from:` reads what a plain word finds there, the
        // account's name and the address the draft is sent from.
        ("from:sales", &[sales]),
        ("from:shop zebra", &[sales]),
        ("from:ann", &[plain, sales, file]),
        ("from:ann@example.org", &[plain, file]),
        ("from:bob", none),
        ("from:budget", none),
        // #1740 self-review: a `from:` with no letters narrows to nothing,
        // as it would if it were read, and doesn't widen the list.
        ("zebra from:@", none),
        ("zebra to:--", none),
        ("zebra subject:!", none),
        // `has:attachment` keeps a draft with files.
        ("has:attachment budget", &[file]),
        ("has:attachment zebra", &[file]),
    ] {
        let got = f.found(Some(f.ann), query, &[]);
        if got != want {
            wrong.push(format!("{query}: got {got:?}, want {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// #1740 self-review: a draft sent as a JMAP identity with a name of its
/// own is found by that name, the one it goes out with, as its sent copy is.
#[test]
fn from_reads_the_identitys_name_when_it_has_one() {
    use mailcrane_store::{IdentityChange, StoredIdentity};
    let f = fixture();
    let identity = |id: &str, name: &str| StoredIdentity {
        identity_id: id.into(),
        name: name.into(),
        email: "sales@shop.example.org".into(),
        ..StoredIdentity::default()
    };
    f.store
        .apply_jmap_identities(
            f.ann,
            &IdentityChange::Full(vec![identity("i1", "Sales Team"), identity("i2", "")]),
            "s1",
        )
        .expect("identities");
    let as_identity = |id: &str| {
        let mut d = fields("Zebra", "", &[]);
        d.identity_id = Some(id.into());
        d.identity_email = Some("sales@shop.example.org".into());
        d
    };
    let named = f.draft(f.ann, &as_identity("i1"), 1);
    let unnamed = f.draft(f.ann, &as_identity("i2"), 2);
    let gone = f.draft(f.ann, &as_identity("i3"), 3);
    let none: &[DraftId] = &[];
    let mut wrong = Vec::new();
    for (query, want) in [
        ("from:team", &[named][..]),
        ("from:\"sales team\"", &[named]),
        // No name of its own: the account's, as sending falls back to it;
        // an identity no longer stored: the account's too.
        ("from:ann", &[gone, unnamed]),
        ("from:sales", &[gone, unnamed, named]),
        ("from:bob", none),
    ] {
        let got = f.found(Some(f.ann), query, &[]);
        if got != want {
            wrong.push(format!("{query}: got {got:?}, want {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// #1300 self-review: a draft uploaded without a known UID is still left
/// out when its copy (same `Message-ID`, same folder) is shown.
#[test]
fn a_shown_copy_with_no_known_uid_is_matched_by_message_id() {
    let f = fixture();
    let copy = f.message(9, "Zebra", "", "[]");
    let other = f.message(10, "Zebra", "", "[]");
    let draft = f
        .store
        .create_draft(f.ann, &fields("Zebra", "", &[]), "m9@example.org", NOW)
        .expect("draft");
    let version = f
        .store
        .get_draft(draft)
        .expect("get")
        .expect("draft")
        .version;
    f.store
        .draft_uploaded(draft, version, f.drafts, None)
        .expect("uploaded");
    let mut wrong = Vec::new();
    for (shown, want) in [
        (vec![], vec![draft]),
        (vec![other], vec![draft]),
        (vec![copy], vec![]),
    ] {
        let got = f.found(Some(f.ann), "zebra", &shown);
        if got != want {
            wrong.push(format!("{shown:?}: got {got:?}, want {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// #1300 self-review: a draft is left out when another copy of it is shown,
/// as message search keeps one copy of each message, wherever it is: a
/// shown message of the same account with the draft's `Message-ID`.
#[test]
fn a_shown_copy_in_another_folder_is_matched_by_message_id() {
    let f = fixture();
    let work = |account: AccountId, name: &str| {
        f.store
            .upsert_folder(&NewFolder {
                account_id: account,
                remote_name: name.into(),
                display_name: name.into(),
                delimiter: Some("/".into()),
                role: None,
                uidvalidity: Some(1),
                uidnext: Some(100),
                highestmodseq: None,
                is_subscribed: true,
                selectable: true,
                virtual_role: None,
            })
            .expect("folder")
    };
    let copy_in = |folder: FolderId, header: &str| {
        f.store
            .upsert_message_header(&NewMessageHeader {
                folder_id: folder,
                uid: 1,
                message_id_header: Some(header.into()),
                in_reply_to: None,
                references_json: "[]".into(),
                thread_id: None,
                subject: "Zebra".into(),
                from_name: None,
                from_addr: None,
                to_json: "[]".into(),
                cc_json: "[]".into(),
                date: NOW,
                internal_date: NOW,
                size: 10,
                flags: Flags::default(),
                keywords_json: "[]".into(),
                has_attachments: false,
                snippet: String::new(),
                attachment_names: None,
            })
            .expect("message")
    };
    let _in_drafts = f.message(7, "Zebra", "", "[]");
    let draft = f
        .store
        .import_draft(
            f.ann,
            &fields("Zebra", "", &[]),
            "m7@example.org",
            ServerCopy {
                folder: f.drafts,
                uid: 7,
            },
            false,
            NOW,
        )
        .expect("import");
    let labelled = copy_in(work(f.ann, "Work"), "m7@example.org");
    let unrelated = copy_in(work(f.ann, "Other"), "x@example.org");
    // Ben's message with the same Message-ID is another account's mail.
    let bens = copy_in(work(f.ben, "Work"), "m7@example.org");
    let mut wrong = Vec::new();
    for (shown, want) in [
        (vec![labelled], vec![]),
        (vec![unrelated], vec![draft]),
        (vec![bens], vec![draft]),
    ] {
        let got = f.found(Some(f.ann), "zebra", &shown);
        if got != want {
            wrong.push(format!("{shown:?}: got {got:?}, want {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
