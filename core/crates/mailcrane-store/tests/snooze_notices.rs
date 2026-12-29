//! "Back from snooze" notices wait for the app's acknowledgement (#1350).

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

const WAKE: i64 = 1_795_600_000;

fn account(store: &Store) -> Result<AccountId, StoreError> {
    store.insert_account(&NewAccount {
        display_name: "A".into(),
        email: "a@example.org".into(),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: "a".into(),
    })
}

/// A snooze of `header` on the server, due at `WAKE`.
fn snoozed(
    store: &Store,
    account: AccountId,
    header: &str,
) -> Result<SnoozeId, Box<dyn std::error::Error>> {
    let id = store
        .snooze_message(&NewSnooze {
            account_id: account,
            message_id_header: header.into(),
            original_folder_id: None,
            hide_message: None,
            snapshot_from: None,
            wake_at: WAKE,
        })?
        .ok_or("snooze refused")?;
    store.finish_snooze(id, true)?;
    Ok(id)
}

fn headers(notices: &[SnoozeNotice]) -> Vec<&str> {
    notices
        .iter()
        .map(|n| n.message_id_header.as_str())
        .collect()
}

#[test]
fn waking_writes_one_notice_per_woken_snooze() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    snoozed(&store, a, "<m2@example.org>")?;
    assert!(
        store.pending_snooze_notices(WAKE)?.is_empty(),
        "none woke yet"
    );
    assert_eq!(store.take_due_snoozes(WAKE)?.len(), 2);
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(headers(&notices), ["<m1@example.org>", "<m2@example.org>"]);
    assert!(notices
        .iter()
        .all(|n| n.account_id == a && n.woken_at == WAKE && n.deliveries == 1));
    // A second take wakes nothing more and writes no more notices.
    assert!(store.take_due_snoozes(WAKE + 60)?.is_empty());
    assert_eq!(store.pending_snooze_notices(WAKE + 60)?.len(), 2);
    Ok(())
}

#[test]
fn a_notice_comes_back_until_acknowledged_at_most_three_times() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    snoozed(&store, a, "<m2@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    let first = store.pending_snooze_notices(WAKE)?;
    assert_eq!(first.len(), 2);
    // m1 is acknowledged; m2 never is.
    assert_eq!(store.ack_snooze_notices(&[first[0].id])?, 1);
    for n in 2..=3 {
        let again = store.pending_snooze_notices(WAKE)?;
        assert_eq!(headers(&again), ["<m2@example.org>"], "delivery {n}");
        assert_eq!(again[0].deliveries, n);
    }
    assert!(store.pending_snooze_notices(WAKE)?.is_empty(), "4th call");
    Ok(())
}

#[test]
fn acknowledging_unknown_notices_is_no_error_and_removed_accounts_cascade() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    assert_eq!(store.ack_snooze_notices(&[9_999])?, 0);
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(notices.len(), 1);
    store.delete_account(a)?;
    assert_eq!(store.ack_snooze_notices(&[notices[0].id])?, 0);
    assert!(store.pending_snooze_notices(WAKE)?.is_empty());
    Ok(())
}

#[test]
fn a_notice_is_pruned_after_ninety_days() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    assert!(store
        .pending_snooze_notices(WAKE + 91 * 24 * 3600)?
        .is_empty());
    Ok(())
}

fn folder(
    store: &Store,
    account: AccountId,
    name: &str,
    role: Option<FolderRole>,
) -> Result<FolderId, StoreError> {
    store.upsert_folder(&NewFolder {
        account_id: account,
        remote_name: name.into(),
        display_name: name.into(),
        delimiter: Some("/".into()),
        role,
        uidvalidity: Some(1),
        uidnext: Some(100),
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    })
}

/// A synced message in `folder`.
#[allow(clippy::too_many_arguments)]
fn row_in(
    store: &Store,
    folder: FolderId,
    uid: u32,
    header: &str,
    subject: &str,
    from_name: Option<&str>,
    from_addr: Option<&str>,
) -> Result<MessageId, StoreError> {
    store.upsert_message_header(&NewMessageHeader {
        folder_id: folder,
        uid,
        message_id_header: Some(header.into()),
        in_reply_to: None,
        references_json: "[]".into(),
        thread_id: None,
        subject: subject.into(),
        from_name: from_name.map(Into::into),
        from_addr: from_addr.map(Into::into),
        to_json: "[]".into(),
        cc_json: "[]".into(),
        date: WAKE - 3600,
        internal_date: WAKE - 3600,
        size: 100,
        flags: Flags::default(),
        keywords_json: "[]".into(),
        has_attachments: false,
        snippet: String::new(),
        attachment_names: None,
    })
}

/// A synced message in a folder named "Snoozed", for the notice to point at.
fn snoozed_row(
    store: &Store,
    account: AccountId,
    header: &str,
    from_name: Option<&str>,
) -> Result<MessageId, StoreError> {
    let snoozed = folder(store, account, "Snoozed", None)?;
    row_in(
        store,
        snoozed,
        7,
        header,
        "Lunch on Friday",
        from_name,
        Some("bob@example.net"),
    )
}

/// Whether row `id` is hidden, read straight from the database file.
fn hidden(path: &std::path::Path, id: MessageId) -> Result<bool, rusqlite::Error> {
    rusqlite::Connection::open(path)?.query_row(
        "SELECT hidden FROM messages WHERE id = ?1",
        [id.0],
        |r| r.get(0),
    )
}

fn seen(store: &Store, id: MessageId) -> Result<(), StoreError> {
    store.set_flags(
        id,
        Flags {
            seen: true,
            ..Flags::default()
        },
    )?;
    Ok(())
}

/// #1368 item 4: taking a due snooze fills its notice and hides its row in
/// the same transaction, so a crash right after the take loses nothing. On
/// main the notice had no row, subject or sender until `wake_due` went on.
#[test]
fn a_take_alone_fills_the_notice_and_hides_the_row() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let store = Store::open(&path)?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    let row = snoozed_row(&store, a, "<m1@example.org>", Some("Bob"))?;
    let due = store.take_due_snoozes(WAKE)?;
    assert_eq!(due.len(), 1);
    assert!(due[0].hidden_in.is_some());
    // Nothing else runs between the take and the delivery.
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].local_message_id, Some(row));
    assert_eq!(notices[0].subject, "Lunch on Friday");
    assert_eq!(notices[0].sender, "Bob");
    assert!(hidden(&path, row)?, "the Snoozed row is hidden");
    Ok(())
}

/// #1368 tricky input: no Snoozed folder at wake: no row, nothing hidden,
/// no failure.
#[test]
fn a_take_without_a_snoozed_folder_still_writes_the_notice() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    let due = store.take_due_snoozes(WAKE)?;
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].hidden_in, None);
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].local_message_id, None);
    Ok(())
}

