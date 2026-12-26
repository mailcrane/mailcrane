//! Reply, Reply All and Forward (M2-03): a prefilled [`ComposeDraft`] from a
//! stored message, with `In-Reply-To` and `References` set so threads stay
//! intact in every mail client (RFC 5322 §3.6.4).
//!
//! No user-facing text lives here: the apps pass the localised quote header
//! ("On 24 Nov 2026, at 10:42, Ana wrote:", or the forward intro line).

use std::collections::HashSet;

use mailcrane_mime::{format_date, parse_message, Address, ParsedMessage};
use mailcrane_store::{MessageId, Store};

use super::{ComposeDraft, Scheme};
use crate::drafts::{OwnKeys, SmimeOpen};
use crate::pgp::{Content, ContentKind};
use crate::secret_at_rest::KeyWrap;

/// What kind of draft to prepare.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyKind {
    /// To the sender (or `Reply-To`).
    Reply,
    /// To the sender and every other recipient, except the account itself.
    ReplyAll,
    /// To nobody yet, with the original included.
    Forward,
}

/// Why a draft could not be prepared.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReplyError {
    /// The message, its folder or its account is not in the database.
    #[error("message not found")]
    NotFound,
    /// The message body hasn't been downloaded yet; fetch it first.
    #[error("the message body is not downloaded")]
    BodyNotDownloaded,
    /// The local database failed.
    #[error("storage failure")]
    Storage,
}

/// `References` keeps at most this many ids: the first and the newest 19.
const MAX_REFERENCES: usize = 20;

/// Prepares a reply, reply-all or forward of `message`. `quote_header` is
/// the localised line above the quoted text (for a forward, the line above
/// the forwarded headers). Reads only the database.
///
/// For an encrypted message (#527) the draft is encrypted too, and nothing
/// is quoted: [`prepare_reply_protected`] decrypts it to quote it.
pub fn prepare_reply(
    store: &Store,
    message: MessageId,
    kind: ReplyKind,
    quote_header: &str,
) -> Result<ComposeDraft, ReplyError> {
    prepare(store, OwnKeys::default(), message, kind, quote_header, 0)
}

/// [`prepare_reply`] that decrypts an encrypted message (#527) with the
/// user's own key through `kw`, to quote its text; a forward takes its
/// decrypted files along. The text is only in the draft, in memory, and the
/// draft is encrypted by default. One that can't be decrypted (the screen
/// lock is needed, or it wasn't encrypted to a key on this device) is still
/// prepared, quoting nothing.
pub fn prepare_reply_protected(
    store: &Store,
    kw: &dyn KeyWrap,
    message: MessageId,
    kind: ReplyKind,
    quote_header: &str,
) -> Result<ComposeDraft, ReplyError> {
    prepare(store, OwnKeys::pgp(kw), message, kind, quote_header, 0)
}

/// [`prepare_reply_protected`] with the user's own keys of both schemes:
/// an S/MIME message (#2443) is opened with the S/MIME keys only, an OpenPGP
/// one with the OpenPGP key wrap only, chosen by the message's structure.
/// An S/MIME-encrypted one quotes its decrypted text (as text, never HTML),
/// takes its decrypted Subject over the outer placeholder, and the draft is
/// encrypted with S/MIME by default; a forward carries its decrypted files,
/// never the `smime.p7m`. One that can't be decrypted quotes nothing. A
/// signed-only one quotes what was signed and isn't encrypted. `now` (unix
/// seconds) is when a signature inside is checked.
pub fn prepare_reply_with_keys(
    store: &Store,
    keys: OwnKeys<'_>,
    message: MessageId,
    kind: ReplyKind,
    quote_header: &str,
    now: i64,
) -> Result<ComposeDraft, ReplyError> {
    prepare(store, keys, message, kind, quote_header, now)
}

