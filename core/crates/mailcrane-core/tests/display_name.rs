//! Changing the sender name after setup (#1284): what new mail, the outbox
//! and Edit carry in From. No server: building is enough.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use mailcrane_core::account::display_name::{set_display_name, DisplayNameError};
use mailcrane_core::account::setup::{
    validate, Field, FieldError, FieldProblem, ManualAccountConfig, Security as SetupSecurity,
    ServerConfig,
};
use mailcrane_core::compose::{build_for_sending, ComposeDraft};
use mailcrane_core::drafts::compose_of_fields;
use mailcrane_core::outbox::{edit, enqueue};
use mailcrane_store::{AccountId, NewAccount, Security, Store};

const NOW: i64 = 1_800_000_000;

fn setup() -> (Store, AccountId) {
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Ann".into(),
            email: "ann@example.org".into(),
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.org".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: "ann@example.org".into(),
        })
        .expect("account");
    (store, account)
}

fn draft(account: AccountId) -> ComposeDraft {
    ComposeDraft {
        security: Default::default(),
        priority: Default::default(),
        request_read_receipt: false,
        keep_photo_details: false,
        account_id: account,
        to: vec!["Bob <bob@example.net>".into()],
        cc: vec![],
        bcc: vec![],
        subject: "Hi".into(),
        body_text: "Hi\n".into(),
        in_reply_to: None,
        references: vec![],
        attachments: Vec::new(),
        forward_attachments_of: None,
        forward_excluded: Vec::new(),
        rich: None,
        identity: None,
    }
}

/// From as (name, address), read back the way a receiving client does.
fn from(raw: &[u8]) -> Vec<(Option<String>, String)> {
    mailcrane_mime::parse_message(raw)
        .expect("parsed")
        .from
        .into_iter()
        .map(|a| (a.name, a.email))
        .collect()
}

fn from_of_new_mail(store: &Store, account: AccountId) -> Vec<(Option<String>, String)> {
    from(
        &build_for_sending(store, &draft(account))
            .expect("built")
            .raw,
    )
}

fn named(name: &str) -> Vec<(Option<String>, String)> {
    vec![(Some(name.into()), "ann@example.org".into())]
}

#[test]
fn new_mail_is_sent_with_the_new_name() {
    let (store, account) = setup();
    assert_eq!(from_of_new_mail(&store, account), named("Ann"));
    assert_eq!(
        set_display_name(&store, account, "  Ann Example "),
        Ok("Ann Example".into())
    );
    assert_eq!(from_of_new_mail(&store, account), named("Ann Example"));
}

#[test]
fn quoted_and_non_ascii_names_round_trip_through_from() {
    let (store, account) = setup();
    for name in [
        "Example, Ann",
        "Ann \"The Boss\" Example",
        "Zoë Ångström",
        "アン",
        "Ann (work)",
    ] {
        set_display_name(&store, account, name).expect("saved");
        assert_eq!(from_of_new_mail(&store, account), named(name), "{name}");
    }
}

#[test]
fn an_empty_name_sends_the_address_alone() {
    let (store, account) = setup();
    assert_eq!(set_display_name(&store, account, "   "), Ok(String::new()));
    assert_eq!(
        from_of_new_mail(&store, account),
        vec![(None, "ann@example.org".into())]
    );
}

/// The lead's decision on #1284: mail already in the outbox (scheduled,
/// or waiting for Undo send) was built, and maybe signed, when it was
/// queued, so it keeps that name. Edit rebuilds it with the new one.
#[test]
fn queued_mail_keeps_its_name_and_edit_takes_the_new_one() {
    let (store, account) = setup();
    let queued = enqueue(&store, &draft(account), NOW + 3_600, NOW).expect("queued");
    set_display_name(&store, account, "Ann Example").expect("renamed");

    let kept = store.get_outbox(queued).expect("read").expect("queued");
    assert_eq!(from(&kept.raw), named("Ann"));

    let reopened = edit(&store, queued, NOW).expect("edit");
    let reopened = store.get_draft(reopened).expect("read").expect("draft");
    let rebuilt = compose_of_fields(reopened.account_id, reopened.fields);
    assert_eq!(
        from(&build_for_sending(&store, &rebuilt).expect("built").raw),
        named("Ann Example")
    );
}

