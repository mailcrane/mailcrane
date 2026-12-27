//! The byte budget of an account's search text (#2124, part A): every writer
//! of `messages_fts.body_text` sets `messages.text_bytes`, and
//! `Store::enforce_text_budget` drops the oldest text first. The oracle is a
//! plain `SELECT` written here (`length(CAST(body_text AS BLOB))`, bytes, not
//! characters) and the test's own sort of its own dates, never the store's
//! sum. Every test name holds `text_budget`, so `cargo test -p
//! mailcrane-store text_budget` runs them all.

use mailcrane_store::*;
use rusqlite::Connection;

type R = Result<(), Box<dyn std::error::Error>>;

const RAW: &[u8] = b"Message-ID: <m1@example.org>\r\nSubject: Hello\r\n\r\nzanzibar\r\n";

fn account(email: &str) -> NewAccount {
    NewAccount {
        display_name: "Alice".into(),
        email: email.into(),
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

fn header(folder_id: FolderId, uid: u32, internal_date: i64) -> NewMessageHeader {
    NewMessageHeader {
        folder_id,
        uid,
        message_id_header: Some(format!("<m{uid}-{}@example.org>", folder_id.0)),
        in_reply_to: None,
        references_json: "[]".into(),
        thread_id: None,
        subject: format!("Subject{uid}f{}", folder_id.0),
        from_name: Some("Bob".into()),
        from_addr: Some("bob@example.org".into()),
        to_json: "[]".into(),
        cc_json: "[]".into(),
        date: internal_date,
        internal_date,
        size: i64::try_from(RAW.len()).unwrap_or(0),
        flags: Flags::default(),
        keywords_json: "[]".into(),
        has_attachments: false,
        snippet: String::new(),
        attachment_names: None,
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
    store: Store,
    account: AccountId,
    inbox: FolderId,
}

fn fixture() -> Result<Fixture, Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let store = Store::open(&path)?;
    let account = store.insert_account(&account("alice@example.org"))?;
    let inbox = store.upsert_folder(&folder(account, "INBOX"))?;
    Ok(Fixture {
        _dir: dir,
        path,
        store,
        account,
        inbox,
    })
}

type Row = (i64, i64, i64, i64); // text_bytes, text_dropped, text_state, length(body_text)

impl Fixture {
    fn conn(&self) -> Result<Connection, rusqlite::Error> {
        Connection::open(&self.path)
    }

    /// A message with the given date, indexed from a text part of `text`.
    fn indexed(
        &self,
        folder: FolderId,
        uid: u32,
        date: i64,
        text: &str,
    ) -> Result<MessageId, Box<dyn std::error::Error>> {
        let id = self
            .store
            .upsert_message_header(&header(folder, uid, date))?;
        assert!(self.store.index_text_part(id, text, TextState::TextPart)?);
        Ok(id)
    }

    /// `text_bytes`, `text_dropped`, `text_state` and the bytes of the stored
    /// text, all read with plain SQL.
    fn row(&self, id: MessageId) -> Result<Row, Box<dyn std::error::Error>> {
        Ok(self.conn()?.query_row(
            "SELECT m.text_bytes, m.text_dropped, m.text_state, \
             length(CAST(t.body_text AS BLOB)) \
             FROM messages m JOIN messages_fts t ON t.rowid = m.id WHERE m.id = ?1",
            [id.0],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?)
    }

    /// The account's bytes of text, summed by a plain `SELECT` over the
    /// search index.
    fn plain_sum(&self, account: AccountId) -> Result<u64, Box<dyn std::error::Error>> {
        let n: i64 = self.conn()?.query_row(
            "SELECT coalesce(sum(length(CAST(t.body_text AS BLOB))), 0) FROM messages_fts t \
             JOIN messages m ON m.id = t.rowid JOIN folders f ON f.id = m.folder_id \
             WHERE f.account_id = ?1",
            [account.0],
            |r| r.get(0),
        )?;
        Ok(u64::try_from(n)?)
    }

    fn found(&self, term: &str) -> Result<Vec<MessageId>, StoreError> {
        Ok(self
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
                limit: 5000,
            })?
            .into_iter()
            .map(|h| h.id)
            .collect())
    }

    fn parsed(&self, id: MessageId, uid: u32, text: &str) -> Result<bool, StoreError> {
        self.store.store_parsed_body_for(
            id,
            RowIdentity::Imap {
                folder: self.inbox,
                uidvalidity: 1,
                uid,
            },
            &FetchedBody {
                raw: RAW,
                fetched_at: 5,
                snippet: "s",
                attachments: None,
                body_text: text,
            },
        )
    }
}

#[test]
fn text_budget_every_writer_sets_the_bytes_of_its_text() -> R {
    let f = fixture()?;
    // Multi-byte text: bytes, not characters.
    let multi = "\u{4f1a}\u{8b70} caf\u{e9} \u{1f600}";
    let a = f.store.upsert_message_header(&header(f.inbox, 1, 100))?;
    assert!(f.store.index_body_text(a, multi)?);
    assert_eq!(f.row(a)?.0, 17);
    assert_eq!(f.row(a)?, (17, 0, 0, 17));

    let b = f.store.upsert_message_header(&header(f.inbox, 2, 100))?;
    assert!(f
        .store
        .index_text_part(b, "plain words", TextState::TextPart)?);
    assert_eq!(f.row(b)?, (11, 0, 2, 11));
    // No text to index: back to 0 bytes.
    assert!(f.store.index_text_part(b, "x", TextState::NoText)?);
    assert_eq!(f.row(b)?, (0, 0, 3, 0));

    let c = f.store.upsert_message_header(&header(f.inbox, 3, 100))?;
    let identity = RowIdentity::Imap {
        folder: f.inbox,
        uidvalidity: 1,
        uid: 3,
    };
    assert!(f
        .store
        .index_text_part_for(c, identity, multi, "snip", TextState::TextPart)?);
    assert_eq!(f.row(c)?, (17, 0, 2, 17));

    // The whole body replaces the text part's text.
    let d = f.store.upsert_message_header(&header(f.inbox, 4, 100))?;
    assert!(f.parsed(d, 4, "zanzibar")?);
    assert_eq!(f.row(d)?, (8, 0, 1, 8));

    // Forgetting every body takes the bytes with the words.
    f.store.forget_downloaded_bodies(None)?;
    // (Text `index_body_text` wrote on its own, with no state, is not what
    // forgetting clears: it stays, counted.)
    let mut left = 0;
    for id in [a, b, c, d] {
        let (bytes, dropped, _, stored) = f.row(id)?;
        assert_eq!((bytes, dropped), (stored, 0), "row {id:?}");
        left += stored;
    }
    assert_eq!(f.store.indexed_text_bytes(f.account)?, u64::try_from(left)?);
    assert_eq!(left, 17, "only a's text, written by `index_body_text`");
    Ok(())
}

#[test]
fn text_budget_sum_equals_the_stored_text_after_any_sequence_of_writes() -> R {
    // A property over a fixed pseudo-random sequence of writes, with the
    // invariants of the spec checked after each: bytes equal the stored
    // text's, bytes above 0 mean not dropped, dropped means no text.
    let f = fixture()?;
    let mut ids = Vec::new();
    for uid in 1..=12u32 {
        ids.push((
            uid,
            f.store
                .upsert_message_header(&header(f.inbox, uid, i64::from(uid)))?,
        ));
    }
    let mut seed = 0x2545_f491_u64;
    let mut next = |n: u64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) % n
    };
    let words = [
        "alpha",
        "caf\u{e9}",
        "\u{4f1a}\u{8b70}",
        "\u{1f600} smile",
        "",
    ];
    for _ in 0..300 {
        let (uid, id) = ids[usize::try_from(next(12))?];
        let text = words[usize::try_from(next(5))?].repeat(usize::try_from(next(40))? + 1);
        match next(6) {
            0 => {
                f.store.index_text_part(id, &text, TextState::TextPart)?;
            }
            1 => {
                f.store.index_text_part(id, "", TextState::NoText)?;
            }
            2 => {
                f.parsed(id, uid, &text)?;
            }
            3 => {
                f.store.forget_downloaded_bodies(None)?;
            }
            4 => {
                f.store.enforce_text_budget(f.account, next(400))?;
            }
            _ => {
                f.store.index_body_text(id, &text)?;
            }
        }
        for (_, id) in &ids {
            let (bytes, dropped, state, stored) = f.row(*id)?;
            assert_eq!(bytes, stored, "text_bytes of {id:?} is the stored length");
            assert!(bytes == 0 || dropped == 0, "bytes mean not dropped");
            assert!(dropped == 0 || stored == 0, "dropped means no text");
            let _ = state;
        }
        assert_eq!(
            f.store.indexed_text_bytes(f.account)?,
            f.plain_sum(f.account)?
        );
    }
    // After an enforcement the sum is at most the budget.
    f.store.enforce_text_budget(f.account, 100)?;
    assert!(f.plain_sum(f.account)? <= 100);
    Ok(())
}

