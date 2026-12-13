//! Indexing never-downloaded messages' text parts (#2052 part B) against
//! the testkit's fake IMAP server. Never a real mailbox. The fixtures are
//! in `tests/fixtures/text_parts`.

use super::*;
use crate::events::{CoreEvent, EventListener};
use crate::sync::{FolderSyncer, SyncConfig};
use mailcrane_imap::TEXT_PART_MAX_OCTETS;
use mailcrane_imap::{ImapConfig, ImapSecurity, Secret};
use mailcrane_store::{
    AccountId, BodyState, FetchedBody, NewAccount, NewFolder, SearchFilter, Security,
};
use mailcrane_testkit::{FakeImap, Fault, Quirk};
use std::time::Duration;

const USER: &str = "alice@example.org";
const PASSWORD: &str = "s3cret-value";

struct Quiet;

impl EventListener for Quiet {
    fn on_event(&self, _event: CoreEvent) {}
}

async fn connect(imap: &FakeImap) -> Session {
    let mut config = ImapConfig::new("localhost", imap.addr().port(), ImapSecurity::ImplicitTls)
        .with_extra_root_cert(imap.root_cert_der().to_vec());
    config.command_timeout = Duration::from_secs(10);
    Session::connect(&config, USER, &Secret::new(PASSWORD))
        .await
        .expect("connects")
}

