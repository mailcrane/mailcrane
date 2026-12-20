use super::*;
use mailcrane_store::FolderRole;

const ACCOUNT: AccountId = AccountId(1);

fn folder(id: i64, remote: &str, role: Option<FolderRole>) -> Folder {
    Folder {
        id: FolderId(id),
        details: NewFolder {
            account_id: ACCOUNT,
            remote_name: remote.into(),
            display_name: decode(remote),
            delimiter: Some("/".into()),
            role,
            uidvalidity: Some(1),
            uidnext: Some(1),
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        },
    }
}

/// INBOX, Sent, Trash, Projects, Projects/2026, Projects/2026/Q1, Notes,
/// Snoozed, and Gmail-style [Gmail]/Spam.
fn folders() -> Vec<Folder> {
    vec![
        folder(1, "INBOX", Some(FolderRole::Inbox)),
        folder(2, "Sent", Some(FolderRole::Sent)),
        folder(3, "Trash", Some(FolderRole::Trash)),
        folder(4, "Projects", None),
        folder(5, "Projects/2026", None),
        folder(6, "Projects/2026/Q1", None),
        folder(7, "Notes", None),
        folder(8, "Snoozed", None),
        folder(9, "[Gmail]", None),
        folder(10, "[Gmail]/Spam", Some(FolderRole::Spam)),
    ]
}

#[test]
fn names_are_checked() {
    assert_eq!(
        clean_folder_name("  Receipts ", Some('/')),
        Ok("Receipts".into())
    );
    assert_eq!(
        clean_folder_name("Café ☕", Some('/')),
        Ok("Café ☕".into())
    );
    for (name, want) in [
        ("", FolderNameError::Empty),
        ("   ", FolderNameError::Empty),
        ("a/b", FolderNameError::Delimiter('/')),
        ("50%", FolderNameError::BadCharacter),
        ("a*", FolderNameError::BadCharacter),
        ("a\tb", FolderNameError::BadCharacter),
        ("inbox", FolderNameError::Reserved),
        ("..", FolderNameError::Reserved),
    ] {
        assert_eq!(clean_folder_name(name, Some('/')), Err(want), "{name:?}");
    }
    assert_eq!(
        clean_folder_name(&"x".repeat(MAX_FOLDER_NAME_CHARS + 1), Some('/')),
        Err(FolderNameError::TooLong)
    );
    assert_eq!(
        clean_folder_name("a.b", Some('.')),
        Err(FolderNameError::Delimiter('.'))
    );
    assert_eq!(clean_folder_name("a/b", None), Ok("a/b".into()));
}

