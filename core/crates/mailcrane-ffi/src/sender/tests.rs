use super::*;
use crate::messages::{list_messages, MessageSummary};
use crate::sync::NewMailNotification;
use mailcrane_store::{
    AccountId, Flags, FolderId, FolderRole, MessageId, NewAccount, NewFolder, NewMail,
    NewMessageHeader, Security, Store,
};

const LOOK_ALIKE: &str = "security@yourbank.example";
const REAL: &str = "x@attacker.example";

#[test]
fn a_look_alike_name_is_dropped() {
    // (name, address, name shown)
    let table: &[(&str, &str, &str)] = &[
        (LOOK_ALIKE, REAL, ""),
        ("yourbank.example", REAL, ""),
        ("SECURITY@YourBank.Example", REAL, ""),
        ("security＠yourbank。example", REAL, ""),
        // #2673: the halfwidth ideographic full stop and a look-alike.
        ("security@yourbank\u{FF61}example", REAL, ""),
        ("yourbank\u{2024}example", REAL, ""),
        ("security@your\u{200B}bank.example", REAL, ""),
        ("\"security@yourbank.example\"", REAL, ""),
        ("<security@yourbank.example>", REAL, ""),
        ("\u{202E}moc.elpmaxe@oec", "x@example.net", ""),
        ("Ana Example", "ana@example.org", "Ana Example"),
        // The same organisation: no warning, the name stays.
        ("ana@example.org", "ana@example.org", "ana@example.org"),
        (
            "billing@example.org",
            "noreply@mail.example.org",
            "billing@example.org",
        ),
        // No usable address: nothing backs the claim, so it isn't shown
        // either (#2665).
        (LOOK_ALIKE, "", ""),
        (LOOK_ALIKE, "no-at-sign", ""),
        ("", REAL, ""),
    ];
    for &(name, addr, want) in table {
        assert_eq!(shown_sender_name(name, addr), want, "{name:?} <{addr}>");
    }
}

/// #2665: a name with no address beside it can't claim an address or a
/// domain; an ordinary name stays, joiners and right-to-left text included.
#[test]
fn a_name_with_no_address_cannot_claim_one() {
    for name in [
        LOOK_ALIKE,
        "yourbank.example",
        "YourBank.Example.",
        "Security <security@yourbank.example>",
        "\u{202E}elpmaxe.knabruoy",
    ] {
        assert_eq!(shown_sender_name(name, ""), "", "{name:?}");
        assert_eq!(sender_label(Some(name), None), "", "{name:?}");
    }
    for name in [
        "Alice Example",
        "Mr. Smith",
        "می\u{200c}خواهم",
        "क्\u{200d}ष",
        "مُحَمَّد",
        "עברית",
    ] {
        assert_eq!(shown_sender_name(name, ""), name, "{name:?}");
        assert_eq!(sender_label(Some(name), None), name, "{name:?}");
    }
}

/// #2678: a bare domain in typographic quotes, guillemets, CJK or fullwidth
/// brackets, or beside a symbol, is a claim like one in ASCII quotes: the
/// rows show the address, or nothing without one.
#[test]
fn a_domain_in_any_wrapper_is_no_sender_name() {
    for name in [
        "\u{201C}yourbank.example\u{201D}",
        "\u{00AB}yourbank.example\u{00BB}",
        "\u{300C}yourbank.example\u{300D}",
        "\u{FF08}yourbank.example\u{FF09}",
        "yourbank.example\u{2122}",
        "\u{2714} yourbank.example \u{2714}",
    ] {
        assert_eq!(shown_sender_name(name, REAL), "", "{name:?}");
        assert_eq!(sender_label(Some(name), Some(REAL)), REAL, "{name:?}");
        assert_eq!(shown_sender_name(name, ""), "", "{name:?}");
        assert_eq!(sender_label(Some(name), None), "", "{name:?}");
        assert_eq!(sender_label(Some(name), Some("")), "", "{name:?}");
    }
    // An ordinary name in quotes still shows.
    let name = "\u{201C}Alice Example\u{201D}";
    assert_eq!(shown_sender_name(name, REAL), name);
    assert_eq!(sender_label(Some(name), Some(REAL)), name);
}

#[test]
fn the_label_falls_back_to_the_address() {
    assert_eq!(sender_label(Some(LOOK_ALIKE), Some(REAL)), REAL);
    assert_eq!(sender_label(Some("Ana"), Some("ana@example.org")), "Ana");
    assert_eq!(sender_label(Some("  "), Some(REAL)), REAL);
    assert_eq!(sender_label(None, Some(REAL)), REAL);
    assert_eq!(sender_label(None, None), "");
    // Bidi controls never reach the label: dropped from a name, shown as
    // U+FFFD in an address (#2561).
    assert_eq!(
        sender_label(
            Some("\u{202E}moc.elpmaxe@oec"),
            Some("x\u{2066}@example.net")
        ),
        "x\u{FFFD}@example.net"
    );
}

/// #2583: a joiner an IDN domain allows shows in the row as it is; one a
/// Latin domain holds is still U+FFFD.
#[test]
fn a_joiner_an_idn_domain_allows_shows_in_the_row() {
    let persian = "ali@\u{0645}\u{06cc}\u{200c}\u{062e}\u{0648}\u{0627}\u{0647}\u{0645}.ir";
    assert_eq!(sender_label(None, Some(persian)), persian);
    assert_eq!(shown_sender_name("Ali", persian), "Ali");
    assert_eq!(
        sender_label(None, Some("ali@exa\u{200c}mple.com")),
        "ali@exa\u{FFFD}mple.com"
    );
    // #2612 review: a long quoted local part with an allowed-looking ZWJ is
    // marked by the real domain, not by an '@' left after a cut.
    let padded = format!(
        "\"{}@\u{0915}\u{094d}\u{200d}\u{0937}\"@evil.example",
        "a".repeat(990)
    );
    let shown = crate::messages::address_line(&padded);
    assert!(!shown.contains('\u{200d}'), "{shown:?}");
    assert!(shown.contains('\u{FFFD}'));
    // A name that is the sender's own IDN address shows (#2616); see
    // `a_name_keeps_the_joiners_its_script_needs`.
    assert_eq!(sender_label(Some(persian), Some(persian)), persian);
}