#[test]
fn text_budget_drops_the_oldest_first_and_only_the_text() -> R {
    let f = fixture()?;
    let other = f.store.upsert_folder(&folder(f.account, "Work"))?;
    // Ten messages of 100 bytes in two folders, dates 1..=10, two with the
    // same date (ids order them: the lower id goes first).
    let text = "w".repeat(100);
    let mut rows: Vec<(i64, i64, MessageId)> = Vec::new(); // date, id, message
    for date in 1..=10i64 {
        let folder = if date % 2 == 0 { other } else { f.inbox };
        let uid = u32::try_from(date)?;
        let id = f.indexed(folder, uid, date, &text)?;
        rows.push((date, id.0, id));
    }
    let twin = f.indexed(f.inbox, 11, 5, &text)?;
    rows.push((5, twin.0, twin));
    // One message has a downloaded body: its row keeps text_state 1.
    let body = f.store.upsert_message_header(&header(f.inbox, 12, 0))?;
    assert!(f.parsed(body, 12, &text)?);
    rows.push((0, body.0, body));
    rows.sort_by_key(|(date, id, _)| (*date, *id));

    // 12 messages, 1,200 bytes; keep 700: the five oldest are dropped.
    assert_eq!(f.store.enforce_text_budget(f.account, 700)?, 5);
    assert_eq!(f.plain_sum(f.account)?, 700);
    for (index, (_, _, id)) in rows.iter().enumerate() {
        let (bytes, dropped, state, stored) = f.row(*id)?;
        if index < 5 {
            assert_eq!((bytes, dropped, stored), (0, 1, 0), "dropped {index}");
            let expected = if *id == body { 1 } else { 3 };
            assert_eq!(state, expected, "state of dropped {index}");
        } else {
            assert_eq!((bytes, dropped, stored), (100, 0, 100), "kept {index}");
        }
    }
    // The header columns stay searched; the downloaded body is untouched.
    let dropped_subject = format!("Subject{}f{}", 1, f.inbox.0);
    assert_eq!(f.found(&dropped_subject)?.len(), 1);
    assert_eq!(f.store.get_body(body)?.as_deref(), Some(RAW));
    // Idempotent.
    assert_eq!(f.store.enforce_text_budget(f.account, 700)?, 0);
    // Opening a dropped message with a full body indexes it again.
    assert!(f.parsed(body, 12, "back again")?);
    assert_eq!(f.row(body)?, (10, 0, 1, 10));
    Ok(())
}