fn setup() -> (Store, AccountId, FolderId) {
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: USER.into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: USER.into(),
        })
        .expect("account");
    let folder = store
        .upsert_folder(&NewFolder {
            account_id: account,
            remote_name: "INBOX".into(),
            display_name: "INBOX".into(),
            delimiter: Some("/".into()),
            role: None,
            uidvalidity: None,
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("folder");
    (store, account, folder)
}

async fn synced(imap: &FakeImap) -> (Store, FolderId) {
    let (store, account, folder) = setup();
    let mut session = connect(imap).await;
    FolderSyncer::new(&store, &mut session, &Quiet, account, SyncConfig::default())
        .sync_folder(folder)
        .await
        .expect("syncs");
    session.logout().await;
    (store, folder)
}

fn uidvalidity(store: &Store, folder: FolderId) -> u32 {
    store
        .get_folder(folder)
        .expect("get")
        .and_then(|f| f.details.uidvalidity)
        .and_then(|v| u32::try_from(v).ok())
        .expect("synced")
}

async fn start(messages: Vec<Vec<u8>>) -> FakeImap {
    FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", messages)
        .start()
        .await
        .expect("fake imap")
}

/// Runs the text pass over the whole folder, batch by batch, as the
/// background job does: the rows written.
async fn index_all(imap: &FakeImap, store: &Store, folder: FolderId) -> usize {
    let mut session = connect(imap).await;
    session.select("INBOX").await.expect("select");
    let mut skip = HashSet::new();
    let mut saved = 0;
    loop {
        let todo = candidates(store, folder, 20, &skip).expect("candidates");
        if todo.is_empty() {
            break;
        }
        let outcome = imap_text_batch(
            store,
            &mut session,
            folder,
            uidvalidity(store, folder),
            &todo,
        )
        .await
        .expect("batch");
        saved += outcome.saved;
        skip.extend(outcome.tried);
    }
    session.logout().await;
    saved
}

fn found(store: &Store, folder: FolderId, word: &str) -> Vec<u32> {
    store
        .search_messages(&SearchFilter {
            account: None,
            account_name: None,
            folder: Some(folder),
            folder_name: None,
            folder_role: None,
            fts: Some(format!("\"{word}\"")),
            unread: false,
            flagged: false,
            has_attachment: false,
            labels: Vec::new(),
            after: None,
            before: None,
            limit: 10,
        })
        .expect("search")
        .iter()
        .map(|m| m.details.uid)
        .collect()
}

/// `text_state` and snippet of the message with `uid`, through the store's
/// own count and list.
fn row(store: &Store, folder: FolderId, uid: u32) -> mailcrane_store::MessageHeader {
    store
        .list_messages(folder, 1000, 0)
        .expect("list")
        .into_iter()
        .find(|m| m.details.uid == uid)
        .expect("row")
}

/// A message of 3 MiB: 2 KiB of text and a 3 MiB inline image, older than
/// the body download's 14 days.
fn big_with_image(word: &str) -> Vec<u8> {
    let mut text = String::new();
    while text.len() < 2048 {
        text.push_str("filler words for the text part ");
    }
    text.push_str(word);
    let mut raw = format!(
        "From: Bob <bob@example.org>\r\nTo: alice@example.org\r\n\
         Message-ID: <big@example.org>\r\nDate: Mon, 1 Jan 2024 10:00:00 +0000\r\n\
         Subject: Holiday photo\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/related; boundary=\"bb\"\r\n\r\n\
         --bb\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{text}\r\n\
         --bb\r\nContent-Type: image/jpeg\r\nContent-Transfer-Encoding: base64\r\n\
         Content-Disposition: inline\r\n\r\n"
    )
    .into_bytes();
    let line = b"QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVphYmNkZWZnaGlqa2xtbm9wcXJzdHV2d3h5ejAxMjM0\r\n";
    while raw.len() < 3 * 1024 * 1024 {
        raw.extend_from_slice(line);
    }
    raw.extend_from_slice(b"--bb--\r\n");
    raw
}

#[tokio::test]
async fn a_big_old_message_is_found_by_its_text_without_downloading_it() {
    let imap = start(vec![big_with_image("aardwolf")]).await;
    let (store, folder) = synced(&imap).await;
    assert!(found(&store, folder, "aardwolf").is_empty());
    assert_eq!(index_all(&imap, &store, folder).await, 1);
    assert_eq!(found(&store, folder, "aardwolf"), [1]);
    let message = row(&store, folder, 1);
    assert_eq!(message.body_state, BodyState::None);
    assert!(
        message.details.snippet.starts_with("filler words"),
        "{}",
        message.details.snippet
    );
    // Only the text part, peeked, and never the whole message.
    let items = imap.received_fetch_items().await;
    assert!(
        items.iter().any(|i| i.contains("BODY.PEEK[1]<0.262144>")),
        "{items:?}"
    );
    assert!(!items
        .iter()
        .any(|i| i.contains("BODY[]") || i.contains("BODY.PEEK[]")));
    let flags = imap.mailbox().flags("INBOX", 1).await.expect("flags");
    assert!(!flags.iter().any(|f| f == "\\Seen"), "{flags:?}");
    // A second run fetches nothing again.
    let before = imap.received_fetch_items().await.len();
    assert_eq!(index_all(&imap, &store, folder).await, 0);
    assert_eq!(imap.received_fetch_items().await.len(), before);
    assert_eq!(
        store
            .count_unsearched_text(&SearchFilter {
                account: None,
                account_name: None,
                folder: Some(folder),
                folder_name: None,
                folder_role: None,
                fts: None,
                unread: false,
                flagged: false,
                has_attachment: false,
                labels: Vec::new(),
                after: None,
                before: None,
                limit: 10,
            })
            .expect("count"),
        0
    );
}

#[tokio::test]
async fn html_only_mail_is_found_by_its_visible_words_not_its_markup() {
    let imap = start(vec![include_bytes!(
        "../../tests/fixtures/text_parts/html_only.eml"
    )
    .to_vec()])
    .await;
    let (store, folder) = synced(&imap).await;
    index_all(&imap, &store, folder).await;
    assert_eq!(found(&store, folder, "quokka"), [1]);
    for markup in ["div", "href", "hrefword", "zebracolumn", "color"] {
        assert!(found(&store, folder, markup).is_empty(), "{markup}");
    }
}

#[tokio::test]
async fn encodings_and_charsets_give_readable_words() {
    let imap = start(vec![
        include_bytes!("../../tests/fixtures/text_parts/base64.eml").to_vec(),
        include_bytes!("../../tests/fixtures/text_parts/quoted_printable.eml").to_vec(),
        include_bytes!("../../tests/fixtures/text_parts/iso_8859_2.eml").to_vec(),
        include_bytes!("../../tests/fixtures/text_parts/shift_jis.eml").to_vec(),
        include_bytes!("../../tests/fixtures/text_parts/no_charset.eml").to_vec(),
    ])
    .await;
    let (store, folder) = synced(&imap).await;
    assert_eq!(index_all(&imap, &store, folder).await, 5);
    assert_eq!(found(&store, folder, "wombat"), [1]);
    assert_eq!(found(&store, folder, "käse"), [1]);
    assert_eq!(found(&store, folder, "café"), [2]);
    // A soft line break is no text of its own (RFC 2045 §6.7).
    assert_eq!(found(&store, folder, "soft"), [2]);
    assert_eq!(found(&store, folder, "break"), [2]);
    assert_eq!(found(&store, folder, "łódź"), [3]);
    assert_eq!(found(&store, folder, "pierogi"), [3]);
    // unicode61 keeps a CJK run as one token, as it does for full bodies.
    assert_eq!(found(&store, folder, "東京"), [4]);
    assert_eq!(found(&store, folder, "tanuki"), [4]);
    // The plain alternative, with no charset at all.
    assert_eq!(found(&store, folder, "bilby"), [5]);
    assert!(row(&store, folder, 5)
        .details
        .snippet
        .contains("Plain bilby"));
}

#[tokio::test]
async fn encrypted_mail_is_marked_with_no_text_and_no_snippet() {
    let imap = start(vec![
        include_bytes!("../../tests/fixtures/text_parts/pgp_encrypted.eml").to_vec(),
        include_bytes!("../../tests/fixtures/text_parts/smime.eml").to_vec(),
    ])
    .await;
    let (store, folder) = synced(&imap).await;
    assert_eq!(index_all(&imap, &store, folder).await, 2);
    for uid in [1, 2] {
        assert_eq!(row(&store, folder, uid).details.snippet, "", "uid {uid}");
    }
    for word in ["secretcipher", "hQEMA0secretcipher", "PGP", "BEGIN"] {
        assert!(found(&store, folder, word).is_empty(), "{word}");
    }
    // Nothing of an encrypted message's content was even asked for.
    let items = imap.received_fetch_items().await;
    assert!(
        !items.iter().any(|i| i.contains("BODY.PEEK[1")),
        "{items:?}"
    );
    // And nothing is left to try.
    assert!(candidates(&store, folder, 20, &HashSet::new())
        .expect("candidates")
        .is_empty());
}

/// #2071 review: what lies past the cap is unknown, and may be a PGP
/// block that the full parse would hide the whole text for (#526). So a
/// part over the cap is not indexed from its start: it is marked as having
/// no text to index (3), with no snippet, and waits for the body download.
#[tokio::test]
async fn a_part_over_the_cap_is_left_to_the_body_download() {
    let mut text = String::from("beginning ");
    while text.len() < usize::try_from(TEXT_PART_MAX_OCTETS).expect("fits") + 4096 {
        text.push_str("middle ");
    }
    text.push_str(
        "\r\n-----BEGIN PGP MESSAGE-----\r\n\r\nhQEMA0pastthecut\r\n-----END PGP MESSAGE-----\r\n",
    );
    let raw = format!(
        "From: bob@example.org\r\nSubject: Long\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{text}"
    )
    .into_bytes();
    // The full parse hides it all.
    assert_eq!(parse_body(MessageId(0), &raw).into_text().0, "");
    let imap = start(vec![raw]).await;
    let (store, folder) = synced(&imap).await;
    assert_eq!(index_all(&imap, &store, folder).await, 1);
    assert!(found(&store, folder, "beginning").is_empty());
    assert_eq!(row(&store, folder, 1).details.snippet, "");
    assert!(candidates(&store, folder, 20, &HashSet::new())
        .expect("candidates")
        .is_empty());
}

/// #2071 review: a PGP block in a text part after the first one hides the
/// whole text in the full parse (#526, #1610), so the text pass must not
/// give the note before it as a preview or search text.
#[tokio::test]
async fn armour_in_a_later_text_part_gives_no_preview_or_text() {
    let raw = include_bytes!("../../tests/fixtures/text_parts/pgp_after_note.eml").to_vec();
    assert_eq!(parse_body(MessageId(0), &raw).into_text().0, "");
    let imap = start(vec![raw]).await;
    let (store, folder) = synced(&imap).await;
    assert_eq!(index_all(&imap, &store, folder).await, 1);
    for word in ["quoll", "inlinesecret", "hQEMA0inlinesecret", "PGP"] {
        assert!(found(&store, folder, word).is_empty(), "{word}");
    }
    assert_eq!(row(&store, folder, 1).details.snippet, "");
    assert!(candidates(&store, folder, 20, &HashSet::new())
        .expect("candidates")
        .is_empty());
}

/// #2071 review: readable text followed by a `multipart/encrypted` part
/// is indexed, as the full parse shows it; the ciphertext is not.
#[tokio::test]
async fn text_before_an_encrypted_part_is_found() {
    let raw = include_bytes!("../../tests/fixtures/text_parts/text_then_encrypted.eml").to_vec();
    assert!(parse_body(MessageId(0), &raw)
        .into_text()
        .0
        .contains("numbat"));
    let imap = start(vec![raw]).await;
    let (store, folder) = synced(&imap).await;
    assert_eq!(index_all(&imap, &store, folder).await, 1);
    assert_eq!(found(&store, folder, "numbat"), [1]);
    assert!(found(&store, folder, "hQEMA0fwdcipher").is_empty());
}

/// #2071 review: a message the server doesn't describe (its FETCH can't
/// be read), or whose text part comes back `NIL`, is marked as having no
/// text (3), so a later run, and the background job's check for work,
/// don't take it up again and again.
#[tokio::test]
async fn a_message_the_server_does_not_describe_is_not_tried_again() {
    let imap = start(vec![
        include_bytes!("../../tests/fixtures/text_parts/base64.eml").to_vec(),
        include_bytes!("../../tests/fixtures/text_parts/no_charset.eml").to_vec(),
    ])
    .await;
    let (store, folder) = synced(&imap).await;
    imap.mailbox().corrupt_envelope("INBOX", 1).await;
    index_all(&imap, &store, folder).await;
    assert_eq!(found(&store, folder, "bilby"), [2]);
    assert!(candidates(&store, folder, 20, &HashSet::new())
        .expect("candidates")
        .is_empty());
}

#[tokio::test]
async fn a_text_part_answered_nil_is_not_tried_again() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder(
            "INBOX",
            vec![include_bytes!("../../tests/fixtures/text_parts/base64.eml").to_vec()],
        )
        .quirk(Quirk::PartBodyNil)
        .start()
        .await
        .expect("fake imap");
    let (store, folder) = synced(&imap).await;
    assert_eq!(index_all(&imap, &store, folder).await, 1);
    assert!(found(&store, folder, "wombat").is_empty());
    assert!(candidates(&store, folder, 20, &HashSet::new())
        .expect("candidates")
        .is_empty());
}