#[test]
fn a_refused_name_changes_nothing() {
    let (store, account) = setup();
    assert_eq!(
        set_display_name(&store, account, "Ann\r\nBcc: eve@example.net"),
        Err(DisplayNameError::InvalidCharacters)
    );
    assert_eq!(
        set_display_name(&store, account, &"a".repeat(257)),
        Err(DisplayNameError::TooLong)
    );
    assert_eq!(
        set_display_name(&store, AccountId(999), "Nobody"),
        Err(DisplayNameError::NoSuchAccount)
    );
    assert_eq!(from_of_new_mail(&store, account), named("Ann"));
    // 256 characters is the limit, and fits.
    let longest = "a".repeat(256);
    assert_eq!(
        set_display_name(&store, account, &longest),
        Ok(longest.clone())
    );
    assert_eq!(from_of_new_mail(&store, account), named(&longest));
}

// ---- bidi overrides in a sender name (#1775) ----------------------------

/// Setup's form with `name` as the sender name, everything else valid.
fn manual_config(name: &str) -> ManualAccountConfig {
    ManualAccountConfig {
        email: "ann@example.org".into(),
        display_name: name.into(),
        imap: ServerConfig {
            host: "imap.example.org".into(),
            port: 993,
            security: SetupSecurity::Tls,
        },
        smtp: ServerConfig {
            host: "smtp.example.org".into(),
            port: 465,
            security: SetupSecurity::Tls,
        },
        username: "ann@example.org".into(),
    }
}

fn refused_at_setup() -> Result<(), Vec<FieldError>> {
    Err(vec![FieldError {
        field: Field::DisplayName,
        problem: FieldProblem::InvalidCharacters,
    }])
}

/// An override, embedding or isolate makes From read differently in every
/// recipient's client (`moc.knab` shown as `bank.com`): both places that
/// take a sender name refuse it, and Your name saves nothing.
#[test]
fn bidi_overrides_are_refused_at_setup_and_in_your_name() {
    let (store, account) = setup();
    for bad in [
        "Bob \u{202E}evilcorp",
        "\u{2067}x\u{2069}",
        // The override alone is refused, not trimmed into an empty name.
        " \u{202E} ",
        "\u{202A}a",
        "a\u{202B}",
        "a\u{202C}",
        "\u{202D}a",
        "\u{2066}a",
        "\u{2068}a",
    ] {
        assert_eq!(validate(&manual_config(bad)), refused_at_setup(), "{bad:?}");
        assert_eq!(
            set_display_name(&store, account, bad),
            Err(DisplayNameError::InvalidCharacters),
            "{bad:?}"
        );
        assert_eq!(from_of_new_mail(&store, account), named("Ann"), "{bad:?}");
    }
}

/// JMAP setup takes a sender name too, and checks it the same way. The
/// form is refused before any server is contacted.
#[tokio::test]
async fn jmap_setup_checks_the_name_the_same_way() {
    use mailcrane_core::account::jmap::{check_jmap_account, JmapAccountConfig, JmapSetupOptions};
    use mailcrane_core::account::setup::AddAccountError;
    use mailcrane_core::secrets::Secret;
    let config = |name: &str| JmapAccountConfig {
        email: "ann@example.org".into(),
        display_name: name.into(),
        server: "example.invalid".into(),
        username: "ann@example.org".into(),
    };
    let password = Secret::new(b"s3cret-value".to_vec());
    for bad in ["Bob \u{202E}evilcorp", "\u{2067}x\u{2069}", "Ann\r\nBcc: x"] {
        let got = check_jmap_account(&config(bad), &password, &JmapSetupOptions::default()).await;
        assert_eq!(
            got,
            Err(AddAccountError::Invalid(vec![FieldError {
                field: Field::DisplayName,
                problem: FieldProblem::InvalidCharacters,
            }])),
            "{bad:?}"
        );
    }
}