fn prepare(
    store: &Store,
    keys: OwnKeys<'_>,
    message: MessageId,
    kind: ReplyKind,
    quote_header: &str,
    now: i64,
) -> Result<ComposeDraft, ReplyError> {
    let header = store
        .get_message_header(message)
        .map_err(|_| ReplyError::Storage)?
        .ok_or(ReplyError::NotFound)?;
    let folder = store
        .get_folder(header.details.folder_id)
        .map_err(|_| ReplyError::Storage)?
        .ok_or(ReplyError::NotFound)?;
    let account = store
        .get_account(folder.details.account_id)
        .map_err(|_| ReplyError::Storage)?
        .ok_or(ReplyError::NotFound)?;
    let raw = store
        .get_body(message)
        .map_err(|_| ReplyError::Storage)?
        .ok_or(ReplyError::BodyNotDownloaded)?;
    // A message too broken to parse still gets a reply, from what the
    // header row knows.
    let mut parsed = parse_message(&raw).unwrap_or_else(|_| ParsedMessage {
        subject: Some(header.details.subject.clone()),
        from: header
            .details
            .from_addr
            .clone()
            .map(|email| Address {
                name: header.details.from_name.clone(),
                email,
            })
            .into_iter()
            .collect(),
        message_id: header.details.message_id_header.clone(),
        ..ParsedMessage::default()
    });
    // S/MIME or OpenPGP, by the message's structure, each with its own keys
    // only (#2443).
    let from = parsed
        .from
        .first()
        .map(|a| a.email.clone())
        .unwrap_or_default();
    let (encrypted, content, scheme, detached): (bool, Option<Content>, Scheme, bool) =
        match crate::drafts::open_smime(
            store,
            folder.details.account_id,
            keys.smime,
            &raw,
            &from,
            now,
        ) {
            SmimeOpen::Opened {
                content,
                encrypted,
                detached,
            } => (encrypted, content, Scheme::Smime, detached),
            SmimeOpen::Closed { encrypted, .. } => (encrypted, None, Scheme::Smime, false),
            SmimeOpen::NotSmime => {
                let encrypted = crate::drafts::is_pgp_encrypted(&raw);
                // What it decrypts to: a MIME entity, or the text of an inline message.
                let content = keys
                    .pgp
                    .filter(|_| encrypted)
                    .and_then(|kw| crate::drafts::decrypted(store, kw, &raw));
                (encrypted, content, Scheme::OpenPgp, false)
            }
        };
    let inner = content
        .as_ref()
        .filter(|c| c.kind == ContentKind::Entity)
        .map(|c| c.bytes.as_slice());
    // An S/MIME message that opened with no text outside the CMS (an opaque
    // signed one too) is read from what it opened to. A clear-signed one
    // (`multipart/signed`) is read as it is stored, as before (#2443 review):
    // its files are forwarded from the stored body, parts beside the signed
    // entity included.
    let opened_smime = scheme == Scheme::Smime && content.is_some() && !detached;
    if encrypted || opened_smime {
        // Never the ciphertext parts: the decrypted text, or nothing.
        parsed.text_plain = match &content {
            Some(c) if c.kind == ContentKind::Entity => {
                let inner = parse_message(&c.bytes).unwrap_or_default();
                // Protected headers (RFC 9788 §2): the outer Subject is a
                // placeholder.
                if inner.subject.is_some() {
                    parsed.subject = inner.subject;
                }
                inner.text_plain
            }
            Some(c) => Some(String::from_utf8_lossy(&c.bytes).into_owned()),
            None => None,
        };
        parsed.text_html = None;
        parsed.attachments = Vec::new();
    }
    let mut draft = draft_for(
        &parsed,
        kind,
        quote_header,
        &account.details.email,
        folder.details.account_id,
        header.details.date,
    );
    // A forward takes the original's attachments along (M2-04): the files the
    // reader lists (#1405) and an invite's calendar part (#2043), read from its
    // stored body when sending.
    if kind == ReplyKind::Forward && !mailcrane_mime::forwarded_part_ids(&raw, &parsed).is_empty() {
        draft.forward_attachments_of = Some(message);
    }
    // Sent as the identity the original was sent to (#1661): its To and Cc,
    // and every Delivered-To, which an alias or forwarding address leaves
    // out of them. The sender wrote those, but they only choose among the
    // user's own identities. Only a JMAP account has them; one that can't
    // be read never stops a reply, which then starts with none and is sent
    // from the account's address (#1675 review).
    let is_jmap = store
        .account_protocol(folder.details.account_id)
        .ok()
        .flatten()
        .is_some_and(|p| matches!(p, mailcrane_store::Protocol::Jmap { .. }));
    let identities = if is_jmap {
        store
            .jmap_identities(folder.details.account_id)
            .unwrap_or_else(|e| {
                tracing::warn!(error = %e, "identities unreadable; reply starts with none");
                Vec::new()
            })
    } else {
        Vec::new()
    };
    if !identities.is_empty() {
        let mut original_recipients: Vec<String> = parsed
            .to
            .iter()
            .chain(&parsed.cc)
            .map(|a| a.email.clone())
            .collect();
        // Earliest hop first, and only those the servers added (#1675
        // review): the alias a forward came through before the account's
        // own address.
        original_recipients.extend(mailcrane_mime::delivered_to(&raw).unwrap_or_default());
        // The user's own message: sent as the identity it came from.
        let original_from = parsed.from.first().map(|a| a.email.as_str());
        draft.identity = super::identity::default_identity(
            &identities,
            &account.details.email,
            Some(kind),
            original_from,
            &original_recipients,
        );
        if let (ReplyKind::ReplyAll, Some(chosen)) = (kind, &draft.identity) {
            // Reply all leaves the address it is sent from out, as it does
            // the account's own; a plain reply keeps To as `recipients`
            // made it (a note to self goes back to self). Only an entry
            // that is that address alone: one with no address is kept, as
            // is a group that holds others too (#1675 review).
            let not_own = |entry: &String| {
                mailcrane_mime::parse_address_list(entry).map_or(true, |list| {
                    list.is_empty()
                        || !list
                            .iter()
                            .all(|a| a.email.eq_ignore_ascii_case(&chosen.email))
                })
            };
            draft.to.retain(not_own);
            draft.cc.retain(not_own);
        }
    }
    if encrypted {
        // A reply to an encrypted message is encrypted by default (#527),
        // with the scheme it came in (#2443): the compose control says why
        // when it can't be, never sending it in the clear by itself.
        let security = draft.security.get_or_insert_default();
        security.encrypt = true;
        security.scheme = scheme;
    }
    if encrypted || opened_smime {
        // Its files are only readable decrypted (or, for an opaque signed
        // S/MIME one, inside its CMS): a forward carries them in the draft,
        // never read from the stored ciphertext when it's sent.
        if let (ReplyKind::Forward, Some(inner)) = (kind, inner) {
            draft.attachments = mailcrane_mime::forwarded_attachments_of(inner)
                .unwrap_or_default()
                .into_iter()
                .map(|a| mailcrane_mime::OutgoingAttachment {
                    // Cleaned when it's built, like every outgoing name (#711).
                    filename: a.filename.unwrap_or_default(),
                    mime_type: a.mime_type,
                    bytes: a.bytes,
                })
                .collect();
        }
    }
    Ok(draft)
}