/// One batch over a fresh session, as the background job runs it.
async fn one_batch(
    imap: &FakeImap,
    store: &Store,
    folder: FolderId,
) -> Result<BatchOutcome, SyncError> {
    let mut session = connect(imap).await;
    session.select("INBOX").await.expect("select");
    let todo = candidates(store, folder, 20, &HashSet::new()).expect("candidates");
    let outcome = imap_text_batch(
        store,
        &mut session,
        folder,
        uidvalidity(store, folder),
        &todo,
    )
    .await;
    session.logout().await;
    outcome
}

/// #2071 review: a short outage (`NO [UNAVAILABLE]`, RFC 5530 §3) is the
/// server's, not the messages': the batch fails and every message stays
/// unsearched (0), for the next run.
#[tokio::test]
async fn a_temporary_refusal_leaves_every_message_for_later() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder(
            "INBOX",
            vec![
                include_bytes!("../../tests/fixtures/text_parts/base64.eml").to_vec(),
                include_bytes!("../../tests/fixtures/text_parts/no_charset.eml").to_vec(),
            ],
        )
        .fault(Fault::RefuseCommandWithCode {
            text: "BODY.PEEK[1".into(),
            code: "UNAVAILABLE".into(),
        })
        .start()
        .await
        .expect("fake imap");
    let (store, folder) = synced(&imap).await;
    assert!(one_batch(&imap, &store, folder).await.is_err());
    assert_eq!(
        candidates(&store, folder, 20, &HashSet::new())
            .expect("candidates")
            .len(),
        2
    );
}

