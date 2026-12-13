//! The messages whose text was never searched (#2052, part A): the count a
//! search shows, the candidates of the job that indexes their text, and
//! text indexed from a text part. The oracle is the table of migration 0061,
//! written here as constants, and plain `SELECT`s written here. Every test
//! name holds `text_state`, so `cargo test -p mailcrane-store text_state`
//! runs them all.

use mailcrane_store::*;
use rusqlite::Connection;

type R = Result<(), Box<dyn std::error::Error>>;

/// Text not searched.
const NOT_SEARCHED: i64 = 0;
/// Indexed from the whole downloaded body.
const WHOLE_BODY: i64 = 1;
/// Indexed from the text part only.
const TEXT_PART: i64 = 2;
/// Tried, no text to index.
const NO_TEXT: i64 = 3;

const RAW: &[u8] = b"Message-ID: <m1@example.org>\r\nSubject: Hello\r\n\r\nzanzibar\r\n";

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

fn header(folder_id: FolderId, uid: u32) -> NewMessageHeader {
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
    let account = store.insert_account(&account())?;
    let inbox = store.upsert_folder(&folder(account, "INBOX"))?;
    Ok(Fixture {
        _dir: dir,
        path,
        store,
        account,
        inbox,
    })
}

impl Fixture {
    fn conn(&self) -> Result<Connection, rusqlite::Error> {
        Connection::open(&self.path)
    }

    /// `text_state` of row `id`, read with plain SQL.
    fn text_state(&self, id: MessageId) -> Result<i64, Box<dyn std::error::Error>> {
        Ok(self.conn()?.query_row(
            "SELECT text_state FROM messages WHERE id = ?1",
            [id.0],
            |r| r.get(0),
        )?)
    }

    fn body_text(&self, id: MessageId) -> Result<String, Box<dyn std::error::Error>> {
        Ok(self.conn()?.query_row(
            "SELECT body_text FROM messages_fts WHERE rowid = ?1",
            [id.0],
            |r| r.get(0),
        )?)
    }

    fn sql(&self, sql: &str) -> Result<(), rusqlite::Error> {
        self.conn()?.execute_batch(sql)
    }

    /// A plain count of the rows `condition` picks.
    fn plain_count(&self, condition: &str) -> Result<u64, Box<dyn std::error::Error>> {
        let n: i64 = self.conn()?.query_row(
            &format!("SELECT count(*) FROM messages m WHERE {condition}"),
            [],
            |r| r.get(0),
        )?;
        Ok(u64::try_from(n)?)
    }

    /// [`Store::count_unsearched_text`] for one folder, or every account.
    fn unsearched(&self, folder: Option<FolderId>) -> Result<u64, StoreError> {
        self.store.count_unsearched_text(&scope(folder))
    }

    /// The ids of the messages `term` finds.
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
                limit: 50,
            })?
            .into_iter()
            .map(|h| h.id)
            .collect())
    }

    fn parsed(&self, id: MessageId) -> Result<bool, StoreError> {
        self.store.store_parsed_body_for(
            id,
            RowIdentity::Imap {
                folder: self.inbox,
                uidvalidity: 1,
                uid: 1,
            },
            &FetchedBody {
                raw: RAW,
                fetched_at: 5,
                snippet: "zanzibar",
                attachments: None,
                body_text: "zanzibar",
            },
        )
    }
}

fn scope(folder: Option<FolderId>) -> SearchFilter {
    SearchFilter {
        account: None,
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
    }
}

#[test]
fn text_state_count_includes_a_message_again_after_its_body_is_forgotten() -> R {
    let f = fixture()?;
    let id = f.store.upsert_message_header(&header(f.inbox, 1))?;
    assert_eq!(f.unsearched(None)?, 1);
    assert!(f.parsed(id)?);
    assert_eq!(f.unsearched(None)?, 0);
    f.store.forget_downloaded_bodies(None)?;
    assert!(f.found("zanzibar")?.is_empty());
    assert_eq!(f.unsearched(None)?, 1);
    assert_eq!(f.text_state(id)?, NOT_SEARCHED);
    Ok(())
}