#[test]
fn names_cannot_hide_or_reverse_characters() {
    // #1399: from the Unicode tables (bidi controls; Cf and fillers;
    // separators and NBSP), not from the code under test.
    for name in [
        "\u{202E}XOBNI",
        "a\u{2066}b",
        "Rec\u{200E}eipts",
        "IN\u{200B}BOX",
        "a\u{FEFF}b",
        "a\u{AD}b",
        "a\u{3164}b",
        "Work\u{2028}Mail",
        "a\u{2029}b",
        "a\u{A0}b",
        "a\u{61C}b",
        "Receipts\u{200B}",
        "Rec\u{200C}eipts",
        "Rec\u{200D}eipts",
        "\u{200D}日本",
        "日本\u{200C}",
        "日\u{200C}\u{200C}本",
        "a\u{3000}b",
        // #1411: a joiner only between emoji or letters of one non-Latin
        // script, the rule the folder list shows by.
        "\u{E9}\u{200D}\u{E9}",
        "日\u{200D}\u{628}",
        "\u{1F469}\u{200D}a",
        "\u{1F469}\u{200D}\u{200D}\u{1F4BB}",
        "\u{1F469}\u{200D}",
        // #1498: variation selectors and other default-ignorables, except
        // VS16 after an emoji.
        "Tra\u{FE00}sh",
        "a\u{FE0F}",
        "Tra\u{E0100}sh",
        "Sp\u{180B}am",
        "Dr\u{FFF0}afts",
        "\u{FE0F}\u{2764}",
        // #1498 review: a Mongolian or ideographic variation selector, or
        // VS16, after a Latin letter is only a look-alike.
        "a\u{E0100}b",
        "a\u{180B}b",
        "paypa\u{FE0F}l",
        "\u{E0100}\u{845B}",
        "\u{180B}\u{182D}",
        "\u{182D}\u{180B}\u{180B}",
        "\u{845B}\u{E0100}\u{E0101}",
        "\u{845B}\u{180B}",
        "\u{182D}\u{E0100}",
    ] {
        assert_eq!(
            clean_folder_name(name, Some('/')),
            Err(FolderNameError::BadCharacter),
            "{name:?}"
        );
    }
    // Only invisible characters: refused one way or the other.
    assert!(clean_folder_name("\u{200B}", Some('/')).is_err());
    // Joiners and the ideographic space inside a non-ASCII word.
    for name in [
        "Café ☕",
        "עברית",
        "日本語",
        "مرحبا",
        "می\u{200C}خواهم",
        "👩\u{200D}💻 Work",
        "仕事\u{3000}メール",
        "日\u{200D}本",
        "\u{430}\u{200D}\u{431}",
        "\u{915}\u{94D}\u{200D}\u{937}",
        "\u{1F469}\u{1F3FD}\u{200D}\u{1F4BB}",
        "\u{2764}\u{FE0F}\u{200D}\u{1F525}",
        "\u{2764}\u{FE0F} Love",
        "1\u{FE0F}\u{20E3} First",
        "\u{2B50}\u{FE0F}\u{3000}仕事",
        "\u{2764}\u{FE0F}\u{200C}ی",
        // #1498 review: an ideographic variation sequence (葛 with the
        // Katsushika glyph, from the IVD) and a Mongolian free variation
        // selector after a letter change how that character is drawn.
        "\u{845B}\u{E0100}\u{98FE}",
        "\u{845B}\u{E0100}\u{3000}\u{98FE}",
        "\u{20B9F}\u{E0100}",
        // A CJK compatibility variation sequence (StandardizedVariants.txt).
        "\u{795E}\u{FE00}\u{793E}",
        "\u{182E}\u{1823}\u{1829}\u{182D}\u{180B}\u{1823}\u{182F}",
        "\u{1820}\u{180F} \u{1828}\u{180C}",
    ] {
        assert_eq!(
            clean_folder_name(name, Some('/')),
            Ok(name.into()),
            "{name:?}"
        );
    }
    assert_eq!(
        clean_folder_name("  Receipts ", Some('/')),
        Ok("Receipts".into())
    );
}

/// An identity named `name`, read the way an `Identity/get` response is
/// (mailcrane-jmap's name cleaning), and its cleaned name.
fn jmap_identity_name(name: &str) -> String {
    let args = serde_json::json!({
        "state": "s1",
        "list": [{"id": "id-1", "email": "ann@example.org", "name": name}],
    });
    mailcrane_jmap::parse_identity_list(&args)
        .ok()
        .and_then(|l| l.list.into_iter().next())
        .map(|i| i.name)
        .unwrap_or_else(|| "<identity dropped>".into())
}

/// `name` with every invisible character the folder rule doesn't keep
/// ([`joiner_in_word`]) taken out.
fn folder_rule_kept(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    chars
        .iter()
        .enumerate()
        .filter(|&(i, &c)| !mailcrane_mime::is_invisible(c) || joiner_in_word(&chars, i))
        .map(|(_, &c)| c)
        .collect()
}

/// #2506: an identity's name (mailcrane-jmap) and a typed folder name give
/// the same answer for the same string: the JMAP name keeps exactly the
/// joiners the folder rule keeps, and a folder name is accepted exactly when
/// the JMAP cleaning leaves it as it was. One shared rule
/// (`mailcrane_mime::joiner::joiner_in_word`), checked over a small table.
#[test]
fn identity_names_and_folder_names_keep_the_same_joiners() {
    for (name, kept) in [
        (
            "\u{645}\u{6CC}\u{200C}\u{62E}\u{648}\u{627}\u{647}\u{645}",
            true,
        ),
        ("Rec\u{200C}eipts", false),
        ("\u{200C}\u{645}", false),
        ("\u{645}\u{200C}", false),
        ("\u{645}\u{200C}a", false),
        ("\u{6CC}\u{200C}\u{200C}\u{6A9}", false),
        ("\u{1F469}\u{200D}\u{1F4BB}", true),
        ("\u{2764}\u{FE0F}\u{200C}\u{6CC}", true),
        ("Rec\u{200D}eipts", false),
        ("\u{915}\u{94D}\u{200D}\u{937}", true),
    ] {
        assert_eq!(jmap_identity_name(name), folder_rule_kept(name), "{name:?}");
        assert_eq!(jmap_identity_name(name) == name, kept, "{name:?}");
        assert_eq!(clean_folder_name(name, Some('/')).is_ok(), kept, "{name:?}");
    }
}

