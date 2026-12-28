//! Drafts (M2-05). Nothing a user types is lost: [`save_draft`] stores it at
//! once, and [`upload_drafts`] puts the newest version in the server's Drafts
//! folder later (retrying with back-off), replacing the previous copy.
//!
//! A draft keeps one `Message-ID` for all its versions. After appending a new
//! version, older copies with that id are removed by UID (and `UID EXPUNGE`
//! where the server has it; never a bare `EXPUNGE`). A copy with that id that
//! this device didn't upload was changed elsewhere: it is kept as a second
//! draft, never silently replaced.

use std::collections::BTreeSet;

use mailcrane_imap::{AppendFlags, ChangeError, ImapError, Session, SystemFlag};
use mailcrane_mime::{
    build_message, new_message_id, parse_address_list, parse_message, Address, OutgoingMessage,
    TransferEncoding,
};
use mailcrane_store::{
    AccountId, Draft, DraftFields, DraftId, DraftUploadFloor, DraftUploadLeftover, FolderId,
    FolderRole, MessageId, OpKind, OpMessage, ServerCopy, Store, StoreError, DRAFT_PARKED,
};

mod fields;
mod smime_copy;
pub(crate) use fields::{attachments_in, text_fields_of_compose};
pub use fields::{compose_of_fields, fields_of_compose};
pub(crate) use fields::{rich_from_json, rich_to_json};
pub(crate) use smime_copy::{fields_from_smime_copy, from_address, open_smime, SmimeOpen};
pub use smime_copy::{OwnKeys, SmimeAccess};

use crate::actions::backoff_secs;
use crate::compose::reply::format_own_entry;
use crate::compose::ComposeIdentity;
use crate::pgp::{Content, ContentKind, ProtectError};
use crate::secret_at_rest::KeyWrap;
use crate::sync::SyncError;

