//! Which JMAP identity (RFC 8621 §6) a message is sent as (#1661): the
//! default for a new message or a reply, and the From, Reply-To and Bcc a
//! chosen identity gives the message.
//!
//! An IMAP account has no identities: everything here leaves it as it was,
//! sent from the account's own address.

use mailcrane_mime::Address;
use mailcrane_store::{AccountId, Store, StoredIdentity};

use super::reply::ReplyKind;
use super::SendError;

/// The identity a message is sent as: its server id, and the address sent
/// from (the identity's own, or the matched address under `*@domain`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ComposeIdentity {
    pub identity_id: String,
    pub email: String,
}

/// Whether identity address `pattern` is `*@domain` and `address` is at
/// that domain, with a local part.
pub(crate) fn wildcard_matches(pattern: &str, address: &str) -> bool {
    let Some(domain) = pattern.strip_prefix("*@") else {
        return false;
    };
    address
        .rsplit_once('@')
        .is_some_and(|(local, d)| !local.is_empty() && d.eq_ignore_ascii_case(domain))
}

/// Whether `identity` may send from `address`: the same address (ignoring
/// case), or one under its `*@domain`.
pub(crate) fn identity_covers(identity_email: &str, address: &str) -> bool {
    identity_email.eq_ignore_ascii_case(address) || wildcard_matches(identity_email, address)
}

fn is_wildcard(i: &StoredIdentity) -> bool {
    i.email.starts_with("*@")
}

/// The identity a new message or a reply starts with (#1661).
///
/// - A reply, reply all or forward (`kind` set): the identity the original
///   was sent to, matched against `original_recipients` (its To and Cc,
///   then its Delivered-To fields, earliest hop first) ignoring case; else,
///   for the user's own message, the one it came from (`original_from`).
///   From comes last because the sender writes it: a forged From naming an
///   alias doesn't beat the address the message reached. It is matched
///   exactly only: under a wildcard it may be a colleague's. An exact match
///   wins over a wildcard one; under a wildcard the matched address is sent
///   from, with the wildcard's id. Of two identities with the same address,
///   the first.
/// - Otherwise, and when nothing matches: the identity whose address is the
///   account's, else the first that isn't a wildcard.
///
/// `None` when there is no identity to choose (an IMAP account, or none
/// loaded yet): the message is sent from the account's address.
pub fn default_identity(
    identities: &[StoredIdentity],
    account_address: &str,
    kind: Option<ReplyKind>,
    original_from: Option<&str>,
    original_recipients: &[String],
) -> Option<ComposeIdentity> {
    let choice = |i: &StoredIdentity, email: &str| ComposeIdentity {
        identity_id: i.identity_id.clone(),
        email: email.to_owned(),
    };
    if kind.is_some() {
        let exact = original_recipients
            .iter()
            .map(String::as_str)
            .chain(original_from)
            .find_map(|r| {
                identities
                    .iter()
                    .find(|i| !is_wildcard(i) && i.email.eq_ignore_ascii_case(r))
            });
        if let Some(i) = exact {
            return Some(choice(i, &i.email));
        }
        let wild = original_recipients.iter().find_map(|r| {
            identities
                .iter()
                .find(|i| wildcard_matches(&i.email, r))
                .map(|i| (i, r))
        });
        if let Some((i, address)) = wild {
            return Some(choice(i, address));
        }
    }
    identities
        .iter()
        .find(|i| !is_wildcard(i) && i.email.eq_ignore_ascii_case(account_address))
        .or_else(|| identities.iter().find(|i| !is_wildcard(i)))
        .map(|i| choice(i, &i.email))
}

/// What the chosen identity gives the message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sender {
    /// The message's From; its address is the envelope's too.
    pub(crate) from: Address,
    /// The identity's Reply-To, if any. Its Bcc isn't here: compose puts it
    /// in the field, and the field is what is sent (#1675 review).
    pub(crate) reply_to: Vec<Address>,
    /// The identity to submit with, when one was chosen and still exists.
    pub(crate) identity_id: Option<String>,
}