/// #2616: a name with a ZWNJ or ZWJ its script needs is shown with it, and
/// one that is the sender's own IDN address with an allowed ZWNJ is not
/// blanked. A name claiming another organisation through a joiner in a
/// Latin label still is: the check drops that joiner (#2614).
#[test]
fn a_name_keeps_the_joiners_its_script_needs() {
    let word = "\u{0645}\u{06cc}\u{200c}\u{062e}\u{0648}\u{0627}\u{0647}\u{0645}";
    let own = format!("ali@{word}.ir");
    assert_eq!(shown_sender_name(word, &own), word);
    assert_eq!(sender_label(Some(word), Some(&own)), word);
    let conjunct = "\u{0915}\u{094d}\u{200d}\u{0937}";
    assert_eq!(shown_sender_name(conjunct, REAL), conjunct);
    // The sender's own address as its name: the same organisation.
    assert_eq!(shown_sender_name(&own, &own), own);
    assert_eq!(sender_label(Some(&own), Some(&own)), own);
    // The same name from the domain without the joiner, another
    // registrable domain, is blanked, so the row shows that address.
    let without = "ali@\u{0645}\u{06cc}\u{062e}\u{0648}\u{0627}\u{0647}\u{0645}.ir";
    assert_eq!(shown_sender_name(&own, without), "");
    assert_eq!(sender_label(Some(&own), Some(without)), without);

    // A joiner in a Latin label is dropped by the check, so this name
    // claims ceo@example.com: blanked from another organisation, kept (with
    // its joiner, as display_line shows it) from example.com itself.
    let latin = "ceo@exa\u{200c}mple.com";
    assert_eq!(shown_sender_name(latin, "x@example.net"), "");
    assert_eq!(shown_sender_name(latin, "ceo@example.com"), latin);
    // Under a right-to-left override, and padded past the check's cap with
    // joiners (a run counts once there; display_line cuts the shown name
    // before its address).
    let rlo = format!("\u{202E}{}", latin.chars().rev().collect::<String>());
    assert_eq!(shown_sender_name(&rlo, "x@example.net"), "");
    let padded = format!("{}{latin}", "\u{200c}".repeat(10_000));
    assert_eq!(shown_sender_name(&padded, "x@example.net"), "");
    // A quoted local part holding a ZWNJ, the Persian domain after it.
    let quoted = format!("\"a\u{200c}b\"@{word}.ir");
    assert_eq!(shown_sender_name(&quoted, &own), quoted);
}

const FORGED: &str = "ceo@compa\u{1b}ny.example.com";
const FORGED_SHOWN: &str = "ceo@compa\u{FFFD}ny.example.com";

/// #2561: a control character in the address shows as U+FFFD, so the
/// address never looks like the clean one, and a name claiming the clean
/// one is checked against the address as shown: where the forgery is in
/// the organisation's domain, the name claims another organisation, so it
/// is dropped and the label falls to the marked address.
#[test]
fn an_address_with_a_hidden_character_is_shown_marked() {
    assert_eq!(sender_label(None, Some(FORGED)), FORGED_SHOWN);
    let forged_org = "ceo@compa\u{1b}ny.com";
    assert_eq!(shown_sender_name("ceo@company.com", forged_org), "");
    assert_eq!(
        sender_label(Some("ceo@company.com"), Some(forged_org)),
        "ceo@compa\u{FFFD}ny.com"
    );
    // A forged label under the same organisation is that organisation's
    // own business, as for any of its subdomains: the rule (M5-07) is by
    // organisation, so the name stays; the address shows marked wherever
    // it is shown.
    assert_eq!(
        shown_sender_name("ceo@company.example.com", FORGED),
        "ceo@company.example.com"
    );
    // An honest name still shows.
    assert_eq!(sender_label(Some("Ceo"), Some(FORGED)), "Ceo");
}

#[test]
fn a_very_long_look_alike_name_is_dropped() {
    let padded = format!("{LOOK_ALIKE}{}", " ".repeat(5_000));
    assert_eq!(shown_sender_name(&padded, REAL), "");
    let long = "a".repeat(10_000);
    assert!(!shown_sender_name(&long, REAL).is_empty());
    // Bidi controls past the check's cap, then the look-alike: the shown
    // text is the look-alike alone, so it is dropped too.
    let hidden = format!("{}{LOOK_ALIKE}", "\u{2066}".repeat(4_096));
    assert_eq!(shown_sender_name(&hidden, REAL), "");
    assert_eq!(sender_label(Some(&hidden), Some(REAL)), REAL);
    // The same with soft hyphens, which the shown name keeps (#1466
    // self-review): the check itself skips them before its cap.
    let hidden = format!("{}{LOOK_ALIKE}", "\u{AD}".repeat(5_000));
    assert_eq!(shown_sender_name(&hidden, REAL), "");
}

/// #2723 review: the reader and the reply share one rule, so a name padded in front of the claim with spaces, NBSP
/// or combining marks past the check's cap is dropped here as it is from a reply's entries.
#[test]
fn a_look_alike_name_padded_with_blanks_or_marks_is_dropped() {
    for pad in [" ", "\u{A0}", "\u{301}", "\u{301} "] {
        let padded = format!("{}{LOOK_ALIKE}", pad.repeat(5_000));
        assert!(
            phishing::name_claims_other(&padded, REAL),
            "padded with {pad:?}"
        );
        assert_eq!(shown_sender_name(&padded, REAL), "", "padded with {pad:?}");
    }
}

