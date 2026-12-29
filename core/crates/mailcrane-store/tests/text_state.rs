//! Which messages' text search has seen (#2052, part A): every store write
//! that downloads, forgets or replaces a body sets `messages.text_state`.
//! The oracle is the table of migration 0061, written here as constants, and
//! each value is read back with `SELECT text_state`, not through the store.
//! Every test name holds `text_state`, so `cargo test -p mailcrane-store
//! text_state` runs them all.

use mailcrane_store::*;
use rusqlite::Connection;

type R = Result<(), Box<dyn std::error::Error>>;

/// Text not searched.
const NOT_SEARCHED: i64 = 0;
/// Indexed from the whole downloaded body.
const WHOLE_BODY: i64 = 1;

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

#[test]
fn text_state_of_a_new_header_is_not_searched() -> R {
    let f = fixture()?;
    let id = f.store.upsert_message_header(&header(f.inbox, 1))?;
    assert_eq!(f.text_state(id)?, NOT_SEARCHED);
    Ok(())
}

#[test]
fn text_state_after_store_parsed_body_for_is_whole_body() -> R {
    let f = fixture()?;
    let id = f.store.upsert_message_header(&header(f.inbox, 1))?;
    assert!(f.parsed(id)?);
    assert_eq!(f.text_state(id)?, WHOLE_BODY);
    assert_eq!(f.found("zanzibar")?, [id]);
    Ok(())
}

#[test]
fn text_state_is_untouched_when_store_parsed_body_for_finds_another_message() -> R {
    // #503: the row now holds UID 2, so the body for UID 1 is not written.
    let f = fixture()?;
    let id = f.store.upsert_message_header(&header(f.inbox, 2))?;
    assert!(!f.parsed(id)?);
    assert_eq!(f.text_state(id)?, NOT_SEARCHED);
    Ok(())
}

#[test]
fn text_state_after_store_body_is_whole_body() -> R {
    let f = fixture()?;
    let id = f.store.upsert_message_header(&header(f.inbox, 1))?;
    assert!(f.store.store_body(id, RAW, 5)?);
    assert_eq!(f.text_state(id)?, WHOLE_BODY);
    Ok(())
}

#[test]
fn text_state_after_store_parsed_body_is_whole_body() -> R {
    let f = fixture()?;
    let id = f.store.upsert_message_header(&header(f.inbox, 1))?;
    assert!(f.store.store_parsed_body(id, RAW, 5, "zanzibar", None)?);
    assert_eq!(f.text_state(id)?, WHOLE_BODY);
    Ok(())
}

#[test]
fn text_state_of_a_body_kept_from_a_move_is_whole_body() -> R {
    // #1457: a moved message takes the body (and its search text) kept for
    // it, so its text is searched as a downloaded one's is.
    let f = fixture()?;
    let h = header(f.inbox, 1);
    f.conn()?.execute(
        "INSERT INTO moved_bodies (account_id, dest_folder_id, message_id_header, size, \
         internal_date, raw, fetched_at, snippet, has_attachments, body_text, \
         attachments_json, stashed_at) \
         SELECT account_id, ?1, ?2, ?3, ?4, ?5, 5, 'zanzibar', 0, 'zanzibar', '[]', 5 \
         FROM folders WHERE id = ?1",
        rusqlite::params![f.inbox.0, h.message_id_header, h.size, h.internal_date, RAW],
    )?;
    let id = f.store.upsert_message_header(&h)?;
    assert_eq!(f.store.get_body(id)?.as_deref(), Some(RAW), "adopted");
    assert_eq!(f.text_state(id)?, WHOLE_BODY);
    assert_eq!(f.found("zanzibar")?, [id]);
    Ok(())
}

#[test]
fn text_state_survives_a_header_resync_of_the_same_message() -> R {
    // The cached-body state is kept on a header update, and so is the text's.
    let f = fixture()?;
    let id = f.store.upsert_message_header(&header(f.inbox, 1))?;
    assert!(f.parsed(id)?);
    let again = f.store.upsert_message_header(&header(f.inbox, 1))?;
    assert_eq!(again, id);
    assert_eq!(f.text_state(id)?, WHOLE_BODY);
    Ok(())
}

#[test]
fn text_state_after_forget_downloaded_bodies_is_not_searched() -> R {
    let f = fixture()?;
    let id = f.store.upsert_message_header(&header(f.inbox, 1))?;
    assert!(f.parsed(id)?);
    assert_eq!(f.store.forget_downloaded_bodies(None)?, 1);
    assert_eq!(f.text_state(id)?, NOT_SEARCHED);
    assert_eq!(f.body_text(id)?, "", "the body's words left the index");
    assert!(f.found("zanzibar")?.is_empty());
    Ok(())
}