/// Real names in Hebrew and Arabic use the marks, and LRM can't make a
/// name read right to left: both places accept them, and From keeps them.
/// RLM and ALM pass in a name that has a right-to-left letter (#1775, lead's
/// decision (a)).
#[test]
fn bidi_marks_pass_at_setup_and_in_your_name() {
    let (store, account) = setup();
    for good in [
        "\u{200F}\u{05D3}\u{05D5}\u{05D3}",
        "\u{0639}\u{0644}\u{064A}\u{061C} Ali",
        "Dana \u{05D3}\u{05E0}\u{05D4}\u{200F}",
        "Ann\u{200E}",
    ] {
        assert_eq!(validate(&manual_config(good)), Ok(()), "{good:?}");
        assert_eq!(
            set_display_name(&store, account, good),
            Ok(good.to_owned()),
            "{good:?}"
        );
        assert_eq!(from_of_new_mail(&store, account), named(good), "{good:?}");
    }
}

/// A name stored before #1775 may hold an override: it still sends, with
/// the overrides removed and every other character, LRM included, kept.
/// (RLM in a Latin name goes too: see
/// `a_stored_right_to_left_mark_reaches_from_only_in_a_right_to_left_name`.)
#[test]
fn a_stored_override_never_reaches_from() {
    let (store, account) = setup();
    store
        .set_account_display_name(account, "Bob \u{202E}evil\u{2067}corp\u{2069} \u{200E}x")
        .expect("stored");
    assert_eq!(
        from_of_new_mail(&store, account),
        named("Bob evilcorp \u{200E}x")
    );
}

/// Typing a new password checks the login only: a name stored before #1775
/// with an override doesn't stop it. The server is unreachable here, so
/// getting that far is the proof the form check let it through.
#[tokio::test]
async fn a_stored_override_doesnt_block_a_new_password() {
    use mailcrane_core::account::setup::{AddAccountError, SetupOptions};
    use mailcrane_core::account::stored::update_password;
    use mailcrane_core::secrets::Secret;
    use mailcrane_testkit::MemorySecretStore;
    let store = Store::open_in_memory().expect("store");
    let new = |a: &str| NewAccount {
        display_name: "Bob \u{202E}evilcorp".into(),
        email: format!("{a}@example.org"),
        imap_host: "imap.example.invalid".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.invalid".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: format!("{a}@example.org"),
    };
    let imap = store.insert_account(&new("bob")).expect("imap");
    let jmap = store
        .insert_jmap_account(&new("ann"), "https://jmap.example.invalid/session")
        .expect("jmap");
    let options = SetupOptions {
        timeout: std::time::Duration::from_secs(5),
        extra_root_certs: Vec::new(),
    };
    for account in [imap, jmap] {
        let got = update_password(
            &store,
            &MemorySecretStore::new(),
            account,
            &Secret::new(b"s3cret-value".to_vec()),
            &options,
        )
        .await;
        // It gets past the form's checks to the servers, which don't exist
        // here; how that fails depends on the resolver, so only the form's
        // refusal is ruled out.
        assert!(!matches!(got, Err(AddAccountError::Invalid(_))), "{got:?}");
    }
}

