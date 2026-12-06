//! Search finds a message by its attachments' file names (#1438): the full
//! parse's names once the body is downloaded, the names header sync
//! reported before that (#1441).

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

const RAW: &[u8] = b"Message-ID: <m1@example.org>\r\nSubject: Hello\r\n\r\nbody\r\n";

fn account() -> NewAccount {
    NewAccount {
        display_name: "Alice".into(),
        email: "alice@example.org".into(),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 587,
        smtp_security: Security::Starttls,
        username: "alice".into(),
    }
}

fn folder(account_id: AccountId, name: &str) -> NewFolder {
    NewFolder {
        account_id,
        remote_name: name.into(),
        display_name: name.into(),
        delimiter: Some("/".into()),
        role: None,
        uidvalidity: Some(1),
        uidnext: Some(10),
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    }
}

fn header(folder_id: FolderId, uid: u32, names: &[&str]) -> NewMessageHeader {
    NewMessageHeader {
        folder_id,
        uid,
        message_id_header: Some(format!("<m{uid}@example.org>")),
        in_reply_to: None,
        references_json: "[]".into(),
        thread_id: None,
        subject: "Hello".into(),
        from_name: Some("Bob".into()),
        from_addr: Some("bob@example.org".into()),
        to_json: "[]".into(),
        cc_json: "[]".into(),
        date: 1_700_000_000,
        internal_date: 1_700_000_100,
        size: i64::try_from(RAW.len()).unwrap_or(0),
        flags: Flags::default(),
        keywords_json: "[]".into(),
        has_attachments: !names.is_empty(),
        snippet: String::new(),
        attachment_names: Some(names.iter().map(|n| (*n).to_owned()).collect()),
    }
}

fn file(part_id: &str, name: Option<&str>, is_inline: bool) -> NewAttachment {
    NewAttachment {
        part_id: part_id.into(),
        filename: name.map(Into::into),
        mime_type: "application/pdf".into(),
        size: 10,
        content_id: None,
        is_inline,
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    store: Store,
    account: AccountId,
    inbox: FolderId,
    dest: FolderId,
}

fn fixture() -> Result<Fixture, Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path().join("m.db"))?;
    let account = store.insert_account(&account())?;
    let inbox = store.upsert_folder(&folder(account, "INBOX"))?;
    let dest = store.upsert_folder(&folder(account, "D"))?;
    Ok(Fixture {
        _dir: dir,
        store,
        account,
        inbox,
        dest,
    })
}

impl Fixture {
    /// The ids of the messages `term` finds, in id order.
    fn found(&self, term: &str) -> Result<Vec<MessageId>, StoreError> {
        let mut ids: Vec<MessageId> = self
            .store
            .search_messages(&SearchFilter {
                account: None,
                account_name: None,
                folder: None,
                folder_name: None,
                folder_role: None,
                fts: Some(format!("\"{term}\"")),
                unread: false,
                flagged: false,
                has_attachment: false,
                labels: Vec::new(),
                after: None,
                before: None,
                limit: 50,
            })?
            .into_iter()
            .map(|h| h.id)
            .collect();
        ids.sort_by_key(|id| id.0);
        Ok(ids)
    }

    fn body(&self, id: MessageId, files: &[NewAttachment]) -> Result<bool, StoreError> {
        self.store
            .store_parsed_body(id, RAW, 1, "", Some(BodyFiles::all_listed(files)))
    }
}

/// #1441: the names header sync reports are found before any body is
/// downloaded; a later header sync's names replace them, also with none.
#[test]
fn header_names_are_found_and_replaced() -> R {
    let f = fixture()?;
    let id =
        f.store
            .upsert_message_header(&header(f.inbox, 1, &["zebrafile-q3.pdf", "Résumé.pdf"]))?;
    assert_eq!(f.found("zebrafile")?, [id]);
    assert_eq!(f.found("resume")?, [id], "diacritics folded");
    assert!(f.found("hello")?.contains(&id), "the subject still matches");

    let ids =
        f.store
            .store_header_batch(f.inbox, &[header(f.inbox, 1, &["kestrel.txt"])], &[], &[])?;
    assert_eq!(ids, [id]);
    assert!(f.found("zebrafile")?.is_empty());
    assert_eq!(f.found("kestrel")?, [id]);

    // A header fetch without BODYSTRUCTURE says nothing about the files.
    let mut unsaid = header(f.inbox, 1, &[]);
    unsaid.attachment_names = None;
    f.store.upsert_message_header(&unsaid)?;
    f.store.store_header_batch(f.inbox, &[unsaid], &[], &[])?;
    assert_eq!(f.found("kestrel")?, [id], "the names stay");

    f.store.upsert_message_header(&header(f.inbox, 1, &[]))?;
    assert!(f.found("kestrel")?.is_empty());
    Ok(())
}

