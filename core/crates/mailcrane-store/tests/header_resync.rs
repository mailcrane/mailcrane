//! A header stored again after the body was downloaded (#1726): the
//! server's guesses (the paperclip from BODYSTRUCTURE, the snippet) don't
//! undo what the body settled, while the header's own fields still update.
//! The attachment-name index is covered in `search_attachment_names.rs`
//! (`the_body_names_replace_the_header_names_and_stay`).

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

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

fn folder(account_id: AccountId) -> NewFolder {
    NewFolder {
        account_id,
        remote_name: "INBOX".into(),
        display_name: "INBOX".into(),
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

/// The header as sync stores it: the server's paperclip guess and snippet.
fn header(folder_id: FolderId, has_attachments: bool, snippet: &str) -> NewMessageHeader {
    NewMessageHeader {
        folder_id,
        uid: 1,
        message_id_header: Some("<m1@example.org>".into()),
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
        size: 100,
        flags: Flags::default(),
        keywords_json: "[]".into(),
        has_attachments,
        snippet: snippet.into(),
        attachment_names: None,
    }
}

fn photo() -> NewAttachment {
    NewAttachment {
        part_id: "2".into(),
        filename: Some("IMG_0001.HEIC".into()),
        mime_type: "image/heic".into(),
        size: 10,
        content_id: Some("<img1@example.org>".into()),
        is_inline: true,
    }
}

fn setup() -> Result<(Store, FolderId), Box<dyn std::error::Error>> {
    let s = Store::open_in_memory()?;
    let acc = s.insert_account(&account())?;
    let f = s.upsert_folder(&folder(acc))?;
    Ok((s, f))
}

/// The body's answer to the paperclip, as sync stores a downloaded body.
fn download(s: &Store, id: MessageId, parts: &[NewAttachment], listed: bool) -> R {
    assert!(s.store_parsed_body(
        id,
        b"Subject: Hello\r\n\r\nbody text\r\n",
        5,
        "body text",
        Some(BodyFiles { parts, listed }),
    )?);
    Ok(())
}

/// The iPhone photo case: `Content-Disposition: inline` makes the header
/// guess "no paperclip", the body lists the photo. A second header upsert
/// (a re-sync of a known UID) keeps the body's paperclip and snippet.
#[test]
fn a_header_upserted_again_keeps_the_body_paperclip_and_snippet() -> R {
    let (s, f) = setup()?;
    let id = s.upsert_message_header(&header(f, false, "server snippet"))?;
    let parts = [photo()];
    download(&s, id, &parts, true)?;

    let mut again = header(f, false, "another server snippet");
    again.subject = "Hello again".into();
    again.flags.seen = true;
    again.flags.flagged = true;
    again.keywords_json = r#"["$label1"]"#.into();
    again.size = 120;
    assert_eq!(s.upsert_message_header(&again)?, id);

    let got = s.get_message_header(id)?.ok_or("missing")?;
    assert_eq!(got.body_state, BodyState::Fetched);
    assert!(got.details.has_attachments, "the body's paperclip stays");
    assert_eq!(got.details.snippet, "body text", "the body's snippet stays");
    // The header's own fields still follow the server.
    assert_eq!(got.details.subject, "Hello again");
    assert!(got.details.flags.seen);
    assert!(got.details.flags.flagged);
    assert_eq!(got.details.keywords_json, r#"["$label1"]"#);
    // Deliberately overwritten: the size is the server's (RFC 3501
    // RFC822.SIZE), never the body's, and moved-body matching relies on it.
    assert_eq!(got.details.size, 120);
    Ok(())
}

/// The other way round: a header guess of "paperclip" and a body that lists
/// nothing. The body wins and a re-upsert doesn't bring the guess back.
#[test]
fn a_body_listing_nothing_stays_without_a_paperclip() -> R {
    let (s, f) = setup()?;
    let id = s.upsert_message_header(&header(f, true, "server snippet"))?;
    let parts = [photo()];
    download(&s, id, &parts, false)?;
    assert!(
        !s.get_message_header(id)?
            .ok_or("missing")?
            .details
            .has_attachments
    );

    s.upsert_message_headers(&[header(f, true, "server snippet")])?;
    let got = s.get_message_header(id)?.ok_or("missing")?;
    assert!(!got.details.has_attachments);
    assert_eq!(got.details.snippet, "body text");
    Ok(())
}

/// A row without a downloaded body still takes the server's new values.
#[test]
fn a_header_without_a_body_takes_the_new_guess() -> R {
    let (s, f) = setup()?;
    let id = s.upsert_message_header(&header(f, false, "first"))?;
    s.upsert_message_header(&header(f, true, "second"))?;
    let got = s.get_message_header(id)?.ok_or("missing")?;
    assert_eq!(got.body_state, BodyState::None);
    assert!(got.details.has_attachments);
    assert_eq!(got.details.snippet, "second");
    Ok(())
}

/// "Forget downloaded bodies" (#1054) keeps the snippet and the attachment
/// list (#1438), so the body's paperclip and snippet still hold after it: an
/// IMAP header re-sync (whose snippet is always empty) doesn't undo them, or
/// the list would lose the paperclip the reader's attachment list still has.
#[test]
fn a_forgotten_body_keeps_its_paperclip_and_snippet() -> R {
    let (s, f) = setup()?;
    let id = s.upsert_message_header(&header(f, false, ""))?;
    let parts = [photo()];
    download(&s, id, &parts, true)?;
    s.forget_downloaded_bodies(Some(f))?;
    s.upsert_message_header(&header(f, false, ""))?;
    let got = s.get_message_header(id)?.ok_or("missing")?;
    assert_eq!(got.body_state, BodyState::None);
    assert!(got.details.has_attachments, "the body's paperclip stays");
    assert_eq!(got.details.snippet, "body text", "the body's snippet stays");
    Ok(())
}

/// The same after a forgotten body that listed nothing: the header's
/// "paperclip" guess doesn't come back while its attachment rows stay.
#[test]
fn a_forgotten_body_listing_nothing_stays_without_a_paperclip() -> R {
    let (s, f) = setup()?;
    let id = s.upsert_message_header(&header(f, true, ""))?;
    let parts = [photo()];
    download(&s, id, &parts, false)?;
    s.forget_downloaded_bodies(Some(f))?;
    s.upsert_message_header(&header(f, true, ""))?;
    let got = s.get_message_header(id)?.ok_or("missing")?;
    assert!(!got.details.has_attachments);
    Ok(())
}

/// The limit of the above (#2989 review): a forgotten body that stored no
/// attachment rows leaves nothing to settle the paperclip, so the header's
/// guess comes back on a re-sync, as it does for the name index
/// (`index_header_attachment_names`). Pinned here until #2998 keeps the
/// body's verdict without rows.
#[test]
fn a_forgotten_body_without_attachment_rows_takes_the_header_guess() -> R {
    let (s, f) = setup()?;
    let id = s.upsert_message_header(&header(f, true, ""))?;
    download(&s, id, &[], false)?;
    assert!(
        !s.get_message_header(id)?
            .ok_or("missing")?
            .details
            .has_attachments
    );
    s.forget_downloaded_bodies(Some(f))?;
    s.upsert_message_header(&header(f, true, ""))?;
    let got = s.get_message_header(id)?.ok_or("missing")?;
    assert!(got.details.has_attachments);
    Ok(())
}

/// An empty snippet from the server never blanks a stored one, with or
/// without a body (IMAP headers carry none: only a body or JMAP sets it).
#[test]
fn an_empty_server_snippet_keeps_the_stored_one() -> R {
    let (s, f) = setup()?;
    let id = s.upsert_message_header(&header(f, false, "first"))?;
    s.upsert_message_header(&header(f, false, ""))?;
    let got = s.get_message_header(id)?.ok_or("missing")?;
    assert_eq!(got.details.snippet, "first");
    Ok(())
}
