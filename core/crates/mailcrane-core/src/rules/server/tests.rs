use super::*;
use crate::account::autoconfig::dns::build;
use crate::account::autoconfig::NoDns;
use mailcrane_store::{FolderId, NewAccount, NewFolder, Security};
use mailcrane_testkit::{FakeSieve, SieveFault};
use std::future::Future;

const NOW: i64 = 1_795_550_400;

struct Fixture {
    store: Store,
    account: AccountId,
    bills: FolderId,
}

fn folder(account: AccountId, remote: &str, role: Option<FolderRole>) -> NewFolder {
    NewFolder {
        account_id: account,
        remote_name: remote.into(),
        display_name: remote.into(),
        delimiter: Some("/".into()),
        role,
        uidvalidity: None,
        uidnext: None,
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    }
}

/// An account with only an INBOX.
fn fixture_account(store: &Store) -> AccountId {
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: "alice@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: "alice@example.org".into(),
        })
        .expect("account");
    store
        .upsert_folder(&folder(account, "INBOX", Some(FolderRole::Inbox)))
        .expect("inbox");
    account
}

fn fixture() -> Fixture {
    let store = Store::open_in_memory().expect("store");
    let account = fixture_account(&store);
    store
        .upsert_folder(&folder(account, "Trash", Some(FolderRole::Trash)))
        .expect("trash");
    let bills = store
        .upsert_folder(&folder(account, "Bills", None))
        .expect("bills");
    Fixture {
        store,
        account,
        bills,
    }
}

fn rule(conditions: Vec<RuleCondition>, actions: Vec<RuleAction>) -> NewRule {
    NewRule {
        account_id: None,
        name: "r".into(),
        enabled: true,
        match_all: true,
        stop_processing: false,
        conditions,
        actions,
    }
}

const ALL: Extensions = Extensions {
    fileinto: true,
    imap4flags: true,
    unicode_casemap: false,
};

fn login(server: &FakeSieve) -> SieveLogin {
    SieveLogin {
        username: "alice@example.org".into(),
        password: Secret::new("password"),
        imap_host: "localhost".into(),
        email_domain: "example.org".into(),
        extra_root_cert: Some(server.root_cert_der().to_vec()),
        port_override: Some(server.addr().port()),
    }
}

#[test]
fn plan_keeps_what_the_server_cannot_do_on_the_device() {
    let f = fixture();
    let s = &f.store;
    let to_bills = s
        .insert_rule(&rule(
            vec![RuleCondition::Subject("Invoice".into())],
            vec![RuleAction::MarkRead, RuleAction::Move(f.bills)],
        ))
        .expect("rule");
    let attachment = s
        .insert_rule(&rule(
            vec![RuleCondition::HasAttachment],
            vec![RuleAction::Flag],
        ))
        .expect("rule");
    let mut disabled = rule(
        vec![RuleCondition::Subject("x".into())],
        vec![RuleAction::Flag],
    );
    disabled.enabled = false;
    s.insert_rule(&disabled).expect("rule");
    let delete = s
        .insert_rule(&rule(
            vec![RuleCondition::From("spam@example.net".into())],
            vec![RuleAction::Delete],
        ))
        .expect("rule");
    let p = plan(s, f.account, &ALL).expect("plan");
    assert_eq!(
        p.server.iter().map(|(id, _, _)| *id).collect::<Vec<_>>(),
        [to_bills, delete]
    );
    assert_eq!(p.device, [attachment]);
    assert_eq!(p.server[0].1.moving, Some(Moving::FileInto("Bills".into())));
    // Delete goes to Trash, as it does locally.
    assert_eq!(p.server[1].1.moving, Some(Moving::FileInto("Trash".into())));

    // Without imap4flags the mark-read rule stays local, and since it moves
    // mail, so does every rule after it.
    let no_flags = Extensions {
        imap4flags: false,
        ..ALL
    };
    let p = plan(s, f.account, &no_flags).expect("plan");
    assert!(p.server.is_empty());
    assert_eq!(p.device, [to_bills, attachment, delete]);
}

#[test]
fn a_move_to_an_unusable_folder_stays_local() {
    let f = fixture();
    let mut parent = folder(f.account, "[Parent]", None);
    parent.selectable = false;
    let parent = f.store.upsert_folder(&parent).expect("folder");
    let id = f
        .store
        .insert_rule(&rule(
            vec![RuleCondition::Subject("x".into())],
            vec![RuleAction::Move(parent)],
        ))
        .expect("rule");
    let archive = f
        .store
        .insert_rule(&rule(
            vec![RuleCondition::Subject("y".into())],
            vec![RuleAction::Archive],
        ))
        .expect("rule");
    let p = plan(&f.store, f.account, &ALL).expect("plan");
    assert_eq!(
        p.device,
        [id, archive],
        "a \\Noselect folder, and no Archive folder"
    );
}

/// #3192: a folder name that isn't valid modified UTF-7 (RFC 3501 §5.1.3) has no UTF-8 form to
/// hand Sieve (RFC 5228 §2.7.2: the server encodes it, so `Caf&` would become `Caf&-`, another
/// folder). The rule stays on the device, which moves by the raw name, and so do the rules after it.
#[test]
fn a_move_to_a_folder_whose_name_cant_be_decoded_stays_local() {
    for bad in ["Caf&", "&", "&AOc", "&!!!-", "&AEE-", "&2D0-"] {
        let f = fixture();
        let odd = f
            .store
            .upsert_folder(&folder(f.account, bad, None))
            .expect("folder");
        let to_odd = f
            .store
            .insert_rule(&rule(
                vec![RuleCondition::Subject("x".into())],
                vec![RuleAction::Move(odd)],
            ))
            .expect("rule");
        let later = f
            .store
            .insert_rule(&rule(
                vec![RuleCondition::Subject("Invoice".into())],
                vec![RuleAction::Move(f.bills)],
            ))
            .expect("rule");
        let p = plan(&f.store, f.account, &ALL).expect("plan");
        assert_eq!(p.device, [to_odd, later], "{bad}");
        assert!(p.server.is_empty(), "{bad}");
        let script = p.script(&ALL).expect("script");
        assert!(!script.contains("Caf&"), "{bad}: {script}");
        assert!(!script.contains(&format!("\"{bad}")), "{bad}: {script}");
    }
}

/// #3192: an Archive folder whose name can't be decoded: an Archive rule stays on the device.
#[test]
fn an_archive_rule_to_an_undecodable_archive_folder_stays_local() {
    let f = fixture();
    f.store
        .upsert_folder(&folder(f.account, "Caf&", Some(FolderRole::Archive)))
        .expect("archive");
    let archive = f
        .store
        .insert_rule(&rule(
            vec![RuleCondition::Subject("y".into())],
            vec![RuleAction::Archive],
        ))
        .expect("rule");
    let p = plan(&f.store, f.account, &ALL).expect("plan");
    assert_eq!(p.device, [archive]);
    assert!(!p.script(&ALL).expect("script").contains("Caf&"));
}