#[test]
fn text_state_count_leaves_out_hidden_deleted_searched_and_local_messages() -> R {
    let f = fixture()?;
    let other = f.store.upsert_folder(&folder(f.account, "Work"))?;
    let mut ids = Vec::new();
    for uid in 1..=8 {
        ids.push(f.store.upsert_message_header(&header(f.inbox, uid))?);
    }
    f.store.upsert_message_header(&header(other, 9))?;
    let id = |i: usize| ids.get(i).copied().ok_or("no such message");
    assert!(f.parsed(id(0)?)?); // UID 1: whole body
    assert!(f
        .store
        .index_text_part(id(1)?, "words", TextState::TextPart)?);
    assert!(f.store.index_text_part(id(2)?, "", TextState::NoText)?);
    f.sql(&format!(
        "UPDATE messages SET hidden = 1 WHERE id = {}; \
         UPDATE messages SET deleted = 1 WHERE id = {};",
        id(3)?.0,
        id(4)?.0
    ))?;
    // A local-only account has no server to read the text from.
    let mut local = account();
    local.email = "fixtures@example.org".into();
    let local = f.store.insert_local_account(&local)?;
    let local_inbox = f.store.upsert_folder(&folder(local, "INBOX"))?;
    f.store.upsert_message_header(&header(local_inbox, 1))?;

    // Inbox: UIDs 6, 7 and 8; Work: UID 9 (each its own Message-ID).
    assert_eq!(f.unsearched(Some(f.inbox))?, 3);
    assert_eq!(f.unsearched(Some(other))?, 1);
    assert_eq!(f.unsearched(None)?, 4);
    let plain = f.plain_count(&format!(
        "m.text_state = 0 AND m.body_state = 'none' AND m.hidden = 0 AND m.deleted = 0 \
         AND m.folder_id <> {}",
        local_inbox.0
    ))?;
    assert_eq!(f.unsearched(None)?, plain);
    Ok(())
}

#[test]
fn text_state_count_counts_a_message_with_copies_once() -> R {
    // Gmail stores a message once per label: copies have one Message-ID,
    // date and size. Two unsearched copies count once; a copy whose text is
    // searched means a search finds the message, so it counts none.
    let f = fixture()?;
    let all = f.store.upsert_folder(&folder(f.account, "All Mail"))?;
    let inbox_copy = f.store.upsert_message_header(&header(f.inbox, 1))?;
    f.store.upsert_message_header(&header(all, 1))?;
    assert_eq!(f.unsearched(None)?, 1);
    assert_eq!(f.unsearched(Some(f.inbox))?, 1);
    assert_eq!(f.unsearched(Some(all))?, 1);
    // Same Message-ID, another size: another message (#1110), counted.
    let mut forged = header(all, 2);
    forged.message_id_header = Some("<m1@example.org>".into());
    forged.size += 1;
    f.store.upsert_message_header(&forged)?;
    assert_eq!(f.unsearched(None)?, 2);
    // No Message-ID: never a copy of anything.
    for uid in [3, 4] {
        let mut bare = header(all, uid);
        bare.message_id_header = None;
        f.store.upsert_message_header(&bare)?;
    }
    assert_eq!(f.unsearched(None)?, 4);
    // The Inbox copy's text is searched: the message drops out of every
    // count whose scope holds that copy, but not of All Mail's alone (a
    // search there doesn't look at the Inbox copy).
    assert!(f.parsed(inbox_copy)?);
    assert_eq!(f.unsearched(None)?, 3);
    assert_eq!(f.unsearched(Some(f.inbox))?, 0);
    assert_eq!(f.unsearched(Some(all))?, 4);
    Ok(())
}

#[test]
fn text_state_count_is_narrowed_as_a_search_is() -> R {
    let f = fixture()?;
    let mut unread = header(f.inbox, 1);
    unread.date = 100;
    f.store.upsert_message_header(&unread)?;
    let mut seen = header(f.inbox, 2);
    seen.flags.seen = true;
    seen.date = 200;
    seen.subject = "Lunch".into();
    f.store.upsert_message_header(&seen)?;
    let count = |filter: SearchFilter| f.store.count_unsearched_text(&filter);
    assert_eq!(
        count(SearchFilter {
            unread: true,
            ..scope(None)
        })?,
        1
    );
    assert_eq!(
        count(SearchFilter {
            after: Some(150),
            ..scope(None)
        })?,
        1
    );
    assert_eq!(
        count(SearchFilter {
            account: Some(f.account),
            folder_name: Some("inb".into()),
            ..scope(None)
        })?,
        2
    );
    assert_eq!(
        count(SearchFilter {
            folder_name: Some("nowhere".into()),
            folder_role: Some(FolderRole::Spam),
            ..scope(None)
        })?,
        0
    );
    assert_eq!(
        count(SearchFilter {
            account_name: Some("someone else".into()),
            ..scope(None)
        })?,
        0
    );
    // A header term narrows the count (#2052 review): every message's
    // headers are indexed. The limit doesn't.
    assert_eq!(
        count(SearchFilter {
            fts: Some("subject : \"lunch\"".into()),
            limit: 1,
            ..scope(None)
        })?,
        1
    );
    assert_eq!(
        count(SearchFilter {
            fts: Some("from_text : \"bob\" subject : \"absent\"".into()),
            ..scope(None)
        })?,
        0
    );
    assert_eq!(
        count(SearchFilter {
            fts: Some("from_text : \"bob\"".into()),
            ..scope(None)
        })?,
        2
    );
    Ok(())
}