/// #2575 review: an address padded past the shown line's cut, in a quoted
/// local part, still has its domain checked.
#[test]
fn a_padded_address_still_has_its_domain_checked() {
    for pad in ["\u{200E}", "\u{200B}", "a"] {
        let addr = format!("\"x{}\"@attacker.example", pad.repeat(1_000));
        assert_eq!(
            shown_sender_name(LOOK_ALIKE, &addr),
            "",
            "padded with {pad:?}"
        );
        // The label is then the address, marked and cut to one line.
        let label = sender_label(Some(LOOK_ALIKE), Some(&addr));
        assert_ne!(label, LOOK_ALIKE, "padded with {pad:?}");
    }
    // The same organisation still keeps its name.
    let addr = format!("\"x{}\"@yourbank.example", "\u{200E}".repeat(1_000));
    assert_eq!(shown_sender_name(LOOK_ALIKE, &addr), LOOK_ALIKE);
}

fn account(store: &Store) -> AccountId {
    store
        .insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: "alice@example.org".into(),
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.org".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: "alice@example.org".into(),
        })
        .expect("account")
}

fn inbox(store: &Store, account: AccountId) -> FolderId {
    store
        .upsert_folder(&NewFolder {
            account_id: account,
            remote_name: "INBOX".into(),
            display_name: "Inbox".into(),
            delimiter: None,
            role: Some(FolderRole::Inbox),
            uidvalidity: None,
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("folder")
}

fn header(folder: FolderId, uid: u32, name: &str, addr: &str) -> NewMessageHeader {
    NewMessageHeader {
        folder_id: folder,
        uid,
        message_id_header: None,
        in_reply_to: None,
        references_json: "[]".into(),
        thread_id: None,
        subject: "Hi".into(),
        from_name: Some(name.into()),
        from_addr: Some(addr.into()),
        to_json: "[]".into(),
        cc_json: "[]".into(),
        date: i64::from(uid),
        internal_date: i64::from(uid),
        size: 1,
        flags: Flags::default(),
        keywords_json: "[]".into(),
        has_attachments: false,
        snippet: String::new(),
        attachment_names: None,
    }
}

/// The list row (`MessageSummary`, which conversation, search and Unified
/// Inbox rows are built with): the look-alike name is empty, the address
/// stays.
#[test]
fn list_rows_show_the_real_address() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("m.db").to_string_lossy().into_owned();
    let store = Store::open(&path).expect("store");
    let folder = inbox(&store, account(&store));
    for (uid, name, addr) in [
        (6, "", FORGED),
        (5, "security@your\u{AD}bank.example", REAL),
        (4, "Ana\u{202E}Example", "ana@example.org"),
        (3, LOOK_ALIKE, REAL),
        (2, "Ana Example", "ana@example.org"),
        (1, "ana@example.org", "ana@example.org"),
    ] {
        store
            .upsert_message_header(&header(folder, uid, name, addr))
            .expect("insert");
    }
    drop(store);
    let rows: Vec<MessageSummary> = list_messages(path, folder.0, 0, 10).expect("list");
    let shown: Vec<(&str, &str)> = rows
        .iter()
        .map(|r| (r.from_name.as_str(), r.from_addr.as_str()))
        .collect();
    assert_eq!(
        shown,
        [
            // #2561: the row shows where the hidden character is.
            ("", FORGED_SHOWN),
            // A soft hyphen hides nothing from the check (#1466 review).
            ("", REAL),
            // An honest name stays, with its bidi controls removed.
            ("AnaExample", "ana@example.org"),
            ("", REAL),
            ("Ana Example", "ana@example.org"),
            ("ana@example.org", "ana@example.org"),
        ]
    );
}

/// #2561: the reader's header shows the sender's address marked as the
/// list row does.
#[test]
fn the_reader_shows_a_hidden_character_in_the_address() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("m.db").to_string_lossy().into_owned();
    let store = Store::open(&path).expect("store");
    let folder = inbox(&store, account(&store));
    let id = store
        .upsert_message_header(&header(folder, 1, "Ceo", FORGED))
        .expect("insert");
    let raw = format!("From: Ceo <{FORGED}>\r\nSubject: Hi\r\n\r\nHi\r\n");
    assert!(store.store_body(id, raw.as_bytes(), 1).expect("body"));
    drop(store);
    let m = crate::messages::get_message(path, id.0, false).expect("message");
    assert_eq!(m.from.email, FORGED_SHOWN);
    assert_eq!(m.from.name, "Ceo");
}

/// #2665: with no usable address, the reader drops a name that claims one;
/// an ordinary name stays. With no body there is no banner either, so a
/// look-alike beside a real address goes too (#2674).
#[test]
fn the_reader_drops_a_claim_with_no_address() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("m.db").to_string_lossy().into_owned();
    let store = Store::open(&path).expect("store");
    let folder = inbox(&store, account(&store));
    let mut ids = Vec::new();
    for (uid, name, addr) in [
        (1, LOOK_ALIKE, ""),
        (2, "yourbank.example", "no-at-sign"),
        (3, "Alice Example", ""),
        (4, LOOK_ALIKE, REAL),
    ] {
        ids.push(
            store
                .upsert_message_header(&header(folder, uid, name, addr))
                .expect("insert"),
        );
    }
    drop(store);
    let names: Vec<String> = ids
        .iter()
        .map(|id| {
            crate::messages::get_message(path.clone(), id.0, false)
                .expect("message")
                .from
                .name
        })
        .collect();
    assert_eq!(names, ["", "", "Alice Example", ""]);
}