/// #1438: a downloaded body's attachment list replaces the header's names:
/// non-inline files with a name only. A later header sync can't change
/// them back, nor can forgetting the body.
#[test]
fn the_body_names_replace_the_header_names_and_stay() -> R {
    let f = fixture()?;
    let id = f
        .store
        .upsert_message_header(&header(f.inbox, 1, &["zebrafile.pdf"]))?;
    assert!(f.body(
        id,
        &[
            file("2", Some("kestrel-report.pdf"), false),
            file("3", Some("osprey-logo.png"), true),
            file("4", None, false),
        ],
    )?);
    assert!(f.found("zebrafile")?.is_empty());
    assert_eq!(f.found("kestrel")?, [id]);
    assert!(f.found("osprey")?.is_empty(), "inline parts aren't files");

    f.store
        .upsert_message_header(&header(f.inbox, 1, &["zebrafile.pdf"]))?;
    assert!(f.found("zebrafile")?.is_empty());
    assert_eq!(f.found("kestrel")?, [id]);

    f.store.forget_downloaded_bodies(None)?;
    assert_eq!(f.found("kestrel")?, [id], "the names outlive the body");
    f.store
        .upsert_message_header(&header(f.inbox, 1, &["zebrafile.pdf"]))?;
    assert!(
        f.found("zebrafile")?.is_empty(),
        "the full parse's list stays"
    );
    assert_eq!(f.found("kestrel")?, [id]);
    Ok(())
}

/// A body without files clears the header's names (the full parse found
/// none), and a later download replaces the names again.
#[test]
fn each_download_replaces_the_names() -> R {
    let f = fixture()?;
    let id = f
        .store
        .upsert_message_header(&header(f.inbox, 1, &["zebrafile.pdf"]))?;
    f.body(id, &[])?;
    assert!(f.found("zebrafile")?.is_empty());
    f.store
        .upsert_message_header(&header(f.inbox, 1, &["zebrafile.pdf"]))?;
    assert!(
        f.found("zebrafile")?.is_empty(),
        "the body is the better list"
    );
    f.body(id, &[file("2", Some("heron.pdf"), false)])?;
    assert_eq!(f.found("heron")?, [id]);
    f.body(id, &[file("2", Some("ibis.pdf"), false)])?;
    assert!(f.found("heron")?.is_empty());
    assert_eq!(f.found("ibis")?, [id]);
    Ok(())
}

/// The identity-checked writes index the names too, for IMAP and JMAP.
#[test]
fn identity_checked_bodies_index_their_names() -> R {
    let f = fixture()?;
    let id = f.store.upsert_message_header(&header(f.inbox, 1, &[]))?;
    let files = [file("2", Some("plover.pdf"), false)];
    let body = FetchedBody {
        raw: RAW,
        fetched_at: 1,
        snippet: "",
        attachments: Some(BodyFiles::all_listed(&files)),
        body_text: "body",
    };
    let identity = RowIdentity::Imap {
        folder: f.inbox,
        uidvalidity: 1,
        uid: 1,
    };
    assert!(f.store.store_parsed_body_for(id, identity, &body)?);
    assert_eq!(f.found("plover")?, [id]);

    let jmap = f.store.insert_jmap_account(
        &NewAccount {
            email: "j@example.org".into(),
            ..account()
        },
        "https://jmap.example.org/s",
    )?;
    let mailbox = f.store.upsert_folder(&folder(jmap, "Inbox"))?;
    let up = f.store.upsert_jmap_email_checked(
        &header(mailbox, 0, &["avocet.pdf"]),
        "e1",
        "b1",
        Priority::Normal,
    )?;
    assert_eq!(f.found("avocet")?, [up.id], "JMAP header names");
    let files = [file("2", Some("dunlin.pdf"), false)];
    let identity = RowIdentity::Jmap {
        account: jmap,
        email_id: "e1",
    };
    let body = FetchedBody {
        attachments: Some(BodyFiles::all_listed(&files)),
        ..body
    };
    assert!(f.store.store_parsed_body_for(up.id, identity, &body)?);
    assert!(f.found("avocet")?.is_empty());
    assert_eq!(f.found("dunlin")?, [up.id]);
    Ok(())
}