/// #1775 self-review: changing the servers checks them with the stored
/// login, not the stored name, so a name saved with an override before the
/// setup check doesn't refuse the move.
#[test]
fn a_stored_override_doesnt_block_a_server_change() {
    use mailcrane_core::account::stored::plan_server_move;
    use mailcrane_core::secrets::Secret;
    use mailcrane_testkit::MemorySecretStore;
    let (store, account) = setup();
    store
        .set_account_display_name(account, "Bob \u{202E}evilcorp")
        .expect("old name");
    let server = |host: &str, port| ServerConfig {
        host: host.into(),
        port,
        security: SetupSecurity::Tls,
    };
    let planned = plan_server_move(
        &store,
        &MemorySecretStore::new(),
        account,
        server("imap.example.org", 994),
        server("smtp.example.org", 465),
        Some(&Secret::new(b"s3cret-value".to_vec())),
    );
    assert!(matches!(planned, Ok(Some(_))), "{:?}", planned.err());
}

/// A stored name that is nothing but an override sends the address alone.
#[test]
fn a_stored_name_of_only_an_override_sends_the_address_alone() {
    let (store, account) = setup();
    store
        .set_account_display_name(account, " \u{202E} ")
        .expect("stored");
    assert_eq!(
        from_of_new_mail(&store, account),
        vec![(None, "ann@example.org".into())]
    );
}

/// RLM and ALM are strong right-to-left characters: in a name with no
/// right-to-left letter they only make it read reordered (`\u{200F}com
/// \u{200F}.\u{200F}bank` shows as `bank.com` wherever direction comes from
/// the first strong character). Every place that takes a name refuses them
/// there, and Your name saves nothing (#1775 review, lead's decision (a)).
#[tokio::test]
async fn right_to_left_marks_are_refused_in_a_name_with_no_right_to_left_letter() {
    use mailcrane_core::account::setup::{check_oauth_account, AddAccountError, SetupOptions};
    use mailcrane_core::oauth::providers::google;
    let (store, account) = setup();
    for bad in [
        "\u{200F}com\u{200F}.\u{200F}bank",
        "Ann\u{061C}",
        "\u{200F}",
        "Ann \u{200E}\u{200F}",
        // An Arabic-Indic digit isn't a letter.
        "\u{0661}\u{200F}a",
        // A Samaritan combining mark is alphabetic but no letter.
        "\u{200F}com\u{200F}.\u{200F}bank\u{0816}",
    ] {
        assert_eq!(validate(&manual_config(bad)), refused_at_setup(), "{bad:?}");
        assert_eq!(
            set_display_name(&store, account, bad),
            Err(DisplayNameError::InvalidCharacters),
            "{bad:?}"
        );
        assert_eq!(from_of_new_mail(&store, account), named("Ann"), "{bad:?}");
        // OAuth setup checks the form before contacting any server.
        let got = check_oauth_account(
            &google::account_config("ann@gmail.com", bad),
            "token",
            &SetupOptions::default(),
        )
        .await;
        assert_eq!(
            got,
            Err(AddAccountError::Invalid(vec![FieldError {
                field: Field::DisplayName,
                problem: FieldProblem::InvalidCharacters,
            }])),
            "{bad:?}"
        );
    }
}

/// OAuth setup (Sign in with Google) takes a sender name too, and refuses
/// an override before any server is contacted (#1775 review).
#[tokio::test]
async fn oauth_setup_refuses_an_override_name() {
    use mailcrane_core::account::setup::{check_oauth_account, AddAccountError, SetupOptions};
    use mailcrane_core::oauth::providers::google;
    for bad in ["Bob \u{202E}evilcorp", "\u{2067}x\u{2069}"] {
        let got = check_oauth_account(
            &google::account_config("ann@gmail.com", bad),
            "token",
            &SetupOptions::default(),
        )
        .await;
        assert_eq!(
            got,
            Err(AddAccountError::Invalid(vec![FieldError {
                field: Field::DisplayName,
                problem: FieldProblem::InvalidCharacters,
            }])),
            "{bad:?}"
        );
    }
}