/// #2506: the shared rule has no bidi check of its own (the core's copy had
/// one) because every bidi control is invisible and none is a kept
/// selector, so a bidi control next to a non-joiner still breaks the word.
#[test]
fn every_bidi_control_is_invisible() {
    for c in ('\u{0}'..='\u{10FFFF}').filter(|&c| mailcrane_mime::is_bidi_control(c)) {
        assert!(mailcrane_mime::is_invisible(c), "{c:?}");
        let chars = ['\u{645}', c, '\u{200C}', '\u{6CC}'];
        assert!(
            !joiner_in_word(&chars, 1) && !joiner_in_word(&chars, 2),
            "{c:?}"
        );
    }
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(256))]
    /// #2506: the same over strings drawn from letters, joiners, selectors
    /// and emoji, ASCII and not.
    #[test]
    fn identity_and_folder_rules_agree(
        name in proptest::collection::vec(
            proptest::sample::select(vec![
                'a', 'B', '\u{645}', '\u{6CC}', '\u{62E}', '\u{915}', '\u{94D}',
                '\u{937}', '\u{65E5}', '\u{200C}', '\u{200D}', '\u{200B}',
                '\u{FE0F}', '\u{2764}', '\u{1F469}', '\u{1F4BB}', '\u{845B}',
                '\u{E0100}',
            ]),
            1..12,
        )
    ) {
        let name: String = name.into_iter().collect();
        let jmap = jmap_identity_name(&name);
        proptest::prop_assert_eq!(&jmap, &folder_rule_kept(&name));
        proptest::prop_assert_eq!(
            clean_folder_name(&name, Some('/')).is_ok(),
            jmap == name
        );
    }
}

#[test]
fn create_and_rename_refuse_a_reversed_name() {
    let all = folders();
    assert!(matches!(
        plan_create(&all, ACCOUNT, None, "\u{202E}XOBNI", None),
        Err(FolderAdminError::InvalidName(FolderNameError::BadCharacter))
    ));
    assert!(matches!(
        plan_rename(&all, FolderId(7), "\u{202E}XOBNI"),
        Err(FolderAdminError::InvalidName(FolderNameError::BadCharacter))
    ));
}

#[test]
fn create_at_the_top_and_under_a_folder() {
    let all = folders();
    let p = plan_create(&all, ACCOUNT, None, " Receipts ", None).expect("plan");
    assert_eq!(
        (p.remote_name.as_str(), p.delimiter),
        ("Receipts", Some('/'))
    );
    let p = plan_create(&all, ACCOUNT, Some(FolderId(5)), "Q2", None).expect("plan");
    assert_eq!(p.remote_name, "Projects/2026/Q2");
    // Non-ASCII names are sent in modified UTF-7 and stored decoded.
    let p = plan_create(&all, ACCOUNT, None, "Привет", None).expect("plan");
    assert_eq!(p.remote_name, mutf7::encode("Привет"));
    assert_eq!(p.display_name, "Привет");
}

#[test]
fn create_refuses_taken_names_and_unknown_parents() {
    let all = folders();
    assert!(matches!(
        plan_create(&all, ACCOUNT, None, "Notes", None),
        Err(FolderAdminError::AlreadyExists)
    ));
    assert!(matches!(
        plan_create(&all, ACCOUNT, Some(FolderId(4)), "2026", None),
        Err(FolderAdminError::AlreadyExists)
    ));
    assert!(matches!(
        plan_create(&all, ACCOUNT, Some(FolderId(99)), "X", None),
        Err(FolderAdminError::NotFound)
    ));
    assert!(matches!(
        plan_create(&all, ACCOUNT, None, "a/b", None),
        Err(FolderAdminError::InvalidName(FolderNameError::Delimiter(
            '/'
        )))
    ));
}