#[test]
fn text_budget_zero_drops_everything_and_a_big_budget_nothing() -> R {
    let f = fixture()?;
    for uid in 1..=3u32 {
        f.indexed(f.inbox, uid, i64::from(uid), "some text")?;
    }
    assert_eq!(f.store.enforce_text_budget(f.account, u64::MAX)?, 0);
    assert_eq!(f.store.enforce_text_budget(f.account, 27)?, 0);
    assert_eq!(f.store.enforce_text_budget(f.account, 0)?, 3);
    assert_eq!(f.store.indexed_text_bytes(f.account)?, 0);
    assert_eq!(f.store.oldest_indexed_date(f.account)?, None);
    // No rows at all: nothing to do, no loop.
    let g = fixture()?;
    assert_eq!(g.store.enforce_text_budget(g.account, 0)?, 0);
    Ok(())
}

#[test]
fn text_budget_one_message_bigger_than_the_whole_budget_is_dropped_itself() -> R {
    let f = fixture()?;
    let id = f.indexed(f.inbox, 1, 1, &"b".repeat(5_000))?;
    assert_eq!(f.store.enforce_text_budget(f.account, 1_000)?, 1);
    assert_eq!(f.row(id)?.1, 1);
    Ok(())
}

#[test]
fn text_budget_works_in_chunks_over_more_than_one_chunk() -> R {
    let f = fixture()?;
    let mut ids = Vec::new();
    for uid in 1..=1_300u32 {
        ids.push(f.indexed(f.inbox, uid, i64::from(uid), "0123456789")?);
    }
    // 13,000 bytes, keep 2,000: the 1,100 oldest go, over three chunks.
    assert_eq!(f.store.enforce_text_budget(f.account, 2_000)?, 1_100);
    assert_eq!(f.plain_sum(f.account)?, 2_000);
    assert_eq!(f.row(ids[1_099])?.1, 1);
    assert_eq!(f.row(ids[1_100])?.1, 0);
    assert_eq!(f.store.oldest_indexed_date(f.account)?, Some(1_101));
    Ok(())
}