/// A name stored before #1775 with RLM or ALM and no right-to-left letter
/// sends with those marks removed; a right-to-left name keeps its mark.
#[test]
fn a_stored_right_to_left_mark_reaches_from_only_in_a_right_to_left_name() {
    let (store, account) = setup();
    store
        .set_account_display_name(account, "\u{200F}com\u{200F}.\u{200F}bank")
        .expect("stored");
    assert_eq!(from_of_new_mail(&store, account), named("com.bank"));
    store
        .set_account_display_name(account, "Ann\u{061C}\u{200E}")
        .expect("stored");
    assert_eq!(from_of_new_mail(&store, account), named("Ann\u{200E}"));
    let hebrew = "Dana \u{05D3}\u{05E0}\u{05D4}\u{200F}";
    store
        .set_account_display_name(account, hebrew)
        .expect("stored");
    assert_eq!(from_of_new_mail(&store, account), named(hebrew));
}

/// A name of only marks would show as a blank display name: Your name
/// stores it as no name, and a stored one sends the address alone (#1775
/// review).
#[test]
fn a_name_of_only_marks_counts_as_no_name() {
    let (store, account) = setup();
    assert_eq!(
        set_display_name(&store, account, " \u{200E} "),
        Ok(String::new())
    );
    assert_eq!(
        from_of_new_mail(&store, account),
        vec![(None, "ann@example.org".into())]
    );
    for stored in ["\u{200E}", " \u{200F} ", "\u{061C}\u{200E}"] {
        store
            .set_account_display_name(account, stored)
            .expect("stored");
        assert_eq!(
            from_of_new_mail(&store, account),
            vec![(None, "ann@example.org".into())],
            "{stored:?}"
        );
    }
}

/// JMAP saving checks the name again, as IMAP's does, rather than relying
/// on its caller (#1775 review).
#[test]
fn saving_a_jmap_account_refuses_an_override_name() {
    use mailcrane_core::account::jmap::{save_jmap_account, JmapAccountConfig};
    use mailcrane_core::account::setup::AddAccountError;
    use mailcrane_core::secrets::Secret;
    use mailcrane_testkit::MemorySecretStore;
    let store = Store::open_in_memory().expect("store");
    let secrets = MemorySecretStore::new();
    for bad in ["Bob \u{202E}evilcorp", "\u{200F}com\u{200F}.\u{200F}bank"] {
        let got = save_jmap_account(
            &store,
            &secrets,
            &JmapAccountConfig {
                email: "ann@example.org".into(),
                display_name: bad.into(),
                server: "jmap.example.org".into(),
                username: "ann@example.org".into(),
            },
            &mailcrane_core::account::jmap::CheckedJmap {
                session_url: "https://jmap.example.org/session".into(),
                signs_in_with_token: false,
            },
            &Secret::new(b"s3cret-value".to_vec()),
        );
        assert_eq!(
            got,
            Err(AddAccountError::Invalid(vec![FieldError {
                field: Field::DisplayName,
                problem: FieldProblem::InvalidCharacters,
            }])),
            "{bad:?}"
        );
    }
    assert!(store.list_accounts().expect("list").is_empty());
    assert!(secrets.keys().is_empty());
}

/// OAuth saving checks the name again, as IMAP's and JMAP's do, rather than
/// relying on its caller (#1775 review).
#[test]
fn saving_an_oauth_account_refuses_an_override_name() {
    use mailcrane_core::account::setup::{save_oauth_account, AddAccountError};
    let store = Store::open_in_memory().expect("store");
    for bad in ["Bob \u{202E}evilcorp", "\u{200F}com\u{200F}.\u{200F}bank"] {
        assert_eq!(
            save_oauth_account(&store, &manual_config(bad), "google"),
            Err(AddAccountError::Invalid(vec![FieldError {
                field: Field::DisplayName,
                problem: FieldProblem::InvalidCharacters,
            }])),
            "{bad:?}"
        );
    }
    assert!(store.list_accounts().expect("list").is_empty());
}