#[test]
fn text_state_of_index_text_part_is_text_part_and_its_words_are_found() -> R {
    let f = fixture()?;
    let id = f.store.upsert_message_header(&header(f.inbox, 1))?;
    assert!(f
        .store
        .index_text_part(id, "quokka picnic", TextState::TextPart)?);
    assert_eq!(f.text_state(id)?, TEXT_PART);
    assert_eq!(f.found("quokka")?, [id]);
    assert_eq!(f.unsearched(None)?, 0);
    Ok(())
}

#[test]
fn text_state_of_index_text_part_with_no_text_is_no_text_and_blank() -> R {
    let f = fixture()?;
    let id = f.store.upsert_message_header(&header(f.inbox, 1))?;
    assert!(f.store.index_text_part(id, "quokka", TextState::TextPart)?);
    assert!(f.store.index_text_part(id, "ignored", TextState::NoText)?);
    assert_eq!(f.text_state(id)?, NO_TEXT);
    assert_eq!(f.body_text(id)?, "");
    assert!(f.found("quokka")?.is_empty());
    assert!(f.found("ignored")?.is_empty());
    Ok(())
}

#[test]
fn text_state_of_a_downloaded_body_is_not_replaced_by_a_text_part() -> R {
    let f = fixture()?;
    let id = f.store.upsert_message_header(&header(f.inbox, 1))?;
    assert!(f.parsed(id)?);
    for state in [TextState::TextPart, TextState::NoText] {
        assert!(!f.store.index_text_part(id, "quokka", state)?);
    }
    assert_eq!(f.text_state(id)?, WHOLE_BODY);
    assert_eq!(f.body_text(id)?, "zanzibar");
    // Only a text part or no text is written this way.
    let other = f.store.upsert_message_header(&header(f.inbox, 2))?;
    for state in [TextState::NotSearched, TextState::WholeBody] {
        assert!(!f.store.index_text_part(other, "quokka", state)?);
    }
    assert_eq!(f.text_state(other)?, NOT_SEARCHED);
    assert!(!f
        .store
        .index_text_part(MessageId(999_999), "quokka", TextState::TextPart)?);
    Ok(())
}

#[test]
fn text_state_after_forgetting_a_text_part_is_not_searched() -> R {
    let f = fixture()?;
    let part = f.store.upsert_message_header(&header(f.inbox, 1))?;
    let none = f.store.upsert_message_header(&header(f.inbox, 2))?;
    assert!(f
        .store
        .index_text_part(part, "quokka", TextState::TextPart)?);
    assert!(f.store.index_text_part(none, "", TextState::NoText)?);
    assert_eq!(
        f.store.forget_downloaded_bodies(None)?,
        0,
        "no body forgotten"
    );
    assert_eq!(f.text_state(part)?, NOT_SEARCHED);
    assert_eq!(f.text_state(none)?, NOT_SEARCHED);
    assert!(f.found("quokka")?.is_empty());
    Ok(())
}

#[test]
fn text_state_candidates_are_the_unsearched_messages_newest_first() -> R {
    let f = fixture()?;
    let mut ids = Vec::new();
    for uid in 1..=7 {
        let mut h = header(f.inbox, uid);
        h.internal_date = 1_000 + i64::from(uid);
        ids.push(f.store.upsert_message_header(&h)?);
    }
    let id = |i: usize| ids.get(i).copied().ok_or("no such message");
    assert!(f.parsed(id(0)?)?);
    assert!(f
        .store
        .index_text_part(id(1)?, "words", TextState::TextPart)?);
    assert!(f.store.index_text_part(id(2)?, "", TextState::NoText)?);
    f.sql(&format!(
        "UPDATE messages SET hidden = 1 WHERE id = {}; \
         UPDATE messages SET deleted = 1 WHERE id = {};",
        id(3)?.0,
        id(4)?.0
    ))?;
    assert_eq!(
        f.store.text_candidates(f.inbox, 10)?,
        [(id(6)?, 7), (id(5)?, 6)]
    );
    assert_eq!(f.store.text_candidates(f.inbox, 1)?, [(id(6)?, 7)]);
    assert!(f.store.text_candidates(f.inbox, 0)?.is_empty());

    let mut local = account();
    local.email = "fixtures@example.org".into();
    let local = f.store.insert_local_account(&local)?;
    let local_inbox = f.store.upsert_folder(&folder(local, "INBOX"))?;
    f.store.upsert_message_header(&header(local_inbox, 1))?;
    assert!(f.store.text_candidates(local_inbox, 10)?.is_empty());
    Ok(())
}