/// The draft for `original`, sent from `own_email`. Pure, for tests.
fn draft_for(
    original: &ParsedMessage,
    kind: ReplyKind,
    quote_header: &str,
    own_email: &str,
    account_id: mailcrane_store::AccountId,
    stored_date: i64,
) -> ComposeDraft {
    let (to, cc) = recipients(original, kind, own_email);
    // Without bidi controls, so an override in the original can't reverse
    // the compose field or go out in the reply's Subject (#333), and on one
    // line with no control character (#2549).
    let subject = mailcrane_mime::line_chars(original.subject.as_deref().unwrap_or(""));
    let subject = subject.trim();
    // A plain part holding an HTML document is quoted as its visible text
    // (#1246), with no control character its entities spelled (#2539).
    // Tabs and bidi marks stay: a table's columns and an RTL line's order
    // are the original's. Bidi overrides and isolates go, as they go from
    // the Subject (#2550 review).
    let text = original
        .readable_text()
        .map(|t| mailcrane_mime::shown_chars(&t))
        .unwrap_or_default();
    let text = text.as_str();
    let (in_reply_to, references, subject, body_text) = match kind {
        ReplyKind::Reply | ReplyKind::ReplyAll => (
            original.message_id.clone(),
            references(original),
            prefixed(subject, "Re: ", &["re:"]),
            quoted(text, quote_header),
        ),
        // A forward starts a new thread.
        ReplyKind::Forward => (
            None,
            Vec::new(),
            prefixed(subject, "Fwd: ", &["fwd:", "fw:"]),
            forwarded(original, text, quote_header, stored_date),
        ),
    };
    ComposeDraft {
        security: Default::default(),
        priority: Default::default(),
        // A reply or forward never inherits the request (#264).
        request_read_receipt: false,
        // Forwarded photos lose their details too, like the user's own (#3013).
        keep_photo_details: false,
        account_id,
        to,
        cc,
        bcc: Vec::new(),
        subject,
        body_text,
        in_reply_to,
        references,
        attachments: Vec::new(),
        forward_attachments_of: None,
        forward_excluded: Vec::new(),
        rich: None,
        identity: None,
    }
}