/// Why a draft operation failed. Nothing was changed.
#[derive(Debug, thiserror::Error)]
pub enum DraftError {
    /// The draft, message or account doesn't exist.
    #[error("not found")]
    NotFound,
    /// The message's body isn't downloaded, so it can't be opened as a draft.
    #[error("the message body is not downloaded")]
    BodyNotDownloaded,
    /// No random numbers for a new Message-ID.
    #[error("internal failure")]
    Internal,
    /// The message is encrypted (#527) and the user's own key couldn't
    /// decrypt it: no key wrap was given, the screen lock is needed, or the
    /// key isn't on this device. Nothing changed.
    #[error("the encrypted message couldn't be opened")]
    Locked,
    /// The local database failed.
    #[error("store error: {0}")]
    Store(#[from] StoreError),
}

fn drafts_folder(store: &Store, account: AccountId) -> Result<Option<FolderId>, StoreError> {
    Ok(store
        .list_folders(account)?
        .into_iter()
        .find(|f| f.details.role == Some(FolderRole::Drafts))
        .map(|f| f.id))
}

pub(crate) fn fresh_message_id(store: &Store, account: AccountId) -> Result<String, DraftError> {
    let email = store
        .get_account(account)?
        .ok_or(DraftError::NotFound)?
        .details
        .email;
    let domain = email.rsplit_once('@').map(|(_, d)| d).unwrap_or_default();
    new_message_id(domain).map_err(|_| DraftError::Internal)
}

/// Saves what the user typed: a new draft for `account` when `id` is
/// `None`, otherwise a new version of draft `id`. Local and instant; the
/// upload happens later. Returns the draft's id.
///
/// A draft saved with another account than the one it was made for (the
/// user changed From) moves to it (#1254): a new draft on `account`, and the
/// old one is deleted as a discard is, its server copy removed through the
/// action queue, in one transaction. The new id is returned.
pub fn save_draft(
    store: &Store,
    account: AccountId,
    id: Option<DraftId>,
    fields: &DraftFields,
    now: i64,
) -> Result<DraftId, DraftError> {
    match id {
        Some(id) if store.draft_account(id)?.is_some_and(|a| a != account) => {
            // One store transaction (#1554 review): the new draft, the old
            // one's delete and its server copy's Expunge all happen, or on
            // error none does (AGENTS.md §3), and the next save tries again.
            let message_id = fresh_message_id(store, account)?;
            store
                .move_draft(id, account, fields, &message_id, now)?
                .ok_or(DraftError::NotFound)
        }
        Some(id) => {
            if store.update_draft(id, fields, now)? {
                Ok(id)
            } else {
                Err(DraftError::NotFound)
            }
        }
        None => {
            let message_id = fresh_message_id(store, account)?;
            Ok(store.create_draft(account, fields, &message_id, now)?)
        }
    }
}

/// The compose fields of a parsed message, for a draft from the server: its
/// attachments too (#975). A server copy has only HTML for its formatting,
/// which isn't read back, so it opens as plain text.
fn fields_of(raw: &[u8]) -> DraftFields {
    let parsed = parse_message(raw).unwrap_or_default();
    DraftFields {
        priority: crate::convert_priority(parsed.priority),
        // A copy saved by any client asks for one with the header (#264).
        request_read_receipt: !parsed.disposition_notification_to.is_empty(),
        // Not in a message: a copy from the server removes them (#3013).
        keep_photo_details: false,
        to: parsed.to.iter().map(format_own_entry).collect(),
        cc: parsed.cc.iter().map(format_own_entry).collect(),
        bcc: parsed.bcc.iter().map(format_own_entry).collect(),
        // On one line with no control character, as a reply's (#2549).
        subject: mailcrane_mime::own_line_chars(&parsed.subject.unwrap_or_default()),
        // Another client's text, or an HTML-only copy's: no control
        // character its entities spelled goes into the compose body (#2549).
        body: mailcrane_mime::own_chars(&parsed.text_plain.unwrap_or_default()),
        in_reply_to: parsed.in_reply_to.first().cloned(),
        references: parsed.references,
        rich_json: None,
        forward_of: None,
        forward_excluded: Vec::new(),
        attachments: attachments_in(raw),
        // A plain copy: encryption stays off, as it was when it was saved.
        security: Default::default(),
        // Which identity isn't in the copy: `copy_identity` finds it from
        // the From address.
        identity_id: None,
        identity_email: None,
    }
}

/// The identity a server copy of a draft of `account` was saved as, from
/// its From (#1675 review): the identity with that address, ignoring case,
/// else a wildcard that covers it, sent from that address. A From no
/// identity covers is kept as it is (with no identity id), so the copy is
/// never sent from the account's address instead; sending it checks it
/// against the identities again. The account's own address, and every
/// draft of an account without identities (IMAP), need none.
fn copy_identity(store: &Store, account: AccountId, raw: &[u8]) -> Option<ComposeIdentity> {
    let from = parse_message(raw).ok()?.from.into_iter().next()?.email;
    let protocol = store.account_protocol(account).ok().flatten()?;
    if !matches!(protocol, mailcrane_store::Protocol::Jmap { .. }) {
        return None;
    }
    let identities = store.jmap_identities(account).unwrap_or_else(|e| {
        tracing::warn!(error = %e, "identities unreadable; a draft keeps its From");
        Vec::new()
    });
    let found = identities
        .iter()
        .find(|i| !i.email.starts_with("*@") && i.email.eq_ignore_ascii_case(&from))
        .or_else(|| {
            identities
                .iter()
                .find(|i| crate::compose::identity::wildcard_matches(&i.email, &from))
        });
    if let Some(i) = found {
        let email = if i.email.starts_with("*@") {
            from
        } else {
            i.email.clone()
        };
        return Some(ComposeIdentity {
            identity_id: i.identity_id.clone(),
            email,
        });
    }
    let own = store.get_account(account).ok().flatten()?.details.email;
    (!own.trim().eq_ignore_ascii_case(&from)).then(|| ComposeIdentity {
        identity_id: String::new(),
        email: from,
    })
}

pub(crate) use crate::sync::is_pgp_encrypted;

/// What an OpenPGP-encrypted message decrypts to with the user's own keys,
/// or `None` when it can't be decrypted (see [`DraftError::Locked`]). It
/// stays in memory only.
pub(crate) fn decrypted(store: &Store, kw: &dyn KeyWrap, raw: &[u8]) -> Option<Content> {
    crate::pgp::open_stored(store, kw, raw, &from_address(raw))
        .ok()
        .flatten()
        .and_then(|o| o.content)
}

/// The compose fields of a message from the server's Drafts folder. An
/// encrypted one (#527, a draft encrypted to self) is decrypted with the
/// user's own keys, OpenPGP's or S/MIME's as the copy is (#2433): its outer
/// headers and its inner text and files, with encryption on, so it's sent
/// encrypted too. Headers the encrypted entity carries itself (protected
/// headers, RFC 9788 §2, whose outer Subject is a placeholder such as
/// `...`) win over the outer ones. `None` when it's encrypted and can't be
/// decrypted now: an empty draft in its place could replace the real one.
/// The identity is the one its From names ([`copy_identity`]).
fn fields_from_server(
    store: &Store,
    keys: OwnKeys<'_>,
    account: AccountId,
    raw: &[u8],
    now: i64,
) -> Option<DraftFields> {
    let mut fields = fields_from_copy(store, keys, account, raw, now)?;
    if let Some(identity) = copy_identity(store, account, raw) {
        fields.identity_id = Some(identity.identity_id);
        fields.identity_email = Some(identity.email);
    }
    Some(fields)
}

fn fields_from_copy(
    store: &Store,
    keys: OwnKeys<'_>,
    account: AccountId,
    raw: &[u8],
    now: i64,
) -> Option<DraftFields> {
    // S/MIME first, with its own keys only (#2443): `is_pgp_encrypted` stays
    // OpenPGP's, so neither scheme's copy is tried with the other's keys.
    match fields_from_smime_copy(store, account, keys.smime, raw, &from_address(raw), now) {
        Ok(Some(fields)) => return Some(fields),
        Err(_) => return None,
        Ok(None) => {}
    }
    if !is_pgp_encrypted(raw) {
        return Some(fields_of(raw));
    }
    let content = decrypted(store, keys.pgp?, raw)?;
    let mut fields = fields_of(raw);
    apply_content(&mut fields, &content);
    fields.security.chosen = true;
    fields.security.encrypt = true;
    Some(fields)
}

/// Puts what a protected copy opened to into `fields`, which hold its outer
/// headers: for a MIME entity its text, files, and the Subject, To and Cc it
/// carries itself; for a bare text (inline PGP) that text, with no files.
fn apply_content(fields: &mut DraftFields, content: &Content) {
    match content.kind {
        ContentKind::Entity => {
            let inner = parse_message(&content.bytes).unwrap_or_default();
            if let Some(subject) = inner.subject {
                fields.subject = mailcrane_mime::own_line_chars(&subject);
            }
            if !inner.to.is_empty() {
                fields.to = inner.to.iter().map(format_own_entry).collect();
            }
            if !inner.cc.is_empty() {
                fields.cc = inner.cc.iter().map(format_own_entry).collect();
            }
            // As an unprotected copy's (#2549).
            fields.body = mailcrane_mime::own_chars(&inner.text_plain.unwrap_or_default());
            fields.attachments = attachments_in(&content.bytes);
        }
        ContentKind::Text => {
            fields.body = mailcrane_mime::own_chars(&String::from_utf8_lossy(&content.bytes));
            fields.attachments = Vec::new();
        }
    }
}

/// Opens message `message` (from the Drafts folder) as a draft to edit:
/// the draft already linked to it, or a new one imported from its body. An
/// encrypted body (#527) gives [`DraftError::Locked`]: it needs
/// [`open_draft_with_keys`].
pub fn open_draft(store: &Store, message: MessageId, now: i64) -> Result<DraftId, DraftError> {
    open_draft_with(store, OwnKeys::default(), message, now)
}

/// [`open_draft`] that also opens an encrypted draft (#527), decrypted with
/// the user's own key through `kw`. Its text is stored in the local draft,
/// as a draft typed on this device is; the server copy stays encrypted.
pub fn open_draft_protected(
    store: &Store,
    kw: &dyn KeyWrap,
    message: MessageId,
    now: i64,
) -> Result<DraftId, DraftError> {
    open_draft_with(store, OwnKeys::pgp(kw), message, now)
}

/// [`open_draft`] that opens an encrypted draft with the user's own keys,
/// OpenPGP's (#527) or S/MIME's (#2433), whichever its copy is. An S/MIME
/// copy encrypted to a certificate this account doesn't have (another
/// client's draft) opens as it is, with its `smime.p7m` attached; one this
/// account's key can't open now (no keys given, the keystore lost the key,
/// the screen lock is needed) is [`DraftError::Locked`].
pub fn open_draft_with_keys(
    store: &Store,
    keys: OwnKeys<'_>,
    message: MessageId,
    now: i64,
) -> Result<DraftId, DraftError> {
    open_draft_with(store, keys, message, now)
}

fn open_draft_with(
    store: &Store,
    keys: OwnKeys<'_>,
    message: MessageId,
    now: i64,
) -> Result<DraftId, DraftError> {
    let header = store
        .get_message_header(message)?
        .ok_or(DraftError::NotFound)?;
    let raw = store.get_body(message)?;
    // The body's own Message-ID is the authority; the header row's is the
    // fallback when the body isn't downloaded yet.
    let known_id = raw
        .as_deref()
        .and_then(|r| parse_message(r).ok())
        .and_then(|p| p.message_id)
        .or(header.details.message_id_header.clone());
    let folder = store
        .get_folder(header.details.folder_id)?
        .ok_or(DraftError::NotFound)?;
    let account = folder.details.account_id;
    let uid = header.details.uid;
    // The draft linked to this very server copy: ours, or a conflict copy
    // opened from it before (#1581 review), so a second open adds none.
    if let Some(linked) = store
        .list_drafts(account)?
        .into_iter()
        .find(|d| d.server_folder_id == Some(folder.id) && d.server_uid == Some(uid))
    {
        return Ok(linked.id);
    }
    let existing = known_id
        .as_deref()
        .map(|id| store.find_draft(id))
        .transpose()?
        .flatten();
    // Another copy of a draft this device has, under the same Message-ID.
    let other_copy = existing.as_ref().is_some_and(|d| {
        d.server_folder_id == Some(folder.id) && d.server_uid.is_some_and(|u| u != uid)
    });
    // Its body decides what it is, so it waits for the body rather than open
    // our draft in its place.
    if other_copy && raw.is_none() {
        return Err(DraftError::BodyNotDownloaded);
    }
    // Another device's encrypted copy: the upload left it on the server, as it
    // couldn't decrypt it there (see `upload_one`). It opens as a conflict
    // copy, so its edits aren't hidden behind the local draft.
    let foreign_copy = other_copy && raw.as_deref().is_some_and(crate::sync::is_encrypted);
    if let Some(existing) = existing.filter(|_| !foreign_copy) {
        return Ok(existing.id);
    }
    let raw = raw.ok_or(DraftError::BodyNotDownloaded)?;
    let fields = fields_from_server(store, keys, account, &raw, now).ok_or(DraftError::Locked)?;
    let message_id = match known_id {
        Some(id) if !foreign_copy => id,
        _ => fresh_message_id(store, account)?,
    };
    Ok(store.import_draft(
        account,
        &fields,
        &message_id,
        ServerCopy {
            folder: folder.id,
            uid,
        },
        foreign_copy,
        now,
    )?)
}

/// Deletes a draft (after sending it, or when the user discards it). Its
/// server copy is removed through the action queue, so that works offline
/// too.
pub fn delete_draft(store: &Store, id: DraftId, now: i64) -> Result<(), DraftError> {
    let account = store.draft_account(id)?.ok_or(DraftError::NotFound)?;
    if let Some(copy) = store.delete_draft(id)? {
        let local = store.message_at(copy.folder, copy.uid)?;
        store.queue_op(
            account,
            OpKind::Expunge,
            copy.folder,
            None,
            &[OpMessage {
                message_id: local.unwrap_or(MessageId(0)),
                uid: copy.uid,
            }],
            now,
        )?;
    }
    Ok(())
}

/// What one [`upload_drafts`] did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct UploadReport {
    /// Drafts now on the server in their newest version.
    pub uploaded: usize,
    /// Versions changed on another device, now kept as separate drafts.
    pub conflicts: usize,
    /// Drafts still to upload (not due yet, or failed for now).
    pub remaining: usize,
    /// The account has no Drafts folder; drafts stay on this device.
    pub no_drafts_folder: bool,
}