/// A snooze made from the Inbox, its move to Snoozed done (the hidden row
/// deleted), with no Snoozed sync since.
fn snoozed_from_inbox(
    store: &Store,
    account: AccountId,
    header: &str,
    from_name: Option<&str>,
    from_addr: Option<&str>,
) -> Result<(SnoozeId, FolderId), Box<dyn std::error::Error>> {
    let inbox = folder(store, account, "INBOX", Some(FolderRole::Inbox))?;
    let row = row_in(
        store,
        inbox,
        3,
        header,
        "Test message 174",
        from_name,
        from_addr,
    )?;
    let id = store
        .snooze_message(&NewSnooze {
            account_id: account,
            message_id_header: header.into(),
            original_folder_id: Some(inbox),
            hide_message: Some(row),
            snapshot_from: Some(row),
            wake_at: WAKE,
        })?
        .ok_or("snooze refused")?;
    store.finish_snooze(id, true)?;
    assert_eq!(
        store.find_message_by_header(inbox, header)?,
        None,
        "the hidden row is gone"
    );
    Ok((id, inbox))
}

/// #1386: the subject and sender are kept when the snooze is made, so a
/// notice has them with no row anywhere, on every delivery.
#[test]
fn a_notice_without_any_row_has_the_snapshot_on_every_delivery() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed_from_inbox(
        &store,
        a,
        "<m1@example.org>",
        Some("Dev Mail"),
        Some("dev@example.org"),
    )?;
    let kept = store.get_snooze(a, "<m1@example.org>")?.ok_or("snooze")?;
    assert_eq!(
        (kept.subject.as_str(), kept.sender.as_str()),
        ("Test message 174", "Dev Mail")
    );
    store.take_due_snoozes(WAKE)?;
    for delivery in 1..=3 {
        let notices = store.pending_snooze_notices(WAKE)?;
        assert_eq!(notices.len(), 1, "delivery {delivery}");
        assert_eq!(notices[0].subject, "Test message 174");
        assert_eq!(notices[0].sender, "Dev Mail");
        assert_eq!(notices[0].local_message_id, None);
    }
    Ok(())
}

/// #1386: a blank display name gives the address, as for new mail.
#[test]
fn a_blank_sender_name_falls_back_to_the_address() -> R {
    for name in [None, Some(""), Some("   ")] {
        let store = Store::open_in_memory()?;
        let a = account(&store)?;
        snoozed_from_inbox(&store, a, "<m1@example.org>", name, Some("dev@example.org"))?;
        store.take_due_snoozes(WAKE)?;
        let notices = store.pending_snooze_notices(WAKE)?;
        assert_eq!(notices[0].sender, "dev@example.org", "{name:?}");
    }
    // A Snoozed row with a blank name, for a snooze with no snapshot.
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    snoozed_row(&store, a, "<m1@example.org>", Some(" "))?;
    store.take_due_snoozes(WAKE)?;
    assert_eq!(
        store.pending_snooze_notices(WAKE)?[0].sender,
        "bob@example.net"
    );
    Ok(())
}

/// Names that show nothing on one line (`mailcrane_mime::line_shows_nothing`:
/// a zero-width space, the Braille blank, a control, 10,000 invisible
/// characters, or visible text pushed past the 998-char cut).
fn names_that_show_nothing() -> Vec<String> {
    vec![
        "\u{200b}".into(),
        "\u{2800}\u{a0}".into(),
        "\u{1b}".into(),
        "\u{200b}".repeat(10_000),
        format!("{}Bob", "\u{2800}".repeat(1_000)),
    ]
}

/// #2649: a name that shows nothing keeps the address when the snooze is
/// saved, so the notice still names the sender after the row is gone; and
/// the wake-time fallback to a Snoozed row follows the same rule.
#[test]
fn a_sender_name_that_shows_nothing_is_kept_as_the_address() -> R {
    for name in names_that_show_nothing() {
        let shown: String = name.escape_unicode().take(60).collect();
        let store = Store::open_in_memory()?;
        let a = account(&store)?;
        // The row is gone once the snooze is done: only the snapshot is left.
        snoozed_from_inbox(
            &store,
            a,
            "<m1@example.org>",
            Some(&name),
            Some("dev@example.org"),
        )?;
        let kept = store.get_snooze(a, "<m1@example.org>")?.ok_or("snooze")?;
        assert_eq!(kept.sender, "dev@example.org", "{shown}");
        store.take_due_snoozes(WAKE)?;
        let notices = store.pending_snooze_notices(WAKE)?;
        assert_eq!(notices[0].sender, "dev@example.org", "{shown}");

        // A snooze with no snapshot, read from its Snoozed row at the wake.
        let store = Store::open_in_memory()?;
        let a = account(&store)?;
        snoozed(&store, a, "<m1@example.org>")?;
        snoozed_row(&store, a, "<m1@example.org>", Some(&name))?;
        store.take_due_snoozes(WAKE)?;
        assert_eq!(
            store.pending_snooze_notices(WAKE)?[0].sender,
            "bob@example.net",
            "{shown}"
        );
    }
    Ok(())
}

/// #2649: a name with a visible character is kept as it is, joiners, RTL
/// text and emoji included; a name that shows nothing with no address
/// keeps nothing, as before.
#[test]
fn a_visible_sender_name_is_kept_as_it_is() -> R {
    for name in [
        "\u{1f469}\u{200d}\u{1f4bb} Dev",
        "\u{0645}\u{06cc}\u{200c}\u{062e}\u{0648}\u{0627}\u{0647}\u{0645}",
        "\u{05d3}\u{05e0}\u{05d4}",
    ] {
        let store = Store::open_in_memory()?;
        let a = account(&store)?;
        snoozed_from_inbox(
            &store,
            a,
            "<m1@example.org>",
            Some(name),
            Some("dev@example.org"),
        )?;
        let kept = store.get_snooze(a, "<m1@example.org>")?.ok_or("snooze")?;
        assert_eq!(kept.sender, name);
    }
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed_from_inbox(&store, a, "<m1@example.org>", Some("\u{200b}"), None)?;
    let kept = store.get_snooze(a, "<m1@example.org>")?.ok_or("snooze")?;
    assert_eq!(kept.sender, "");
    Ok(())
}