#[test]
fn a_server_without_hierarchy_only_allows_top_level_folders() {
    let mut flat = vec![
        folder(1, "INBOX", Some(FolderRole::Inbox)),
        folder(2, "Notes", None),
    ];
    for f in &mut flat {
        f.details.delimiter = None;
    }
    assert_eq!(
        plan_create(&flat, ACCOUNT, None, "a/b", None)
            .expect("plan")
            .remote_name,
        "a/b"
    );
    assert!(matches!(
        plan_create(&flat, ACCOUNT, Some(FolderId(2)), "X", None),
        Err(FolderAdminError::NoSubfolders)
    ));
    assert!(matches!(
        plan_move(&flat, FolderId(2), Some(FolderId(1))),
        Err(FolderAdminError::SystemFolder | FolderAdminError::NoSubfolders)
    ));
    // A local-only account with no delimiter yet gets the default.
    let local = vec![folder(1, "INBOX", Some(FolderRole::Inbox))];
    let mut local = local;
    local[0].details.delimiter = None;
    let p = plan_create(&local, ACCOUNT, Some(FolderId(1)), "Sub", Some('/')).expect("plan");
    assert_eq!(p.remote_name, "INBOX/Sub");
}

#[test]
fn standard_folders_and_folders_holding_them_are_protected() {
    let all = folders();
    for id in [1, 2, 3, 8, 9, 10] {
        let id = FolderId(id);
        assert!(
            matches!(
                plan_rename(&all, id, "X"),
                Err(FolderAdminError::SystemFolder)
            ),
            "{id:?}"
        );
        assert!(
            matches!(
                plan_move(&all, id, None),
                Err(FolderAdminError::SystemFolder)
            ),
            "{id:?}"
        );
        assert!(
            matches!(plan_delete(&all, id), Err(FolderAdminError::SystemFolder)),
            "{id:?}"
        );
    }
    assert!(can_change(&all, &all[3]));
    assert!(!can_change(&all, &all[8]));
}

#[test]
fn rename_takes_the_subfolders_along() {
    let all = folders();
    let p = plan_rename(&all, FolderId(4), "Work").expect("plan");
    assert_eq!(
        (p.old_remote.as_str(), p.new_remote.as_str()),
        ("Projects", "Work")
    );
    assert_eq!(
        p.rows,
        vec![
            (FolderId(4), "Work".into(), "Work".into()),
            (FolderId(5), "Work/2026".into(), "Work/2026".into()),
            (FolderId(6), "Work/2026/Q1".into(), "Work/2026/Q1".into()),
        ]
    );
    let p = plan_rename(&all, FolderId(6), "First quarter").expect("plan");
    assert_eq!(p.new_remote, "Projects/2026/First quarter");
    assert_eq!(p.rows.len(), 1);
    // The same name is a no-op, a sibling's name is refused.
    assert!(plan_rename(&all, FolderId(7), " Notes ")
        .expect("plan")
        .is_noop());
    assert!(matches!(
        plan_rename(&all, FolderId(7), "Projects"),
        Err(FolderAdminError::AlreadyExists)
    ));
    assert!(matches!(
        plan_rename(&all, FolderId(7), "inbox"),
        Err(FolderAdminError::InvalidName(_))
    ));
}

#[test]
fn move_keeps_the_name_and_refuses_cycles() {
    let all = folders();
    let p = plan_move(&all, FolderId(7), Some(FolderId(5))).expect("plan");
    assert_eq!(p.new_remote, "Projects/2026/Notes");
    let p = plan_move(&all, FolderId(5), None).expect("plan");
    assert_eq!(
        p.rows,
        vec![
            (FolderId(5), "2026".into(), "2026".into()),
            (FolderId(6), "2026/Q1".into(), "2026/Q1".into()),
        ]
    );
    assert!(plan_move(&all, FolderId(5), Some(FolderId(4)))
        .expect("plan")
        .is_noop());
    for target in [4, 5, 6] {
        assert!(matches!(
            plan_move(&all, FolderId(4), Some(FolderId(target))),
            Err(FolderAdminError::IntoItself)
        ));
    }
    // A sibling of the same name at the target is refused.
    let mut taken = all.clone();
    taken.push(folder(11, "Projects/Notes", None));
    assert!(matches!(
        plan_move(&taken, FolderId(7), Some(FolderId(4))),
        Err(FolderAdminError::AlreadyExists)
    ));
    // A folder can go under a standard folder (if the server allows it).
    assert_eq!(
        plan_move(&all, FolderId(7), Some(FolderId(1)))
            .expect("plan")
            .new_remote,
        "INBOX/Notes"
    );
}