/// #3192: a Trash folder that can't be named in Sieve isn't "no Trash": a delete rule must not
/// become `discard`, which would destroy mail the device moves to Trash. It stays on the device,
/// and no block-list rule is built (it files into Trash too). With no Trash folder at all,
/// delete still compiles to `discard`, as the device deletes for good then.
#[test]
fn a_delete_rule_with_an_unusable_trash_folder_stays_local() {
    // "Bad\u{7}" has a control character, skipped before #3192 too.
    for bad in ["Caf&", "Bad\u{7}"] {
        let store = Store::open_in_memory().expect("store");
        let account = fixture_account(&store);
        store
            .upsert_folder(&folder(account, bad, Some(FolderRole::Trash)))
            .expect("trash");
        store
            .block_sender(account, BlockKind::Address, "spam@example.net", NOW)
            .expect("block");
        let delete = store
            .insert_rule(&rule(
                vec![RuleCondition::Subject("z".into())],
                vec![RuleAction::Delete],
            ))
            .expect("rule");
        let p = plan(&store, account, &ALL).expect("plan");
        assert_eq!(p.device, [delete], "{bad:?}");
        assert!(p.trash.is_empty() && p.blocked.is_empty(), "{bad:?}");
        let script = p.script(&ALL).expect("script");
        assert!(!script.contains("discard"), "{bad:?}: {script}");
    }
    // No Trash folder at all: discard, as today.
    let store = Store::open_in_memory().expect("store");
    let account = fixture_account(&store);
    store
        .insert_rule(&rule(
            vec![RuleCondition::Subject("z".into())],
            vec![RuleAction::Delete],
        ))
        .expect("rule");
    let p = plan(&store, account, &ALL).expect("plan");
    assert_eq!(p.server.len(), 1);
    assert!(p.script(&ALL).expect("script").contains("discard"));
}

#[test]
fn a_move_into_a_virtual_folder_is_dropped_as_on_the_device() {
    // #390 review: the device skips a stored rule's move into a virtual
    // folder such as Starred (the move doesn't take the "first move wins"
    // slot), so the server script does the same, and such a rule doesn't
    // keep every later rule off the server.
    let f = fixture();
    let mut starred = folder(f.account, "Starred", None);
    starred.virtual_role = Some(mailcrane_store::VirtualRole::Starred);
    let starred = f.store.upsert_folder(&starred).expect("folder");
    let legacy = f
        .store
        .insert_rule(&rule(
            vec![RuleCondition::Subject("sale".into())],
            vec![
                RuleAction::MarkRead,
                RuleAction::Move(starred),
                RuleAction::Move(f.bills),
            ],
        ))
        .expect("rule");
    // Nothing left to do anywhere: kept on the device, where it moves
    // nothing, so it doesn't keep later rules off the server.
    let only_virtual = f
        .store
        .insert_rule(&rule(
            vec![RuleCondition::Subject("x".into())],
            vec![RuleAction::Move(starred)],
        ))
        .expect("rule");
    let later = f
        .store
        .insert_rule(&rule(
            vec![RuleCondition::Subject("Invoice".into())],
            vec![RuleAction::Move(f.bills)],
        ))
        .expect("rule");
    let p = plan(&f.store, f.account, &ALL).expect("plan");
    assert_eq!(
        p.server.iter().map(|(id, _, _)| *id).collect::<Vec<_>>(),
        [legacy, later]
    );
    assert_eq!(p.device, [only_virtual]);
    assert_eq!(p.server[0].1.flags, [Flag::Seen]);
    assert_eq!(p.server[0].1.moving, Some(Moving::FileInto("Bills".into())));
    let script = p.script(&ALL).expect("script");
    assert!(
        !script.contains("Starred"),
        "no fileinto for a virtual folder"
    );
}

#[test]
fn a_global_rules_move_into_another_accounts_virtual_folder_is_dropped_too() {
    // #458 review: a rule for every account can point at another account's
    // Starred. The device skips that move by folder id, so the plan does too.
    let f = fixture();
    let other = f
        .store
        .insert_account(&NewAccount {
            display_name: "Bob".into(),
            email: "bob@example.net".into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: "bob@example.net".into(),
        })
        .expect("account");
    let mut starred = folder(other, "Starred", None);
    starred.virtual_role = Some(mailcrane_store::VirtualRole::Starred);
    let starred = f.store.upsert_folder(&starred).expect("folder");
    let global = f
        .store
        .insert_rule(&rule(
            vec![RuleCondition::Subject("sale".into())],
            vec![RuleAction::Move(starred)],
        ))
        .expect("rule");
    let later = f
        .store
        .insert_rule(&rule(
            vec![RuleCondition::Subject("Invoice".into())],
            vec![RuleAction::Move(f.bills)],
        ))
        .expect("rule");
    let p = plan(&f.store, f.account, &ALL).expect("plan");
    assert_eq!(p.device, [global]);
    assert_eq!(
        p.server.iter().map(|(id, _, _)| *id).collect::<Vec<_>>(),
        [later]
    );
}

#[test]
fn a_stop_rule_whose_only_move_is_virtual_stays_on_the_device_with_what_follows() {
    // #458 review: such a rule compiles to "stop" and nothing else. On the
    // server it would mean an empty script uploaded and activated, so it
    // stays on the device, and so does every rule after it (it stops them).
    let f = fixture();
    let mut starred = folder(f.account, "Starred", None);
    starred.virtual_role = Some(mailcrane_store::VirtualRole::Starred);
    let starred = f.store.upsert_folder(&starred).expect("folder");
    let mut stop = rule(
        vec![RuleCondition::Subject("sale".into())],
        vec![RuleAction::Move(starred)],
    );
    stop.stop_processing = true;
    let stop = f.store.insert_rule(&stop).expect("rule");
    let later = f
        .store
        .insert_rule(&rule(
            vec![RuleCondition::Subject("Invoice".into())],
            vec![RuleAction::Move(f.bills)],
        ))
        .expect("rule");
    let p = plan(&f.store, f.account, &ALL).expect("plan");
    assert!(p.server.is_empty(), "no script for it");
    assert_eq!(p.device, [stop, later]);
}