/// To and Cc entries, as the compose screen shows them.
fn recipients(
    original: &ParsedMessage,
    kind: ReplyKind,
    own_email: &str,
) -> (Vec<String>, Vec<String>) {
    let reply_to: &[Address] = if original.reply_to.is_empty() {
        &original.from
    } else {
        &original.reply_to
    };
    match kind {
        ReplyKind::Forward => (Vec::new(), Vec::new()),
        ReplyKind::Reply => {
            let mut seen = HashSet::new();
            (entries(reply_to, &mut seen, None), Vec::new())
        }
        ReplyKind::ReplyAll => {
            let own = own_email.to_ascii_lowercase();
            let mut seen = HashSet::new();
            let to_list: Vec<Address> = reply_to.iter().chain(&original.to).cloned().collect();
            let to = entries(&to_list, &mut seen, Some(&own));
            let cc = entries(&original.cc, &mut seen, Some(&own));
            (to, cc)
        }
    }
}

/// Formats each address once (compared ignoring case), leaving out `own`.
fn entries(list: &[Address], seen: &mut HashSet<String>, own: Option<&str>) -> Vec<String> {
    list.iter()
        .filter(|a| !a.email.is_empty())
        .filter(|a| own != Some(a.email.to_ascii_lowercase().as_str()))
        .filter(|a| seen.insert(a.email.to_ascii_lowercase()))
        .map(|a| format_entry(&without_lookalike_name(a)))
        .collect()
}

/// `a` without its name when the name claims another organisation than the
/// address (#2723): a reply or forward builds its To and Cc from the stored
/// header, and a look-alike (`"YourBank.Example." <y@attacker.example>`,
/// `"ceo@example.com" <z@attacker.example>`) would label the compose chip and
/// go out in the new message, as the reader's rows no longer show it
/// ([`crate::phishing::name_claims_other`], the rule they use). The address
/// is untouched, so every recipient still gets the mail. The raw name is
/// checked for what bidi controls make it look like, and the line it is
/// written as for what is left of a padded one.
fn without_lookalike_name(a: &Address) -> Address {
    let Some(name) = a.name.as_deref() else {
        return a.clone();
    };
    let written = mailcrane_mime::line_chars(name);
    let claims = crate::phishing::name_claims_other(name, &a.email)
        || crate::phishing::name_claims_other(&written, &a.email);
    Address {
        name: (!claims).then(|| name.to_owned()),
        email: a.email.clone(),
    }
}

/// `Name <email>` for another sender's address, quoting the name when it
/// has characters that would be read as address syntax (RFC 5322 §3.2.3),
/// so the entry parses back to the same address. The name goes through
/// [`mailcrane_mime::line_chars`] (#2556): a line or paragraph separator
/// would start a header line of its own in the forwarded block, and a bidi
/// control would reorder it.
pub(crate) fn format_entry(a: &Address) -> String {
    entry(a, mailcrane_mime::line_chars)
}

/// [`format_entry`] for the user's own entries, a draft's recipients and an
/// identity's: the name goes through [`mailcrane_mime::own_line_chars`] and
/// then the rule for a name in an address (#1775,
/// [`mailcrane_mime::strip_name_reordering`]). It stays one line and keeps
/// RLM and ALM in a right-to-left name, but loses any embedding or isolate,
/// as the identity's own From name does: one left open would reorder the
/// `<email>` after it, and a server copy can come from any client.
pub(crate) fn format_own_entry(a: &Address) -> String {
    entry(a, |n| {
        mailcrane_mime::strip_name_reordering(&mailcrane_mime::own_line_chars(n)).into_owned()
    })
}

/// The address part shows each hidden character as U+FFFD
/// ([`mailcrane_mime::address_chars`], #2563): it can't be cleaned, which
/// would send to another mailbox, nor dropped, which would lose a recipient
/// without a trace, so the entry parses back as a
/// [`mailcrane_mime::AddressProblem::ControlCharacter`] problem chip the
/// user can see, delete or retype, and is never sent.
fn entry(a: &Address, line: fn(&str) -> String) -> String {
    let email = mailcrane_mime::address_chars(&a.email);
    let name = a
        .name
        .as_deref()
        .map(|n| line(n).trim().to_owned())
        .filter(|n| !n.is_empty());
    match name {
        None => email,
        Some(n) => format!("{} <{email}>", phrase(&n)),
    }
}