#[test]
fn delete_needs_an_empty_folder() {
    let all = folders();
    assert!(matches!(
        plan_delete(&all, FolderId(4)),
        Err(FolderAdminError::HasSubfolders)
    ));
    assert!(matches!(
        plan_delete(&all, FolderId(5)),
        Err(FolderAdminError::HasSubfolders)
    ));
    assert_eq!(
        plan_delete(&all, FolderId(6)).expect("plan").id,
        FolderId(6)
    );
    assert!(matches!(
        plan_delete(&all, FolderId(99)),
        Err(FolderAdminError::NotFound)
    ));
}

#[test]
fn similar_names_are_not_subfolders() {
    // "Projects2" is not under "Projects".
    let mut all = folders();
    all.push(folder(11, "Projects2", None));
    let p = plan_rename(&all, FolderId(4), "Work").expect("plan");
    assert!(p.rows.iter().all(|(id, ..)| *id != FolderId(11)));
    assert!(plan_delete(&all, FolderId(11)).is_ok());
}

#[test]
fn saving_keeps_messages_and_sync_state() {
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_account(&mailcrane_store::NewAccount {
            display_name: "A".into(),
            email: "a@example.org".into(),
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            imap_security: mailcrane_store::Security::Tls,
            smtp_host: "smtp.example.org".into(),
            smtp_port: 465,
            smtp_security: mailcrane_store::Security::Tls,
            username: "a".into(),
        })
        .expect("account");
    let listed = store.list_folders(account).expect("list");
    let plan = plan_create(&listed, account, None, "Projects", Some('/')).expect("plan");
    let parent = save_created(&store, &plan).expect("save");
    let listed = store.list_folders(account).expect("list");
    let child = save_created(
        &store,
        &plan_create(&listed, account, Some(parent), "2026", Some('/')).expect("plan"),
    )
    .expect("save");
    store.reset_folder(child, 7, 42).expect("state");

    let listed = store.list_folders(account).expect("list");
    save_renamed(&store, &plan_rename(&listed, parent, "Work").expect("plan")).expect("rename");
    let moved = store.get_folder(child).expect("get").expect("folder");
    assert_eq!(moved.details.remote_name, "Work/2026");
    assert_eq!(moved.details.uidvalidity, Some(7));

    let listed = store.list_folders(account).expect("list");
    save_deleted(&store, &plan_delete(&listed, child).expect("plan")).expect("delete");
    assert!(store.get_folder(child).expect("get").is_none());
    assert!(store.get_folder(parent).expect("get").is_some());
}

mod imap {
    use super::*;
    use mailcrane_imap::{save_folders, ImapConfig, ImapSecurity, Secret};
    use mailcrane_testkit::FakeImap;
    use std::time::Duration;

    const USER: &str = "ann@example.org";
    const PASSWORD: &str = "app-password";

    async fn connect(imap: &FakeImap) -> Session {
        let mut config =
            ImapConfig::new("localhost", imap.addr().port(), ImapSecurity::ImplicitTls)
                .with_extra_root_cert(imap.root_cert_der().to_vec());
        config.command_timeout = Duration::from_millis(500);
        Session::connect(&config, USER, &Secret::new(PASSWORD))
            .await
            .expect("connects")
    }

    fn account(store: &Store) -> AccountId {
        store
            .insert_account(&mailcrane_store::NewAccount {
                display_name: "Ann".into(),
                email: USER.into(),
                imap_host: "localhost".into(),
                imap_port: 993,
                imap_security: mailcrane_store::Security::Tls,
                smtp_host: "localhost".into(),
                smtp_port: 465,
                smtp_security: mailcrane_store::Security::Tls,
                username: USER.into(),
            })
            .expect("account")
    }

