use super::mbox::MboxReader;
use super::*;
use proptest::prelude::*;

#[test]
fn header_blocks_need_a_field_first_and_no_nul() {
    assert_eq!(
        header_block(b"Subject: a\r\n\r\nbody"),
        Some(&b"Subject: a\r\n"[..])
    );
    assert_eq!(
        header_block(b"Subject: a\n folded\nTo : b@example.org\n\nbody"),
        Some(&b"Subject: a\n folded\nTo : b@example.org\n"[..])
    );
    // A header block to the end of the message, with no body.
    assert_eq!(header_block(b"Subject: a"), Some(&b"Subject: a"[..]));
    assert_eq!(header_block(b""), None);
    assert_eq!(header_block(b"\r\nbody"), None);
    assert_eq!(header_block(b" folded first: a\n\n"), None);
    assert_eq!(header_block(b"no colon here\n\n"), None);
    assert_eq!(header_block(b"Subject: a\0b\n\n"), None);
    assert_eq!(header_block(b"Sub ject: a\n\n"), None);
}

#[test]
fn flags_come_from_status_x_status_and_x_mozilla_status() {
    let found = |h: &[u8]| header_flags(h).map(|f| f.flags);
    assert_eq!(
        found(b"Status: RO\nX-Status: AF\n\n"),
        Some(MailFlags {
            seen: true,
            answered: true,
            flagged: true,
            deleted: false
        })
    );
    // Unknown letters are ignored.
    assert_eq!(
        found(b"Status: OQZ\nX-Status: TQ\n\n"),
        Some(MailFlags::default())
    );
    assert!(found(b"X-Status: D\n\n").is_some_and(|f| f.deleted));
    assert_eq!(
        found(b"X-Mozilla-Status: 0005\n\n"),
        Some(MailFlags {
            seen: true,
            flagged: true,
            ..MailFlags::default()
        })
    );
    assert!(found(b"X-Mozilla-Status: 0008\n\n").is_some_and(|f| f.deleted));
    assert_eq!(
        found(b"X-Mozilla-Status: zz\n\n"),
        Some(MailFlags::default())
    );
}

#[test]
fn message_ids_lose_their_brackets() {
    let id = |h: &[u8]| header_flags(h).and_then(|f| f.message_id);
    assert_eq!(
        id(b"Message-ID: <a@example.org>\n\n").as_deref(),
        Some("a@example.org")
    );
    assert_eq!(
        id(b"Message-Id:\n <a@example.org>\n\n").as_deref(),
        Some("a@example.org")
    );
    assert_eq!(
        id(b"message-id: bare@example.org\n\n").as_deref(),
        Some("bare@example.org")
    );
    let bare = |h: &[u8]| header_flags(h).is_some_and(|f| f.bare_id);
    assert!(bare(b"message-id: bare@example.org\n\n"));
    assert!(!bare(b"Message-ID: <a@example.org>\n\n"));
    assert_eq!(id(b"Message-ID: <>\n\n"), None);
    assert_eq!(id(b"Subject: none\n\n"), None);
    // Not UTF-8: kept, lossily, as an id still compares with itself.
    assert!(id(b"Message-ID: <\xff@example.org>\n\n").is_some());
}

#[test]
fn bare_line_feeds_become_crlf_and_nothing_else_changes() {
    assert_eq!(crlf(b"a\nb\r\nc\n".to_vec()), b"a\r\nb\r\nc\r\n");
    assert_eq!(crlf(b"\nx".to_vec()), b"\r\nx");
    assert_eq!(crlf(b"a\r\nb".to_vec()), b"a\r\nb");
    assert_eq!(crlf(b"a\rb".to_vec()), b"a\rb");
}

proptest! {
    /// Any bytes: the reader neither panics nor yields a message without
    /// a header block.
    #[test]
    fn the_mbox_reader_takes_any_bytes(bytes in proptest::collection::vec(any::<u8>(), 0..4096)) {
        let mut reader = MboxReader::new(&bytes[..]);
        let mut n = 0;
        while let Ok(Some(item)) = reader.next_item() {
            if let Item::Message(m) = item {
                prop_assert!(header_block(&m.raw).is_some());
            }
            n += 1;
            prop_assert!(n <= bytes.len() + 1);
        }
    }

    /// Bytes shaped like mbox: separators, quoted and unquoted body lines.
    #[test]
    fn the_mbox_reader_takes_mbox_shaped_bytes(lines in proptest::collection::vec(prop_oneof![
        Just(b"From a@example.org Mon Jan  1 10:00:00 2024\n".to_vec()),
        Just(b"From x\n".to_vec()),
        Just(b">From y\n".to_vec()),
        Just(b">>From z\n".to_vec()),
        Just(b"Subject: s\n".to_vec()),
        Just(b"\n".to_vec()),
        Just(b"\r\n".to_vec()),
        Just(b" folded\n".to_vec()),
        proptest::collection::vec(any::<u8>(), 0..40),
    ], 0..60)) {
        let bytes = lines.concat();
        let mut reader = MboxReader::new(&bytes[..]);
        while let Ok(Some(item)) = reader.next_item() {
            if let Item::Message(m) = item {
                prop_assert!(header_block(&m.raw).is_some());
            }
        }
    }
}