/// #2665: with no usable address, a name holding an address or a domain is
/// a claim nothing backs, so the snooze keeps the address (or nothing), as
/// the list rows show it.
#[test]
fn a_dotted_name_without_an_address_is_not_kept() -> R {
    for (addr, want) in [(None, ""), (Some("no-at-sign"), "no-at-sign")] {
        // #2673: a dot IDNA separates labels at, or a look-alike, too.
        for name in [
            "security@yourbank.example",
            "yourbank.example",
            "yourbank\u{FF61}example",
            "security@yourbank\u{2024}example",
            // #2689: a look-alike where it reads as a dot, a digit with a
            // full stop, a middle dot.
            "yourbank\u{06F0}example",
            "security@yourbank\u{200B}\u{A4F8}example",
            "office36\u{248C}com",
            "yourbank\u{00B7}example",
            "yourbank\u{30FB}example",
            "yourbank\u{2219}example",
            // #2689 self-review: l·l in an address, a zero under a mark,
            // a zero a bidi override moves between Latin letters.
            "security@paypal\u{00B7}lu",
            // #2700 review: a fullwidth or small `@` makes an address too.
            "security\u{FF20}paypal\u{00B7}lu",
            "info\u{FE6B}\u{4F8B}\u{3048}\u{30FB}\u{30B3}\u{30E0}",
            "yourbank\u{06F0}\u{0670}example",
            "security@yourbank\u{202E}elpmaxe\u{0660}\u{202C}\u{060C}",
            // #2678: a domain in typographic quotes or guillemets.
            "\u{201C}yourbank.example\u{201D}",
            "\u{00AB}yourbank.example\u{00BB}",
        ] {
            let store = Store::open_in_memory()?;
            let a = account(&store)?;
            snoozed_from_inbox(&store, a, "<m1@example.org>", Some(name), addr)?;
            let kept = store.get_snooze(a, "<m1@example.org>")?.ok_or("snooze")?;
            assert_eq!(kept.sender, want, "{name:?} <{addr:?}>");
        }
    }
    // A dot look-alike that is a digit or a letter is no dot (#2673): an
    // Arabic name with a zero is kept. So is a middle dot where a name
    // writes it (#2689): Catalan l·l, a Japanese name.
    for name in [
        "Alice Example",
        "\u{0645}\u{062A}\u{062C}\u{0631} \u{0662}\u{0660}\u{0662}\u{0664}",
        "Gemma Col\u{00B7}lecci\u{00F3}",
        "\u{30B8}\u{30E7}\u{30F3}\u{30FB}\u{30B9}\u{30DF}\u{30B9}",
        "\u{5217}\u{592B}\u{00B7}\u{6258}\u{5C14}\u{65AF}\u{6CF0}",
    ] {
        let store = Store::open_in_memory()?;
        let a = account(&store)?;
        snoozed_from_inbox(&store, a, "<m1@example.org>", Some(name), None)?;
        let kept = store.get_snooze(a, "<m1@example.org>")?.ok_or("snooze")?;
        assert_eq!(kept.sender, name);
    }
    Ok(())
}

/// #1386: snoozing again keeps the snapshot where the new one has nothing,
/// and takes the new text where it has some.
#[test]
fn snoozing_again_never_blanks_the_snapshot() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let (_, inbox) = snoozed_from_inbox(
        &store,
        a,
        "<m1@example.org>",
        Some("Dev Mail"),
        Some("dev@example.org"),
    )?;
    // Again from Snoozed, before it wakes, with no row to read.
    let again = NewSnooze {
        account_id: a,
        message_id_header: "<m1@example.org>".into(),
        original_folder_id: None,
        hide_message: None,
        snapshot_from: None,
        wake_at: WAKE + 60,
    };
    store.snooze_message(&again)?;
    let kept = store.get_snooze(a, "<m1@example.org>")?.ok_or("snooze")?;
    assert_eq!(
        (kept.subject.as_str(), kept.sender.as_str(), kept.wake_at),
        ("Test message 174", "Dev Mail", WAKE + 60)
    );
    // Again from a row with an empty subject but a sender: only the sender
    // changes.
    let row = row_in(&store, inbox, 9, "<m1@example.org>", "", Some("Eve"), None)?;
    store.snooze_message(&NewSnooze {
        snapshot_from: Some(row),
        ..again
    })?;
    let kept = store.get_snooze(a, "<m1@example.org>")?.ok_or("snooze")?;
    assert_eq!(
        (kept.subject.as_str(), kept.sender.as_str()),
        ("Test message 174", "Eve")
    );
    Ok(())
}

/// #1386: a snooze learnt from another install's keyword keeps the
/// keyworded row's subject and sender.
#[test]
fn a_learnt_snooze_keeps_the_keyworded_rows_text() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let row = snoozed_row(&store, a, "<m1@example.org>", Some("Bob"))?;
    assert!(store.learn_snooze(a, "<m1@example.org>", WAKE, Some(row))?);
    let learnt = store.get_snooze(a, "<m1@example.org>")?.ok_or("snooze")?;
    assert_eq!(
        (learnt.subject.as_str(), learnt.sender.as_str()),
        ("Lunch on Friday", "Bob")
    );
    // The row is gone by the wake; the notice keeps the text.
    store.delete_message_row(row)?;
    store.take_due_snoozes(WAKE)?;
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(
        (notices[0].subject.as_str(), notices[0].sender.as_str()),
        ("Lunch on Friday", "Bob")
    );
    Ok(())
}

#[test]
fn a_notice_redelivered_after_its_row_is_gone_keeps_its_subject_and_sender() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let id = snoozed(&store, a, "<m1@example.org>")?;
    let row = snoozed_row(&store, a, "<m1@example.org>", Some("Bob"))?;
    store.take_due_snoozes(WAKE)?;
    let first = store.pending_snooze_notices(WAKE)?;
    assert_eq!(first[0].subject, "Lunch on Friday");
    assert_eq!(first[0].sender, "Bob");
    // Not acknowledged; meanwhile the message is moved back: its Snoozed row
    // and the snooze row are gone.
    store.delete_message_row(row)?;
    store.delete_snooze(id, false)?;
    let again = store.pending_snooze_notices(WAKE)?;
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].id, first[0].id);
    assert_eq!(again[0].subject, "Lunch on Friday");
    assert_eq!(again[0].sender, "Bob");
    assert_eq!(again[0].local_message_id, None, "never a dead id");
    Ok(())
}

/// A snooze made before migration 0045 has no snapshot: the Snoozed row
/// fills the notice, as before; with no row it stays empty.
#[test]
fn a_notice_without_a_snapshot_falls_back_to_the_snoozed_row() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    snoozed(&store, a, "<m2@example.org>")?;
    snoozed_row(&store, a, "<m1@example.org>", None)?;
    store.take_due_snoozes(WAKE)?;
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(headers(&notices), ["<m1@example.org>", "<m2@example.org>"]);
    assert_eq!(notices[0].subject, "Lunch on Friday");
    assert_eq!(notices[0].sender, "bob@example.net");
    assert_eq!(
        (notices[1].subject.as_str(), notices[1].sender.as_str()),
        ("", "")
    );
    Ok(())
}