    #[tokio::test]
    async fn create_rename_move_and_delete_on_the_server() {
        let imap = FakeImap::builder()
            .user(USER, PASSWORD)
            .folder("INBOX", Vec::new())
            .folder("Projects", Vec::new())
            .folder("Projects/2026", Vec::new())
            .folder("Notes", Vec::new())
            .start()
            .await
            .expect("fake imap starts");
        let store = Store::open_in_memory().expect("store");
        let account = account(&store);
        let mut session = connect(&imap).await;
        save_folders(
            &store,
            account,
            &session.list_folders().await.expect("list"),
        )
        .expect("save");
        let id = |store: &Store, remote: &str| {
            store
                .list_folders(account)
                .expect("list")
                .into_iter()
                .find(|f| f.details.remote_name == remote)
                .map(|f| f.id)
        };

        // Create.
        let listed = store.list_folders(account).expect("list");
        let plan =
            plan_create(&listed, account, id(&store, "Projects"), "Receipts", None).expect("plan");
        create_on_server(&mut session, &plan).await.expect("create");
        save_created(&store, &plan).expect("save");

        // Rename, with the subfolders.
        let listed = store.list_folders(account).expect("list");
        let projects = id(&store, "Projects").expect("projects");
        let plan = plan_rename(&listed, projects, "Work").expect("plan");
        rename_on_server(&mut session, &plan).await.expect("rename");
        save_renamed(&store, &plan).expect("save");

        // Move to the top.
        let listed = store.list_folders(account).expect("list");
        let receipts = id(&store, "Work/Receipts").expect("receipts");
        let plan = plan_move(&listed, receipts, None).expect("plan");
        rename_on_server(&mut session, &plan).await.expect("move");
        save_renamed(&store, &plan).expect("save");

        // Delete.
        let listed = store.list_folders(account).expect("list");
        let notes = plan_delete(&listed, id(&store, "Notes").expect("notes")).expect("plan");
        delete_on_server(&mut session, &notes)
            .await
            .expect("delete");
        save_deleted(&store, &notes).expect("save");

        let mut server = imap.mailbox().folder_names().await;
        server.sort();
        assert_eq!(server, ["INBOX", "Receipts", "Work", "Work/2026"]);
        let mut local: Vec<String> = store
            .list_folders(account)
            .expect("list")
            .into_iter()
            .map(|f| f.details.remote_name)
            .collect();
        local.sort();
        assert_eq!(local, server);
        // The renamed folder kept its row.
        assert_eq!(id(&store, "Work"), Some(projects));

        // A name taken on the server but not known locally is refused.
        imap.mailbox().create_folder("Archive2").await;
        let listed = store.list_folders(account).expect("list");
        let plan = plan_rename(&listed, receipts, "Archive2").expect("plan");
        assert!(matches!(
            rename_on_server(&mut session, &plan).await,
            Err(FolderAdminError::AlreadyExists)
        ));
        session.logout().await;
    }
}

#[test]
fn move_targets_leave_out_the_folder_its_subfolders_and_where_it_is() {
    let all = folders();
    let (top, under) = move_targets(&all, FolderId(5));
    assert!(top);
    // Not 4 (already there), 5 or 6 (itself, its subfolder).
    assert_eq!(under, [1, 2, 3, 7, 8, 9, 10].map(FolderId).to_vec());
    let (top, under) = move_targets(&all, FolderId(7));
    assert!(!top);
    assert!(under.contains(&FolderId(4)) && !under.contains(&FolderId(7)));
    // A standard folder can't move anywhere.
    assert_eq!(move_targets(&all, FolderId(1)), (false, Vec::new()));
}

/// Courier-style: every personal folder under `INBOX.`, `.` as delimiter.
fn namespaced() -> Vec<Folder> {
    let mut all = vec![
        folder(1, "INBOX", Some(FolderRole::Inbox)),
        folder(2, "INBOX.Sent", Some(FolderRole::Sent)),
        folder(3, "INBOX.Projects", None),
        folder(4, "INBOX.Projects.2026", None),
        folder(5, "INBOX.Notes", None),
    ];
    for f in &mut all {
        f.details.delimiter = Some(".".into());
    }
    all
}

const NS: Option<&str> = Some("INBOX.");