/// #2674: a look-alike stays in the reader only beside its banner. With
/// the header stored and no body there is no sender check, and a body whose
/// own From claims nothing gives no banner: either way the name is dropped
/// as in the rows.
#[test]
fn the_reader_drops_a_look_alike_without_its_banner() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("m.db").to_string_lossy().into_owned();
    let store = Store::open(&path).expect("store");
    let folder = inbox(&store, account(&store));
    let no_body = store
        .upsert_message_header(&header(folder, 1, LOOK_ALIKE, REAL))
        .expect("insert");
    let honest = store
        .upsert_message_header(&header(folder, 2, "Alice Example", REAL))
        .expect("insert");
    let with_body = store
        .upsert_message_header(&header(folder, 3, LOOK_ALIKE, REAL))
        .expect("insert");
    let raw = format!("From: \"{LOOK_ALIKE}\" <{REAL}>\r\nSubject: Hi\r\n\r\nHi\r\n");
    assert!(store
        .store_body(with_body, raw.as_bytes(), 1)
        .expect("body"));
    // The stored header names the bank, but the body's own From doesn't: the
    // check finds nothing, so no banner shows and the name goes.
    let other_from = store
        .upsert_message_header(&header(folder, 4, LOOK_ALIKE, REAL))
        .expect("insert");
    let plain = format!("From: Ceo <{REAL}>\r\nSubject: Hi\r\n\r\nHi\r\n");
    assert!(store
        .store_body(other_from, plain.as_bytes(), 1)
        .expect("body"));
    let two_froms = store
        .upsert_message_header(&header(folder, 5, LOOK_ALIKE, REAL))
        .expect("insert");
    let raw = format!(
        "From: \"{LOOK_ALIKE}\" <{REAL}>\r\nFrom: \"security@otherbank.example\" <{REAL}>\r\nSubject: Hi\r\n\r\nHi\r\n"
    );
    assert!(store
        .store_body(two_froms, raw.as_bytes(), 1)
        .expect("body"));
    drop(store);
    let read = |id: mailcrane_store::MessageId| {
        crate::messages::get_message(path.clone(), id.0, false).expect("message")
    };
    let m = read(no_body);
    assert!(m.sender_check.is_none());
    assert_eq!((m.from.name.as_str(), m.from.email.as_str()), ("", REAL));
    assert_eq!(read(honest).from.name, "Alice Example");
    // With the banner, the name stays for it to name.
    let m = read(with_body);
    assert!(m.sender_check.is_some());
    assert_eq!(m.from.name, LOOK_ALIKE);
    // Two From headers: the parser reads the last, which claims another
    // bank; the stored header names this one. The banner doesn't name the stored
    // name's claim, so the name goes.
    let m = read(two_froms);
    assert_eq!(
        m.sender_check
            .and_then(|c| c.display_name_warning)
            .map(|w| w.claimed)
            .as_deref(),
        Some("security@otherbank.example")
    );
    assert_eq!(m.from.name, "");
    let m = read(other_from);
    assert!(m
        .sender_check
        .is_some_and(|c| c.display_name_warning.is_none()));
    assert_eq!(m.from.name, "");
}

#[test]
fn notifications_show_the_real_address() {
    let store = Store::open_in_memory().expect("store");
    let id = account(&store);
    let account = store.get_account(id).expect("get").expect("account");
    let mail = |name: &str, addr: &str| NewMail {
        message_id: MessageId(1),
        account_id: id,
        subject: "Hi".into(),
        from_name: Some(name.into()),
        from_addr: Some(addr.into()),
        internal_date: 1,
        key: "k".into(),
    };
    let n = NewMailNotification::from_store(mail(LOOK_ALIKE, REAL), &account);
    assert_eq!(n.sender, REAL);
    let n = NewMailNotification::from_store(mail("Ana", "ana@example.org"), &account);
    assert_eq!(n.sender, "Ana");
    let n = NewMailNotification::from_store(mail(" ", REAL), &account);
    assert_eq!(n.sender, REAL);
    // #2561: a hidden character in the address shows as U+FFFD.
    let n = NewMailNotification::from_store(mail("", FORGED), &account);
    assert_eq!(n.sender, FORGED_SHOWN);
    // Invisible characters hide nothing (#1466 review).
    let n =
        NewMailNotification::from_store(mail("security@your\u{AD}bank.example", REAL), &account);
    assert_eq!(n.sender, REAL);
}

/// #2672: an address with no organisation that shows one by itself
/// (`<yourbank.example>`, `<security@yourbank.example@>`) is no sender in
/// the label, the rows and the reader; an ordinary one still shows.
#[test]
fn an_address_claiming_a_domain_by_itself_is_no_sender() {
    const CLAIMS: [&str; 2] = ["yourbank.example", "security@yourbank.example@"];
    for addr in CLAIMS {
        assert_eq!(sender_label(Some(""), Some(addr)), "", "{addr:?}");
        assert_eq!(sender_label(None, Some(addr)), "", "{addr:?}");
        // A name that claims nothing still shows.
        assert_eq!(
            sender_label(Some("Support Inc."), Some(addr)),
            "Support Inc.",
            "{addr:?}"
        );
    }
    assert_eq!(sender_label(None, Some("no-at-sign")), "no-at-sign");
    assert_eq!(sender_label(None, Some(REAL)), REAL);

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("m.db").to_string_lossy().into_owned();
    let store = Store::open(&path).expect("store");
    let folder = inbox(&store, account(&store));
    let addrs = [CLAIMS[0], CLAIMS[1], REAL];
    let ids: Vec<_> = (1..)
        .zip(addrs)
        .map(|(uid, addr)| {
            store
                .upsert_message_header(&header(folder, uid, "Support Inc.", addr))
                .expect("insert")
        })
        .collect();
    drop(store);
    let mut rows: Vec<MessageSummary> = list_messages(path.clone(), folder.0, 0, 10).expect("list");
    rows.sort_by_key(|r| r.id);
    let shown: Vec<(&str, &str)> = rows
        .iter()
        .map(|r| (r.from_name.as_str(), r.from_addr.as_str()))
        .collect();
    assert_eq!(
        shown,
        [
            ("Support Inc.", ""),
            ("Support Inc.", ""),
            ("Support Inc.", REAL)
        ]
    );
    let emails: Vec<String> = ids
        .iter()
        .map(|id| {
            crate::messages::get_message(path.clone(), id.0, false)
                .expect("message")
                .from
                .email
        })
        .collect();
    assert_eq!(emails, ["", "", REAL]);
    // "Create rule" gets nothing for an address with no organisation
    // (#2672 self-review): `contains yourbank.example` would catch the real
    // bank's mail. An ordinary one is the stored address.
    let rule_senders: Vec<String> = ids
        .iter()
        .map(|id| {
            crate::messages::get_message(path.clone(), id.0, false)
                .expect("message")
                .rule_sender
        })
        .collect();
    assert_eq!(rule_senders, ["", "", REAL]);
    // The crypto banner names no address the reader hides (#2702 review): a
    // key stored for one (Autocrypt) would otherwise show it in a trusted,
    // maybe positive, banner.
    let crypto_senders: Vec<String> = ids
        .iter()
        .map(|id| {
            crate::messages::get_message(path.clone(), id.0, false)
                .expect("message")
                .crypto_sender
        })
        .collect();
    assert_eq!(crypto_senders, ["", "", REAL]);
}