#[test]
fn folder_names_are_decoded_and_escaped() {
    let f = fixture();
    let ete = mailcrane_imap::mutf7::encode("Été/\"Quoted\" \\ box");
    let folder_id = f
        .store
        .upsert_folder(&folder(f.account, &ete, None))
        .expect("folder");
    f.store
        .insert_rule(&rule(
            vec![RuleCondition::Subject("Ünïcode \"quoted\"".into())],
            vec![RuleAction::Move(folder_id)],
        ))
        .expect("rule");
    let script = plan(&f.store, f.account, &ALL)
        .expect("plan")
        .script(&ALL)
        .expect("script");
    assert!(
        script.contains(r#"fileinto "Été/\"Quoted\" \\ box";"#),
        "{script}"
    );
    assert!(script.contains(r#""Ünïcode \"quoted\"""#), "{script}");
    // #3192: `&-` is a literal `&` (RFC 3501 §5.1.3), valid and still used.
    for (raw, sieve) in [("&-", r#"fileinto "&";"#), ("A&-B", r#"fileinto "A&B";"#)] {
        let id = f
            .store
            .upsert_folder(&folder(f.account, raw, None))
            .expect("folder");
        f.store
            .insert_rule(&rule(
                vec![RuleCondition::Subject(raw.into())],
                vec![RuleAction::Move(id)],
            ))
            .expect("rule");
        let script = plan(&f.store, f.account, &ALL)
            .expect("plan")
            .script(&ALL)
            .expect("script");
        assert!(script.contains(sieve), "{raw}: {script}");
    }
}

#[test]
fn srv_targets_must_belong_to_the_provider() {
    let l = SieveLogin {
        username: "u".into(),
        password: Secret::new("p"),
        imap_host: "imap.mail.example.org".into(),
        email_domain: "example.com".into(),
        extra_root_cert: None,
        port_override: None,
    };
    assert!(trusted_target("imap.mail.example.org.", &l));
    assert!(trusted_target("sieve.example.com", &l));
    assert!(trusted_target("sieve.mail.example.org", &l));
    assert!(!trusted_target("evil.example.net", &l));
    assert!(!trusted_target("example.org.evil.net", &l));
    assert!(!trusted_target("notexample.com", &l));
}

fn sieve_login(imap_host: &str, email_domain: &str) -> SieveLogin {
    SieveLogin {
        username: "u".into(),
        password: Secret::new("p"),
        imap_host: imap_host.into(),
        email_domain: email_domain.into(),
        extra_root_cert: None,
        port_override: None,
    }
}

/// #1415: the oracle is the Public Suffix List's facts (`co.uk`, `com.au`,
/// `co.jp` and `herokuapp.com` are public suffixes, so the names below them
/// are separate registrants), written out by hand, never computed with
/// `org::known_registrable_domain`.
#[test]
fn srv_targets_never_cross_a_public_suffix() {
    // (IMAP host, email domain, SRV target, may it get the password?)
    let table: &[(&str, &str, &str, bool)] = &[
        // A registrable domain under a two-label suffix.
        ("example.co.uk", "example.co.uk", "evil.co.uk", false),
        ("example.co.uk", "example.co.uk", "x.co.uk", false),
        ("example.co.uk", "example.co.uk", "co.uk", false),
        (
            "example.co.uk",
            "example.co.uk",
            "sieve.example.co.uk",
            true,
        ),
        ("example.co.uk", "example.co.uk", "EVIL.CO.UK.", false),
        ("example.co.uk", "example.co.uk", "notexample.co.uk", false),
        (
            "example.co.uk",
            "example.co.uk",
            "example.co.uk.evil.net",
            false,
        ),
        (
            "imap.example.co.uk",
            "example.net",
            "sieve.example.co.uk",
            true,
        ),
        (
            "imap.example.co.uk",
            "example.net",
            "sieve.other.co.uk",
            false,
        ),
        ("imap.example.co.uk", "example.net", "example.co.uk", true),
        (
            "Imap.Example.Co.Uk.",
            "example.net",
            "SIEVE.example.co.uk.",
            true,
        ),
        // A private suffix our lists miss, under a listed TLD: the
        // registrable domain they give (`pythonanywhere.com`) spans tenants,
        // so only the IMAP host's parent counts (#1553 review).
        (
            "mail.alice.pythonanywhere.com",
            "example.net",
            "mallory.pythonanywhere.com",
            false,
        ),
        (
            "mail.alice.pythonanywhere.com",
            "example.net",
            "pythonanywhere.com",
            false,
        ),
        (
            "mail.alice.pythonanywhere.com",
            "example.net",
            "sieve.alice.pythonanywhere.com",
            true,
        ),
        // A deeper private suffix under the address domain: its tenants
        // aren't the domain's (#1682 review).
        (
            "imap.example.org",
            "fedoraproject.org",
            "evil.app.os.fedoraproject.org",
            false,
        ),
        (
            "imap.example.org",
            "fedoraproject.org",
            "app.os.fedoraproject.org",
            false,
        ),
        (
            "imap.example.org",
            "cosidns.de",
            "mallory.dyn.cosidns.de",
            false,
        ),
        (
            "imap.example.org",
            "fedoraproject.org",
            "sieve.os.fedoraproject.org",
            true,
        ),
        ("mail.example.waw.pl", "example.net", "evil.waw.pl", false),
        ("mail.example.waw.pl", "example.net", "waw.pl", false),
        // Never wider than the parent: a sibling of the parent isn't trusted.
        (
            "imap.mail.example.com",
            "example.net",
            "sieve.example.com",
            false,
        ),
        (
            "imap.mail.example.com",
            "example.net",
            "sieve.mail.example.com",
            true,
        ),
        (
            "Imap.Example.Co.Uk.",
            "example.net",
            "imap.example.co.uk",
            true,
        ),
        (
            "Imap.Example.Co.Uk.",
            "example.net",
            "sieve.other.co.uk",
            false,
        ),
        ("example.com.au", "example.net", "evil.com.au", false),
        ("example.co.jp", "example.net", "evil.co.jp", false),
        ("example.co.nz", "example.net", "evil.co.nz", false),
        ("example.com.br", "example.net", "evil.com.br", false),
        (
            "mail.example.co.za",
            "example.net",
            "sieve.example.co.za",
            true,
        ),
        // Tenants of a shared hosting suffix.
        (
            "tenant.herokuapp.com",
            "example.net",
            "mallory.herokuapp.com",
            false,
        ),
        (
            "tenant.herokuapp.com",
            "example.net",
            "x.herokuapp.com",
            false,
        ),
        (
            "tenant.herokuapp.com",
            "example.net",
            "herokuapp.com",
            false,
        ),
        (
            "tenant.herokuapp.com",
            "example.net",
            "tenant.herokuapp.com.",
            true,
        ),
        // An IMAP host that is itself a suffix covers only itself.
        ("co.uk", "example.net", "co.uk", true),
        ("co.uk", "example.net", "a.co.uk", false),
        ("herokuapp.com", "example.net", "herokuapp.com", true),
        ("herokuapp.com", "example.net", "a.herokuapp.com", false),
        // No known registrable domain: only the IMAP host (fail closed).
        (
            "mail.tenant.herokuapp.com",
            "example.net",
            "mail.tenant.herokuapp.com",
            true,
        ),
        (
            "mail.tenant.herokuapp.com",
            "example.net",
            "sieve.tenant.herokuapp.com",
            false,
        ),
        (
            "mail.tenant.herokuapp.com",
            "example.net",
            "tenant.herokuapp.com",
            false,
        ),
        ("imap.example.fr", "example.net", "imap.example.fr", true),
        ("imap.example.fr", "example.net", "sieve.example.fr", false),
        ("a.run.app", "example.net", "b.run.app", false),
        ("x.a.run.app", "example.net", "y.a.run.app", false),
        (
            "bucket.s3.amazonaws.com",
            "example.net",
            "other.s3.amazonaws.com",
            false,
        ),
        // The address's domain, whatever the IMAP host.
        (
            "imap.provider.example.org",
            "example.com",
            "sieve.example.com",
            true,
        ),
        (
            "tenant.herokuapp.com",
            "example.com",
            "sieve.example.com",
            true,
        ),
        ("imap.example.fr", "Example.COM.", "sieve.example.com", true),
        ("imap.example.fr", "example.com", "notexample.com", false),
        // An address's domain that is a suffix counts only exactly.
        ("imap.example.org", "herokuapp.com", "herokuapp.com", true),
        (
            "imap.example.org",
            "herokuapp.com",
            "x.herokuapp.com",
            false,
        ),
        ("imap.example.org", "co.uk", "evil.co.uk", false),
        ("imap.example.org", "info.pl", "evil.info.pl", false),
        // #1651: a private suffix only the Public Suffix List names.
        ("imap.example.org", "github.io", "evil.github.io", false),
        ("imap.example.org", "GitHub.IO.", "evil.github.io", false),
        ("imap.example.org", "github.io", "github.io", true),
        (
            "imap.example.org",
            "alice.github.io",
            "evil.github.io",
            false,
        ),
        (
            "imap.example.org",
            "alice.github.io",
            "mail.alice.github.io",
            true,
        ),
        // `.io` is a TLD our lists don't know, so an IMAP host under it
        // trusts only itself.
        (
            "mail.alice.github.io",
            "example.net",
            "sieve.alice.github.io",
            false,
        ),
        (
            "mail.alice.github.io",
            "example.net",
            "evil.github.io",
            false,
        ),
        // An IMAP host that is a tenant itself: its parent is the suffix,
        // which spans every tenant, so only its own site counts.
        (
            "alice.pythonanywhere.com",
            "example.net",
            "sieve.alice.pythonanywhere.com",
            true,
        ),
        (
            "alice.pythonanywhere.com",
            "example.net",
            "evil.pythonanywhere.com",
            false,
        ),
        (
            "alice.pythonanywhere.com",
            "example.net",
            "pythonanywhere.com",
            false,
        ),
        // A private suffix deeper than the registrable domain our lists see
        // (`dyn.cosidns.de` under `cosidns.de`).
        (
            "alice.dyn.cosidns.de",
            "example.net",
            "mallory.dyn.cosidns.de",
            false,
        ),
        (
            "mail.alice.dyn.cosidns.de",
            "example.net",
            "sieve.alice.dyn.cosidns.de",
            true,
        ),
        (
            "mail.alice.dyn.cosidns.de",
            "example.net",
            "mallory.dyn.cosidns.de",
            false,
        ),
        (
            "imap.x.cosidns.de",
            "example.net",
            "sieve.x.cosidns.de",
            true,
        ),
        ("imap.example.org", "", "example.org", true),
        ("imap.example.org", "", "evil.example.net", false),
        // An IP address trusts only itself.
        ("192.0.2.1", "example.net", "192.0.2.1", true),
        ("192.0.2.1", "example.net", "192.0.2.2", false),
        ("192.0.2.1", "example.net", "1.192.0.2.1", false),
        // Nothing at all.
        ("imap.example.org", "example.com", "", false),
        ("imap.example.org", "example.com", ".", false),
        ("imap.example.org", "example.com", ".example.com.", false),
        ("imap.example.org", "example.com", "a..example.com", false),
        ("imap.example.org", "example.com", "..", false),
    ];
    for &(imap, domain, target, want) in table {
        assert_eq!(
            trusted_target(target, &sieve_login(imap, domain)),
            want,
            "IMAP host {imap:?}, email domain {domain:?}, target {target:?}"
        );
    }
}

/// Answers one SRV query name with a fixed message.
struct OneSrv(&'static str, Vec<u8>);

impl OneSrv {
    fn example_com(answer: Vec<u8>) -> Self {
        OneSrv("_sieve._tcp.example.com", answer)
    }
}

impl DnsResolver for OneSrv {
    fn query(&self, name: &str, rtype: RecordType) -> impl Future<Output = Option<Vec<u8>>> + Send {
        let answer = (name == self.0 && rtype == RecordType::Srv).then(|| self.1.clone());
        std::future::ready(answer)
    }
}

/// #1415: a forged SRV answer under `co.uk` never gets the password, and a
/// refused first record doesn't hide a later trusted one.
#[tokio::test]
async fn endpoints_skip_a_target_across_a_public_suffix() {
    let l = sieve_login("example.co.uk", "example.co.uk");
    let name = "_sieve._tcp.example.co.uk";
    let evil = OneSrv(
        name,
        build::response(
            name,
            RecordType::Srv,
            0,
            &[build::srv(0, 0, 4190, "evil.co.uk.")],
        ),
    );
    assert_eq!(
        endpoints(&evil, &l).await,
        [("example.co.uk".to_string(), 4190)]
    );
    let mixed = OneSrv(
        name,
        build::response(
            name,
            RecordType::Srv,
            0,
            &[
                build::srv(0, 0, 4190, "evil.co.uk."),
                build::srv(10, 0, 2000, "sieve.example.co.uk."),
            ],
        ),
    );
    assert_eq!(
        endpoints(&mixed, &l).await,
        [
            ("sieve.example.co.uk".to_string(), 2000),
            ("example.co.uk".to_string(), 4190)
        ]
    );
}

/// #1553 review: an IMAP host written with a trailing dot, named by the SRV
/// answer on port 4190, is one server, tried (and sent the password) once.
#[tokio::test]
async fn endpoints_list_a_dotted_imap_host_once() {
    let l = sieve_login("imap.example.co.uk.", "example.co.uk");
    let name = "_sieve._tcp.example.co.uk";
    let same = OneSrv(
        name,
        build::response(
            name,
            RecordType::Srv,
            0,
            &[build::srv(0, 0, 4190, "IMAP.example.co.uk.")],
        ),
    );
    assert_eq!(
        endpoints(&same, &l).await,
        [("imap.example.co.uk".to_string(), 4190)]
    );
}

#[tokio::test]
async fn endpoints_try_srv_then_the_imap_host() {
    let l = SieveLogin {
        username: "u".into(),
        password: Secret::new("p"),
        imap_host: "imap.example.com".into(),
        email_domain: "example.com".into(),
        extra_root_cert: None,
        port_override: None,
    };
    assert_eq!(
        endpoints(&NoDns, &l).await,
        [("imap.example.com".to_string(), 4190)]
    );
    let good = OneSrv::example_com(build::response(
        "_sieve._tcp.example.com",
        RecordType::Srv,
        0,
        &[build::srv(0, 0, 2000, "sieve.example.com")],
    ));
    assert_eq!(
        endpoints(&good, &l).await,
        [
            ("sieve.example.com".to_string(), 2000),
            ("imap.example.com".to_string(), 4190)
        ]
    );
    let evil = OneSrv::example_com(build::response(
        "_sieve._tcp.example.com",
        RecordType::Srv,
        0,
        &[build::srv(0, 0, 4190, "collector.example.net")],
    ));
    assert_eq!(
        endpoints(&evil, &l).await,
        [("imap.example.com".to_string(), 4190)],
        "an untrusted target never gets the password"
    );
}

#[tokio::test]
async fn uploads_activates_and_then_waits() {
    let f = fixture();
    let id = f
        .store
        .insert_rule(&rule(
            vec![RuleCondition::Subject("Invoice".into())],
            vec![RuleAction::Move(f.bills)],
        ))
        .expect("rule");
    let server = FakeSieve::builder().start().await.expect("server");
    let out = sync(&f.store, f.account, &login(&server), &NoDns, NOW)
        .await
        .expect("sync");
    assert_eq!(out, SyncOutcome::Uploaded);
    assert_eq!(server.active().as_deref(), Some(SCRIPT_NAME));
    let script = server
        .scripts()
        .get(SCRIPT_NAME)
        .cloned()
        .unwrap_or_default();
    assert!(script.contains("fileinto \"Bills\";"), "{script}");
    let commands = server.commands();
    let check = commands.iter().position(|c| c == "CHECKSCRIPT+tls");
    let put = commands.iter().position(|c| c == "PUTSCRIPT+tls");
    assert!(
        check.is_some() && check < put,
        "CHECKSCRIPT before PUTSCRIPT: {commands:?}"
    );
    assert_eq!(
        on_server(&f.store, f.account).expect("ids"),
        HashSet::from([id])
    );

    // Soon after: no connection at all.
    let logins = server.logins();
    let out = sync(&f.store, f.account, &login(&server), &NoDns, NOW + 60)
        .await
        .expect("sync");
    assert_eq!(out, SyncOutcome::Skipped);
    assert_eq!(server.logins(), logins);

    // A day later: checked, already up to date, nothing written.
    let puts = |s: &FakeSieve| {
        s.commands()
            .iter()
            .filter(|c| c.starts_with("PUTSCRIPT"))
            .count()
    };
    let before = puts(&server);
    let out = sync(
        &f.store,
        f.account,
        &login(&server),
        &NoDns,
        NOW + RECHECK_SECS,
    )
    .await
    .expect("sync");
    assert_eq!(out, SyncOutcome::UpToDate);
    assert_eq!(puts(&server), before);

    // An edited rule runs on the device until the new script is up.
    let mut edited = rule(
        vec![RuleCondition::Subject("Receipt".into())],
        vec![RuleAction::Move(f.bills)],
    );
    edited.name = "edited".into();
    f.store.update_rule(id, &edited).expect("edit");
    assert!(on_server(&f.store, f.account).expect("ids").is_empty());
    let out = sync(
        &f.store,
        f.account,
        &login(&server),
        &NoDns,
        NOW + RECHECK_SECS + RETRY_SECS,
    )
    .await
    .expect("sync");
    assert_eq!(out, SyncOutcome::Uploaded);
    assert!(server.scripts()[SCRIPT_NAME].contains("Receipt"));
    assert_eq!(
        on_server(&f.store, f.account).expect("ids"),
        HashSet::from([id])
    );

    // A rename only changes the rule, not the script: still on the server.
    edited.name = "renamed".into();
    f.store.update_rule(id, &edited).expect("rename");
    assert_eq!(
        on_server(&f.store, f.account).expect("ids"),
        HashSet::from([id])
    );
}

#[tokio::test]
async fn another_active_script_is_never_touched_until_the_user_switches() {
    let f = fixture();
    let id = f
        .store
        .insert_rule(&rule(
            vec![RuleCondition::Subject("Invoice".into())],
            vec![RuleAction::Flag],
        ))
        .expect("rule");
    let server = FakeSieve::builder()
        .script("Vacation \u{202e}reply", "keep;", true)
        .start()
        .await
        .expect("server");
    let out = sync(&f.store, f.account, &login(&server), &NoDns, NOW)
        .await
        .expect("sync");
    assert_eq!(out, SyncOutcome::OtherActive);
    assert!(server
        .commands()
        .iter()
        .all(|c| !c.starts_with("PUTSCRIPT") && !c.starts_with("SETACTIVE")));
    let state = f
        .store
        .server_rules(f.account)
        .expect("state")
        .expect("row");
    assert_eq!(state.state, ServerRulesState::OtherActive);
    // Shown as one line of plain text: no controls or direction overrides.
    assert_eq!(state.other_script.as_deref(), Some("Vacation reply"));
    assert!(on_server(&f.store, f.account).expect("ids").is_empty());

    // Not asked: a later check still changes nothing.
    let out = sync(
        &f.store,
        f.account,
        &login(&server),
        &NoDns,
        NOW + RECHECK_SECS,
    )
    .await
    .expect("sync");
    assert_eq!(out, SyncOutcome::OtherActive);
    assert_eq!(server.scripts().len(), 1);

    // The user taps "switch": checked at once, uploaded and activated; the
    // other script is kept, only no longer active.
    assert!(f
        .store
        .request_server_rules_switch(f.account)
        .expect("switch"));
    let out = sync(
        &f.store,
        f.account,
        &login(&server),
        &NoDns,
        NOW + RECHECK_SECS + 1,
    )
    .await
    .expect("sync");
    assert_eq!(out, SyncOutcome::Uploaded);
    assert_eq!(server.active().as_deref(), Some(SCRIPT_NAME));
    assert_eq!(server.scripts()["Vacation \u{202e}reply"], "keep;");
    let state = f
        .store
        .server_rules(f.account)
        .expect("state")
        .expect("row");
    assert!(!state.switch_requested);
    assert_eq!(
        on_server(&f.store, f.account).expect("ids"),
        HashSet::from([id])
    );

    // Someone activates the other script again elsewhere: back to local.
    server.set_active(Some("Vacation \u{202e}reply"));
    let out = sync(
        &f.store,
        f.account,
        &login(&server),
        &NoDns,
        NOW + 3 * RECHECK_SECS,
    )
    .await
    .expect("sync");
    assert_eq!(out, SyncOutcome::OtherActive);
    assert!(on_server(&f.store, f.account).expect("ids").is_empty());
}

#[tokio::test]
async fn no_server_is_remembered() {
    let f = fixture();
    f.store
        .insert_rule(&rule(
            vec![RuleCondition::Subject("x".into())],
            vec![RuleAction::Flag],
        ))
        .expect("rule");
    // A port nothing listens on any more.
    let server = FakeSieve::builder().start().await.expect("server");
    let mut l = login(&server);
    server.shutdown();
    drop(server);
    // Held for the whole test, so no parallel test's server takes it (#2546).
    let closed = mailcrane_testkit::ClosedPort::new().expect("reserve");
    l.port_override = Some(closed.port());
    let out = sync(&f.store, f.account, &l, &NoDns, NOW)
        .await
        .expect("sync");
    assert!(matches!(out, SyncOutcome::Unavailable(_)), "{out:?}");
    let out = sync(&f.store, f.account, &l, &NoDns, NOW + RECHECK_SECS)
        .await
        .expect("sync");
    assert_eq!(out, SyncOutcome::Skipped);
    let out = sync(
        &f.store,
        f.account,
        &l,
        &NoDns,
        NOW + RECHECK_UNAVAILABLE_SECS,
    )
    .await
    .expect("sync");
    assert!(matches!(out, SyncOutcome::Unavailable(_)));
}

#[tokio::test]
async fn a_wrong_password_is_not_retried_every_sync() {
    let f = fixture();
    let server = FakeSieve::builder()
        .user("alice@example.org", "other")
        .start()
        .await
        .expect("server");
    let out = sync(&f.store, f.account, &login(&server), &NoDns, NOW)
        .await
        .expect("sync");
    assert_eq!(out, SyncOutcome::Unavailable(SieveError::AuthFailed));
    let attempts = server
        .commands()
        .iter()
        .filter(|c| c.starts_with("AUTHENTICATE"))
        .count();
    sync(&f.store, f.account, &login(&server), &NoDns, NOW + 3600)
        .await
        .expect("sync");
    let again = server
        .commands()
        .iter()
        .filter(|c| c.starts_with("AUTHENTICATE"))
        .count();
    assert_eq!((attempts, again), (1, 1));
}

#[tokio::test]
async fn a_refused_upload_keeps_the_old_script_and_local_rules() {
    let f = fixture();
    let id = f
        .store
        .insert_rule(&rule(
            vec![RuleCondition::Subject("Invoice".into())],
            vec![RuleAction::Move(f.bills)],
        ))
        .expect("rule");
    let good = FakeSieve::builder().start().await.expect("server");
    sync(&f.store, f.account, &login(&good), &NoDns, NOW)
        .await
        .expect("sync");
    let before = f.store.server_rules(f.account).expect("state");

    // Same account, but now the server refuses scripts (say the new rule
    // trips a server limit).
    let refusing = FakeSieve::builder()
        .script(SCRIPT_NAME, "old", true)
        .fault(SieveFault::RejectScripts)
        .start()
        .await
        .expect("server");
    let new_rule = f
        .store
        .insert_rule(&rule(
            vec![RuleCondition::Subject("New".into())],
            vec![RuleAction::Flag],
        ))
        .expect("rule");
    let out = sync(
        &f.store,
        f.account,
        &login(&refusing),
        &NoDns,
        NOW + RETRY_SECS,
    )
    .await
    .expect("sync");
    assert_eq!(out, SyncOutcome::Failed(SieveError::ScriptRejected));
    assert_eq!(refusing.scripts()[SCRIPT_NAME], "old");
    let after = f.store.server_rules(f.account).expect("state");
    assert_eq!(
        after.as_ref().map(|s| (&s.deployed, &s.script_hash)),
        before.as_ref().map(|s| (&s.deployed, &s.script_hash)),
    );
    // The old rule still runs on the server; the new one on the device.
    let ids = on_server(&f.store, f.account).expect("ids");
    assert!(ids.contains(&id) && !ids.contains(&new_rule));
}

#[tokio::test]
async fn no_rules_means_no_script() {
    let f = fixture();
    let server = FakeSieve::builder().start().await.expect("server");
    let out = sync(&f.store, f.account, &login(&server), &NoDns, NOW)
        .await
        .expect("sync");
    assert_eq!(out, SyncOutcome::UpToDate);
    assert!(server.scripts().is_empty() && server.active().is_none());
}

/// #1366, #1734: a List-Id rule compiles to a new test, so an app update
/// changes the script's hash and the next due sync uploads it again, without
/// any edit to the rule. Until then the server runs the old test, so the
/// device runs the rule, and the rule after it, which the old script guards
/// with the old test (#1734 review): the server would flag a message the
/// List-Id rule moves on the device.
#[tokio::test]
async fn a_new_script_text_for_the_same_rules_is_uploaded_again() {
    let f = fixture();
    let id = f
        .store
        .insert_rule(&rule(
            vec![RuleCondition::ListId("shop.example".into())],
            vec![RuleAction::Move(f.bills)],
        ))
        .expect("rule");
    let after = f
        .store
        .insert_rule(&rule(
            vec![RuleCondition::From("shop".into())],
            vec![RuleAction::Flag],
        ))
        .expect("rule");
    let server = FakeSieve::builder().start().await.expect("server");
    let out = sync(&f.store, f.account, &login(&server), &NoDns, NOW)
        .await
        .expect("sync");
    assert_eq!(out, SyncOutcome::Uploaded);
    let on = || on_server(&f.store, f.account).expect("ids");
    assert_eq!(on(), HashSet::from([id, after]));
    let script = server.scripts()[SCRIPT_NAME].clone();
    let test = concat!(
        "anyof(header :matches \"list-id\" \"*<*shop.example*>*\", ",
        "allof(not header :contains \"list-id\" [",
        r##""!", "\"", "#", "$", "%", "&", "'", "(", ")", "*", ",", "/", ":", ";", "<", ">", "?", "@", "##,
        r##""[", "\\", "]", "^", "`", "{", "|", "}", "~"], "##,
        "not header :matches \"list-id\" [\"*? ?*\", \"*?\t?*\"], ",
        "header :contains \"list-id\" \"shop.example\"))",
    );
    assert!(script.contains(test), "{script}");
    // The script an older version (before #1734) uploaded for the same rules.
    let old_test = "header :matches \"list-id\" \"*<*shop.example*>*\"";
    let old = script.replace(test, old_test);
    let mut state = f
        .store
        .server_rules(f.account)
        .expect("state")
        .expect("row");
    state.script_hash = Some(fnv(&old));
    // And the fingerprints it stored: the List-Id rule's with its old test,
    // the later rule's with its own condition only.
    let ext = Extensions::from_list(&state.extensions);
    let compiled = plan(&f.store, f.account, &ext).expect("plan").server;
    state.deployed = compiled
        .iter()
        .map(|(rule_id, r, _)| {
            let condition = if *rule_id == id {
                old_test.to_string()
            } else {
                r.sieve_condition(&ext)
            };
            (*rule_id, fnv(&format!("{r:?} {condition}")))
        })
        .collect();
    f.store.save_server_rules(&state).expect("save");
    assert!(on().is_empty(), "the device runs both meanwhile");
    let out = sync(
        &f.store,
        f.account,
        &login(&server),
        &NoDns,
        NOW + RETRY_SECS,
    )
    .await
    .expect("sync");
    assert_eq!(out, SyncOutcome::Uploaded);
    assert_eq!(server.scripts()[SCRIPT_NAME], script);
    assert_eq!(on(), HashSet::from([id, after]));
}

/// #1366 review: only a List-Id rule's fingerprint holds its compiled
/// test, and a later rule's once a List-Id rule stops processing (the old
/// script guards it with the old test). Every other rule keeps the one
/// released builds stored, so it stays on the server instead of running
/// on the device until an upload.
#[test]
fn only_a_list_id_rules_fingerprint_changes() {
    let f = fixture();
    let from = f
        .store
        .insert_rule(&rule(
            vec![RuleCondition::From("boss@example.org".into())],
            vec![RuleAction::Move(f.bills)],
        ))
        .expect("rule");
    let list = f
        .store
        .insert_rule(&NewRule {
            stop_processing: true,
            ..rule(
                vec![RuleCondition::ListId("shop.example".into())],
                vec![RuleAction::Flag],
            )
        })
        .expect("rule");
    let after = f
        .store
        .insert_rule(&rule(
            vec![RuleCondition::Subject("sale".into())],
            vec![RuleAction::MarkRead],
        ))
        .expect("rule");
    let p = plan(&f.store, f.account, &ALL).expect("plan");
    let fingerprint = |id| {
        p.server
            .iter()
            .find(|(i, ..)| *i == id)
            .map(|(_, _, f)| f.clone())
            .expect("on the server")
    };
    // What released builds hashed for the From rule: pinned as text, so
    // a change to `ScriptRule`'s Debug output fails here too.
    let released = fnv(
        "ScriptRule { match_all: true, tests: [Test { field: From, text: \"boss@example.org\" }], \
         flags: [], moving: Some(FileInto(\"Bills\")), stop: false }",
    );
    assert_eq!(
        fingerprint(from),
        released,
        "a From rule keeps its fingerprint"
    );
    let unchanged = |id| {
        let (_, r, _) = p
            .server
            .iter()
            .find(|(i, ..)| *i == id)
            .expect("on the server");
        fnv(&format!("{r:?}"))
    };
    assert_ne!(
        fingerprint(list),
        unchanged(list),
        "a List-Id rule's changes"
    );
    assert_ne!(
        fingerprint(after),
        unchanged(after),
        "so does a rule after a List-Id rule that stops"
    );
}

#[test]
fn a_rule_after_a_moving_list_id_rule_is_fingerprinted_anew() {
    // A List-Id rule that moves mail gates later moving rules through the
    // elsif chain, as a stop rule does (#1730 review).
    let f = fixture();
    f.store
        .insert_rule(&rule(
            vec![RuleCondition::ListId("shop.example".into())],
            vec![RuleAction::Move(f.bills)],
        ))
        .expect("rule");
    let after = f
        .store
        .insert_rule(&rule(
            vec![RuleCondition::Subject("sale".into())],
            vec![RuleAction::Move(f.bills)],
        ))
        .expect("rule");
    let p = plan(&f.store, f.account, &ALL).expect("plan");
    let (_, r, fingerprint) = p
        .server
        .iter()
        .find(|(i, ..)| *i == after)
        .expect("on the server");
    assert_ne!(
        *fingerprint,
        fnv(&format!("{r:?}")),
        "a rule after a List-Id rule that moves mail"
    );
}

/// A script name drops every invisible character from the shared list
/// (`mailcrane_mime::is_invisible`) and the line and paragraph separators,
/// not only the bidi controls (#2486).
#[test]
fn a_script_name_drops_every_invisible_class() {
    for hidden in [
        '\u{fe0f}',  // variation selector
        '\u{e0041}', // tag character
        '\u{17b4}',  // blank Khmer vowel
        '\u{3164}',  // Hangul filler
        '\u{200b}',  // zero-width space
        '\u{202e}',  // bidi control
        '\u{2028}',  // line separator
        '\u{2029}',  // paragraph separator
    ] {
        let name = format!("{hidden}Vaca{hidden}tion reply{hidden}");
        assert_eq!(clean_name(&name), "Vacation reply", "{:04X}", hidden as u32);
    }
    // Visible text, other scripts and a combining accent stay.
    assert_eq!(
        clean_name("Urlaub Zoe\u{301} 休暇 חופשה"),
        "Urlaub Zoe\u{301} 休暇 חופשה"
    );
}

/// #2489 review: a joiner a word or an emoji needs stays in a script name,
/// as the changelog for #2486 says; one the cut leaves at the end goes.
#[test]
fn a_script_name_keeps_a_needed_joiner() {
    let persian = "\u{645}\u{6CC}\u{200C}\u{62E}\u{648}\u{627}\u{647}\u{645}";
    assert_eq!(clean_name(persian), persian);
    let emoji = "\u{1F469}\u{200D}\u{1F4BB} rules";
    assert_eq!(clean_name(emoji), emoji);
    // Between ASCII letters the same joiners only hide.
    assert_eq!(clean_name("Vaca\u{200C}tion\u{200D}"), "Vacation");
    // The cut at 64 characters lands right after a ZWNJ: it joins nothing
    // that shows, so it's taken off.
    let cut = format!("{}\u{645}\u{200C}\u{62E}", "\u{6CC}".repeat(62));
    assert_eq!(clean_name(&cut), format!("{}\u{645}", "\u{6CC}".repeat(62)));
    // A very long name is read only so far, and gives 64 characters.
    let long = "x".repeat(10_000_000);
    assert_eq!(clean_name(&long), "x".repeat(64));
}

fn block(f: &Fixture, kind: BlockKind, value: &str) {
    f.store
        .block_sender(f.account, kind, value, NOW)
        .expect("block");
}

/// #3017: the block list goes first in the script, in groups that file
/// into the Trash and stop; the device leaves it to the server only while
/// the active script is the one for the current list.
#[tokio::test]
async fn the_block_list_goes_first_and_the_server_runs_it() {
    let f = fixture();
    let id = f
        .store
        .insert_rule(&rule(
            vec![RuleCondition::Subject("Invoice".into())],
            vec![RuleAction::Move(f.bills)],
        ))
        .expect("rule");
    block(&f, BlockKind::Address, "ann@example.org");
    block(&f, BlockKind::Domain, "xn--bcher-kva.example");
    assert!(!blocked_on_server(&f.store, f.account).expect("before"));
    let server = FakeSieve::builder().start().await.expect("server");
    let out = sync(&f.store, f.account, &login(&server), &NoDns, NOW)
        .await
        .expect("sync");
    assert_eq!(out, SyncOutcome::Uploaded);
    let script = server.scripts()[SCRIPT_NAME].clone();
    let block_at = script.find("if anyof(address :is \"from\" \"ann@example.org\"");
    let rule_at = script.find("Invoice");
    assert!(block_at.is_some() && block_at < rule_at, "{script}");
    // Both forms of the IDN domain, the subdomain test, Trash and stop.
    assert!(
        script.contains(
            "address :domain :is \"from\" [\"xn--bcher-kva.example\", \"bücher.example\"]"
        ),
        "{script}"
    );
    assert!(script.contains("\"*.xn--bcher-kva.example\""), "{script}");
    assert!(
        script.contains("  fileinto \"Trash\";\r\n  stop;\r\n}"),
        "{script}"
    );
    assert!(blocked_on_server(&f.store, f.account).expect("on server"));
    // The user's rule is on the server as before.
    assert_eq!(
        on_server(&f.store, f.account).expect("ids"),
        HashSet::from([id])
    );

    // Unblock: the device runs the list until the new script is up, which
    // no longer has the entry.
    f.store
        .unblock_sender(f.account, BlockKind::Address, "ann@example.org")
        .expect("unblock");
    assert!(!blocked_on_server(&f.store, f.account).expect("changed"));
    let out = sync(
        &f.store,
        f.account,
        &login(&server),
        &NoDns,
        NOW + RETRY_SECS,
    )
    .await
    .expect("sync");
    assert_eq!(out, SyncOutcome::Uploaded);
    assert!(!server.scripts()[SCRIPT_NAME].contains("ann@example.org"));
    assert!(blocked_on_server(&f.store, f.account).expect("again"));

    // The last entry gone: the script has no block group, and the rule stays.
    f.store
        .unblock_sender(f.account, BlockKind::Domain, "xn--bcher-kva.example")
        .expect("unblock");
    let out = sync(
        &f.store,
        f.account,
        &login(&server),
        &NoDns,
        NOW + 2 * RETRY_SECS,
    )
    .await
    .expect("sync");
    assert_eq!(out, SyncOutcome::Uploaded);
    let script = server.scripts()[SCRIPT_NAME].clone();
    assert!(
        !script.contains("stop;") && script.contains("Invoice"),
        "{script}"
    );
    assert!(!blocked_on_server(&f.store, f.account).expect("none"));
}

/// With only a block list, the script is still uploaded.
#[tokio::test]
async fn a_block_list_alone_makes_a_script() {
    let f = fixture();
    block(&f, BlockKind::Domain, "example.net");
    let server = FakeSieve::builder().start().await.expect("server");
    let out = sync(&f.store, f.account, &login(&server), &NoDns, NOW)
        .await
        .expect("sync");
    assert_eq!(out, SyncOutcome::Uploaded);
    assert_eq!(server.active().as_deref(), Some(SCRIPT_NAME));
    assert!(server.scripts()[SCRIPT_NAME].contains("\"*.example.net\""));
    assert!(blocked_on_server(&f.store, f.account).expect("on server"));

    // One in the inbox got past the script (the script files a match into
    // the Trash on delivery, so it came before the upload): the device bins
    // it, so it never notifies.
    let inbox = f
        .store
        .list_folders(f.account)
        .expect("folders")
        .into_iter()
        .find(|x| x.details.role == Some(FolderRole::Inbox))
        .map(|x| x.id)
        .expect("inbox");
    let h = mailcrane_store::NewMessageHeader {
        folder_id: inbox,
        uid: 1,
        message_id_header: Some("<m1@example.net>".into()),
        in_reply_to: None,
        references_json: "[]".into(),
        thread_id: None,
        subject: "Hi".into(),
        from_name: None,
        from_addr: Some("a@mail.example.net".into()),
        to_json: "[]".into(),
        cc_json: "[]".into(),
        date: NOW,
        internal_date: NOW,
        size: 1,
        flags: Default::default(),
        keywords_json: "[]".into(),
        has_attachments: false,
        snippet: String::new(),
        attachment_names: None,
    };
    f.store
        .store_header_batch(inbox, &[h], &[], &[])
        .expect("stored");
    let report = crate::rules::apply_new(&f.store, f.account, NOW, &crate::events::NoListener)
        .expect("rules");
    assert_eq!(report.blocked, 1);
    assert_eq!(f.store.count_pending_ops(f.account).expect("ops"), 1);
}

#[tokio::test]
async fn a_failed_upload_leaves_the_block_list_on_the_device() {
    let f = fixture();
    block(&f, BlockKind::Address, "ann@example.org");
    let good = FakeSieve::builder().start().await.expect("server");
    sync(&f.store, f.account, &login(&good), &NoDns, NOW)
        .await
        .expect("sync");
    assert!(blocked_on_server(&f.store, f.account).expect("on server"));

    block(&f, BlockKind::Address, "bob@example.org");
    let refusing = FakeSieve::builder()
        .script(SCRIPT_NAME, "old", true)
        .fault(SieveFault::RejectScripts)
        .start()
        .await
        .expect("server");
    let out = sync(
        &f.store,
        f.account,
        &login(&refusing),
        &NoDns,
        NOW + RETRY_SECS,
    )
    .await
    .expect("sync");
    assert_eq!(out, SyncOutcome::Failed(SieveError::ScriptRejected));
    assert_eq!(refusing.scripts()[SCRIPT_NAME], "old");
    // The device runs the whole list until the new one is up.
    assert!(!blocked_on_server(&f.store, f.account).expect("local"));
}

#[tokio::test]
async fn with_another_active_script_the_block_list_stays_local() {
    let f = fixture();
    block(&f, BlockKind::Address, "ann@example.org");
    let server = FakeSieve::builder()
        .script("vacation", "keep;", true)
        .start()
        .await
        .expect("server");
    let out = sync(&f.store, f.account, &login(&server), &NoDns, NOW)
        .await
        .expect("sync");
    assert_eq!(out, SyncOutcome::OtherActive);
    assert!(server
        .commands()
        .iter()
        .all(|c| !c.starts_with("PUTSCRIPT")));
    assert!(!blocked_on_server(&f.store, f.account).expect("local"));
}

#[test]
fn the_block_list_stays_local_without_fileinto_trash_or_room() {
    let f = fixture();
    let id = f
        .store
        .insert_rule(&rule(
            vec![RuleCondition::Subject("Invoice".into())],
            vec![RuleAction::Flag],
        ))
        .expect("rule");
    block(&f, BlockKind::Address, "ann@example.org");
    let p = plan(&f.store, f.account, &ALL).expect("plan");
    assert_eq!(
        p.blocked,
        [script::Blocked::Address("ann@example.org".into())]
    );
    assert_eq!(p.trash, "Trash");

    let no_fileinto = Extensions {
        fileinto: false,
        ..ALL
    };
    let p = plan(&f.store, f.account, &no_fileinto).expect("plan");
    assert!(p.blocked.is_empty());
    assert_eq!(p.server.len(), 1, "the flag rule still goes up");

    // Too many long entries for the script: the list stays on the device,
    // the rules still go up.
    for i in 0..1_500 {
        let local = "x".repeat(180);
        block(&f, BlockKind::Address, &format!("{local}{i}@example.org"));
    }
    let p = plan(&f.store, f.account, &ALL).expect("plan");
    assert!(p.blocked.is_empty());
    assert_eq!(
        p.server.iter().map(|(r, _, _)| *r).collect::<Vec<_>>(),
        [id]
    );
    assert!(p.script(&ALL).is_ok());
}

#[test]
fn without_a_trash_the_block_list_stays_local() {
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: "alice@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: "alice@example.org".into(),
        })
        .expect("account");
    store
        .upsert_folder(&folder(account, "INBOX", Some(FolderRole::Inbox)))
        .expect("inbox");
    store
        .block_sender(account, BlockKind::Address, "ann@example.org", NOW)
        .expect("block");
    let p = plan(&store, account, &ALL).expect("plan");
    assert!(p.blocked.is_empty());
}

/// An unblock reaches the server at the next sync, not after
/// [`RETRY_SECS`]: until then its script would still bin their mail
/// (#3017 self-review).
#[tokio::test]
async fn an_unblock_is_sent_at_the_next_sync() {
    let f = fixture();
    block(&f, BlockKind::Domain, "example.net");
    let server = FakeSieve::builder().start().await.expect("server");
    let out = sync(&f.store, f.account, &login(&server), &NoDns, NOW)
        .await
        .expect("sync");
    assert_eq!(out, SyncOutcome::Uploaded);
    assert!(
        crate::blocked::unblock(&f.store, f.account, BlockKind::Domain, "example.net")
            .expect("unblock")
    );
    let out = sync(&f.store, f.account, &login(&server), &NoDns, NOW + 60)
        .await
        .expect("sync");
    assert_eq!(out, SyncOutcome::Uploaded);
    let script = server
        .scripts()
        .get(SCRIPT_NAME)
        .cloned()
        .unwrap_or_default();
    assert!(!script.contains("example.net"), "{script}");
    // Then the usual wait again.
    let out = sync(&f.store, f.account, &login(&server), &NoDns, NOW + 120)
        .await
        .expect("sync");
    assert_eq!(out, SyncOutcome::Skipped);
}