/// #1368 item 2: the notice points at the message's current row: the
/// stored Snoozed row while it exists, the moved-back copy once synced
/// (before Gmail's All Mail copy), and never a row that's gone.
#[test]
fn a_notice_points_at_the_current_row() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let id = snoozed(&store, a, "<m1@example.org>")?;
    let row = snoozed_row(&store, a, "<m1@example.org>", Some("Bob"))?;
    store.take_due_snoozes(WAKE)?;
    assert_eq!(
        store.pending_snooze_notices(WAKE)?[0].local_message_id,
        Some(row)
    );
    // Moved back: the Snoozed row and the snooze row go.
    store.delete_snooze(id, false)?;
    store.delete_message_row(row)?;
    // Gmail's All Mail copy is synced first, then the Inbox copy.
    let all = folder(&store, a, "[Gmail]/All Mail", Some(FolderRole::All))?;
    let all_row = row_in(&store, all, 1, "<m1@example.org>", "Lunch", None, None)?;
    let inbox = folder(&store, a, "INBOX", Some(FolderRole::Inbox))?;
    let inbox_row = row_in(&store, inbox, 1, "<m1@example.org>", "Lunch", None, None)?;
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(notices[0].local_message_id, Some(inbox_row));
    assert_ne!(Some(all_row), notices[0].local_message_id);
    Ok(())
}

/// #1368 item 5a: a message snoozed again before its notice is delivered
/// loses the notice; the next wake makes exactly one fresh one.
#[test]
fn snoozing_again_drops_the_pending_notice() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    let later = WAKE + 600;
    let id = store
        .snooze_message(&NewSnooze {
            account_id: a,
            message_id_header: "<m1@example.org>".into(),
            original_folder_id: None,
            hide_message: None,
            snapshot_from: None,
            wake_at: later,
        })?
        .ok_or("snooze refused")?;
    assert!(store.pending_snooze_notices(WAKE)?.is_empty());
    store.finish_snooze(id, true)?;
    assert_eq!(store.take_due_snoozes(later)?.len(), 1);
    assert_eq!(store.pending_snooze_notices(later)?.len(), 1);
    Ok(())
}

/// #1368 item 5b: woke twice before any delivery: only the newest notice.
#[test]
fn of_two_notices_for_one_message_only_the_newest_is_delivered() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let id = snoozed(&store, a, "<m1@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    // Snoozed again and due again, with no delivery in between.
    store.snooze_message(&NewSnooze {
        account_id: a,
        message_id_header: "<m1@example.org>".into(),
        original_folder_id: None,
        hide_message: None,
        snapshot_from: None,
        wake_at: WAKE,
    })?;
    store.finish_snooze(id, true)?;
    store.take_due_snoozes(WAKE + 60)?;
    let notices = store.pending_snooze_notices(WAKE + 60)?;
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].woken_at, WAKE + 60);
    Ok(())
}

/// #1368 item 5c: once back, a notice whose current row is read or deleted
/// is dropped; unread, or with no row synced yet, it stays. A read copy in
/// All Mail alone doesn't drop it.
#[test]
fn a_notice_for_a_message_read_since_it_came_back_is_dropped() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let id = snoozed(&store, a, "<m1@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    store.delete_snooze(id, false)?;
    assert_eq!(store.pending_snooze_notices(WAKE)?.len(), 1, "no row yet");
    let all = folder(&store, a, "[Gmail]/All Mail", Some(FolderRole::All))?;
    let all_row = row_in(&store, all, 1, "<m1@example.org>", "Lunch", None, None)?;
    seen(&store, all_row)?;
    assert_eq!(
        store.pending_snooze_notices(WAKE)?.len(),
        1,
        "All Mail's read copy"
    );
    let inbox = folder(&store, a, "INBOX", Some(FolderRole::Inbox))?;
    let inbox_row = row_in(&store, inbox, 1, "<m1@example.org>", "Lunch", None, None)?;
    seen(&store, inbox_row)?;
    // The 3rd delivery, still allowed: empty only because it was read.
    assert!(store.pending_snooze_notices(WAKE)?.is_empty(), "read");
    Ok(())
}

/// #1368 item 5c, unread: the notice stays while the row is unread.
#[test]
fn a_notice_for_an_unread_returned_message_stays() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let id = snoozed(&store, a, "<m1@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    store.delete_snooze(id, false)?;
    let inbox = folder(&store, a, "INBOX", Some(FolderRole::Inbox))?;
    let row = row_in(&store, inbox, 1, "<m1@example.org>", "Lunch", None, None)?;
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].local_message_id, Some(row));
    Ok(())
}

/// #1368 item 5c (self-review): only the row in the folder the wake moved
/// the message to counts. A Gmail label copy still marked read from before
/// the snooze doesn't drop the notice, with or without the moved-back row.
#[test]
fn a_read_label_copy_keeps_the_notice() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let (id, inbox) = snoozed_from_inbox(&store, a, "<m1@example.org>", Some("Bob"), None)?;
    store.take_due_snoozes(WAKE)?;
    store.delete_snooze(id, false)?;
    let work = folder(&store, a, "Work", None)?;
    let label = row_in(&store, work, 1, "<m1@example.org>", "Lunch", None, None)?;
    seen(&store, label)?;
    assert_eq!(
        store.pending_snooze_notices(WAKE)?.len(),
        1,
        "the label's read copy, no Inbox row yet"
    );
    let back = row_in(&store, inbox, 9, "<m1@example.org>", "Lunch", None, None)?;
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(notices.len(), 1, "the moved-back row is unread");
    assert_eq!(notices[0].local_message_id, Some(back));
    seen(&store, back)?;
    assert!(store.pending_snooze_notices(WAKE)?.is_empty(), "read");
    Ok(())
}

/// #1368 item 5c: the destination is the folder the message was snoozed
/// from, not the Inbox, when that folder still exists.
#[test]
fn the_wake_destination_decides_not_the_inbox() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let inbox = folder(&store, a, "INBOX", Some(FolderRole::Inbox))?;
    let work = folder(&store, a, "Work", None)?;
    let row = row_in(&store, work, 2, "<m1@example.org>", "Lunch", None, None)?;
    let id = store
        .snooze_message(&NewSnooze {
            account_id: a,
            message_id_header: "<m1@example.org>".into(),
            original_folder_id: Some(work),
            hide_message: Some(row),
            snapshot_from: Some(row),
            wake_at: WAKE,
        })?
        .ok_or("snooze refused")?;
    store.finish_snooze(id, true)?;
    store.take_due_snoozes(WAKE)?;
    store.delete_snooze(id, false)?;
    let copy = row_in(&store, inbox, 4, "<m1@example.org>", "Lunch", None, None)?;
    seen(&store, copy)?;
    assert_eq!(
        store.pending_snooze_notices(WAKE)?.len(),
        1,
        "an Inbox copy"
    );
    let back = row_in(&store, work, 5, "<m1@example.org>", "Lunch", None, None)?;
    seen(&store, back)?;
    assert!(
        store.pending_snooze_notices(WAKE)?.is_empty(),
        "read where it went back"
    );
    Ok(())
}