/// A name of only LRMs and spaces, or of characters that draw as nothing
/// (#2502), passes setup (RLM or ALM without a right-to-left letter is
/// refused before any save), but every way of adding an account stores it
/// as no name, so the account's title and From never show a blank name
/// (#1775 review).
#[test]
fn every_setup_stores_a_name_of_only_marks_as_no_name() {
    use mailcrane_core::account::jmap::{save_jmap_account, JmapAccountConfig};
    use mailcrane_core::account::setup::{save_account, save_oauth_account};
    use mailcrane_core::secrets::Secret;
    use mailcrane_testkit::MemorySecretStore;
    let password = Secret::new(b"s3cret-value".to_vec());
    for marks in [
        "\u{200E}",
        " \u{200E} ",
        "\u{200E}\u{200E}",
        // Hangul filler, zero width space, a tag character (#2502).
        "\u{3164}",
        "\u{200B}",
        " \u{E0041}\u{200E} ",
    ] {
        assert_eq!(validate(&manual_config(marks)), Ok(()), "{marks:?}");
        let secrets = MemorySecretStore::new();

        let store = Store::open_in_memory().expect("store");
        save_account(&store, &secrets, &manual_config(marks), &password).expect("imap");
        let store_oauth = Store::open_in_memory().expect("store");
        save_oauth_account(&store_oauth, &manual_config(marks), "google").expect("oauth");
        let store_jmap = Store::open_in_memory().expect("store");
        save_jmap_account(
            &store_jmap,
            &MemorySecretStore::new(),
            &JmapAccountConfig {
                email: "ann@example.org".into(),
                display_name: marks.into(),
                server: "jmap.example.org".into(),
                username: "ann@example.org".into(),
            },
            &mailcrane_core::account::jmap::CheckedJmap {
                session_url: "https://jmap.example.org/session".into(),
                signs_in_with_token: false,
            },
            &password,
        )
        .expect("jmap");

        for (how, store) in [
            ("imap", store),
            ("oauth", store_oauth),
            ("jmap", store_jmap),
        ] {
            let accounts = store.list_accounts().expect("list");
            assert_eq!(accounts.len(), 1, "{how} {marks:?}");
            assert_eq!(accounts[0].details.display_name, "", "{how} {marks:?}");
        }
    }
    // A real name with LRM is stored as typed.
    let store = Store::open_in_memory().expect("store");
    save_account(
        &store,
        &MemorySecretStore::new(),
        &manual_config("Ann\u{200E}"),
        &password,
    )
    .expect("imap");
    assert_eq!(
        store.list_accounts().expect("list")[0].details.display_name,
        "Ann\u{200E}"
    );
}

/// A name with nothing visible, only characters that draw as nothing
/// (zero width, Hangul fillers, tag characters, format characters), counts
/// as no name like one of only spaces: Your name stores it empty, and one
/// stored by an older build sends the address alone (#2502).
#[test]
fn a_name_of_only_invisible_characters_counts_as_no_name() {
    use mailcrane_core::account::display_name::clean_display_name;
    let (store, account) = setup();
    assert_eq!(clean_display_name("\u{200B}"), Ok(""));
    assert_eq!(
        set_display_name(&store, account, " \u{3164}\u{FEFF} "),
        Ok(String::new())
    );
    assert_eq!(
        from_of_new_mail(&store, account),
        vec![(None, "ann@example.org".into())]
    );
    for stored in [
        "\u{3164}",
        "\u{200B}\u{200D}",
        " \u{E0041}\u{E007F} ",
        "\u{0600}",
        "\u{FE0F}\u{2060}",
    ] {
        store
            .set_account_display_name(account, stored)
            .expect("stored");
        assert_eq!(
            from_of_new_mail(&store, account),
            vec![(None, "ann@example.org".into())],
            "{stored:?}"
        );
    }
    // An emoji's joiner and selector sit between visible characters: kept.
    assert_eq!(
        set_display_name(&store, account, "Ann \u{1F469}\u{200D}\u{1F4BB}"),
        Ok("Ann \u{1F469}\u{200D}\u{1F4BB}".into())
    );
}