/// A draft's To or Cc entries as the copy's addresses, `None` while one
/// doesn't parse (#2574): a half-typed entry, or one that opened as a
/// problem chip. Left out, it would be gone from the server copy and from
/// the draft on every other device; so the draft stays on this device, its
/// server copy as it was, until the entry is fixed, and compose says so.
fn addresses(entries: &[String]) -> Option<Vec<Address>> {
    let mut out = Vec::new();
    for entry in entries.iter().filter(|e| !e.trim().is_empty()) {
        out.extend(parse_address_list(entry).ok()?);
    }
    Some(out)
}

/// Whether every To and Cc entry of `f` parses, so a copy can be built.
fn recipients_parse(f: &DraftFields) -> bool {
    addresses(&f.to).is_some() && addresses(&f.cc).is_some()
}

/// The server copy of `draft`. One to be sent encrypted (#527, decision 1)
/// is encrypted to the sender's own key, and is never uploaded in the clear:
/// without an own key it stays on this device.
fn message_bytes(store: &Store, draft: &Draft, now: i64) -> Result<Vec<u8>, ChangeError> {
    let store_error = |e| ChangeError::Imap(ImapError::Store(e));
    let account = store
        .get_account(draft.account_id)
        .map_err(store_error)?
        .ok_or(ChangeError::Refused { transient: false })?
        .details;
    let f = &draft.fields;
    // The chosen identity's From and Reply-To (#1661), so changing it in
    // compose rewrites the copy on the next save. One no stored identity
    // covers keeps its address, never the account's (#1675 review): the
    // copy is still saved, and sending it checks again.
    let choice = fields::identity_of_fields(f);
    let sender = crate::compose::identity::sender(
        store,
        draft.account_id,
        &account.display_name,
        &account.email,
        choice.as_ref(),
    )
    .or_else(|_| {
        let mut own = crate::compose::identity::sender(
            store,
            draft.account_id,
            &account.display_name,
            &account.email,
            None,
        )?;
        if let Some(c) = choice.as_ref().filter(|c| !c.email.trim().starts_with('*')) {
            own.from.email.clone_from(&c.email);
        }
        Ok(own)
    })
    .map_err(|_: crate::compose::SendError| ChangeError::Refused { transient: true })?;
    // Not transient: it waits for an edit, which resets its tries. Bcc is
    // never in the copy, so it holds nothing back.
    let (Some(to), Some(cc)) = (addresses(&f.to), addresses(&f.cc)) else {
        return Err(ChangeError::Refused { transient: false });
    };
    let message = OutgoingMessage {
        priority: crate::mime_priority(f.priority),
        from: sender.from,
        reply_to: sender.reply_to,
        to,
        cc,
        // Never written into the message (the builder leaves Bcc out); the
        // local draft keeps it.
        bcc: Vec::new(),
        subject: f.subject.clone(),
        body_text: f.body.clone(),
        encoding: TransferEncoding::QuotedPrintable,
        in_reply_to: f.in_reply_to.clone(),
        references: f.references.clone(),
        message_id: Some(draft.message_id_header.clone()),
        is_draft: true,
        // The text and its formatting, but not the files (#989 review), so no
        // photo's details reach the server this way either (#3013): a copy
        // with them could pass a server's APPEND limit and then never sync, and
        // every autosave would upload them again. They stay in the local draft
        // (and a forward's originals join when it's sent), so another device
        // opening this copy gets the text and formatting only.
        attachments: Vec::new(),
        rich: f.rich_json.as_deref().and_then(fields::rich_from_json),
        calendar: None,
        // A draft isn't sent: the header goes on when it is (#528).
        autocrypt: None,
        // Kept on the server copy, so another device opens it asking too
        // (#264).
        request_read_receipt: f.request_read_receipt,
        report: None,
    };
    if f.security.encrypt && f.security.scheme == mailcrane_store::SecurityScheme::Smime {
        return crate::smime::encrypt_to_self(store, draft.account_id, &message, now).map_err(
            |e| {
                use crate::smime::SmimeProtectError as S;
                match e {
                    S::Store(e) => store_error(e),
                    // Tried again with the backoff, so a certificate added later uploads it.
                    S::NoOwnCertificate => ChangeError::Refused { transient: true },
                    // Too large or unbuildable: it waits for a change.
                    _ => ChangeError::Refused { transient: false },
                }
            },
        );
    }
    if f.security.encrypt {
        return crate::pgp::encrypt_to_self(store, draft.account_id, &message, now).map_err(|e| {
            match e {
                ProtectError::Pgp(crate::pgp::PgpError::Store(e)) => store_error(e),
                // The key store couldn't be read: it may next time.
                ProtectError::Pgp(_) => ChangeError::Refused { transient: true },
                // Tried again with the backoff, so a key imported later uploads
                // it without an edit.
                ProtectError::NoOwnKey => ChangeError::Refused { transient: true },
                // Too large or unbuildable: it waits for a change.
                _ => ChangeError::Refused { transient: false },
            }
        });
    }
    // Too large or unbuildable: no retry will help.
    build_message(&message).map_err(|_| ChangeError::Refused { transient: false })
}

