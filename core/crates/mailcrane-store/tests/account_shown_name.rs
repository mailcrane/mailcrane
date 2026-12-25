//! `account:` in the local search matches an account's name as the app shows
//! it (#2629, after #1831), as well as the stored name and the address: for
//! messages and for drafts. The oracle is the table below, written here: the
//! shown text of a stored name is what `shown_display_name` gives for it (its
//! own tests in `account/display_name.rs`), the stored text is the literal.

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

const NOW: i64 = 1_700_000_000;

/// (stored name, address, the text the app shows for it).
const NAMES: &[(&str, &str, &str)] = &[
    // Stored before #1775: the override goes, the space stays.
    ("Ann \u{202E}moc", "ann@example.org", "Ann moc"),
    // Several controls in a row, at the ends.
    (
        "\u{202A}Bo\u{2066}\u{2069}b\u{202C}",
        "bob@example.org",
        "Bob",
    ),
    // RLM in a name with a right-to-left letter is kept.
    (
        "\u{05E9}\u{05DC}\u{05D5}\u{05DD}\u{200F}",
        "shalom@example.org",
        "\u{05E9}\u{05DC}\u{05D5}\u{05DD}\u{200F}",
    ),
    // RLM in a Latin name goes.
    ("Cy\u{200F}ril", "cyril@example.org", "Cyril"),
    // Nothing visible: shown blank.
    ("\u{202E}\u{2066}", "blank@example.org", ""),
];

struct Fixture {
    store: Store,
    /// Message and draft per entry of [`NAMES`], in order.
    messages: Vec<MessageId>,
    drafts: Vec<DraftId>,
}

fn fixture() -> Result<Fixture, Box<dyn std::error::Error>> {
    let store = Store::open_in_memory()?;
    let mut messages = Vec::new();
    let mut drafts = Vec::new();
    for (stored, email, _) in NAMES {
        let account = store.insert_account(&NewAccount {
            display_name: (*stored).into(),
            email: (*email).into(),
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.org".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: (*email).into(),
        })?;
        let folder = store.upsert_folder(&NewFolder {
            account_id: account,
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
        })?;
        messages.push(store.upsert_message_header(&NewMessageHeader {
            folder_id: folder,
            uid: 1,
            message_id_header: Some(format!("<{email}>")),
            in_reply_to: None,
            references_json: "[]".into(),
            thread_id: None,
            subject: "Plans".into(),
            from_name: None,
            from_addr: Some("someone@example.net".into()),
            to_json: "[]".into(),
            cc_json: "[]".into(),
            date: NOW,
            internal_date: NOW,
            size: 10,
            flags: Flags::default(),
            keywords_json: "[]".into(),
            has_attachments: false,
            snippet: String::new(),
            attachment_names: None,
        })?);
        drafts.push(store.create_draft(
            account,
            &DraftFields {
                to: vec!["Bob <bob@example.net>".into()],
                subject: "Plans".into(),
                body: "text".into(),
                ..Default::default()
            },
            &format!("{email}-draft"),
            NOW,
        )?);
    }
    Ok(Fixture {
        store,
        messages,
        drafts,
    })
}

impl Fixture {
    /// The entries of [`NAMES`] whose message `account:text` finds.
    fn message_hits(&self, text: &str) -> Result<Vec<usize>, Box<dyn std::error::Error>> {
        let found = self.store.search_messages(&SearchFilter {
            account: None,
            account_name: Some(text.into()),
            folder: None,
            folder_name: None,
            folder_role: None,
            fts: Some("\"plans\"".into()),
            unread: false,
            flagged: false,
            has_attachment: false,
            labels: Vec::new(),
            after: None,
            before: None,
            limit: 50,
        })?;
        let mut at: Vec<usize> = found
            .iter()
            .filter_map(|h| self.messages.iter().position(|m| *m == h.id))
            .collect();
        at.sort_unstable();
        Ok(at)
    }

    /// The same for drafts.
    fn draft_hits(&self, text: &str) -> Result<Vec<usize>, Box<dyn std::error::Error>> {
        let found =
            self.store
                .search_drafts(None, Some(&like(text)), None, "\"plans\"", false, &[], 50)?;
        let mut at: Vec<usize> = found
            .iter()
            .filter_map(|d| self.drafts.iter().position(|x| *x == d.id))
            .collect();
        at.sort_unstable();
        Ok(at)
    }

    /// What both searches find for `account:text`, which must agree.
    fn hits(&self, text: &str) -> Result<Vec<usize>, Box<dyn std::error::Error>> {
        let messages = self.message_hits(text)?;
        assert_eq!(
            messages,
            self.draft_hits(text)?,
            "messages and drafts: {text:?}"
        );
        Ok(messages)
    }
}

/// Drafts take the text escaped as the core hands it over (`like_literal`);
/// messages escape it themselves.
fn like(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

#[test]
fn account_finds_the_name_as_shown_as_stored_and_the_address() -> R {
    let f = fixture()?;
    for (at, (stored, email, shown)) in NAMES.iter().enumerate() {
        if !shown.is_empty() {
            assert!(f.hits(shown)?.contains(&at), "shown {shown:?}");
        }
        assert!(f.hits(stored)?.contains(&at), "stored {stored:?}");
        assert!(f.hits(email)?.contains(&at), "address {email}");
    }
    Ok(())
}

#[test]
fn the_shown_form_of_the_pre_1775_name_finds_only_its_account() -> R {
    let f = fixture()?;
    assert_eq!(f.hits("Ann moc")?, vec![0]);
    assert_eq!(f.hits("ann MOC")?, vec![0], "case is ignored");
    assert_eq!(
        f.hits("Ann \u{202E}moc")?,
        vec![0],
        "the raw form still finds it"
    );
    assert_eq!(f.hits("ann")?, vec![0]);
    // Removing the control leaves "Annmoc": not the shown text of anything.
    assert_eq!(f.hits("Annmoc")?, Vec::<usize>::new());
    assert_eq!(f.hits("Bob")?, vec![1]);
    assert_eq!(f.hits("Cyril")?, vec![3]);
    Ok(())
}

#[test]
fn a_name_that_shows_blank_is_not_found_by_any_text() -> R {
    let f = fixture()?;
    // Its address still finds it, nothing else does.
    assert_eq!(f.hits("blank@example")?, vec![4]);
    assert_eq!(f.hits("qzq")?, Vec::<usize>::new());
    assert_eq!(f.hits("Blank")?, vec![4], "the address holds it");
    assert!(!f.hits("zzz")?.contains(&4));
    Ok(())
}

#[test]
fn like_characters_in_the_text_stay_literal() -> R {
    let f = fixture()?;
    assert_eq!(f.hits("A_n")?, Vec::<usize>::new(), "_ is not a wildcard");
    assert_eq!(f.hits("%")?, Vec::<usize>::new(), "% is not a wildcard");
    Ok(())
}