#[test]
fn top_level_create_goes_under_the_namespace() {
    let all = namespaced();
    let p = plan_create_in(&all, ACCOUNT, None, "Receipts", None, NS).expect("plan");
    assert_eq!(p.remote_name, "INBOX.Receipts");
    // Under a folder it's as before; without a namespace, as before.
    let p = plan_create_in(&all, ACCOUNT, Some(FolderId(3)), "Q1", None, NS).expect("plan");
    assert_eq!(p.remote_name, "INBOX.Projects.Q1");
    assert_eq!(
        plan_create(&all, ACCOUNT, None, "Receipts", None)
            .expect("plan")
            .remote_name,
        "Receipts"
    );
    assert!(matches!(
        plan_create_in(&all, ACCOUNT, None, "Notes", None, NS),
        Err(FolderAdminError::AlreadyExists)
    ));
    assert!(matches!(
        plan_create_in(&all, ACCOUNT, None, "a.b", None, NS),
        Err(FolderAdminError::InvalidName(FolderNameError::Delimiter(
            '.'
        )))
    ));
}

#[test]
fn moving_to_the_top_stays_in_the_namespace() {
    let all = namespaced();
    let p = plan_move_in(&all, FolderId(4), None, NS).expect("plan");
    assert_eq!(p.new_remote, "INBOX.2026");
    // Already at the top of the namespace.
    assert!(plan_move_in(&all, FolderId(3), None, NS)
        .expect("plan")
        .is_noop());
    // Renames keep their place.
    assert_eq!(
        plan_rename(&all, FolderId(3), "Work").expect("plan").rows,
        vec![
            (FolderId(3), "INBOX.Work".into(), "INBOX.Work".into()),
            (
                FolderId(4),
                "INBOX.Work.2026".into(),
                "INBOX.Work.2026".into()
            ),
        ]
    );
}

#[test]
fn the_namespace_folder_is_the_top_in_the_move_picker() {
    let all = namespaced();
    assert_eq!(namespace_root(&all, "INBOX."), Some(FolderId(1)));
    assert_eq!(namespace_root(&all, "Other/"), None);
    let (top, under) = move_targets_in(&all, FolderId(4), NS);
    assert!(top);
    assert!(
        !under.contains(&FolderId(1)),
        "INBOX is the top, not a target"
    );
    assert!(under.contains(&FolderId(5)));
    let (top, under) = move_targets_in(&all, FolderId(5), NS);
    assert!(!top, "already at the top");
    assert!(!under.contains(&FolderId(1)));
}

mod namespace_imap {
    use super::*;
    use mailcrane_imap::{save_folders, ImapConfig, ImapSecurity, Secret};
    use mailcrane_testkit::{FakeImap, Quirk};
    use std::time::Duration;

    const USER: &str = "ann@example.org";
    const PASSWORD: &str = "app-password";

    async fn connect(imap: &FakeImap) -> Session {
        let mut config =
            ImapConfig::new("localhost", imap.addr().port(), ImapSecurity::ImplicitTls)
                .with_extra_root_cert(imap.root_cert_der().to_vec());
        config.command_timeout = Duration::from_millis(500);
        Session::connect(&config, USER, &Secret::new(PASSWORD))
            .await
            .expect("connects")
    }

    #[tokio::test]
    async fn create_move_and_rename_under_an_inbox_namespace() {
        let imap = FakeImap::builder()
            .user(USER, PASSWORD)
            .namespace("INBOX.", '.')
            .folder("INBOX", Vec::new())
            .folder("INBOX.Projects", Vec::new())
            .folder("INBOX.Projects.2026", Vec::new())
            .start()
            .await
            .expect("fake imap starts");
        let store = Store::open_in_memory().expect("store");
        let account = store
            .insert_account(&mailcrane_store::NewAccount {
                display_name: "Ann".into(),
                email: USER.into(),
                imap_host: "localhost".into(),
                imap_port: 993,
                imap_security: mailcrane_store::Security::Tls,
                smtp_host: "localhost".into(),
                smtp_port: 465,
                smtp_security: mailcrane_store::Security::Tls,
                username: USER.into(),
            })
            .expect("account");
        let mut session = connect(&imap).await;
        let ns = session.personal_namespace().await.expect("namespace");
        assert_eq!(ns.as_deref(), Some("INBOX."));
        save_folders(
            &store,
            account,
            &session.list_folders().await.expect("list"),
        )
        .expect("save");
        let id = |remote: &str| {
            store
                .list_folders(account)
                .expect("list")
                .into_iter()
                .find(|f| f.details.remote_name == remote)
                .map(|f| f.id)
        };

        let listed = store.list_folders(account).expect("list");
        let plan =
            plan_create_in(&listed, account, None, "Receipts", None, ns.as_deref()).expect("plan");
        create_on_server(&mut session, &plan).await.expect("create");
        save_created(&store, &plan).expect("save");

        let listed = store.list_folders(account).expect("list");
        let year = id("INBOX.Projects.2026").expect("2026");
        let plan = plan_move_in(&listed, year, None, ns.as_deref()).expect("plan");
        rename_on_server(&mut session, &plan).await.expect("move");
        save_renamed(&store, &plan).expect("save");

        let listed = store.list_folders(account).expect("list");
        let plan =
            plan_rename(&listed, id("INBOX.Projects").expect("projects"), "Work").expect("plan");
        rename_on_server(&mut session, &plan).await.expect("rename");
        save_renamed(&store, &plan).expect("save");
        session.logout().await;

        let mut server = imap.mailbox().folder_names().await;
        server.sort();
        assert_eq!(
            server,
            ["INBOX", "INBOX.2026", "INBOX.Receipts", "INBOX.Work"]
        );
    }