/// #2672 review: a hidden character after the last `@` makes the domain
/// another organisation's, so the address still claims the bank's by itself.
#[test]
fn a_hidden_character_after_the_last_at_still_claims() {
    const HIDDEN: &str = "security@yourbank.example@yourbank.example\u{AD}";
    assert_eq!(shown_sender_addr(HIDDEN), "");
    assert_eq!(sender_label(None, Some(HIDDEN)), "");
    assert_eq!(reader_addr(HIDDEN), "yourbank.example\u{FFFD}");
    assert_eq!(shown_sender_addr("yourbank.example@"), "");
    assert_eq!(reader_addr("yourbank.example@"), "");
}

/// #2672 self-review: the reader reads the address's organisation as the
/// claim check does, trimmed and with hidden characters marked: a domain of
/// blanks or hidden characters only is none (no sender, no warning), and
/// blanks around a real one aren't part of it.
#[test]
fn the_reader_reads_the_real_domain_as_the_check_does() {
    for addr in [
        "security@yourbank.example@\u{AD}",
        "security@yourbank.example@ ",
        "security@yourbank.example@\u{200B}",
    ] {
        assert_eq!(reader_addr(addr), "", "{addr:?}");
        assert_eq!(phishing::address_claim_warning(addr), None, "{addr:?}");
        assert_eq!(rule_addr(addr), "", "{addr:?}");
    }
    assert_eq!(
        reader_addr("security@yourbank.example@attacker.example "),
        "attacker.example"
    );
    assert_eq!(
        rule_addr("security@yourbank.example@attacker.example"),
        "security@yourbank.example@attacker.example"
    );
    assert_eq!(rule_addr("ana@example.org"), "ana@example.org");
}

/// #2672 self-review: the reader's To and Cc show an address that claims
/// another organisation by itself as the sender's: its real domain, or
/// nothing without one. One with no name and nothing to show is left out,
/// not shown as an empty entry (#2672 review).
#[test]
fn the_readers_recipients_show_no_address_claim() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("m.db").to_string_lossy().into_owned();
    let store = Store::open(&path).expect("store");
    let folder = inbox(&store, account(&store));
    let id = store
        .upsert_message_header(&header(folder, 1, "Ana", "ana@example.org"))
        .expect("insert");
    let raw = "From: Ana <ana@example.org>\r\n\
               To: <yourbank.example>, Your Bank <\"security@yourbank.example\"@attacker.example>, Bob <bob@example.com>\r\n\
               Cc: \"Support\" <yourbank.example>\r\n\
               Subject: Hi\r\n\r\nHi\r\n";
    assert!(store.store_body(id, raw.as_bytes(), 1).expect("body"));
    drop(store);
    let m = crate::messages::get_message(path, id.0, false).expect("message");
    let to: Vec<(&str, &str)> =
        m.to.iter()
            .map(|a| (a.name.as_str(), a.email.as_str()))
            .collect();
    assert_eq!(
        to,
        [
            ("Your Bank", "attacker.example"),
            ("Bob", "bob@example.com")
        ]
    );
    for a in &m.cc {
        assert!(!a.email.contains("yourbank"), "{a:?}");
    }
}

/// #2672 review: an address that claims the bank through a second `@`
/// shows in the reader as its real domain, with a banner naming the claim,
/// and not the address again; "Create rule" still gets the address.
#[test]
fn the_reader_shows_the_real_domain_of_an_address_claim() {
    const CLAIM: &str = "security@yourbank.example@attacker.example";
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("m.db").to_string_lossy().into_owned();
    let store = Store::open(&path).expect("store");
    let folder = inbox(&store, account(&store));
    let mut ids = Vec::new();
    for (uid, name) in [(1, "Your Bank"), (2, "yourbank.example")] {
        let id = store
            .upsert_message_header(&header(folder, uid, name, CLAIM))
            .expect("insert");
        let raw = format!(
            "From: \"{name}\" <\"security@yourbank.example\"@attacker.example>\r\n\
             Subject: Hi\r\n\r\nHi\r\n"
        );
        assert!(store.store_body(id, raw.as_bytes(), 1).expect("body"));
        ids.push(id);
    }
    drop(store);
    for (id, (claimed, in_address)) in ids.into_iter().zip([
        ("security@yourbank.example", true),
        // The name's claim: the banner's real sender is the domain too.
        ("yourbank.example", false),
    ]) {
        let m = crate::messages::get_message(path.clone(), id.0, false).expect("message");
        assert_eq!(m.from.email, "attacker.example");
        assert_eq!(m.rule_sender, CLAIM);
        // The banner names neither the claim nor its domain (#2861 review).
        assert_eq!(m.crypto_sender, "");
        let w = m
            .sender_check
            .and_then(|c| c.display_name_warning)
            .expect("warns");
        assert_eq!(w.claimed, claimed);
        assert_eq!(w.actual, "attacker.example");
        assert_eq!(w.in_address, in_address);
    }
}