/// The identity's signature for the compose body (#1661): its text
/// signature, else its HTML one as safe text
/// ([`mailcrane_mime::html_signature_text`]), else empty, when the
/// account's own signature is used. Either way it goes through
/// [`signature_chars`]: the HTML one's text drops every invisible character
/// its entities spelled (`&#x200B;`, `&zwnj;`, `&#x202E;`), which the JMAP
/// cleaning can't see before they are decoded, apart from a joiner a word
/// or an emoji needs ([`mailcrane_mime::joiner_in_word`], #2486
/// self-review), and every control character but a line feed, spelled
/// (`&#x1B;`, `&#13;`) or not (#2506). A text signature with nothing left
/// counts as none.
#[must_use]
pub fn identity_signature(identity: &StoredIdentity) -> String {
    let text = signature_chars(&identity.text_signature);
    if !text.trim().is_empty() {
        return text;
    }
    if identity.html_signature.trim().is_empty() {
        return String::new();
    }
    signature_chars(&mailcrane_mime::html_signature_text(
        &identity.html_signature,
    ))
}

/// `text` as a signature in compose may hold it (#2506): a tab is a space;
/// a control that breaks a line (CR LF, a lone CR, NEL U+0085, VT, FF) is a
/// line feed, so the words either side stay apart (#2538 review); any other
/// control character (ESC, BEL, NUL, the other C1 controls) is dropped, since one can recolour or hide text where the
/// signature is shown or copied; line breaks stay. Invisible characters go
/// too, apart from a joiner or selector the word around it needs
/// ([`mailcrane_mime::joiner_in_word`]). It only takes characters out (and
/// a tab for a space), so it never makes the text longer: the cap is the
/// JMAP read's, on the stored row, before this.
fn signature_chars(text: &str) -> String {
    let mut chars: Vec<char> = Vec::with_capacity(text.len());
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        chars.push(match c {
            '\t' => ' ',
            '\r' => {
                // CR LF is one line break, not two.
                it.next_if_eq(&'\n');
                '\n'
            }
            '\u{0B}' | '\u{0C}' | '\u{85}' => '\n',
            c => c,
        });
    }
    chars
        .iter()
        .enumerate()
        .filter(|&(i, &c)| {
            (c == '\n' || !c.is_control())
                && (!mailcrane_mime::is_invisible(c) || mailcrane_mime::joiner_in_word(&chars, i))
        })
        .map(|(_, &c)| c)
        .collect()
}

/// `list` as recipient entries for a compose field (`Name <email>`), as a
/// reply writes them: an identity's Bcc, shown before Send (#1661).
#[must_use]
pub fn identity_entries(list: &[mailcrane_store::IdentityAddress]) -> Vec<String> {
    addresses(list)
        .iter()
        .map(super::reply::format_entry)
        .collect()
}

fn addresses(list: &[mailcrane_store::IdentityAddress]) -> Vec<Address> {
    list.iter()
        .map(|a| Address {
            name: a.name.clone(),
            email: a.email.clone(),
        })
        .collect()
}

/// A name as From carries it (#1775): without what makes it read
/// reordered (bidi overrides, embeddings and isolates, and RLM and ALM in a
/// name with no right-to-left letter, [`mailcrane_mime::strip_name_reordering`]),
/// trimmed, `None` when nothing is left to show (only white space and marks
/// would give a blank display name). Setup and Your name refuse those
/// characters now, but a name stored before #1775 may hold one, and it would
/// make From read differently for every recipient. Other marks are kept.
/// A JMAP identity's name has every bidi control, marks included, removed
/// as it is read from the server (mailcrane-jmap `submission.rs`
/// `clean_text`); this covers it again if one was stored another way.
fn from_name(name: &str) -> Option<String> {
    let clean = mailcrane_mime::strip_name_reordering(name);
    let clean = clean.trim();
    (!crate::account::setup::name_is_blank(clean)).then(|| clean.to_owned())
}