/// #1441: a JMAP row stored before the names were asked for gets them when
/// the email is fetched again, and keeps its id.
#[test]
fn a_jmap_update_fills_the_names_in() -> R {
    let f = fixture()?;
    let jmap = f
        .store
        .insert_jmap_account(&account(), "https://jmap.example.org/s")?;
    let mailbox = f.store.upsert_folder(&folder(jmap, "Inbox"))?;
    let first = f.store.upsert_jmap_email_checked(
        &header(mailbox, 0, &[]),
        "e1",
        "b1",
        Priority::Normal,
    )?;
    assert!(f.found("avocet")?.is_empty());
    let again = f.store.upsert_jmap_email_checked(
        &header(mailbox, 0, &["avocet.pdf"]),
        "e1",
        "b1",
        Priority::Normal,
    )?;
    assert_eq!(again.id, first.id);
    assert_eq!(f.found("avocet")?, [first.id]);
    Ok(())
}

/// A body that couldn't be parsed has no known attachment list: the
/// header's names stay, and so do an earlier parse's.
#[test]
fn an_unparsed_body_keeps_the_names() -> R {
    let f = fixture()?;
    let id = f
        .store
        .upsert_message_header(&header(f.inbox, 1, &["zebrafile.pdf"]))?;
    assert!(f.store.store_parsed_body(id, RAW, 1, "", None)?);
    assert_eq!(f.found("zebrafile")?, [id]);
    let row = f.store.get_message_header(id)?.ok_or("row")?;
    assert!(row.details.has_attachments, "the header's flag stays");

    f.body(id, &[file("2", Some("kestrel.pdf"), false)])?;
    let body = FetchedBody {
        raw: RAW,
        fetched_at: 2,
        snippet: "",
        attachments: None,
        body_text: "",
    };
    let identity = RowIdentity::Imap {
        folder: f.inbox,
        uidvalidity: 1,
        uid: 1,
    };
    assert!(f.store.store_parsed_body_for(id, identity, &body)?);
    assert_eq!(f.found("kestrel")?, [id]);
    Ok(())
}

/// A body stored without its parse (no attachment list) leaves the
/// header's names, which then stay.
#[test]
fn a_raw_body_keeps_the_header_names() -> R {
    let f = fixture()?;
    let id = f
        .store
        .upsert_message_header(&header(f.inbox, 1, &["zebrafile.pdf"]))?;
    assert!(f.store.store_body(id, RAW, 1)?);
    assert_eq!(f.found("zebrafile")?, [id]);
    f.store
        .upsert_message_header(&header(f.inbox, 1, &["kestrel.pdf"]))?;
    assert_eq!(f.found("zebrafile")?, [id]);
    Ok(())
}

/// #1457 with #1438: the row a moved message's body is adopted by is found
/// by the body's names, not by the ones its header sync reported.
#[test]
fn an_adopted_body_brings_its_names() -> R {
    let f = fixture()?;
    let id = f.store.upsert_message_header(&header(f.inbox, 1, &[]))?;
    f.body(id, &[file("2", Some("kestrel.pdf"), false)])?;
    let op = f
        .store
        .queue_op(
            f.account,
            OpKind::Move,
            f.inbox,
            Some(f.dest),
            &[OpMessage {
                message_id: id,
                uid: 1,
            }],
            0,
        )?
        .ok_or("queued")?;
    f.store.complete_op(op, true)?;
    assert!(f.found("kestrel")?.is_empty());

    let mut moved = header(f.dest, 7, &["zebrafile.pdf"]);
    moved.message_id_header = Some("<m1@example.org>".into());
    let ids = f.store.store_header_batch(f.dest, &[moved], &[], &[])?;
    let row = f.store.get_message_header(ids[0])?.ok_or("row")?;
    assert_eq!(row.body_state, BodyState::Fetched, "adopted");
    assert_eq!(f.found("kestrel")?, [ids[0]]);
    assert!(f.found("zebrafile")?.is_empty());
    Ok(())
}

/// #1654 review: an attachment list written on its own is searchable too.
#[test]
fn inserted_attachments_are_indexed() -> R {
    let f = fixture()?;
    let id = f.store.upsert_message_header(&header(f.inbox, 1, &[]))?;
    f.store
        .insert_attachments(id, &[file("2", Some("kestrel.pdf"), false)])?;
    assert_eq!(f.found("kestrel")?, [id]);
    Ok(())
}