/// Self-review: an address padded past the warning's 320-character cut
/// still has its real domain named in the banner.
#[test]
fn the_banner_names_the_domain_of_a_long_address_claim() {
    let padded = format!(
        "\"security@yourbank.example{}\"@attacker.example",
        "x".repeat(400)
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("m.db").to_string_lossy().into_owned();
    let store = Store::open(&path).expect("store");
    let folder = inbox(&store, account(&store));
    let id = store
        .upsert_message_header(&header(folder, 1, "Your Bank", &padded))
        .expect("insert");
    let raw = format!("From: Your Bank <{padded}>\r\nSubject: Hi\r\n\r\nHi\r\n");
    assert!(store.store_body(id, raw.as_bytes(), 1).expect("body"));
    drop(store);
    let m = crate::messages::get_message(path, id.0, false).expect("message");
    let w = m
        .sender_check
        .and_then(|c| c.display_name_warning)
        .expect("warns");
    assert!(w.in_address);
    assert_eq!(w.actual, "attacker.example");
    assert_eq!(m.from.email, "attacker.example");
}

/// Listing 500 rows with 4,096-character look-alike names stays quick: the
/// check caps its input at 4,096 characters.
#[test]
fn five_hundred_long_names_list_quickly() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("m.db").to_string_lossy().into_owned();
    let store = Store::open(&path).expect("store");
    let folder = inbox(&store, account(&store));
    let name = format!("{} {LOOK_ALIKE}", "a".repeat(4_095 - LOOK_ALIKE.len()));
    for uid in 1..=500 {
        store
            .upsert_message_header(&header(folder, uid, &name, REAL))
            .expect("insert");
    }
    drop(store);
    let start = std::time::Instant::now();
    let rows = list_messages(path, folder.0, 0, 500).expect("list");
    assert_eq!(rows.len(), 500);
    assert!(rows.iter().all(|r| r.from_name.is_empty()));
    // Generous: a debug build on a loaded runner; the point is no blow-up.
    assert!(start.elapsed() < std::time::Duration::from_secs(10));
}

/// #2625: a name that shows nothing (only invisible characters, alone or
/// with spaces) falls back to the address, as a blank one does; a name with
/// visible text keeps the joiners its script needs.
#[test]
fn a_name_that_shows_nothing_falls_back_to_the_address() {
    let joiners = "\u{200c}".repeat(10_000);
    let padded_ana = format!("{joiners}Ana");
    let only_joiners = format!("{joiners}\u{200d}");
    let many_marks = "\u{300}".repeat(10_000);
    let marks_then_ana = format!("{}Ana", "\u{300}".repeat(998));
    // (name, address, label)
    let table: &[(&str, &str, &str)] = &[
        ("\u{200b}", REAL, REAL),
        ("\u{200c}\u{200d}", REAL, REAL),
        (" \u{200b} \u{2060}\u{feff} ", REAL, REAL),
        ("\u{3164}\u{2800}", REAL, REAL),
        (&only_joiners, "ana@example.org", "ana@example.org"),
        ("", REAL, REAL),
        ("   ", REAL, REAL),
        // #2648: non-spacing marks (Mn) with no letter under them only float.
        ("\u{336}\u{336}\u{300}", REAL, REAL),
        ("\u{300}", REAL, REAL),
        ("\u{345}", REAL, REAL),
        ("\u{93c}\u{94d}", REAL, REAL),
        ("\u{64b}\u{651}", REAL, REAL),
        (" \u{200b}\u{301} ", REAL, REAL),
        (&many_marks, REAL, REAL),
        // The line's 998-character cut leaves only marks, so the address shows.
        (&marks_then_ana, "ana@example.org", "ana@example.org"),
        // A letter keeps its marks: before it or after it, the line shows.
        ("e\u{301}", "a@example.org", "e\u{301}"),
        ("\u{300}A", "a@example.org", "\u{300}A"),
        ("हिन्दी", "a@example.in", "हिन्दी"),
        ("مُحَمَّد", "a@example.sa", "مُحَمَّد"),
        ("ก็", "a@example.th", "ก็"),
        ("Vie\u{323}\u{302}t", "a@example.vn", "Vie\u{323}\u{302}t"),
        // Only Mn counts, as in the app: a spacing mark (Mc) and an enclosing
        // mark (Me) alone stay a name, today's result, pinned.
        ("\u{93e}", "a@example.in", "\u{93e}"),
        ("\u{20dd}", "a@example.org", "\u{20dd}"),
        // Visible text stays, with the joiners it needs.
        ("Ana", "ana@example.org", "Ana"),
        ("می\u{200c}خواهم", "a@example.ir", "می\u{200c}خواهم"),
        ("क्\u{200d}ष", "a@example.in", "क्\u{200d}ष"),
        ("👩\u{200d}💻", "a@example.org", "👩\u{200d}💻"),
    ];
    for &(name, addr, want) in table {
        assert_eq!(
            sender_label(Some(name), Some(addr)),
            want,
            "{name:?} <{addr}>"
        );
        let shown = shown_sender_name(name, addr);
        if want == addr {
            assert_eq!(shown, "", "{name:?}: the list row's name is blank too");
        } else {
            assert_eq!(shown, want, "{name:?}");
        }
    }
    // A visible name pushed past the line's 998-character cut by invisible
    // padding (same organisation, so the name isn't dropped as a look-alike):
    // what would show is padding only, so the address shows.
    assert_eq!(
        sender_label(Some(&padded_ana), Some("ana@example.org")),
        "ana@example.org"
    );
    assert_eq!(shown_sender_name(&padded_ana, "ana@example.org"), "");
    // #2648: a name of marks only, with no address to fall back to.
    assert_eq!(sender_label(Some("\u{336}\u{300}"), None), "");
    // An invisible address isn't blank: each hidden character shows as
    // U+FFFD (#2561), so the label never looks empty.
    assert_eq!(
        sender_label(Some("\u{336}\u{300}"), Some("\u{200b}")),
        "\u{fffd}"
    );
    assert_eq!(sender_label(None, None), "");
    assert_eq!(name_line("\u{336}\u{336}\u{300}"), "");
    assert_eq!(name_line(&many_marks), "");
    assert_eq!(name_line("e\u{301}"), "e\u{301}");
}