/// The identity of `uid` in the fixture's INBOX (UIDVALIDITY 1).
fn imap(f: &Fixture, uid: u32) -> RowIdentity<'static> {
    RowIdentity::Imap {
        folder: f.inbox,
        uidvalidity: 1,
        uid,
    }
}

fn snippet(f: &Fixture, id: MessageId) -> Result<String, Box<dyn std::error::Error>> {
    Ok(f.conn()?
        .query_row("SELECT snippet FROM messages WHERE id = ?1", [id.0], |r| {
            r.get(0)
        })?)
}

/// #2052 part B: a background text part fills the search text, the state
/// and, for a row that has none, the list preview, in one write.
#[test]
fn text_state_of_index_text_part_for_fills_the_text_and_an_empty_snippet() -> R {
    let f = fixture()?;
    let id = f.store.upsert_message_header(&header(f.inbox, 1))?;
    assert!(f.store.index_text_part_for(
        id,
        imap(&f, 1),
        "quokka picnic",
        "quokka picnic",
        TextState::TextPart
    )?);
    assert_eq!(f.text_state(id)?, TEXT_PART);
    assert_eq!(f.found("quokka")?, [id]);
    assert_eq!(snippet(&f, id)?, "quokka picnic");
    // A preview it already has stays.
    let other = f.store.upsert_message_header(&NewMessageHeader {
        snippet: "from the server".into(),
        ..header(f.inbox, 2)
    })?;
    assert!(f.store.index_text_part_for(
        other,
        imap(&f, 2),
        "wombat",
        "wombat",
        TextState::TextPart
    )?);
    assert_eq!(snippet(&f, other)?, "from the server");
    assert_eq!(f.found("wombat")?, [other]);
    Ok(())
}

/// Nothing to index (an encrypted message): state 3, no text and no
/// preview, whatever was passed.
#[test]
fn text_state_of_index_text_part_for_with_no_text_leaves_no_snippet() -> R {
    let f = fixture()?;
    let id = f.store.upsert_message_header(&header(f.inbox, 1))?;
    assert!(f.store.index_text_part_for(
        id,
        imap(&f, 1),
        "-----BEGIN PGP MESSAGE-----",
        "-----BEGIN PGP MESSAGE-----",
        TextState::NoText
    )?);
    assert_eq!(f.text_state(id)?, NO_TEXT);
    assert_eq!(f.body_text(id)?, "");
    assert_eq!(snippet(&f, id)?, "");
    Ok(())
}

/// #503: text fetched for one message is never written into a row that
/// holds another one now: another UID, another UIDVALIDITY, another
/// folder, or a downloaded body.
#[test]
fn text_state_of_index_text_part_for_keeps_to_the_row_s_identity() -> R {
    let f = fixture()?;
    let id = f.store.upsert_message_header(&header(f.inbox, 1))?;
    let archive = f.store.upsert_folder(&folder(f.account, "Archive"))?;
    for identity in [
        imap(&f, 2),
        RowIdentity::Imap {
            folder: f.inbox,
            uidvalidity: 2,
            uid: 1,
        },
        RowIdentity::Imap {
            folder: archive,
            uidvalidity: 1,
            uid: 1,
        },
        RowIdentity::Jmap {
            account: f.account,
            email_id: "M1",
        },
    ] {
        assert!(!f.store.index_text_part_for(
            id,
            identity,
            "quokka",
            "quokka",
            TextState::TextPart
        )?);
    }
    assert_eq!(f.text_state(id)?, NOT_SEARCHED);
    assert!(f.found("quokka")?.is_empty());
    assert_eq!(snippet(&f, id)?, "");
    // A full body wins: once downloaded, a late text part writes nothing.
    assert!(f.parsed(id)?);
    for state in [
        TextState::TextPart,
        TextState::NoText,
        TextState::NotSearched,
    ] {
        assert!(!f
            .store
            .index_text_part_for(id, imap(&f, 1), "quokka", "quokka", state)?);
    }
    assert_eq!(f.text_state(id)?, WHOLE_BODY);
    assert_eq!(f.body_text(id)?, "zanzibar");
    assert_eq!(snippet(&f, id)?, "zanzibar");
    Ok(())
}