/// #1368 item 5c (self-review): a message moved to Trash since it came back
/// counts as deleted once no other visible copy is left, and a Trash row is
/// never the notice's row.
#[test]
fn a_notice_for_a_message_moved_to_trash_is_dropped() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let (id, inbox) = snoozed_from_inbox(&store, a, "<m1@example.org>", Some("Bob"), None)?;
    store.take_due_snoozes(WAKE)?;
    store.delete_snooze(id, false)?;
    let back = row_in(&store, inbox, 9, "<m1@example.org>", "Lunch", None, None)?;
    let trash = folder(&store, a, "Trash", Some(FolderRole::Trash))?;
    row_in(&store, trash, 1, "<m1@example.org>", "Lunch", None, None)?;
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(notices.len(), 1, "still in the Inbox too");
    assert_eq!(notices[0].local_message_id, Some(back));
    store.delete_message_row(back)?;
    assert!(
        store.pending_snooze_notices(WAKE)?.is_empty(),
        "only in Trash"
    );
    Ok(())
}

/// Two accounts with the same `Message-ID`: each notice keeps its own
/// account's text, and reading one account's copy drops only its notice.
#[test]
fn two_accounts_with_one_message_id_stay_apart() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let b = store.insert_account(&NewAccount {
        display_name: "B".into(),
        email: "b@example.org".into(),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: "b".into(),
    })?;
    let (ia, _) = snoozed_from_inbox(&store, a, "<m1@example.org>", Some("Ann"), None)?;
    let (ib, inbox_b) = snoozed_from_inbox(&store, b, "<m1@example.org>", Some("Ben"), None)?;
    store.take_due_snoozes(WAKE)?;
    let notices = store.pending_snooze_notices(WAKE)?;
    let senders: Vec<(AccountId, &str)> = notices
        .iter()
        .map(|n| (n.account_id, n.sender.as_str()))
        .collect();
    assert_eq!(senders, [(a, "Ann"), (b, "Ben")]);
    store.delete_snooze(ia, false)?;
    store.delete_snooze(ib, false)?;
    let row_b = row_in(&store, inbox_b, 1, "<m1@example.org>", "x", None, None)?;
    seen(&store, row_b)?;
    let left = store.pending_snooze_notices(WAKE)?;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].account_id, a);
    Ok(())
}

/// #1417 review, migration 0045 on data: a v44 database's snoozes and
/// notices survive it. The snooze gets a blank subject and sender, so its
/// wake takes them from the Snoozed row; the notice has no destination and
/// is still delivered.
#[test]
fn migration_0045_keeps_existing_snoozes_and_notices() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let a = {
        let store = Store::open(&path)?;
        let a = account(&store)?;
        snoozed(&store, a, "<m1@example.org>")?;
        store.take_due_snoozes(WAKE)?;
        let id = store
            .snooze_message(&NewSnooze {
                account_id: a,
                message_id_header: "<m2@example.org>".into(),
                original_folder_id: None,
                hide_message: None,
                snapshot_from: None,
                wake_at: WAKE + 600,
            })?
            .ok_or("snooze refused")?;
        store.finish_snooze(id, true)?;
        snoozed_row(&store, a, "<m2@example.org>", Some("Bob"))?;
        a
    };
    {
        // Back to schema 44: 0045's columns go, and 0046's table and triggers (#1364), and 0047's table and column (#528), and 0051's table (#1246), and 0052's (#1457), and 0053's column (#1476).
        let db = rusqlite::Connection::open(&path)?;
        db.execute_batch(
            "DROP TRIGGER drafts_upload_leftover;
             DROP TABLE jmap_search_rows;
             DROP TABLE templates;
             DROP TABLE imap_search_rows;
             DROP TRIGGER gone_copies_remember;
             DROP TABLE gone_copies;
             ALTER TABLE accounts DROP COLUMN own_domains;
             ALTER TABLE accounts DROP COLUMN outside_note_enabled;
             ALTER TABLE accounts DROP COLUMN reply_all_threshold;
             ALTER TABLE pending_op_messages DROP COLUMN copied_uid;
             DROP TRIGGER copy_claims_release;
             DROP TABLE copy_claims;
             DROP TABLE headers_owed;
             DROP TRIGGER correspondents_received_placeholder;
             ALTER TABLE messages DROP COLUMN unreadable;
             DROP TABLE meta;
             DROP TABLE blocked_senders;
             DROP TABLE jmap_paging;
             DROP TABLE draft_upload_leftovers;
             ALTER TABLE drafts DROP COLUMN upload_folder_id;
             ALTER TABLE drafts DROP COLUMN upload_uidvalidity;
             ALTER TABLE drafts DROP COLUMN upload_first_uidnext;
             ALTER TABLE drafts DROP COLUMN upload_uidnext;
             ALTER TABLE drafts DROP COLUMN upload_version;
             ALTER TABLE drafts DROP COLUMN upload_hashes;
             DROP TABLE one_time_fixup_failures;
             DROP TABLE one_time_fixups;
             ALTER TABLE drafts DROP COLUMN upload_field_hashes;
             ALTER TABLE drafts DROP COLUMN keep_photo_details;
             ALTER TABLE outbox DROP COLUMN keep_photo_details;
             ALTER TABLE outbox_deleted DROP COLUMN keep_photo_details;
             ALTER TABLE pending_ops DROP COLUMN target_uidnext;
             ALTER TABLE pending_ops DROP COLUMN target_uidvalidity;
             ALTER TABLE autocrypt_peers DROP COLUMN previous_fingerprint;
             ALTER TABLE autocrypt_peers DROP COLUMN key_changed_at;
             ALTER TABLE accounts DROP COLUMN pgp_require_screen_lock;
             DROP INDEX idx_messages_text_state;
             ALTER TABLE messages DROP COLUMN text_state;
             ALTER TABLE accounts DROP COLUMN read_receipts;
             ALTER TABLE drafts DROP COLUMN request_read_receipt;
             ALTER TABLE outbox DROP COLUMN request_read_receipt;
             ALTER TABLE outbox DROP COLUMN receipt;
             ALTER TABLE outbox_deleted DROP COLUMN request_read_receipt;
             ALTER TABLE outbox_deleted DROP COLUMN receipt;
             ALTER TABLE accounts DROP COLUMN schedule_recheck_at;
             ALTER TABLE accounts DROP COLUMN schedule_recheck_failures;
             ALTER TABLE drafts DROP COLUMN forward_excluded;
             DROP TABLE jmap_identities;
             DROP TABLE jmap_identity_state;
             ALTER TABLE drafts DROP COLUMN identity_id;
             ALTER TABLE drafts DROP COLUMN identity_email;
             ALTER TABLE outbox DROP COLUMN identity_id;
             ALTER TABLE outbox DROP COLUMN identity_email;
             ALTER TABLE outbox_deleted DROP COLUMN identity_id;
             ALTER TABLE outbox_deleted DROP COLUMN identity_email;
             ALTER TABLE drafts DROP COLUMN retired_by_op;
             DROP TABLE moved_into_unsynced; DROP TABLE moved_bodies;
             DROP TABLE snippet_repairs;
             ALTER TABLE folders DROP COLUMN first_sync_failures;
             DROP TRIGGER outbox_bcc_copies_outbox_deleted;
             DROP TRIGGER outbox_bcc_copies_held_deleted;
             DROP TABLE outbox_bcc_copies;
             ALTER TABLE outbox DROP COLUMN encrypted;
             ALTER TABLE drafts DROP COLUMN pgp_sign;
             ALTER TABLE drafts DROP COLUMN pgp_encrypt;
             ALTER TABLE outbox DROP COLUMN pgp_sign;
             ALTER TABLE outbox DROP COLUMN pgp_encrypt;
             DROP TABLE autocrypt_peers;
             ALTER TABLE accounts DROP COLUMN autocrypt_prefer_encrypt;
             DROP TRIGGER outbox_deleted_invite_reply_purged;
             DROP TABLE outbox_deleted;
             DROP TRIGGER outbox_invite_reply_deleted;
             CREATE TRIGGER outbox_invite_reply_deleted AFTER DELETE ON outbox
             BEGIN
                 UPDATE invite_replies
                 SET sequence = prev_sequence, partstat = prev_partstat, replied_at = prev_replied_at,
                     state = 'sent', outbox_id = NULL,
                     prev_sequence = NULL, prev_partstat = NULL, prev_replied_at = NULL
                 WHERE outbox_id = old.id AND state <> 'sent' AND prev_sequence IS NOT NULL;
                 DELETE FROM invite_replies WHERE outbox_id = old.id AND state <> 'sent';
             END;
             ALTER TABLE snoozes DROP COLUMN subject;
             ALTER TABLE snoozes DROP COLUMN sender;
             ALTER TABLE snooze_notices DROP COLUMN destination_folder_id;
             ALTER TABLE accounts DROP COLUMN jmap_bearer;
             ALTER TABLE drafts DROP COLUMN security_scheme;
             ALTER TABLE drafts DROP COLUMN security_chosen;
             ALTER TABLE outbox DROP COLUMN security_scheme;
             ALTER TABLE outbox DROP COLUMN security_chosen;
             ALTER TABLE outbox DROP COLUMN give_up_from;
             DROP INDEX idx_messages_text_bytes;
             ALTER TABLE messages DROP COLUMN text_dropped;
             ALTER TABLE messages DROP COLUMN text_bytes;
             DROP TABLE smime_cert_addresses; DROP TABLE smime_certs;
             PRAGMA user_version = 44;",
        )?;
    }
    let store = Store::open(&path)?;
    let destination: Option<i64> = rusqlite::Connection::open(&path)?.query_row(
        "SELECT destination_folder_id FROM snooze_notices",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(destination, None);
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(headers(&notices), ["<m1@example.org>"]);
    assert_eq!(notices[0].account_id, a);
    let kept = store.get_snooze(a, "<m2@example.org>")?.ok_or("snooze")?;
    assert_eq!((kept.subject.as_str(), kept.sender.as_str()), ("", ""));
    assert_eq!(kept.wake_at, WAKE + 600);
    store.take_due_snoozes(WAKE + 600)?;
    let notices = store.pending_snooze_notices(WAKE + 600)?;
    assert_eq!(headers(&notices), ["<m1@example.org>", "<m2@example.org>"]);
    assert_eq!(notices[1].subject, "Lunch on Friday");
    assert_eq!(notices[1].sender, "Bob");
    Ok(())
}