/// #2071 review: a server that refuses every message, together and one at
/// a time, marks none of them: they stay unsearched (0) for a later run.
#[tokio::test]
async fn a_server_refusing_every_message_leaves_them_for_later() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder(
            "INBOX",
            vec![
                include_bytes!("../../tests/fixtures/text_parts/base64.eml").to_vec(),
                include_bytes!("../../tests/fixtures/text_parts/no_charset.eml").to_vec(),
            ],
        )
        .fault(Fault::RefuseCommand {
            folder: None,
            text: "BODY.PEEK[1".into(),
        })
        .start()
        .await
        .expect("fake imap");
    let (store, folder) = synced(&imap).await;
    let outcome = one_batch(&imap, &store, folder).await.expect("batch");
    assert_eq!(outcome.saved, 0);
    assert_eq!(
        candidates(&store, folder, 20, &HashSet::new())
            .expect("candidates")
            .len(),
        2
    );
}

#[test]
fn a_whole_part_is_decoded_as_its_labels_say() {
    let part = |encoding: &str| TextPart {
        section: "1".into(),
        html: false,
        charset: Some("utf-8".into()),
        encoding: Some(encoding.into()),
        size: 0,
    };
    let (text, _) = decode(&part("base64"), b"YWxwaGEgYmV0YSBnYW1tYQ==");
    assert_eq!(text, "alpha beta gamma");
    let (text, _) = decode(&part("quoted-printable"), b"caf=C3=A9 numbat");
    assert_eq!(text, "café numbat");
    let (text, _) = decode(&part("7bit"), b"one two");
    assert_eq!(text, "one two");
}

