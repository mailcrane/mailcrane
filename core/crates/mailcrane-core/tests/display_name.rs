//! Changing the sender name after setup (#1284): what new mail, the outbox
//! and Edit carry in From. No server: building is enough.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use mailcrane_core::account::display_name::{set_display_name, DisplayNameError};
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