/// A snooze made from the Inbox whose message is synced in Snoozed, with a
/// delete of that row queued (#1417 review). Returns the Snoozed row and
/// the queued op.
fn deleted_in_snoozed(
    store: &Store,
    account: AccountId,
) -> Result<(MessageId, OpId), Box<dyn std::error::Error>> {
    snoozed_from_inbox(store, account, "<m1@example.org>", Some("Dev Mail"), None)?;
    let row = snoozed_row(store, account, "<m1@example.org>", Some("Bob"))?;
    let snoozed = folder(store, account, "Snoozed", None)?;
    let op = store
        .queue_op(
            account,
            OpKind::Expunge,
            snoozed,
            None,
            &[OpMessage {
                message_id: row,
                uid: 7,
            }],
            WAKE - 60,
        )?
        .ok_or("nothing queued")?;
    Ok((row, op))
}

/// #1417 review: deleting a snoozed message from Snoozed forgets the
/// subject and sender its snooze kept, and while the delete is queued the
/// wake's notice is held back, neither delivered nor counted. Refused (or
/// undone) after the wake, the notice is delivered with the row's text. On
/// 1b13af9 the wake's notice showed the deleted message's subject.
#[test]
fn a_queued_delete_in_snoozed_forgets_the_snapshot_and_holds_the_notice() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let (row, op) = deleted_in_snoozed(&store, a)?;
    let kept = store.get_snooze(a, "<m1@example.org>")?.ok_or("snooze")?;
    assert_eq!((kept.subject.as_str(), kept.sender.as_str()), ("", ""));
    assert_eq!(store.take_due_snoozes(WAKE)?.len(), 1);
    for _ in 0..4 {
        assert!(store.pending_snooze_notices(WAKE)?.is_empty(), "held");
    }
    store.fail_op(op)?;
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(notices.len(), 1, "delivered once the delete is refused");
    assert_eq!(notices[0].deliveries, 1, "held calls don't count");
    assert_eq!(notices[0].local_message_id, Some(row));
    assert_eq!(notices[0].subject, "Lunch on Friday");
    assert_eq!(notices[0].sender, "Bob");
    Ok(())
}

/// #1417 review (self-review): moving a snoozed message from Snoozed to an
/// ordinary folder keeps the subject and sender its snooze kept; a move to
/// Trash forgets them.
#[test]
fn only_a_move_to_trash_forgets_the_snapshot() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let (_, inbox) = snoozed_from_inbox(&store, a, "<m1@example.org>", Some("Dev Mail"), None)?;
    let row = snoozed_row(&store, a, "<m1@example.org>", Some("Bob"))?;
    let snoozed = folder(&store, a, "Snoozed", None)?;
    let trash = folder(&store, a, "Trash", Some(FolderRole::Trash))?;
    let one = [OpMessage {
        message_id: row,
        uid: 7,
    }];
    let op = store
        .queue_op(a, OpKind::Move, snoozed, Some(inbox), &one, WAKE - 60)?
        .ok_or("nothing queued")?;
    let kept = store.get_snooze(a, "<m1@example.org>")?.ok_or("snooze")?;
    assert_eq!(kept.sender, "Dev Mail", "a move to the Inbox keeps it");
    store.fail_op(op)?;
    store
        .queue_op(a, OpKind::Move, snoozed, Some(trash), &one, WAKE - 60)?
        .ok_or("nothing queued")?;
    let kept = store.get_snooze(a, "<m1@example.org>")?.ok_or("snooze")?;
    assert_eq!((kept.subject.as_str(), kept.sender.as_str()), ("", ""));
    Ok(())
}