/// The claims #2717 and #2718 name: an address, a bare domain, and an
/// address reversed by a bidi override (shown as "ceo@example.com").
const CLAIMS: [&str; 3] = [LOOK_ALIKE, "YourBank.Example.", "\u{202E}moc.elpmaxe@oec"];

/// A message from `"name" <addr>`, header stored and, with `body`, the body
/// too, its own From the same; returns its id.
fn from_message(
    store: &Store,
    folder: FolderId,
    uid: u32,
    name: &str,
    addr: &str,
    body: bool,
) -> i64 {
    let id = store
        .upsert_message_header(&header(folder, uid, name, addr))
        .expect("insert");
    if body {
        let raw = format!(
            "From: \"{name}\" <{addr}>\r\nTo: Alice <alice@example.org>\r\n\
             Subject: Hi\r\n\r\nHi\r\n"
        );
        assert!(store.store_body(id, raw.as_bytes(), 1).expect("body"));
    }
    id.0
}

/// The quote line the app builds (`quoteHeader`, the date-less form): the
/// quote name, else the address the reader shows, else "Unknown sender".
fn quote_line(m: &crate::messages::MessageDetail) -> String {
    let sender = [m.quote_name.as_str(), m.from.email.as_str()]
        .into_iter()
        .find(|s| !s.trim().is_empty())
        .unwrap_or("Unknown sender");
    format!("{sender} wrote:")
}

/// #2717: a reply's quote line takes the name the rows show, so a look-alike
/// the reader keeps for its banner is not quoted: the line names the real
/// address. A harmless name still leads. The reader's own From is unchanged.
#[test]
fn the_quote_name_is_the_rows_name() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("m.db").to_string_lossy().into_owned();
    let store = Store::open(&path).expect("store");
    let folder = inbox(&store, account(&store));
    let mut uid = 0;
    let mut cases = Vec::new();
    for body in [true, false] {
        for claim in CLAIMS {
            uid += 1;
            cases.push((
                from_message(&store, folder, uid, claim, REAL, body),
                claim,
                "",
            ));
        }
        uid += 1;
        cases.push((
            from_message(&store, folder, uid, "Ana", "ana@example.org", body),
            "Ana",
            "Ana",
        ));
        // A claim with no address to back it (#2665).
        uid += 1;
        cases.push((
            from_message(&store, folder, uid, LOOK_ALIKE, "", body),
            LOOK_ALIKE,
            "",
        ));
    }
    drop(store);
    let first = cases.first().map(|c| c.0).expect("a case");
    let rows = list_messages(path.clone(), folder.0, 0, 50).expect("list");
    for (id, claim, want) in cases {
        let m = crate::messages::get_message(path.clone(), id, false).expect("message");
        assert_eq!(m.quote_name, want, "{claim:?}");
        // The oracle: the list row's name for the same message.
        let row = rows.iter().find(|r| r.id == id).expect("row");
        assert_eq!(m.quote_name, row.from_name, "{claim:?}");
        let line = quote_line(&m);
        assert!(!line.to_lowercase().contains("yourbank"), "{line}");
        assert!(!line.contains("elpmaxe"), "{line}");
        if want.is_empty() {
            let addr = if m.from.email.is_empty() {
                "Unknown sender"
            } else {
                REAL
            };
            assert_eq!(line, format!("{addr} wrote:"), "{claim:?}");
        } else {
            assert_eq!(line, "Ana wrote:");
        }
    }
    // The reader keeps the look-alike beside its banner, as before (#2674).
    let m = crate::messages::get_message(path, first, false).expect("message");
    assert!(m.sender_check.is_some());
    assert_eq!(m.from.name, LOOK_ALIKE);
    assert_eq!(m.quote_name, "");
}

/// #2717: a reply and a reply-all to a look-alike sender carry the warning-
/// free line into the draft, which keeps it through save and get (it is the
/// draft's text; nothing re-derives it). The forward block is left as is
/// (decision in #2717): it shows the real address beside the name.
#[test]
fn a_reply_keeps_the_warning_free_quote_line() {
    use crate::compose::{prepare_reply, ReplyKind};
    use crate::drafts::{get_draft, save_draft};
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("m.db").to_string_lossy().into_owned();
    let store = Store::open(&path).expect("store");
    let folder = inbox(&store, account(&store));
    let id = from_message(&store, folder, 1, LOOK_ALIKE, REAL, true);
    drop(store);
    let m = crate::messages::get_message(path.clone(), id, false).expect("message");
    let line = quote_line(&m);
    assert_eq!(line, format!("{REAL} wrote:"));
    for kind in [ReplyKind::Reply, ReplyKind::ReplyAll] {
        let draft = prepare_reply(path.clone(), id, kind, line.clone()).expect("reply");
        assert!(draft.body_text.contains(&line), "{kind:?}");
        assert!(!draft.body_text.contains("yourbank"), "{kind:?}");
        let saved = save_draft(path.clone(), None, draft).expect("save");
        let back = get_draft(path.clone(), saved).expect("get");
        assert!(back.body_text.contains(&line), "{kind:?}");
        assert!(!back.body_text.contains("yourbank"), "{kind:?}");
    }
    let forward =
        prepare_reply(path, id, ReplyKind::Forward, "Forwarded message".into()).expect("forward");
    // #2864: a forward's quoted From writes the bare address for a name that claims another organisation.
    assert!(
        forward.body_text.contains(&format!("\nFrom: {REAL}\n")),
        "{}",
        forward.body_text
    );
    assert!(
        !forward.body_text.contains("yourbank"),
        "{}",
        forward.body_text
    );
}