#[test]
fn text_budget_is_per_account_and_a_local_account_is_never_enforced() -> R {
    let f = fixture()?;
    let second = f.store.insert_account(&account("bob@example.org"))?;
    let second_inbox = f.store.upsert_folder(&folder(second, "INBOX"))?;
    let local = f
        .store
        .insert_local_account(&account("fixtures@example.org"))?;
    let local_inbox = f.store.upsert_folder(&folder(local, "INBOX"))?;
    let a = f.indexed(f.inbox, 1, 1, &"a".repeat(100))?;
    let b = f.indexed(second_inbox, 1, 1, &"b".repeat(1_000))?;
    let c = f.indexed(local_inbox, 1, 1, &"c".repeat(1_000))?;
    assert_eq!(f.store.enforce_text_budget(second, 500)?, 1);
    assert_eq!(f.row(a)?.1, 0, "the other account keeps its text");
    assert_eq!(f.row(b)?.1, 1);
    assert_eq!(f.store.enforce_text_budget(local, 0)?, 0);
    assert_eq!(f.row(c)?.1, 0);
    assert_eq!(f.store.indexed_text_bytes(f.account)?, 100);
    Ok(())
}

#[test]
fn text_budget_marks_only_unsearched_rows_without_a_body_as_over_budget() -> R {
    let f = fixture()?;
    let fresh = f.store.upsert_message_header(&header(f.inbox, 1, 1))?;
    let indexed = f.indexed(f.inbox, 2, 2, "text")?;
    let body = f.store.upsert_message_header(&header(f.inbox, 3, 3))?;
    assert!(f.parsed(body, 3, "text")?);
    assert_eq!(
        f.store
            .mark_text_over_budget(f.inbox, &[fresh, indexed, body])?,
        1
    );
    assert_eq!(f.row(fresh)?, (0, 1, 3, 0));
    assert_eq!(f.row(indexed)?.1, 0);
    assert_eq!(f.row(body)?.1, 0);
    // Left out of the job's candidates for good.
    assert!(f.store.text_candidates(f.inbox, 10)?.is_empty());
    // A forgotten body makes the row "unsearched" again, not "dropped".
    f.store.forget_downloaded_bodies(None)?;
    assert_eq!(f.row(fresh)?.1, 0);
    assert_eq!(f.row(fresh)?.2, 0);
    Ok(())
}