/// #1417 review (self-review): a wake that finds Snoozed empty counts the
/// message as back when this device has a visible copy outside Snoozed,
/// Trash, Junk and All Mail.
#[test]
fn a_copy_outside_snoozed_counts_as_back() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let h = "<m1@example.org>";
    snoozed_row(&store, a, h, Some("Bob"))?;
    let trash = folder(&store, a, "Trash", Some(FolderRole::Trash))?;
    row_in(&store, trash, 1, h, "Lunch", None, None)?;
    assert!(
        !store.has_copy_outside_snoozed(a, h)?,
        "Snoozed and Trash only"
    );
    let work = folder(&store, a, "Work", None)?;
    row_in(&store, work, 1, h, "Lunch", None, None)?;
    assert!(store.has_copy_outside_snoozed(a, h)?);
    assert!(!store.has_copy_outside_snoozed(a, "<other@example.org>")?);
    Ok(())
}

/// #1417 review: once the delete is done on the server, a wake that runs
/// before the server's wake finds the message gone has neither subject nor
/// sender to show.
#[test]
fn a_done_delete_in_snoozed_leaves_no_text_for_the_notice() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let (_, op) = deleted_in_snoozed(&store, a)?;
    store.complete_op(op, true)?;
    store.take_due_snoozes(WAKE)?;
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(notices.len(), 1);
    assert_eq!(
        (notices[0].subject.as_str(), notices[0].sender.as_str()),
        ("", "")
    );
    Ok(())
}

/// #1417 review: a refused (or undone) delete puts the row back in
/// Snoozed, and the notice takes its text from that row.
#[test]
fn a_refused_delete_in_snoozed_fills_the_notice_from_the_row() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let (row, op) = deleted_in_snoozed(&store, a)?;
    store.fail_op(op)?;
    store.take_due_snoozes(WAKE)?;
    let notices = store.pending_snooze_notices(WAKE)?;
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].local_message_id, Some(row));
    assert_eq!(notices[0].subject, "Lunch on Friday");
    assert_eq!(notices[0].sender, "Bob");
    Ok(())
}

/// #1417 review: a wake that finds its message gone from the server ends
/// the snooze with its notices, so none is delivered again; a snooze
/// changed meanwhile keeps them.
#[test]
fn a_gone_wake_drops_its_notices() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    snoozed(&store, a, "<m2@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    let s = store.get_snooze(a, "<m1@example.org>")?.ok_or("snooze")?;
    assert!(store.delete_gone_snooze_if(&s.seen(), None)?);
    assert!(store.get_snooze(a, "<m1@example.org>")?.is_none());
    let left = store.pending_snooze_notices(WAKE)?;
    assert_eq!(headers(&left), ["<m2@example.org>"]);
    let s2 = store.get_snooze(a, "<m2@example.org>")?.ok_or("snooze")?;
    store.delete_snooze(s2.id, false)?;
    assert!(!store.delete_gone_snooze_if(&s2.seen(), None)?);
    assert_eq!(store.pending_snooze_notices(WAKE)?.len(), 1);
    Ok(())
}

/// #1417 review: with no destination recorded, a notice finds its row in a
/// folder named INBOX with no role, as the wake's destination falls back.
/// On 1b13af9 it found no row, so the notice stayed once read.
#[test]
fn a_notice_falls_back_to_the_folder_named_inbox() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    let id = snoozed(&store, a, "<m1@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    store.delete_snooze(id, false)?;
    let inbox = folder(&store, a, "INBOX", None)?;
    let row = row_in(&store, inbox, 1, "<m1@example.org>", "Lunch", None, None)?;
    assert_eq!(
        store.pending_snooze_notices(WAKE)?[0].local_message_id,
        Some(row)
    );
    seen(&store, row)?;
    assert!(store.pending_snooze_notices(WAKE)?.is_empty(), "read");
    Ok(())
}

/// #1474: once the earlier notices are gone the table is empty, and a plain
/// INTEGER PRIMARY KEY gave the next notice id 1 again, replacing the
/// earlier notification still in the shade.
#[test]
fn a_notice_id_is_never_handed_out_again_after_an_ack() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    let first = store.pending_snooze_notices(WAKE)?;
    assert_eq!(store.ack_snooze_notices(&[first[0].id])?, 1);
    assert!(
        store.pending_snooze_notices(WAKE)?.is_empty(),
        "table empty"
    );
    snoozed(&store, a, "<m2@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    let second = store.pending_snooze_notices(WAKE)?;
    assert_eq!(headers(&second), ["<m2@example.org>"]);
    assert!(
        second[0].id > first[0].id,
        "{} after {}",
        second[0].id,
        first[0].id
    );
    Ok(())
}