    #[tokio::test]
    async fn servers_without_a_namespace_behave_as_before() {
        for builder in [
            // IMAP4rev2 without a personal namespace: NAMESPACE says NIL.
            FakeImap::builder(),
            // IMAP4rev1 without NAMESPACE: nothing is asked.
            FakeImap::builder().quirk(Quirk::NoMove),
        ] {
            let imap = builder
                .user(USER, PASSWORD)
                .folder("INBOX", Vec::new())
                .start()
                .await
                .expect("fake imap starts");
            let mut session = connect(&imap).await;
            assert_eq!(session.personal_namespace().await.expect("namespace"), None);
            session.logout().await;
        }
    }
}

#[test]
fn the_namespace_is_derived_from_the_folder_list() {
    assert_eq!(derive_namespace(&namespaced()).as_deref(), Some("INBOX."));
    // Folders outside INBOX: no namespace.
    assert_eq!(derive_namespace(&folders()), None);
    // A special-use folder outside INBOX: not a Courier-style account.
    let mut mixed = namespaced();
    let mut outside = folder(9, "Trash", Some(FolderRole::Trash));
    outside.details.delimiter = Some(".".into());
    mixed.push(outside);
    assert_eq!(derive_namespace(&mixed), None);
    // #1002: another namespace in the list (`user.bob.Shared`, RFC 2342 §5) doesn't count when
    // the special-use folders are all under INBOX.
    let mut shared = namespaced();
    let mut other = folder(10, "user.bob.Shared", None);
    other.details.delimiter = Some(".".into());
    shared.push(other);
    assert_eq!(derive_namespace(&shared).as_deref(), Some("INBOX."));
    // Without any special-use folder, every folder must still be under INBOX.
    let mut plain: Vec<Folder> = shared.clone();
    for f in &mut plain {
        if f.details.role == Some(FolderRole::Sent) {
            f.details.role = None;
        }
    }
    assert_eq!(derive_namespace(&plain), None);
    // Only the Inbox, or an Inbox without a delimiter: nothing to go by.
    assert_eq!(derive_namespace(&namespaced()[..1]), None);
    let mut flat = namespaced();
    flat[0].details.delimiter = None;
    assert_eq!(derive_namespace(&flat), None);
    assert_eq!(derive_namespace(&[]), None);
}

#[test]
fn a_virtual_folder_is_never_a_parent() {
    // #461: Gmail's Starred holds mail by flag, not subfolders: "Notes under
    // Starred" would ask Gmail for "[Gmail]/Starred/Notes".
    let mut list = folders();
    let mut starred = folder(11, "[Gmail]/Starred", None);
    starred.details.virtual_role = Some(mailcrane_store::VirtualRole::Starred);
    list.push(starred);
    let starred = FolderId(11);
    assert!(matches!(
        plan_create(&list, ACCOUNT, Some(starred), "Work", None),
        Err(FolderAdminError::NotAParent)
    ));
    assert!(matches!(
        plan_move(&list, FolderId(7), Some(starred)),
        Err(FolderAdminError::NotAParent)
    ));
    let (_, under) = move_targets(&list, FolderId(7));
    assert!(!under.contains(&starred), "not offered in the move picker");
    assert!(under.contains(&FolderId(4)), "ordinary folders still are");
}