/// Uploads the account's changed drafts that are due by `now` to its
/// Drafts folder. Errors only for a local database failure.
pub async fn upload_drafts(
    store: &Store,
    session: &mut Session,
    account: AccountId,
    now: i64,
) -> Result<UploadReport, SyncError> {
    let mut report = UploadReport::default();
    // Not one whose copy a queued delete or move holds (#1476): the draft
    // goes with that copy once the op is done or, edited since, uploads then.
    let held = store.held_drafts(account)?;
    let pending: Vec<Draft> = store
        .list_drafts(account)?
        .into_iter()
        // Not one parked until an edit (#2574): it isn't work for now.
        .filter(|d| d.dirty && d.next_attempt_at != DRAFT_PARKED && !held.contains(&d.id))
        .collect();
    let leftovers = store.draft_upload_leftovers(account)?;
    if pending.is_empty() && leftovers.is_empty() {
        return Ok(report);
    }
    let Some(folder) = drafts_folder(store, account)? else {
        report.no_drafts_folder = true;
        report.remaining = pending.len();
        return Ok(report);
    };
    let raw_name = store
        .get_folder(folder)?
        .map(|f| f.details.remote_name)
        .ok_or(SyncError::UnknownFolder)?;
    if !leftovers.is_empty() {
        match remove_leftovers(store, session, account, &leftovers, folder, &raw_name, now).await {
            Ok(()) => {}
            Err(ChangeError::Imap(ImapError::Store(e))) => return Err(SyncError::Store(e)),
            // Kept for the next upload. The drafts still go: a leftover the
            // server won't let go of must not hold them back (#2205 review).
            Err(error) => tracing::info!(%error, "draft leftovers not removed yet"),
        }
    }
    for (index, draft) in pending.iter().enumerate() {
        if draft.next_attempt_at > now {
            report.remaining = report.remaining.saturating_add(1);
            continue;
        }
        // One draft's files in memory at a time: the list has none (#989 review).
        let Some(draft) = store.get_draft(draft.id)? else {
            continue;
        };
        // Deleted or moved away since the list was read (#1476).
        if store.held_drafts(account)?.contains(&draft.id) {
            continue;
        }
        // A To or Cc entry that doesn't parse: only an edit can fix it, so
        // the draft waits for one and keeps no replay polling (#2609 review).
        if !recipients_parse(&draft.fields) {
            store.park_draft(draft.id, draft.version)?;
            tracing::info!("draft upload parked until an edit");
            continue;
        }
        // A draft that can't be built (or encrypted, #527) waits on its own:
        // the drafts after it still go.
        let message = match message_bytes(store, &draft, now) {
            Ok(message) => message,
            Err(ChangeError::Imap(ImapError::Store(e))) => return Err(SyncError::Store(e)),
            Err(error) => {
                defer(store, &draft, &error, now)?;
                report.remaining = report.remaining.saturating_add(1);
                continue;
            }
        };
        match upload_one(store, session, &draft, &message, folder, &raw_name, now).await {
            Ok(conflicts) => {
                report.uploaded = report.uploaded.saturating_add(1);
                report.conflicts = report.conflicts.saturating_add(conflicts);
            }
            Err(error) => {
                if let ChangeError::Imap(ImapError::Store(e)) = error {
                    return Err(SyncError::Store(e));
                }
                defer(store, &draft, &error, now)?;
                report.remaining = report
                    .remaining
                    .saturating_add(pending.len().saturating_sub(index));
                break;
            }
        }
    }
    Ok(report)
}

/// Removes the copies lost OKs left for drafts deleted since (#2205): with
/// the draft gone, nothing else would know them as ours.
async fn remove_leftovers(
    store: &Store,
    session: &mut Session,
    account: AccountId,
    leftovers: &[DraftUploadLeftover],
    folder: FolderId,
    raw_name: &str,
    now: i64,
) -> Result<(), ChangeError> {
    let store_error = |e| ChangeError::Imap(ImapError::Store(e));
    let info = session.select(raw_name).await?;
    // Copies of drafts kept on this device are never leftovers. Draft ids
    // start at 1, so no draft is left out.
    let kept: BTreeSet<u32> = store
        .draft_uids_in(folder, DraftId(0))
        .map_err(store_error)?
        .into_iter()
        .collect();
    // Drafts whose copy a queued move or delete holds: their leftovers take
    // no rewritten copy as theirs (see `remove_copies`).
    let held: Vec<DraftId> = store.held_drafts(account).map_err(store_error)?;
    for leftover in leftovers {
        // Another Drafts folder, or this one renumbered: they can't be told
        // from other copies now.
        let void = leftover.folder != folder
            || info.uidvalidity == 0
            || leftover.uidvalidity != info.uidvalidity;
        // A draft of the account with the same id (an undone send, #1042)
        // takes over its copies as its own unfinished upload's, so its next
        // upload replaces them rather than keep them as conflicts. No version
        // of it matches, so none is taken as that upload. Only a draft still
        // to upload: its upload clears the floor, so the window doesn't stay
        // open (#2205 review). A clean one keeps its own copy (`kept`) and
        // the leftovers go. Message-IDs are unique among drafts.
        let live = store
            .find_draft(&leftover.message_id_header)
            .map_err(store_error)?
            .filter(|d| d.account_id == account);
        let restored = live.as_ref().filter(|d| d.dirty);
        if let (false, Some(draft)) = (void, restored) {
            let own = store
                .draft_upload_floor(draft.id)
                .map_err(store_error)?
                .filter(|f| f.folder == folder && f.uidvalidity == leftover.uidvalidity);
            let first_uidnext = own.as_ref().map_or(leftover.first_uidnext, |f| {
                f.first_uidnext.min(leftover.first_uidnext)
            });
            // The leftover's rewritten-copy digests come with its byte
            // hashes (#2823), or the copy would come back as a conflict.
            let field_hashes = own
                .as_ref()
                .map(|f| f.field_hashes.clone())
                .unwrap_or_default()
                .into_iter()
                .chain(leftover.field_hashes.iter().copied())
                .collect();
            let hashes = own
                .map(|f| f.hashes)
                .unwrap_or_default()
                .into_iter()
                .chain(leftover.hashes.iter().copied())
                .collect();
            store
                .set_draft_upload_floor(
                    draft.id,
                    Some(&DraftUploadFloor {
                        folder,
                        uidvalidity: leftover.uidvalidity,
                        first_uidnext,
                        uidnext: u32::MAX,
                        version: i64::MIN,
                        hashes,
                        field_hashes,
                    }),
                )
                .map_err(store_error)?;
            // Its copy's UID unknown (the send took no record of it): the
            // floor is now that copy's record, so another client's copy
            // with this Message-ID is kept as a conflict, not deleted with
            // the stale ones (#2514 review). A known UID stays.
            store
                .draft_copy_uid_unknown(draft.id, Some(folder))
                .map_err(store_error)?;
        } else if !void {
            let held = live.as_ref().is_some_and(|d| held.contains(&d.id));
            match remove_copies(store, session, account, leftover, &kept, held, now).await {
                Ok(Removal::Done) => {}
                // No answer (#1924): tried again next time, with no limit:
                // the next search may well be answered.
                Ok(Removal::NoAnswer) => continue,
                // A copy came back unread (no body, or refused): it may be
                // ours, so it stays. Tried again next pass, up to
                // UNREAD_PASSES_MAX such passes (#2478); then the
                // leftover is forgotten and its copies stay on the server,
                // never deleted unchecked. The count is in the store, so a
                // restarted app still reaches the limit. Only for a deleted
                // draft's: a draft still here would take the copy, once
                // read, as another client's and keep it as a conflict
                // (#2478 review), so its leftover stays, tried each pass.
                Ok(Removal::Unread) if live.is_some() => continue,
                Ok(Removal::Unread) => {
                    let passes = store
                        .note_draft_upload_leftover_unread(leftover.id, now, UNREAD_PASS_SPACING)
                        .map_err(store_error)?;
                    if passes < UNREAD_PASSES_MAX {
                        continue;
                    }
                    tracing::info!(
                        passes,
                        "draft leftover: copies unread every pass, left on the server"
                    );
                }
                // Refused for this one: the others are still tried, so one
                // copy the server won't delete doesn't hold back the rest
                // (#2205 review). It is tried again next time.
                Err(ChangeError::Refused { .. }) => {
                    tracing::info!("a draft leftover was refused; tried again later");
                    continue;
                }
                Err(error) => return Err(error),
            }
        }
        store
            .forget_draft_upload_leftover(leftover.id)
            .map_err(store_error)?;
    }
    Ok(())
}