#[test]
fn a_notice_id_is_never_handed_out_again_after_three_deliveries() -> R {
    let store = Store::open_in_memory()?;
    let a = account(&store)?;
    snoozed(&store, a, "<m1@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    let first = store.pending_snooze_notices(WAKE)?;
    // Delivered again with the same id until the 4th call prunes it.
    for _ in 2..=3 {
        assert_eq!(store.pending_snooze_notices(WAKE)?[0].id, first[0].id);
    }
    assert!(store.pending_snooze_notices(WAKE)?.is_empty(), "pruned");
    snoozed(&store, a, "<m2@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    let second = store.pending_snooze_notices(WAKE)?;
    assert_eq!(headers(&second), ["<m2@example.org>"]);
    assert!(
        second[0].id > first[0].id,
        "{} after {}",
        second[0].id,
        first[0].id
    );
    Ok(())
}

/// Back to schema 55: `snooze_notices` as 0044 and 0045 made it, with a
/// plain INTEGER PRIMARY KEY, holding `rows`.
fn at_v55(path: &std::path::Path, rows: &str) -> Result<(), rusqlite::Error> {
    let db = rusqlite::Connection::open(path)?;
    db.execute_batch(&format!(
        "DROP TABLE snooze_notices;
         CREATE TABLE snooze_notices (
             id                INTEGER PRIMARY KEY,
             account_id        INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
             message_id_header TEXT NOT NULL,
             local_message_id  INTEGER,
             subject           TEXT NOT NULL DEFAULT '',
             sender            TEXT NOT NULL DEFAULT '',
             woken_at          INTEGER NOT NULL,
             deliveries        INTEGER NOT NULL DEFAULT 0
         );
         CREATE INDEX idx_snooze_notices_woken ON snooze_notices (woken_at);
         ALTER TABLE snooze_notices ADD COLUMN destination_folder_id INTEGER;
         ALTER TABLE accounts DROP COLUMN jmap_bearer;
         DROP TRIGGER drafts_upload_leftover;
         DROP TABLE jmap_search_rows;
             DROP TABLE templates;
             DROP TABLE imap_search_rows;
             DROP TRIGGER gone_copies_remember;
             DROP TABLE gone_copies;
             ALTER TABLE accounts DROP COLUMN own_domains;
             ALTER TABLE accounts DROP COLUMN outside_note_enabled;
             ALTER TABLE accounts DROP COLUMN reply_all_threshold;
             ALTER TABLE pending_op_messages DROP COLUMN copied_uid;
             DROP TRIGGER copy_claims_release;
             DROP TABLE copy_claims;
             DROP TABLE headers_owed;
             DROP TRIGGER correspondents_received_placeholder;
             ALTER TABLE messages DROP COLUMN unreadable;
             DROP TABLE meta;
             DROP TABLE blocked_senders;
             DROP TABLE jmap_paging;
         DROP TABLE draft_upload_leftovers;
         ALTER TABLE drafts DROP COLUMN upload_folder_id;
         ALTER TABLE drafts DROP COLUMN upload_uidvalidity;
         ALTER TABLE drafts DROP COLUMN upload_first_uidnext;
         ALTER TABLE drafts DROP COLUMN upload_uidnext;
         ALTER TABLE drafts DROP COLUMN upload_version;
         ALTER TABLE drafts DROP COLUMN upload_hashes;
             DROP TABLE one_time_fixup_failures;
             DROP TABLE one_time_fixups;
             ALTER TABLE drafts DROP COLUMN upload_field_hashes;
             ALTER TABLE drafts DROP COLUMN keep_photo_details;
             ALTER TABLE outbox DROP COLUMN keep_photo_details;
             ALTER TABLE outbox_deleted DROP COLUMN keep_photo_details;
         ALTER TABLE pending_ops DROP COLUMN target_uidnext;
         ALTER TABLE pending_ops DROP COLUMN target_uidvalidity;
         ALTER TABLE autocrypt_peers DROP COLUMN previous_fingerprint;
         ALTER TABLE autocrypt_peers DROP COLUMN key_changed_at;
         ALTER TABLE accounts DROP COLUMN pgp_require_screen_lock;
         DROP INDEX idx_messages_text_state;
         ALTER TABLE messages DROP COLUMN text_state;
         ALTER TABLE accounts DROP COLUMN read_receipts;
         ALTER TABLE drafts DROP COLUMN request_read_receipt;
         ALTER TABLE outbox DROP COLUMN request_read_receipt;
         ALTER TABLE outbox DROP COLUMN receipt;
         ALTER TABLE outbox_deleted DROP COLUMN request_read_receipt;
         ALTER TABLE outbox_deleted DROP COLUMN receipt;
         ALTER TABLE accounts DROP COLUMN schedule_recheck_at;
         ALTER TABLE accounts DROP COLUMN schedule_recheck_failures;
         ALTER TABLE drafts DROP COLUMN forward_excluded;
         {rows}
         ALTER TABLE drafts DROP COLUMN security_scheme;
         ALTER TABLE drafts DROP COLUMN security_chosen;
         ALTER TABLE outbox DROP COLUMN security_scheme;
         ALTER TABLE outbox DROP COLUMN security_chosen;
         ALTER TABLE outbox_deleted DROP COLUMN security_scheme;
         ALTER TABLE outbox_deleted DROP COLUMN security_chosen;
         ALTER TABLE outbox DROP COLUMN give_up_from;
         ALTER TABLE outbox_deleted DROP COLUMN give_up_from;
         DROP INDEX idx_messages_text_bytes;
         ALTER TABLE messages DROP COLUMN text_dropped;
         ALTER TABLE messages DROP COLUMN text_bytes;
         DROP TABLE smime_cert_addresses; DROP TABLE smime_certs;
         PRAGMA user_version = 55;"
    ))
}

type NoticeRow = (
    i64,
    i64,
    String,
    Option<i64>,
    String,
    String,
    i64,
    i64,
    Option<i64>,
);

fn notice_rows(path: &std::path::Path) -> Result<Vec<NoticeRow>, rusqlite::Error> {
    rusqlite::Connection::open(path)?
        .prepare(
            "SELECT id, account_id, message_id_header, local_message_id, subject, sender, \
             woken_at, deliveries, destination_folder_id FROM snooze_notices ORDER BY id",
        )?
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
            ))
        })?
        .collect()
}

#[test]
fn migration_0056_keeps_every_notice_and_starts_new_ids_after_1000() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let a = {
        let store = Store::open(&path)?;
        account(&store)?
    };
    at_v55(
        &path,
        &format!(
            "INSERT INTO snooze_notices (id, account_id, message_id_header, local_message_id, \
             subject, sender, woken_at, deliveries, destination_folder_id) VALUES \
             (1, {0}, '<m1@example.org>', 41, 'Lunch', 'Bob', {1}, 1, 7), \
             (2, {0}, '<m2@example.org>', 42, 'Tea', 'Carol', {1}, 2, NULL);",
            a.0, WAKE
        ),
    )?;
    let before = notice_rows(&path)?;
    assert_eq!(before.len(), 2);
    let store = Store::open(&path)?;
    assert_eq!(store.schema_version()?, 92);
    assert_eq!(notice_rows(&path)?, before, "every row kept, with its id");
    let index: i64 = rusqlite::Connection::open(&path)?.query_row(
        "SELECT count(*) FROM sqlite_master \
         WHERE type = 'index' AND name = 'idx_snooze_notices_woken'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(index, 1);
    snoozed(&store, a, "<m3@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    let ids: Vec<i64> = notice_rows(&path)?.iter().map(|r| r.0).collect();
    assert_eq!(ids, [1, 2, 1001]);
    Ok(())
}

#[test]
fn migration_0056_with_no_notices_starts_at_1001_and_still_cascades() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let a = {
        let store = Store::open(&path)?;
        account(&store)?
    };
    at_v55(&path, "")?;
    let store = Store::open(&path)?;
    snoozed(&store, a, "<m1@example.org>")?;
    store.take_due_snoozes(WAKE)?;
    assert_eq!(store.pending_snooze_notices(WAKE)?[0].id, 1001);
    // Removing the account still takes its notices with it.
    store.delete_account(a)?;
    assert!(notice_rows(&path)?.is_empty());
    Ok(())
}
