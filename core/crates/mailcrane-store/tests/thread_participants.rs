//! A conversation row's senders come as (name, address) pairs, so the apps
//! can show the address for a look-alike name (#1466).

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

fn header(
    folder_id: FolderId,
    uid: u32,
    name: Option<&str>,
    addr: Option<&str>,
) -> NewMessageHeader {
    NewMessageHeader {
        folder_id,
        uid,
        message_id_header: Some(format!("<{uid}@example.org>")),
        in_reply_to: None,
        references_json: "[]".into(),
        thread_id: None,
        subject: "Plan".into(),
        from_name: name.map(Into::into),
        from_addr: addr.map(Into::into),
        to_json: "[]".into(),
        cc_json: "[]".into(),
        date: i64::from(uid),
        internal_date: i64::from(uid),
        size: 10,
        flags: Flags::default(),
        keywords_json: "[]".into(),
        has_attachments: false,
        snippet: String::new(),
        attachment_names: Vec::new(),
    }
}

fn setup() -> Result<(Store, FolderId, ThreadId), Box<dyn std::error::Error>> {
    let s = Store::open_in_memory()?;
    let account = s.insert_account(&NewAccount {
        display_name: "Alice".into(),
        email: "alice@example.org".into(),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 587,
        smtp_security: Security::Starttls,
        username: "alice".into(),
    })?;
    let folder = s.upsert_folder(&NewFolder {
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
    })?;
    let thread = s.create_thread(account, "plan", 0)?;
    Ok((s, folder, thread))
}

/// Adds the messages, the first oldest, to the thread from `uid` on.
fn add(
    s: &Store,
    folder: FolderId,
    thread: ThreadId,
    uid: u32,
    senders: &[(Option<&str>, Option<&str>)],
) -> R {
    for (uid, (name, addr)) in (uid..).zip(senders) {
        let id = s.upsert_message_header(&header(folder, uid, *name, *addr))?;
        s.set_message_thread(id, thread, "plan", 0, i64::from(uid))?;
    }
    Ok(())
}

type Pairs = Vec<(Option<String>, Option<String>)>;

fn pairs(list: &[(Option<&str>, &str)]) -> Pairs {
    list.iter()
        .map(|(n, a)| (n.map(Into::into), Some((*a).to_owned())))
        .collect()
}

#[test]
fn participants_are_name_and_address_pairs_newest_first() -> R {
    let (s, folder, thread) = setup()?;
    let look_alike = (
        Some("security@yourbank.example"),
        Some("x@attacker.example"),
    );
    let senders = [
        (Some("Ana"), Some("ana@example.org")),
        look_alike,
        look_alike,
        (Some(" "), None),
        (None, None),
    ];
    add(&s, folder, thread, 1, &senders)?;
    // Newer still: the same address under nine other names, which mustn't
    // push Ana out (at most PAIRS_PER_ADDRESS per address, newest first).
    let names: Vec<String> = (0..9)
        .map(|i| format!("security{i}@yourbank.example"))
        .collect();
    let flood: Vec<_> = names
        .iter()
        .map(|n| (Some(n.as_str()), look_alike.1))
        .collect();
    add(&s, folder, thread, 10, &flood)?;
    let rows = s.list_threads(folder, 0, 10)?;
    let attacker = "x@attacker.example";
    let want = pairs(&[
        (Some("security8@yourbank.example"), attacker),
        (Some("security7@yourbank.example"), attacker),
        (Some("security6@yourbank.example"), attacker),
        (Some("Ana"), "ana@example.org"),
    ]);
    assert_eq!(
        rows[0].participants, want,
        "repeats once, blank senders left out, 3 per address"
    );
    Ok(())
}

/// #1466 review: people who share an address (notification senders, lists
/// that rewrite From) each stay, a blank name doesn't replace an older real
/// one, and many addresses under one name leave room for the others.
#[test]
fn people_who_share_an_address_each_stay() -> R {
    let (s, folder, thread) = setup()?;
    let hub = Some("notifications@github.example");
    let mut senders = vec![
        // The oldest: Bob again, in other case, so not a new pair.
        (Some("bob"), Some("BOB@example.org")),
        (Some("Cy"), Some("cy@example.org")),
        (Some("Bob"), Some("bob@example.org")),
    ];
    let plus: Vec<String> = (1..=8)
        .map(|i| format!("support+{i}@example.org"))
        .collect();
    senders.extend(plus.iter().map(|a| (Some("Support"), Some(a.as_str()))));
    senders.extend([
        (Some("Ana"), hub),
        (Some("Bob"), hub),
        (Some("Cy"), hub),
        (Some("Di"), Some("di@example.org")),
        (None, Some("di@example.org")),
    ]);
    add(&s, folder, thread, 1, &senders)?;
    let rows = s.list_threads(folder, 0, 10)?;
    let hub = "notifications@github.example";
    let mut want = pairs(&[
        (None, "di@example.org"),
        (Some("Di"), "di@example.org"),
        (Some("Cy"), hub),
        (Some("Bob"), hub),
        (Some("Ana"), hub),
    ]);
    want.extend(
        plus.iter()
            .rev()
            .map(|a| (Some("Support".to_owned()), Some(a.clone()))),
    );
    want.extend(pairs(&[
        (Some("Bob"), "bob@example.org"),
        (Some("Cy"), "cy@example.org"),
    ]));
    assert_eq!(rows[0].participants, want);
    Ok(())
}