/// Deletes `leftover`'s copies other than `kept` (only those its tries sent,
/// so not another client's). [`Removal::NoAnswer`] when the server's search
/// had no answer, [`Removal::Unread`] when it wouldn't send one of the
/// copies: either way it is tried again later. `held`: a queued move or
/// delete holds the draft's copy, so no rewritten copy is taken as ours.
async fn remove_copies(
    store: &Store,
    session: &mut Session,
    account: AccountId,
    leftover: &DraftUploadLeftover,
    kept: &BTreeSet<u32>,
    held: bool,
    now: i64,
) -> Result<Removal, ChangeError> {
    let Some(hits) = session
        .uid_search_live_message_id(&leftover.message_id_header)
        .await?
        .hits()
    else {
        return Ok(Removal::NoAnswer);
    };
    let candidates: Vec<u32> = hits
        .into_iter()
        .filter(|uid| *uid >= leftover.first_uidnext && !kept.contains(uid))
        .collect();
    let (mut ours, mut unread) =
        sent_here(session, candidates.iter().copied(), &leftover.hashes).await?;
    // Copies the server rewrote (#2515): they decode to the fields of one of
    // the draft's uploads, so they are ours too, as in the live path (#2823).
    // Not for a draft a queued move or delete holds: its old copy, which the
    // op still needs and whose UID may be unknown, could be taken for one of
    // these and deleted, as in `upload_one` (#2799 review, #2881 review).
    if !held && !leftover.field_hashes.is_empty() {
        // The ones it wouldn't send are not asked for again.
        let rest = candidates
            .iter()
            .copied()
            .filter(|uid| !ours.contains(uid) && !unread.contains(uid));
        let (more, more_unread) =
            rewritten_here(store, session, account, rest, &leftover.field_hashes, now).await?;
        ours.extend(more);
        unread = unread.union(&more_unread).copied().collect();
    }
    let unread = !unread.is_empty();
    // Another client's, or ours stored changed past what `upload_hash`
    // reads (#2227): kept either way, and the leftover is forgotten, as a
    // later pass would find the same. The count shows a server this misses.
    let unmatched = candidates.len().saturating_sub(ours.len());
    if unmatched > 0 && !unread {
        tracing::info!(
            unmatched,
            "draft leftover: copies with its id not taken as ours"
        );
    }
    let gone: Vec<u32> = ours.into_iter().collect();
    if !gone.is_empty() {
        session
            .uid_store_flag(&gone, SystemFlag::Deleted, true)
            .await?;
        if session.supports_uid_expunge() {
            session.uid_expunge(&gone).await?;
        }
    }
    // A copy the server wouldn't send may still be one of ours: the
    // leftover stays for the next pass (#2205 self-review). Copies read as
    // ours are deleted above either way.
    Ok(if unread {
        Removal::Unread
    } else {
        Removal::Done
    })
}

/// How [`remove_copies`] ended for a leftover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Removal {
    /// Its copies are gone, or known not to be ours: forget it.
    Done,
    /// The search for its copies had no answer (#1924).
    NoAnswer,
    /// One of its copies came back unread: no body, or refused (#2478).
    Unread,
}

/// Upload passes a leftover's copies may come back unread before
/// it is forgotten and its copies left on the server (#2478).
const UNREAD_PASSES_MAX: u32 = 5;

/// Seconds that must pass before another unread pass of one leftover counts
/// (#2517): passes run on every sync and action replay, so without it a
/// server refusing FETCH for a few minutes would use all of them.
const UNREAD_PASS_SPACING: i64 = 3600;

/// The headers of a draft copy that [`upload_hash`] reads, in the order it
/// reads them (#2227): those [`message_bytes`] writes whose value is what
/// the user wrote, and those it never writes that a draft's fields still
/// read from a server copy: `Bcc`, `Priority` (RFC 2156, beside
/// `X-Priority` and `Importance`) and a root `Content-Disposition` (which
/// makes the root part a file). A copy that has one is another client's
/// (#2227 review). Names compare ignoring case (RFC 5322 §1.2.2).
const HASHED_HEADERS: [&str; 16] = [
    "from",
    "reply-to",
    "to",
    "cc",
    "bcc",
    "subject",
    "message-id",
    "in-reply-to",
    "references",
    "x-priority",
    "importance",
    "priority",
    "disposition-notification-to",
    "content-type",
    "content-transfer-encoding",
    "content-disposition",
];

/// The headers [`message_bytes`] can write that [`upload_hash`] leaves out:
/// they say when and how, not what (`Autocrypt` is never on a draft).
#[cfg(test)]
const UNHASHED_HEADERS: [&str; 3] = ["date", "mime-version", "autocrypt"];

/// SHA-256 of what a draft copy holds (#2227), recorded with the floor for
/// each copy this install APPENDs and compared with the copies the server
/// has. Servers that add headers (`Received`, `X-...`), rewrite one (`Date`),
/// fold them anew or store bare LFs as CRLF keep the same hash; another
/// client's copy with another subject, recipient or body doesn't.
///
/// It hashes [`HASHED_HEADERS`] in that order, each unfolded (RFC 5322
/// §2.2.3) with runs of spaces and tabs read as one space, `Content-Type`
/// without its `boundary` parameter, then the body after the first empty
/// line with every line ending read as CRLF and trailing empty lines left
/// out; a copy that ends in its headers has an empty body. A server that
/// changes a multipart boundary in the body, or a header in that list, is
/// not matched. None for an empty copy, or a header line without a colon:
/// never one this install wrote.
fn upload_hash(message: &[u8]) -> Option<[u8; 32]> {
    let mut fields: Vec<(usize, Vec<u8>)> = Vec::new();
    // Whether the last field read is in `fields`, for its folded lines.
    let mut open = false;
    if message.is_empty() {
        return None;
    }
    let mut rest = message;
    let body = loop {
        let line = match rest.iter().position(|b| *b == b'\n') {
            Some(end) => {
                let (line, next) = rest.split_at(end);
                rest = next.get(1..).unwrap_or_default();
                line
            }
            // The copy ends in its headers: a server trimmed the line ends
            // after them, so the body is empty.
            None if rest.is_empty() => break rest,
            None => std::mem::take(&mut rest),
        };
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            break rest;
        }
        if line.starts_with(b" ") || line.starts_with(b"\t") {
            // Unfolding drops the line break and keeps the space.
            if let (true, Some((_, value))) = (open, fields.last_mut()) {
                value.extend_from_slice(line);
            }
            continue;
        }
        let colon = line.iter().position(|b| *b == b':')?;
        let (name, value) = line.split_at(colon);
        let name = name.trim_ascii_end();
        let rank = HASHED_HEADERS
            .iter()
            .position(|h| name.eq_ignore_ascii_case(h.as_bytes()));
        open = rank.is_some();
        if let Some(rank) = rank {
            fields.push((rank, value.get(1..).unwrap_or_default().to_vec()));
        }
    };
    // Stable: the same header twice keeps its order.
    fields.sort_by_key(|(rank, _)| *rank);
    let mut context = aws_lc_rs::digest::Context::new(&aws_lc_rs::digest::SHA256);
    for (rank, value) in &fields {
        let name = HASHED_HEADERS.get(*rank).copied().unwrap_or_default();
        let mut value = collapse_space(value);
        if name == "content-type" {
            value = without_boundary(&value);
        }
        context.update(name.as_bytes());
        context.update(b":");
        context.update(&value);
        context.update(b"\r\n");
    }
    context.update(b"\r\n");
    let kept = body
        .iter()
        .rposition(|b| *b != b'\r' && *b != b'\n')
        .map_or(0, |i| i.saturating_add(1));
    let body = body.get(..kept).unwrap_or_default();
    if !body.is_empty() {
        for line in body.split(|b| *b == b'\n') {
            context.update(line.strip_suffix(b"\r").unwrap_or(line));
            context.update(b"\r\n");
        }
    }
    <[u8; 32]>::try_from(context.finish().as_ref()).ok()
}