#[test]
fn text_budget_dropped_rows_count_as_searched_without_their_text() -> R {
    // #2891 review: the notice's count must include text dropped for the
    // budget, with or without a downloaded body.
    let f = fixture()?;
    let old = f.indexed(f.inbox, 1, 1, &"o".repeat(100))?;
    let body = f.store.upsert_message_header(&header(f.inbox, 2, 2))?;
    assert!(f.parsed(body, 2, &"b".repeat(100))?);
    let new = f.indexed(f.inbox, 3, 3, &"n".repeat(100))?;
    let all = SearchFilter {
        account: None,
        account_name: None,
        folder: None,
        folder_name: None,
        folder_role: None,
        fts: None,
        unread: false,
        flagged: false,
        has_attachment: false,
        labels: Vec::new(),
        after: None,
        before: None,
        limit: 5000,
    };
    assert_eq!(f.store.count_unsearched_text(&all)?, 0);
    assert_eq!(f.store.enforce_text_budget(f.account, 100)?, 2);
    assert_eq!((f.row(old)?.1, f.row(body)?.1, f.row(new)?.1), (1, 1, 0));
    assert_eq!(f.store.count_unsearched_text(&all)?, 2);
    // A body opened again is searched again, and leaves the count.
    assert!(f.parsed(body, 2, "back again")?);
    assert_eq!(f.store.count_unsearched_text(&all)?, 1);
    Ok(())
}

#[test]
fn text_budget_dropped_count_is_the_dropped_part_of_the_unsearched_count() -> R {
    // #2890: search says the dropped part apart from the part still to come,
    // so the dropped count must be a part of the unsearched one, with the same
    // copy rule, never counted twice.
    let f = fixture()?;
    let archive = f.store.upsert_folder(&folder(f.account, "Archive"))?;
    let copy_of = |id: MessageId, uid: u32| -> Result<MessageId, Box<dyn std::error::Error>> {
        let (mid, date): (String, i64) = f.conn()?.query_row(
            "SELECT message_id_header, date FROM messages WHERE id = ?1",
            [id.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(f.store.upsert_message_header(&NewMessageHeader {
            message_id_header: Some(mid),
            ..header(archive, uid, date)
        })?)
    };
    let old = f.indexed(f.inbox, 1, 1, &"o".repeat(100))?;
    let fresh = f.store.upsert_message_header(&header(f.inbox, 2, 2))?;
    f.indexed(f.inbox, 3, 3, &"n".repeat(100))?;
    let over = f.store.upsert_message_header(&header(f.inbox, 4, 0))?;
    assert_eq!(f.store.mark_text_over_budget(f.inbox, &[over])?, 1);
    assert_eq!(f.store.enforce_text_budget(f.account, 100)?, 1);
    // The old message's Archive copy was never indexed, the fresh one's is
    // dropped: each message counts once, and is to come while any copy of
    // it is, whichever copy has the lower id (#2890 self-review): old has its
    // dropped copy first, fresh its to-come copy first.
    copy_of(old, 1)?;
    let fresh_copy = copy_of(fresh, 2)?;
    assert_eq!(f.store.mark_text_over_budget(archive, &[fresh_copy])?, 1);
    let scope = |folder: Option<FolderId>| SearchFilter {
        account: Some(f.account),
        account_name: None,
        folder,
        folder_name: None,
        folder_role: None,
        fts: None,
        unread: false,
        flagged: false,
        has_attachment: false,
        labels: Vec::new(),
        after: None,
        before: None,
        limit: 0,
    };
    assert_eq!(f.store.count_unsearched_text(&scope(None))?, 3);
    assert_eq!(f.store.count_dropped_text(&scope(None))?, 1, "only over");
    // A search of the Inbox alone doesn't look at the Archive copies: old's
    // one copy there is dropped.
    assert_eq!(f.store.count_unsearched_text(&scope(Some(f.inbox)))?, 3);
    assert_eq!(f.store.count_dropped_text(&scope(Some(f.inbox)))?, 2);
    // Per row of one folder: the Archive's old copy is still to come, its
    // fresh copy dropped.
    assert_eq!(f.store.count_unsearched_text_in(&scope(None), archive)?, 2);
    assert_eq!(f.store.count_dropped_text_in(&scope(None), archive)?, 1);
    // A dropped text opened again is searched again, and leaves both counts.
    assert!(f.parsed(over, 4, "back again")?);
    assert_eq!(f.store.count_unsearched_text(&scope(None))?, 2);
    assert_eq!(f.store.count_dropped_text(&scope(None))?, 0);
    Ok(())
}
