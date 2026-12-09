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

/// The marks only place neutral characters, and real names in Arabic and
/// Hebrew use them: both places accept them, and From keeps them.
#[test]
fn bidi_marks_pass_at_setup_and_in_your_name() {
    let (store, account) = setup();
    for good in [
        "\u{200F}\u{05D3}\u{05D5}\u{05D3}",
        "Ali\u{061C}",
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
/// the overrides removed and every other character, marks included, kept.
#[test]
fn a_stored_override_never_reaches_from() {
    let (store, account) = setup();
    store
        .set_account_display_name(account, "Bob \u{202E}evil\u{2067}corp\u{2069} \u{200F}x")
        .expect("stored");
    assert_eq!(
        from_of_new_mail(&store, account),
        named("Bob evilcorp \u{200F}x")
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