/// The sender for a message of `account` (whose details are `name` and
/// `email`) sent as `choice` (#1661).
///
/// No choice, or an IMAP account: the account's own name and address, as
/// before. Otherwise the stored identity with the chosen id, if it still
/// covers the chosen address, else one that covers it (RFC 8621 §7.5: the
/// server refuses a From the identity can't send as). None stored yet: the
/// chosen address as is, which the send checks against the server's list.
/// A choice no stored identity covers is [`SendError::InvalidSender`],
/// never a message from an address the account can't send as.
pub(crate) fn sender(
    store: &Store,
    account: AccountId,
    name: &str,
    email: &str,
    choice: Option<&ComposeIdentity>,
) -> Result<Sender, SendError> {
    let account_name = from_name(name);
    let own = Sender {
        from: Address {
            name: account_name.clone(),
            email: email.to_owned(),
        },
        reply_to: Vec::new(),
        identity_id: None,
    };
    let Some(choice) = choice else {
        return Ok(own);
    };
    // `*@domain` names the addresses a wildcard identity covers, never one
    // to send from (RFC 8621 §6).
    if choice.email.trim_start().starts_with('*') {
        return Err(SendError::InvalidSender);
    }
    let protocol = store
        .account_protocol(account)
        .map_err(|_| SendError::Storage)?
        .ok_or(SendError::AccountNotFound)?;
    if !matches!(protocol, mailcrane_store::Protocol::Jmap { .. }) {
        return Ok(own);
    }
    let stored = store
        .jmap_identities(account)
        .map_err(|_| SendError::Storage)?;
    if stored.is_empty() {
        return Ok(Sender {
            from: Address {
                name: account_name,
                email: choice.email.clone(),
            },
            // A draft's From kept without an identity (#1675 review) has no
            // id: the server picks by address.
            identity_id: Some(choice.identity_id.clone()).filter(|id| !id.is_empty()),
            ..own
        });
    }
    let found = stored
        .iter()
        .find(|i| i.identity_id == choice.identity_id && identity_covers(&i.email, &choice.email))
        .or_else(|| {
            stored
                .iter()
                .find(|i| i.email.eq_ignore_ascii_case(&choice.email))
        })
        .or_else(|| {
            stored
                .iter()
                .find(|i| wildcard_matches(&i.email, &choice.email))
        })
        .ok_or(SendError::InvalidSender)?;
    Ok(Sender {
        from: Address {
            name: from_name(&found.name).or(account_name),
            email: choice.email.clone(),
        },
        reply_to: addresses(&found.reply_to),
        identity_id: Some(found.identity_id.clone()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(id: &str, email: &str) -> StoredIdentity {
        StoredIdentity {
            identity_id: id.into(),
            name: id.into(),
            email: email.into(),
            ..StoredIdentity::default()
        }
    }

    fn list() -> Vec<StoredIdentity> {
        vec![
            identity("id-1", "alice@example.org"),
            identity("id-admin", "admin@example.org"),
            identity("id-admin-2", "Admin@example.org"),
            identity("id-any", "*@example.com"),
        ]
    }

    fn chosen(id: &str, email: &str) -> Option<ComposeIdentity> {
        Some(ComposeIdentity {
            identity_id: id.into(),
            email: email.into(),
        })
    }

    fn recipients(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    /// Criterion 4, red before #1661: a reply to a message sent to admin@
    /// is sent as admin@, from To, Cc or Delivered-To, in any case, for
    /// reply, reply all and forward. Of two with that address, the first.
    #[test]
    fn a_reply_defaults_to_the_identity_it_was_sent_to() {
        for kind in [ReplyKind::Reply, ReplyKind::ReplyAll, ReplyKind::Forward] {
            for to in [
                recipients(&["bob@example.net", "ADMIN@example.org"]),
                recipients(&["admin@EXAMPLE.org"]),
            ] {
                assert_eq!(
                    default_identity(&list(), "alice@example.org", Some(kind), None, &to),
                    chosen("id-admin", "admin@example.org"),
                    "{kind:?} {to:?}"
                );
            }
        }
    }

    /// Criterion 3, and 4 with no match: the account's address, else the
    /// first; a wildcard is never the default as a literal address.
    #[test]
    fn a_new_message_or_unmatched_reply_uses_the_account_address() {
        let none: Vec<String> = Vec::new();
        assert_eq!(
            default_identity(&list(), "Alice@Example.org", None, None, &none),
            chosen("id-1", "alice@example.org")
        );
        // A new message ignores the recipients.
        assert_eq!(
            default_identity(
                &list(),
                "alice@example.org",
                None,
                Some("admin@example.org"),
                &recipients(&["admin@example.org"])
            ),
            chosen("id-1", "alice@example.org")
        );
        let to = recipients(&["bob@example.net"]);
        assert_eq!(
            default_identity(
                &list(),
                "alice@example.org",
                Some(ReplyKind::Reply),
                None,
                &to
            ),
            chosen("id-1", "alice@example.org")
        );
        let mut other_first = list();
        other_first.rotate_left(3);
        assert_eq!(
            default_identity(&other_first, "carol@example.net", None, None, &none),
            chosen("id-1", "alice@example.org"),
            "the first that isn't a wildcard"
        );
        assert_eq!(
            default_identity(&[], "alice@example.org", None, None, &none),
            None
        );
    }

    #[test]
    fn the_signature_is_the_text_one_else_the_html_one_as_text() {
        let mut i = identity("id-1", "alice@example.org");
        assert_eq!(identity_signature(&i), "");
        i.html_signature = "<p>Alice</p><script>x()</script>".into();
        assert_eq!(identity_signature(&i), "Alice");
        // #2486 self-review: invisible characters spelled as entities are
        // dropped once decoded; an emoji's joiner stays.
        i.html_signature =
            "<p>Pay&#x202E;lapyap Rec&#x200B;ei&zwnj;pts &#xE0041;Ann &#x1F469;&zwj;&#x1F4BB;</p>"
                .into();
        assert_eq!(
            identity_signature(&i),
            "Paylapyap Receipts Ann \u{1F469}\u{200D}\u{1F4BB}"
        );
        i.text_signature = "-- \nAlice A.".into();
        assert_eq!(identity_signature(&i), "-- \nAlice A.");
        let bcc = [mailcrane_store::IdentityAddress {
            name: Some("Doe, J".into()),
            email: "j@example.org".into(),
        }];
        assert_eq!(identity_entries(&bcc), vec!["\"Doe, J\" <j@example.org>"]);
    }

    /// Whether `s` holds a control character (Unicode general category Cc)
    /// other than a line feed.
    fn has_control(s: &str) -> bool {
        s.chars().any(|c| c.is_control() && c != '\n')
    }

    /// #2506: control characters an HTML signature spells as entities
    /// (ESC U+001B, CR U+000D, BEL U+0007, NUL) never reach compose, and a
    /// `<br>` still breaks the line. Expected strings from Unicode: U+001B
    /// and U+000D are controls (Cc), so `Ann&#x1B;[31m<br>Bob&#13;` reads
    /// as `Ann[31m`, a line break, then `Bob`.
    #[test]
    fn an_html_signature_has_no_control_characters() {
        let mut i = identity("id-1", "alice@example.org");
        i.html_signature = "Ann&#x1B;[31m<br>Bob&#13;".into();
        let sig = identity_signature(&i);
        assert!(!sig.contains('\u{1B}') && !sig.contains('\r'), "{sig:?}");
        assert_eq!(sig, "Ann[31m\nBob");
        // A tab, spelled or not, is a space.
        i.html_signature = "<p>Ann&#9;A.&#x7;</p>".into();
        assert_eq!(identity_signature(&i), "Ann A.");
        // `&#10;` is a real line break and stays one.
        i.html_signature = "<pre>Ann&#10;Bob</pre>".into();
        assert_eq!(identity_signature(&i), "Ann\nBob");
        // The other tricky references: NUL, ESC, CR, a C1 control (NEL,
        // U+0085), an invisible ZWSP and a line separator. None leaves a
        // control character.
        for html in [
            "a&#0;b",
            "a&#x1B;b",
            "a&#13;b",
            "a&#x85;b",
            "a&#x9F;b",
            "a&#x200B;b",
            "a&#x2028;b",
            "a&#x1b;&#x1B;&#27;&#X1B;b",
        ] {
            i.html_signature = html.into();
            let sig = identity_signature(&i);
            assert!(!has_control(&sig), "{html}: {sig:?}");
            assert!(!sig.contains('\u{200B}'), "{html}: {sig:?}");
            assert!(
                sig.starts_with('a') && sig.ends_with('b'),
                "{html}: {sig:?}"
            );
        }
    }

    /// #2506: a text signature is a stored row too, and one written by an
    /// older version or another path may hold a control character, so it
    /// is cleaned the same way: a CR or BEL is gone, a tab is a space, line
    /// feeds stay.
    #[test]
    fn a_text_signature_has_no_control_characters() {
        let mut i = identity("id-1", "alice@example.org");
        i.text_signature = "-- \r\nAnn\u{1B}[31m\tA.\u{7}\u{85}\nBob\u{0}".into();
        let sig = identity_signature(&i);
        assert!(!has_control(&sig), "{sig:?}");
        assert_eq!(sig, "-- \nAnn[31m A.\n\nBob");
        // A text signature of only control characters shows nothing, so the
        // HTML one is used, as for an empty text signature.
        i.text_signature = "\u{1B}\u{7}".into();
        i.html_signature = "<p>Ann</p>".into();
        assert_eq!(identity_signature(&i), "Ann");
    }

    /// #2538 review: a control that breaks a line or a page (CR, CR LF, NEL,
    /// VT, FF), spelled or not, keeps the words either side apart as a line
    /// break; only the others are dropped. Expected strings: in a text
    /// signature one `\n` for each, and one (not two) for CR LF; in HTML
    /// whatever the HTML reading gives, never the words run together.
    #[test]
    fn a_line_breaking_control_keeps_the_words_apart() {
        let mut i = identity("id-1", "alice@example.org");
        for (html, want) in [
            // In HTML a CR (and CR LF) is white space, so a space.
            ("Ann&#13;Sales", "Ann Sales"),
            ("Ann&#13;&#10;Sales", "Ann Sales"),
            ("Ann&#12;Sales", "Ann\nSales"),
            ("Ann&#11;Sales", "Ann\nSales"),
            // HTML reads `&#x85;` as Windows-1252's 0x85, an ellipsis
            // (WHATWG HTML, numeric character reference end state).
            ("Ann&#x85;Sales", "Ann\u{2026}Sales"),
            ("Ann&#x1B;Sales", "AnnSales"),
        ] {
            i.html_signature = html.into();
            assert_eq!(identity_signature(&i), want, "{html}");
        }
        i.html_signature = String::new();
        for (text, want) in [
            ("A.\u{85}Bob", "A.\nBob"),
            ("A.\rBob", "A.\nBob"),
            ("A.\r\nBob", "A.\nBob"),
            ("A.\r\rBob", "A.\n\nBob"),
            ("A.\u{0C}Bob", "A.\nBob"),
        ] {
            i.text_signature = text.into();
            assert_eq!(identity_signature(&i), want, "{text:?}");
        }
    }

    /// #2506 tricky input: a very long signature. The cap is the JMAP
    /// read's (`MAX_SIGNATURE_CHARS` of the stored HTML, before this
    /// filter); the filter only takes characters out, so the text is never
    /// longer than the decoded HTML and every control is gone.
    #[test]
    fn a_long_signature_loses_its_controls_and_grows_no_longer() {
        let mut i = identity("id-1", "alice@example.org");
        i.html_signature = "a&#x1B;".repeat(4096);
        let sig = identity_signature(&i);
        assert!(sig == "a".repeat(4096), "{} chars", sig.chars().count());
    }

    /// Tricky input: under a wildcard, From is the matched address with
    /// the wildcard's id; an exact identity beats it.
    #[test]
    fn a_wildcard_sends_from_the_matched_address() {
        let to = recipients(&["Sales@Example.com"]);
        assert_eq!(
            default_identity(
                &list(),
                "alice@example.org",
                Some(ReplyKind::Reply),
                None,
                &to
            ),
            chosen("id-any", "Sales@Example.com")
        );
        let to = recipients(&["Sales@Example.com", "admin@example.org"]);
        assert_eq!(
            default_identity(
                &list(),
                "alice@example.org",
                Some(ReplyKind::Reply),
                None,
                &to
            ),
            chosen("id-admin", "admin@example.org"),
            "an exact match anywhere wins over a wildcard"
        );
        let mut exact = list();
        exact.push(identity("id-sales", "sales@example.com"));
        let to = recipients(&["Sales@Example.com"]);
        assert_eq!(
            default_identity(
                &exact,
                "alice@example.org",
                Some(ReplyKind::Reply),
                None,
                &to
            ),
            chosen("id-sales", "sales@example.com"),
            "an identity with the address itself wins over the wildcard"
        );
        assert!(!wildcard_matches("*@example.com", "@example.com"));
        assert!(!wildcard_matches("admin@example.com", "admin@example.com"));
    }

    /// #1675 review, finding 5: a reply to the user's own message starts as
    /// the identity it came from. A recipient that is an identity comes
    /// first (the sender writes From), and a From only a wildcard covers may
    /// be a colleague's: it isn't taken.
    #[test]
    fn a_reply_to_an_own_message_uses_its_from() {
        let reply = Some(ReplyKind::Reply);
        let to = recipients(&["bob@example.net"]);
        assert_eq!(
            default_identity(
                &list(),
                "alice@example.org",
                reply,
                Some("ADMIN@example.org"),
                &to
            ),
            chosen("id-admin", "admin@example.org")
        );
        let to = recipients(&["bob@example.net", "alice@example.org"]);
        assert_eq!(
            default_identity(
                &list(),
                "alice@example.org",
                reply,
                Some("admin@example.org"),
                &to
            ),
            chosen("id-1", "alice@example.org"),
            "a forged From doesn't beat the address it reached"
        );
        let to = recipients(&["bob@example.net"]);
        assert_eq!(
            default_identity(
                &list(),
                "alice@example.org",
                reply,
                Some("carol@example.com"),
                &to
            ),
            chosen("id-1", "alice@example.org"),
            "not the wildcard's matched address"
        );
    }

    /// #1775: a JMAP identity's name comes from the server, and an account
    /// name may predate the setup check. Neither sends an override.
    #[test]
    fn from_never_carries_a_bidi_override() {
        let store = Store::open_in_memory().expect("store");
        let account = store
            .insert_jmap_account(
                &mailcrane_store::NewAccount {
                    display_name: "Ann \u{202E}moc".into(),
                    email: "alice@example.org".into(),
                    imap_host: String::new(),
                    imap_port: 0,
                    imap_security: mailcrane_store::Security::Tls,
                    smtp_host: String::new(),
                    smtp_port: 0,
                    smtp_security: mailcrane_store::Security::Tls,
                    username: "alice@example.org".into(),
                },
                "https://jmap.example.org/session",
            )
            .expect("account");
        let mut admin = identity("id-admin", "admin@example.org");
        admin.name = "Ad\u{2067}m\u{2069}in \u{200E}".into();
        let mut unnamed = identity("id-1", "alice@example.org");
        unnamed.name = "\u{202D}".into();
        let change = mailcrane_store::IdentityChange::Full(vec![admin, unnamed]);
        assert!(store
            .apply_jmap_identities(account, &change, "s1")
            .expect("stored"));
        let name = |choice: Option<ComposeIdentity>| {
            sender(
                &store,
                account,
                "Ann \u{202E}moc",
                "alice@example.org",
                choice.as_ref(),
            )
            .expect("sender")
            .from
            .name
        };
        assert_eq!(name(None), Some("Ann moc".into()), "the account's own");
        assert_eq!(
            name(chosen("id-admin", "admin@example.org")),
            Some("Admin \u{200E}".into()),
            "the server's, LRM kept"
        );
        assert_eq!(
            name(chosen("id-1", "alice@example.org")),
            Some("Ann moc".into()),
            "an identity name of only an override falls back to the account's"
        );
    }
}
