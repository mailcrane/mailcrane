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
    }
}

#[test]
fn participants_are_name_and_address_pairs_newest_first() -> R {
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
    for (uid, (name, addr)) in (1u32..).zip(senders) {
        let id = s.upsert_message_header(&header(folder, uid, name, addr))?;
        s.set_message_thread(id, thread, "plan", 0, i64::from(uid))?;
    }
    // Newer still: the same address under nine other names, which mustn't
    // push Ana out (one pair per address, the newest name).
    let names: Vec<String> = (0..9)
        .map(|i| format!("security{i}@yourbank.example"))
        .collect();
    for (uid, name) in (10u32..).zip(&names) {
        let id = s.upsert_message_header(&header(folder, uid, Some(name), look_alike.1))?;
        s.set_message_thread(id, thread, "plan", 0, i64::from(uid))?;
    }
    let rows = s.list_threads(folder, 0, 10)?;
    let pair = |n: &str, a: &str| -> (Option<String>, Option<String>) {
        (Some(n.to_owned()), Some(a.to_owned()))
    };
    let want: Vec<(Option<String>, Option<String>)> = vec![
        pair("security8@yourbank.example", "x@attacker.example"),
        pair("Ana", "ana@example.org"),
    ];
    assert_eq!(
        rows[0].participants, want,
        "repeats once, blank senders left out"
    );
    Ok(())
}