/// A display name as an RFC 5322 §3.2.5 phrase: as it is when it holds only
/// letters, digits and `" .-'_"`, otherwise a quoted string (§3.2.4) with `\`
/// and `"` escaped, so a special such as a comma (§3.2.3) can't split the
/// entry in a comma-joined list.
fn phrase(name: &str) -> String {
    if name
        .chars()
        .all(|c| c.is_alphanumeric() || " .-'_".contains(c))
    {
        name.to_owned()
    } else {
        let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\"")
    }
}

/// `prefix` + `subject`, unless it already starts with one of `existing`
/// (ignoring case). Prefixes are never stacked or translated.
fn prefixed(subject: &str, prefix: &str, existing: &[&str]) -> String {
    let lower = subject.to_lowercase();
    if existing.iter().any(|p| lower.starts_with(p)) {
        subject.to_owned()
    } else {
        format!("{prefix}{subject}")
    }
}

/// The original's `References` (or its `In-Reply-To` if it has none) plus
/// its `Message-ID`, trimmed to the first and the newest 19 ids.
fn references(original: &ParsedMessage) -> Vec<String> {
    let mut ids: Vec<String> = if original.references.is_empty() {
        original.in_reply_to.clone()
    } else {
        original.references.clone()
    };
    if let Some(id) = &original.message_id {
        ids.push(id.clone());
    }
    let extra = ids.len().saturating_sub(MAX_REFERENCES);
    if extra > 0 {
        // Keep the first id (the thread's root) and drop the oldest after it.
        ids = ids
            .iter()
            .take(1)
            .chain(ids.iter().skip(1 + extra))
            .cloned()
            .collect();
    }
    ids
}

/// An empty line for the cursor, the quote header, then each line of
/// `text` prefixed `> `.
fn quoted(text: &str, quote_header: &str) -> String {
    let mut out = String::from("\n\n");
    out.push_str(quote_header);
    out.push('\n');
    for line in text.trim_end().lines() {
        if line.is_empty() {
            out.push_str(">\n");
        } else {
            out.push_str("> ");
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// An empty line for the cursor, the intro line, the original's headers,
/// then its text.
fn forwarded(original: &ParsedMessage, text: &str, intro: &str, stored_date: i64) -> String {
    // The whole entry, address too: a quoted local part can hold a line
    // separator as well (#2556). A name that claims another address or
    // organisation is left out (#2864): the forward's reader sees this block
    // as plain text with no banner, so a faithful quote would mislead them.
    // So is an address that claims one by itself: it is quoted as the reader
    // shows it, only its real domain, and an entry left with neither a name
    // nor an address is dropped (#3054). The list keeps every honest entry.
    let list = |addrs: &[Address]| {
        addrs
            .iter()
            .filter_map(|a| {
                let mut shown = without_lookalike_name(a);
                shown.email = crate::phishing::shown_address(&a.email);
                // Only an entry the claim emptied: one stored empty is quoted
                // as before.
                let nothing = shown.email.is_empty()
                    && !a.email.is_empty()
                    && shown
                        .name
                        .as_deref()
                        .is_none_or(mailcrane_mime::line_shows_nothing);
                if nothing {
                    return None;
                }
                // A kept name with the claim emptied: the name alone, as the
                // reader shows it, never `Name <>`, quoted as a phrase when it
                // holds specials (RFC 5322 §3.2.3), so `Carol, C.` stays one
                // entry of the comma-joined line.
                Some(match shown.name {
                    Some(name) if shown.email.is_empty() && !a.email.is_empty() => {
                        phrase(mailcrane_mime::line_chars(&name).trim())
                    }
                    _ => mailcrane_mime::line_chars(&format_entry(&shown)),
                })
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut out = String::from("\n\n");
    out.push_str(intro);
    out.push('\n');
    out.push_str(&format!("From: {}\n", list(&original.from)));
    out.push_str(&format!(
        "Date: {}\n",
        format_date(original.date.unwrap_or(stored_date))
    ));
    out.push_str(&format!(
        "Subject: {}\n",
        // One line: a decoded line break can't add a header line (#2549).
        mailcrane_mime::line_chars(original.subject.as_deref().unwrap_or(""))
    ));
    out.push_str(&format!("To: {}\n", list(&original.to)));
    if !original.cc.is_empty() {
        out.push_str(&format!("Cc: {}\n", list(&original.cc)));
    }
    out.push('\n');
    out.push_str(text.trim_end());
    out.push('\n');
    out
}

#[cfg(test)]
mod tests;