/// `value` with each run of spaces and tabs read as one space, and none at
/// either end.
fn collapse_space(value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(value.len());
    for word in value
        .split(|b| *b == b' ' || *b == b'\t')
        .filter(|w| !w.is_empty())
    {
        if !out.is_empty() {
            out.push(b' ');
        }
        out.extend_from_slice(word);
    }
    out
}

/// A `Content-Type` value without its `boundary` parameter (RFC 2046
/// §5.1.1), the parameters joined by `"; "`.
fn without_boundary(value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(value.len());
    for part in value
        .split(|b| *b == b';')
        .map(<[u8]>::trim_ascii)
        .filter(|p| !p.is_empty())
    {
        let name = part.split(|b| *b == b'=').next().unwrap_or_default();
        if name.trim_ascii().eq_ignore_ascii_case(b"boundary") {
            continue;
        }
        if !out.is_empty() {
            out.extend_from_slice(b"; ");
        }
        out.extend_from_slice(part);
    }
    out
}

/// A digest of what `fields` say, for telling a copy the server rewrote
/// from another client's (#2515): the recipients, subject, body with line
/// ends as `\n` and trailing white space trimmed, the reply headers, and
/// each file by name and size. Not the Date, Message-ID, boundaries or
/// transfer encoding, which a rewrite changes. Each part is length-prefixed,
/// so no two field lists share a digest by how they split.
fn fields_digest(fields: &DraftFields) -> [u8; 32] {
    let mut ctx = aws_lc_rs::digest::Context::new(&aws_lc_rs::digest::SHA256);
    let mut part = |bytes: &[u8]| {
        ctx.update(&(bytes.len() as u64).to_be_bytes());
        ctx.update(bytes);
    };
    for list in [&fields.to, &fields.cc, &fields.bcc, &fields.references] {
        part(&(list.len() as u64).to_be_bytes());
        for entry in list {
            part(entry.trim().to_lowercase().as_bytes());
        }
    }
    part(fields.subject.trim().as_bytes());
    let body = fields.body.replace("\r\n", "\n").replace('\r', "\n");
    let body: Vec<&str> = body.split('\n').map(str::trim_end).collect();
    part(body.join("\n").trim_end().as_bytes());
    part(
        fields
            .in_reply_to
            .as_deref()
            .unwrap_or_default()
            .trim()
            .as_bytes(),
    );
    part(&(fields.attachments.len() as u64).to_be_bytes());
    for file in &fields.attachments {
        part(file.filename.as_bytes());
        part(&(file.bytes.len() as u64).to_be_bytes());
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(ctx.finish().as_ref());
    out
}

/// [`fields_digest`] of the message an upload sends, as a copy of it decodes
/// with [`fields_of`]; `None` for an encrypted one, whose copy can't be read
/// without a key (it stays on the server as a conflict).
fn sent_fields_digest(message: &[u8]) -> Option<[u8; 32]> {
    if crate::sync::is_encrypted(message) {
        return None;
    }
    let fields = fields_of(message);
    // A copy that doesn't decode reads as empty fields: an empty draft's
    // digest would match it, so nothing is recorded for one.
    (!fields_blank(&fields)).then(|| fields_digest(&fields))
}

/// Whether `fields` say nothing a copy could be told apart by.
fn fields_blank(fields: &DraftFields) -> bool {
    fields.to.is_empty()
        && fields.cc.is_empty()
        && fields.bcc.is_empty()
        && fields.subject.trim().is_empty()
        && fields.body.trim().is_empty()
        && fields.attachments.is_empty()
}

/// The UIDs among `uids` whose content is a message one of `hashes` sent
/// (#2205 review): another client's copy under the same Message-ID with
/// other content never matches, so it isn't taken as this install's and
/// stays a conflict copy. One the server stored with headers added or
/// rewritten still matches (#2227, see [`upload_hash`]). With them, the
/// UIDs the server wouldn't send (refused, or answered without a body,
/// #2466): they may be ours, so they are neither among the first nor
/// another client's.
async fn sent_here(
    session: &mut Session,
    uids: impl IntoIterator<Item = u32>,
    hashes: &[[u8; 32]],
) -> Result<(BTreeSet<u32>, BTreeSet<u32>), ChangeError> {
    let mut out = BTreeSet::new();
    let mut unread = BTreeSet::new();
    if hashes.is_empty() {
        return Ok((out, unread));
    }
    for uid in uids {
        // A FETCH the server refuses for one copy (another client expunged it
        // after the search, say) means that copy isn't ours to take or
        // delete; it doesn't stop the others or the draft's upload. A lost
        // connection still fails, as it fails the next command anyway.
        let raw = match session.uid_fetch_body(uid).await {
            Ok(Some(raw)) => raw,
            Ok(None) => continue,
            // Refused, or answered without its body (#2466): it may still
            // be ours, so it is neither taken nor counted as another's.
            Err(ImapError::CommandFailed | ImapError::NoBody) => {
                unread.insert(uid);
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        if is_ours(&raw, hashes) {
            out.insert(uid);
        }
    }
    Ok((out, unread))
}

/// Of `uids`, the copies that decode to the fields one of `field_hashes` was
/// recorded for (#2823), as [`sent_here`] reads them: the ones the server
/// rewrote, and the ones it wouldn't send. A copy that can't be read as a
/// draft (encrypted, say) is neither: it is kept, as in the live path.
async fn rewritten_here(
    store: &Store,
    session: &mut Session,
    account: AccountId,
    uids: impl IntoIterator<Item = u32>,
    field_hashes: &[[u8; 32]],
    now: i64,
) -> Result<(BTreeSet<u32>, BTreeSet<u32>), ChangeError> {
    let mut out = BTreeSet::new();
    let mut unread = BTreeSet::new();
    for uid in uids {
        let raw = match session.uid_fetch_body(uid).await {
            Ok(Some(raw)) => raw,
            Ok(None) => continue,
            Err(ImapError::CommandFailed | ImapError::NoBody) => {
                unread.insert(uid);
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        let Some(fields) = fields_from_server(store, OwnKeys::default(), account, &raw, now) else {
            continue;
        };
        // A copy with the same fields is ours whoever wrote it, as in the
        // live path (#2515): only the candidates at or above the floor get here.
        if !fields_blank(&fields) && field_hashes.contains(&fields_digest(&fields)) {
            out.insert(uid);
        }
    }
    Ok((out, unread))
}

/// Whether `raw` is a copy one of `hashes` was recorded for: its
/// [`upload_hash`], or the SHA-256 of its bytes as a floor recorded before
/// #2227 holds it, so a draft uploaded by an older build is still known.
fn is_ours(raw: &[u8], hashes: &[[u8; 32]]) -> bool {
    let whole = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, raw);
    upload_hash(raw).is_some_and(|h| hashes.contains(&h))
        || <[u8; 32]>::try_from(whole.as_ref()).is_ok_and(|h| hashes.contains(&h))
}

/// Puts off `draft`'s next upload after `error`. A draft is never dropped:
/// a permanent refusal waits as long as possible and tries again, in case
/// the folder comes back (or, for an encrypted draft, an own key is added).
fn defer(store: &Store, draft: &Draft, error: &ChangeError, now: i64) -> Result<(), StoreError> {
    let attempts = if error.is_transient() {
        draft.attempts.saturating_add(1)
    } else {
        u32::MAX
    };
    store.defer_draft(
        draft.id,
        attempts,
        now.saturating_add(backoff_secs(attempts)),
    )?;
    tracing::info!(attempts, "draft upload deferred");
    Ok(())
}

/// Uploads one draft as `message`. Returns how many versions changed
/// elsewhere were kept as conflict drafts.
async fn upload_one(
    store: &Store,
    session: &mut Session,
    draft: &Draft,
    message: &[u8],
    folder: FolderId,
    raw_name: &str,
    now: i64,
) -> Result<usize, ChangeError> {
    let store_error = |e| ChangeError::Imap(ImapError::Store(e));
    let info = session.select(raw_name).await?;
    // Where this draft's unfinished uploads began (#2205), void once the
    // folder is renumbered or the server names no UIDVALIDITY.
    let recorded = store.draft_upload_floor(draft.id).map_err(store_error)?;
    // A copy whose UID is unknown with no floor recording it (a row from
    // before #2484, or an upload that found no UIDVALIDITY or UIDNEXT): no
    // copy can be told to be that one, so the draft is recorded as never
    // uploaded before anything else is written. A floor an interrupted
    // APPEND leaves later then doesn't pass for that copy's record, and its
    // old copy goes as before rather than come back as a conflict (#2514
    // review).
    let mut server_folder = draft.server_folder_id;
    if recorded.is_none() && draft.server_uid.is_none() && server_folder.is_some() {
        store
            .draft_copy_uid_unknown(draft.id, None)
            .map_err(store_error)?;
        server_folder = None;
    }
    let floor_kept = recorded.as_ref().is_some_and(|f| f.folder == folder);
    let floor = recorded.filter(|f| {
        f.folder == folder && info.uidvalidity != 0 && f.uidvalidity == info.uidvalidity
    });
    let ours = draft
        .server_uid
        .filter(|_| draft.server_folder_id == Some(folder));
    let others: BTreeSet<u32> = store
        .draft_uids_in(folder, draft.id)
        .map_err(store_error)?
        .into_iter()
        .collect();
    // No answer the server had to send (#1924): which copies are there is
    // unknown, so the upload waits and is tried again; a guess could leave a
    // foreign copy behind or make a conflict draft by mistake. Copies
    // flagged \Deleted are on their way out, and never taken as the upload
    // (#2205 review).
    let before: BTreeSet<u32> = session
        .uid_search_live_message_id(&draft.message_id_header)
        .await?
        .hits()
        .ok_or(ChangeError::Refused { transient: true })?
        .into_iter()
        .filter(|uid| !others.contains(uid))
        .collect();

    // Copies left by our own interrupted uploads (#2205): an APPEND whose OK
    // was lost may still have stored its copy. They are at or above the floor
    // and hold what one of those tries sent; one from the version sent now,
    // at or above that try's UIDNEXT, is taken as this upload, and the rest go
    // with the old copy below. One the server won't send (refused, or
    // answered without its body, #2466) may be ours too: it is neither
    // taken as another client's nor deleted unchecked, and goes to the
    // leftovers, which the next pass reads again (#2476 review). The
    // draft's own known copy is never among them: it goes as before.
    let (leftovers, unread): (BTreeSet<u32>, BTreeSet<u32>) = match &floor {
        Some(f) => sent_here(session, before.range(f.first_uidnext..).copied(), &f.hashes).await?,
        None => (BTreeSet::new(), BTreeSet::new()),
    };
    let unread: BTreeSet<u32> = unread
        .into_iter()
        .filter(|uid| Some(*uid) != ours)
        .collect();
    let adopted = floor
        .as_ref()
        .filter(|f| f.version == draft.version)
        .and_then(|f| leftovers.range(f.uidnext..).next_back().copied());

    // Copies with our id that we didn't upload. A draft that was never on
    // the server can only find leftovers of its own interrupted uploads.
    // One uploaded with its copy's UID unknown (#2484) was on the server:
    // its copy is at or above the floor with one of its hashes, a leftover,
    // and any other copy is another client's. A floor voided by a
    // renumbered folder can't tell its copy from others', so none is
    // deleted: they are kept as conflicts (spec path 7). A row with no
    // floor at all (one from before #2484, which cleared it) was recorded
    // as never uploaded above, so its own old copy isn't brought back as a
    // conflict.
    let copy_unknown = draft.server_uid.is_none() && server_folder == Some(folder) && floor_kept;
    // No UIDVALIDITY on this SELECT is not a renumbered folder: the copy's
    // record is kept and the upload waits, rather than take every copy,
    // ours too, as a conflict (#2514 review).
    if copy_unknown && info.uidvalidity == 0 {
        return Err(ChangeError::Refused { transient: true });
    }
    let foreign: Vec<u32> = if draft.server_uid.is_some() || copy_unknown {
        before
            .iter()
            .copied()
            .filter(|uid| Some(*uid) != ours && !leftovers.contains(uid) && !unread.contains(uid))
            .collect()
    } else {
        Vec::new()
    };
    // Copies the server rewrote after an upload whose copy UID it never told
    // us (#2515): at or above the floor, and decoding to the fields of one of
    // this draft's uploads, so they are ours, not another client's.
    // Not for a draft a queued move or delete holds: with its copy's UID
    // unknown, its old copy, which the op still needs, could be taken for one
    // of these and deleted. That copy comes in as a conflict, as before
    // (#2799 review).
    let held = store
        .held_drafts(draft.account_id)
        .map_err(store_error)?
        .contains(&draft.id);
    let mut rewritten: BTreeSet<u32> = BTreeSet::new();
    let mut kept = 0;
    for uid in &foreign {
        // Gone meanwhile, or answered without its body (#2466): the copy
        // stays on the server, neither imported nor deleted, and the loop
        // goes on. Never read as an empty draft.
        let raw = match session.uid_fetch_body(*uid).await {
            Ok(Some(raw)) => raw,
            Ok(None) | Err(ImapError::NoBody) => continue,
            Err(error) => return Err(error.into()),
        };
        // An encrypted copy, OpenPGP or S/MIME, can't be read here (a
        // background sync has no screen lock): it stays on the server, where
        // the user opens it from the Drafts folder as a conflict copy
        // (`open_draft_with_keys`), rather than come in as an empty draft.
        let Some(fields) =
            fields_from_server(store, OwnKeys::default(), draft.account_id, &raw, now)
        else {
            continue;
        };
        if let (false, Some(f)) = (held, &floor) {
            if *uid >= f.first_uidnext
                && !fields_blank(&fields)
                && f.field_hashes.contains(&fields_digest(&fields))
            {
                rewritten.insert(*uid);
                continue;
            }
        }
        let id = new_message_id(
            draft
                .message_id_header
                .rsplit_once('@')
                .map(|(_, d)| d)
                .unwrap_or_default(),
        )
        .map_err(|_| ChangeError::Refused { transient: true })?;
        store
            .import_draft(
                draft.account_id,
                &fields,
                &id,
                ServerCopy { folder, uid: *uid },
                true,
                now,
            )
            .map_err(store_error)?;
        kept += 1;
    }
    if copy_unknown {
        if !rewritten.is_empty() {
            tracing::info!(
                copies = rewritten.len(),
                "draft upload: copy the server rewrote taken as ours"
            );
        }
        // A server that rewrites a stored draft in a way decoding doesn't
        // undo, or another client's copy: kept as a conflict, never deleted
        // on a guess. Logged so such servers show up (#2514 review).
        let unmatched = foreign.len() - rewritten.len();
        if unmatched > 0 {
            tracing::info!(
                copies = unmatched,
                "draft upload: copies with the draft's id that match none of its uploads, kept as conflicts"
            );
        }
    }

    let new_uid = match adopted {
        Some(uid) => Some(uid),
        None => {
            // Recorded before the APPEND, so a lost OK leaves a copy the next
            // try knows as its own. The first floor since the last finished
            // upload stays, so an older version's leftover is still ours.
            if info.uidvalidity != 0 && info.uidnext != 0 {
                let first_uidnext = floor
                    .as_ref()
                    .map_or(info.uidnext, |f| f.first_uidnext.min(info.uidnext));
                let hashes = floor
                    .as_ref()
                    .map(|f| f.hashes.clone())
                    .unwrap_or_default()
                    .into_iter()
                    .chain(upload_hash(message))
                    .collect();
                // A retry of the same version moves its digest last instead
                // of adding it again, so retries don't push older ones out.
                let mut field_hashes: Vec<[u8; 32]> = floor
                    .as_ref()
                    .map(|f| f.field_hashes.clone())
                    .unwrap_or_default();
                if let Some(digest) = sent_fields_digest(message) {
                    field_hashes.retain(|h| *h != digest);
                    field_hashes.push(digest);
                }
                store
                    .set_draft_upload_floor(
                        draft.id,
                        Some(&DraftUploadFloor {
                            folder,
                            uidvalidity: info.uidvalidity,
                            first_uidnext,
                            uidnext: info.uidnext,
                            version: draft.version,
                            hashes,
                            field_hashes,
                        }),
                    )
                    .map_err(store_error)?;
            }
            let appended = match session.append(raw_name, AppendFlags::Draft, message).await {
                Ok(appended) => appended,
                // A tagged NO stored nothing: the floor goes back to what it
                // was, so it doesn't widen over copies that aren't ours
                // (#2205 review).
                Err(ChangeError::Refused { transient: false }) => {
                    store
                        .set_draft_upload_floor(draft.id, floor.as_ref())
                        .map_err(store_error)?;
                    return Err(ChangeError::Refused { transient: false });
                }
                Err(error) => return Err(error),
            };
            match appended {
                Some(uid) => Some(uid),
                // Without UIDPLUS: the new copy is the one that wasn't there
                // before. No answer is no new UID, as an empty one is (#1924).
                None => session
                    .uid_search_live_message_id(&draft.message_id_header)
                    .await?
                    .hits()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|uid| !before.contains(uid) && !others.contains(uid))
                    .max(),
            }
        }
    };

    // Its copy deleted or moved away while this ran (#1476): the copy just
    // added goes now, and the old one is left to the op. A draft that goes
    // with that copy goes once the op is done; one edited since (no longer
    // marked, but still held) stays dirty and uploads once the op is done or
    // undone, as before the APPEND (#1638 review).
    // Read again: the op may have been queued while the APPEND ran, and
    // `held` above is from before it. Then a rewritten copy may be the old
    // copy the op holds, so those stay too (#2799 review).
    let held_now = held
        || store
            .held_drafts(draft.account_id)
            .map_err(store_error)?
            .contains(&draft.id);
    if held_now {
        // Our own leftovers go too, not only the copy just added (#2205),
        // but never the old copy, which is left to the op.
        let ours_now: Vec<u32> = new_uid
            .into_iter()
            .chain(leftovers.iter().copied())
            .filter(|uid| Some(*uid) != ours)
            .collect::<BTreeSet<u32>>()
            .into_iter()
            .collect();
        if !ours_now.is_empty() {
            session
                .uid_store_flag(&ours_now, SystemFlag::Deleted, true)
                .await?;
            if session.supports_uid_expunge() {
                session.uid_expunge(&ours_now).await?;
            }
        }
        // With the new copy known and gone, no try is left unfinished: an
        // undo then uploads afresh (#2205 review). Unknown, the floor stays,
        // so the next upload still finds that copy as a leftover.
        // Copies the server wouldn't send go to the leftovers with the
        // floor (#2476 review), for the next pass to read again.
        if new_uid.is_some() {
            if unread.is_empty() {
                store.set_draft_upload_floor(draft.id, None)
            } else {
                store.leave_draft_upload_leftovers(draft.id)
            }
            .map_err(store_error)?;
        }
        return Ok(kept);
    }

    let stale: Vec<u32> = before
        .iter()
        .copied()
        .chain(ours)
        .filter(|uid| {
            Some(*uid) != new_uid
                && (!foreign.contains(uid) || rewritten.contains(uid))
                && !others.contains(uid)
                && !unread.contains(uid)
        })
        .collect::<BTreeSet<u32>>()
        .into_iter()
        .collect();
    if !stale.is_empty() {
        session
            .uid_store_flag(&stale, SystemFlag::Deleted, true)
            .await?;
        if session.supports_uid_expunge() {
            session.uid_expunge(&stale).await?;
        }
    }
    // The server has the copy now: a failed write is tried again for a
    // moment (#2056, as #1996 does after a send). If it still fails, the
    // floor written before the APPEND stays, and the next try adopts the
    // copy rather than append again or keep it as a conflict (#2205).
    // Copies the server wouldn't send go to the leftovers with the floor,
    // in the same write (#2476 review): every pass reads them again and
    // deletes them once they match, and the draft's own copy, known to
    // the store, is never among those deleted.
    // With the new copy's UID unknown (no UIDPLUS, and the search found no
    // copy or gave no answer), the floor is the only record of that copy
    // and stays (#2484): the next upload of this version adopts it, a newer
    // one deletes it with the stale copies, and a delete or send leaves it
    // to the leftovers. It still covers the unread copies, read again next
    // pass. With no floor written (the server named no UIDVALIDITY or
    // UIDNEXT), nothing can record the copy, and the upload finishes as
    // before #2484.
    let floor_written = info.uidvalidity != 0 && info.uidnext != 0;
    crate::outbox::retrying("an uploaded draft", || match new_uid {
        None if floor_written => store.draft_uploaded_copy_unknown(draft.id, draft.version, folder),
        Some(uid) if !unread.is_empty() => {
            store.draft_uploaded_leaving_leftovers(draft.id, draft.version, folder, uid)
        }
        uid => store.draft_uploaded(draft.id, draft.version, folder, uid),
    })
    .await
    .map_err(store_error)?;
    Ok(kept)
}

#[cfg(test)]
mod tests;