#[test]
fn text_state_of_a_row_replaced_after_a_uidvalidity_change_is_not_searched() -> R {
    // #503: UIDVALIDITY changed, so the folder's rows go and UID 1 now names
    // another message. Its row starts with no text searched, and the old
    // message's words don't find it.
    let f = fixture()?;
    let old = f.store.upsert_message_header(&header(f.inbox, 1))?;
    assert!(f.parsed(old)?);
    f.store.reset_folder(f.inbox, 2, 10)?;
    let mut other = header(f.inbox, 1);
    other.message_id_header = Some("<other@example.org>".into());
    let new = f.store.upsert_message_header(&other)?;
    assert_ne!(new, old, "row ids are never reused");
    assert_eq!(f.text_state(new)?, NOT_SEARCHED);
    assert!(f.found("zanzibar")?.is_empty());
    Ok(())
}

#[test]
fn text_state_of_a_row_stored_again_after_an_expunge_is_not_searched() -> R {
    let f = fixture()?;
    let old = f.store.upsert_message_header(&header(f.inbox, 1))?;
    assert!(f.parsed(old)?);
    f.store.apply_remote_changes(f.inbox, &[1], &[])?;
    let new = f.store.upsert_message_header(&header(f.inbox, 1))?;
    assert_ne!(new, old);
    assert_eq!(f.text_state(new)?, NOT_SEARCHED);
    Ok(())
}

/// A database an older build wrote, before migration 0061: its downloaded
/// bodies count as searched, the rest as not.
#[test]
fn text_state_upgrade_from_0060_backfills_downloaded_bodies() -> R {
    let f = fixture()?;
    let fetched = f.store.upsert_message_header(&header(f.inbox, 1))?;
    let none = f.store.upsert_message_header(&header(f.inbox, 2))?;
    assert!(f.parsed(fetched)?);
    let Fixture {
        _dir, path, store, ..
    } = f;
    drop(store);
    Connection::open(&path)?.execute_batch(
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
         PRAGMA user_version = 60;",
    )?;
    let store = Store::open(&path)?;
    assert_eq!(store.schema_version()?, 92);
    let conn = Connection::open(&path)?;
    let state = |id: MessageId| -> Result<i64, rusqlite::Error> {
        conn.query_row(
            "SELECT text_state FROM messages WHERE id = ?1",
            [id.0],
            |r| r.get(0),
        )
    };
    assert_eq!(state(fetched)?, WHOLE_BODY);
    assert_eq!(state(none)?, NOT_SEARCHED);
    Ok(())
}

/// Every sequence of up to three steps on one row: `text_state` is 1 exactly
/// when the body is downloaded, and the row's body text is in the index
/// only then.
#[test]
fn text_state_follows_the_body_through_every_sequence_of_steps() -> R {
    #[derive(Debug, Clone, Copy)]
    enum Step {
        HeaderSync,
        FullBody,
        Forget,
        UidReuse,
    }
    const STEPS: [Step; 4] = [
        Step::HeaderSync,
        Step::FullBody,
        Step::Forget,
        Step::UidReuse,
    ];
    let mut sequences: Vec<Vec<Step>> = vec![Vec::new()];
    for _ in 0..3 {
        let longer: Vec<Vec<Step>> = sequences
            .iter()
            .filter(|s| s.len() == sequences.last().map_or(0, Vec::len))
            .flat_map(|s| {
                STEPS.iter().map(move |step| {
                    let mut next = s.clone();
                    next.push(*step);
                    next
                })
            })
            .collect();
        sequences.extend(longer);
    }
    assert_eq!(sequences.len(), 1 + 4 + 16 + 64);
    let f = fixture()?;
    for (n, sequence) in sequences.iter().enumerate() {
        // Each sequence on its own UID, so one store serves them all.
        let uid = u32::try_from(n)? + 1;
        let mut id = f.store.upsert_message_header(&header(f.inbox, uid))?;
        for step in sequence {
            match step {
                Step::HeaderSync => {
                    id = f.store.upsert_message_header(&header(f.inbox, uid))?;
                }
                Step::FullBody => {
                    f.store.store_parsed_body_for(
                        id,
                        RowIdentity::Imap {
                            folder: f.inbox,
                            uidvalidity: 1,
                            uid,
                        },
                        &FetchedBody {
                            raw: RAW,
                            fetched_at: 5,
                            snippet: "zanzibar",
                            attachments: None,
                            body_text: "zanzibar",
                        },
                    )?;
                }
                Step::Forget => {
                    f.store.forget_downloaded_bodies(Some(f.inbox))?;
                }
                Step::UidReuse => {
                    // Expunged, then the same UID stored again.
                    f.store.apply_remote_changes(f.inbox, &[uid], &[])?;
                    id = f.store.upsert_message_header(&header(f.inbox, uid))?;
                }
            }
            let row: (String, i64) = f.conn()?.query_row(
                "SELECT body_state, text_state FROM messages WHERE id = ?1",
                [id.0],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let expected = if row.0 == "fetched" {
                WHOLE_BODY
            } else {
                NOT_SEARCHED
            };
            assert_eq!(row.1, expected, "{sequence:?}");
            assert_eq!(
                !f.body_text(id)?.is_empty(),
                row.1 == WHOLE_BODY,
                "{sequence:?}"
            );
        }
        // The next sequence starts from no downloaded body anywhere.
        f.store.forget_downloaded_bodies(Some(f.inbox))?;
    }
    Ok(())
}