#[tokio::test]
async fn opening_the_message_later_replaces_the_text_part() {
    let imap = start(vec![include_bytes!(
        "../../tests/fixtures/text_parts/base64.eml"
    )
    .to_vec()])
    .await;
    let (store, folder) = synced(&imap).await;
    index_all(&imap, &store, folder).await;
    assert_eq!(found(&store, folder, "wombat"), [1]);
    let id = row(&store, folder, 1).id;
    let raw = b"From: bob@example.org\r\nSubject: B\r\n\r\nWhole numbat body\r\n";
    store
        .store_parsed_body_for(
            id,
            RowIdentity::Imap {
                folder,
                uidvalidity: i64::from(uidvalidity(&store, folder)),
                uid: 1,
            },
            &FetchedBody {
                raw,
                fetched_at: 5,
                snippet: "Whole numbat body",
                attachments: None,
                body_text: "Whole numbat body",
            },
        )
        .expect("store");
    assert_eq!(found(&store, folder, "numbat"), [1]);
    assert!(found(&store, folder, "wombat").is_empty());
    assert!(candidates(&store, folder, 20, &HashSet::new())
        .expect("candidates")
        .is_empty());
}

// ---- JMAP text values (#2052 part C) ----

fn jmap_email(parts: &[(bool, &str)]) -> mailcrane_jmap::EmailText {
    mailcrane_jmap::EmailText {
        id: "e1".into(),
        encrypted: false,
        parts: parts
            .iter()
            .map(|(html, value)| mailcrane_jmap::TextValue {
                html: *html,
                value: (*value).into(),
                truncated: false,
            })
            .collect(),
        incomplete: false,
    }
}

#[test]
fn jmap_text_joins_the_parts_and_reads_html_as_visible_words() {
    let (text, snippet, state) = jmap_text(&jmap_email(&[
        (false, "first aardvark"),
        (true, "<p class=\"zebracolumn\">second <b>quokka</b></p>"),
    ]));
    assert_eq!(state, TextState::TextPart);
    assert!(
        text.contains("aardvark") && text.contains("quokka"),
        "{text}"
    );
    assert!(
        !text.contains("zebracolumn") && !text.contains("<b>"),
        "{text}"
    );
    assert!(snippet.contains("aardvark"), "{snippet}");
}

#[test]
fn jmap_text_gives_nothing_for_what_it_cannot_read_whole() {
    let armour =
        "hi\r\n-----BEGIN PGP MESSAGE-----\r\n\r\nhQEMA0x\r\n-----END PGP MESSAGE-----\r\n";
    let mut encrypted = jmap_email(&[(false, "plain words")]);
    encrypted.encrypted = true;
    let mut incomplete = jmap_email(&[(false, "plain words")]);
    incomplete.incomplete = true;
    let mut truncated = jmap_email(&[(false, "plain words"), (false, "cut")]);
    truncated.parts[1].truncated = true;
    for (name, email) in [
        ("encrypted", encrypted),
        ("incomplete", incomplete),
        ("truncated", truncated),
        ("armour", jmap_email(&[(false, "words"), (false, armour)])),
        ("no parts", jmap_email(&[])),
        ("blank", jmap_email(&[(false, " \r\n "), (true, "<p></p>")])),
    ] {
        assert_eq!(
            jmap_text(&email),
            (String::new(), String::new(), TextState::NoText),
            "{name}"
        );
    }
}