/// #2718: a To or Cc name that claims another organisation is dropped in the
/// reader, as the rows drop a sender's: no banner checks a recipient. The
/// address shows instead; a harmless name and a name equal to its own
/// address stay; a claim with no address leaves no empty entry.
#[test]
fn the_readers_recipients_drop_a_look_alike_name() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("m.db").to_string_lossy().into_owned();
    let store = Store::open(&path).expect("store");
    let folder = inbox(&store, account(&store));
    let id = store
        .upsert_message_header(&header(folder, 1, "Ana", "ana@example.org"))
        .expect("insert");
    let raw = format!(
        "From: Ana <ana@example.org>\r\n\
         To: \"{}\" <x@attacker.example>, Bob Jones <bob@example.org>, \"{}\" <y@attacker.example>\r\n\
         Cc: \"{}\" <z@attacker.example>, \"bob@example.org\" <bob@example.org>, \"ceo@example.com\" <>\r\n\
         Subject: Hi\r\n\r\nHi\r\n",
        CLAIMS[0], CLAIMS[1], CLAIMS[2]
    );
    assert!(store.store_body(id, raw.as_bytes(), 1).expect("body"));
    drop(store);
    let m = crate::messages::get_message(path.clone(), id.0, false).expect("message");
    let pairs = |list: &[crate::messages::MessageAddress]| -> Vec<(String, String)> {
        list.iter()
            .map(|a| (a.name.clone(), a.email.clone()))
            .collect()
    };
    let own = |n: &str, e: &str| (n.to_owned(), e.to_owned());
    assert_eq!(
        pairs(&m.to),
        [
            own("", "x@attacker.example"),
            own("Bob Jones", "bob@example.org"),
            own("", "y@attacker.example"),
        ]
    );
    assert_eq!(
        pairs(&m.cc),
        [
            own("", "z@attacker.example"),
            own("bob@example.org", "bob@example.org"),
        ]
    );
    // Reply-all takes its recipients from the stored header, not from
    // `MessageDetail`: each look-alike entry is still addressed to its real
    // address (#2718 paths), as the address alone: the name is dropped by
    // the same rule (#2723).
    let all = crate::compose::prepare_reply(
        path,
        id.0,
        crate::compose::ReplyKind::ReplyAll,
        "Ana wrote:".into(),
    )
    .expect("reply-all");
    let addressed = all.to.iter().chain(&all.cc).cloned().collect::<Vec<_>>();
    for real in [
        "x@attacker.example",
        "y@attacker.example",
        "z@attacker.example",
    ] {
        assert!(
            addressed.iter().any(|e| e == real),
            "{real} in {addressed:?}"
        );
    }
}

/// #2702 review: the banner names the address the key was checked against
/// exactly, or no one; never one cut short (which could drop the real domain
/// at its end) or with a hidden character shown as U+FFFD. #2861 review: nor
/// a claim of another organisation, nor one padded with visible whitespace.
#[test]
fn the_crypto_banner_names_the_checked_address_or_no_one() {
    assert_eq!(crypto_addr("ana@example.org"), "ana@example.org");
    let claim = "security@yourbank.example@attacker.example";
    assert_eq!(crypto_addr(claim), "");
    assert_eq!(crypto_addr("security@yourbank.example@"), "");
    assert_eq!(crypto_addr(""), "");
    let padded = format!(
        "security@yourbank.example{}@attacker.example",
        "x".repeat(mailcrane_mime::limits::MAX_SHOWN_CHARS)
    );
    assert_eq!(crypto_addr(&padded), "");
    assert_eq!(crypto_addr("ceo@compa\u{1b}ny.example.com"), "");
    // Visible padding under the length cap (#2861 review, finding 2).
    for pad in [" ", "\u{3000}"] {
        let padded = format!(
            "\"security@yourbank.example{}\"@attacker.example",
            pad.repeat(300)
        );
        assert!(padded.chars().count() < mailcrane_mime::limits::MAX_SHOWN_CHARS);
        assert_eq!(crypto_addr(&padded), "", "{pad:?}");
        let quoted = format!("\"ana{}smith\"@example.org", pad.repeat(300));
        assert_eq!(crypto_addr(&quoted), "", "{pad:?}");
    }
}

/// #2723: the reader's names and the names a reply carries go by one rule,
/// core's `phishing::name_claims_other`.
#[test]
fn the_shown_name_follows_the_rule_a_reply_uses() {
    for (name, addr) in [
        ("YourBank.Example.", "y@attacker.example"),
        ("ceo@example.com", "z@attacker.example"),
        ("security@yourbank.example", ""),
        ("Ann Lee", "ann@example.com"),
        ("Example Corp", "a@example.com"),
        ("a@example.com", "a@example.com"),
    ] {
        assert_eq!(
            shown_sender_name(name, addr).is_empty(),
            phishing::name_claims_other(name, addr),
            "{name} <{addr}>"
        );
    }
}
