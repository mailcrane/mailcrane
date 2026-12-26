//! Read receipts (#264): message disposition notifications, RFC 8098.
//!
//! A message asks for one with `Disposition-Notification-To` (§2.1). The
//! reader offers to send it only when every rule in [`receipt_request_of`]
//! holds, and only a tap sends it ([`send_read_receipt`]) or turns it down
//! ([`decline_read_receipt`]): nothing here runs from sync, a notification
//! or opening the message. Either answer sets `$MDNSent` (RFC 3503 §2), so
//! the message never asks again, on this device or another.

use mailcrane_mime::{parse_message, DispositionReport, ParsedMessage};
use mailcrane_store::{
    AccountId, FolderId, FolderRole, MessageHeader, MessageId, NewOutboxMessage, OpMessage,
    ReadReceiptPolicy, Store, StoreError, MDN_SENT,
};

use crate::compose::{build_report, ComposeDraft, SendError};

/// A read receipt the reader may offer to send: the message asks for one and
/// every rule of [`receipt_request_of`] holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptRequest {
    /// Where the receipt goes: the one `Disposition-Notification-To`
    /// address, as the message wrote it. Not yet cleaned for display.
    pub send_to: String,
    account: AccountId,
    folder: FolderId,
    message: OpMessage,
    subject: String,
    original_message_id: Option<String>,
    own_email: String,
}

/// Why a read receipt wasn't sent or turned down.
#[derive(Debug, thiserror::Error)]
pub enum ReceiptError {
    /// No such message.
    #[error("message not found")]
    NotFound,
    /// The message doesn't ask for a receipt now: it never did, a rule no
    /// longer holds, or it was answered already.
    #[error("no read receipt asked for")]
    NotAsked,
    /// The receipt couldn't be built.
    #[error(transparent)]
    Build(#[from] SendError),
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// The receipt message `id` asks for, if the reader may offer one. Reads the
/// message and its body; `None` when either is missing.
pub fn receipt_request(store: &Store, id: MessageId) -> Result<Option<ReceiptRequest>, StoreError> {
    let Some(header) = store.get_message_header(id)? else {
        return Ok(None);
    };
    let Some(raw) = store.get_body(id)? else {
        return Ok(None);
    };
    let Ok(parsed) = parse_message(&raw) else {
        return Ok(None);
    };
    receipt_request_of(store, &header, &parsed)
}

/// [`receipt_request`] for a message whose header the caller has read and
/// whose raw body it has parsed. Only the outer headers count, never a
/// decrypted part's. A receipt
/// is offered only when all of these hold:
///
/// 1. One `Disposition-Notification-To` field with exactly one address
///    (RFC 8098 §2.1), and no `$MDNSent` on the message, from the server or
///    kept on this device (RFC 3503 §2).
/// 2. The account's setting is Ask.
/// 3. The message isn't in Spam or Trash.
/// 4. The address is the `Return-Path` (§2.1: otherwise the user must be
///    asked, and a mismatch is how receipts are abused): the domain in any
///    case, the local part exactly (RFC 5321 §2.4). No Return-Path, no offer.
/// 5. The account's own address is in To or Cc: not a Bcc, a list or a
///    forward (§2.1 allows declining these).
pub fn receipt_request_of(
    store: &Store,
    header: &MessageHeader,
    parsed: &ParsedMessage,
) -> Result<Option<ReceiptRequest>, StoreError> {
    let d = &header.details;
    if has_mdn_sent(&d.keywords_json) || has_mdn_sent(&header.local_keywords_json) {
        return Ok(None);
    }
    let [send_to] = parsed.disposition_notification_to.as_slice() else {
        return Ok(None);
    };
    let Some(folder) = store.get_folder(d.folder_id)? else {
        return Ok(None);
    };
    if matches!(
        folder.details.role,
        Some(FolderRole::Spam | FolderRole::Trash)
    ) {
        return Ok(None);
    }
    let account = folder.details.account_id;
    if store.read_receipt_policy(account)? != Some(ReadReceiptPolicy::Ask) {
        return Ok(None);
    }
    let Some(return_path) = parsed.return_path.as_deref() else {
        return Ok(None);
    };
    if !same_mailbox(&send_to.email, return_path) {
        return Ok(None);
    }
    let Some(own) = store.get_account(account)? else {
        return Ok(None);
    };
    let own_email = own.details.email;
    if !addressed_to(parsed, &own_email) {
        return Ok(None);
    }
    Ok(Some(ReceiptRequest {
        send_to: send_to.email.clone(),
        account,
        folder: d.folder_id,
        message: OpMessage {
            message_id: header.id,
            uid: d.uid,
        },
        subject: parsed.subject.clone().unwrap_or_default(),
        original_message_id: parsed.message_id.clone(),
        own_email,
    }))
}

/// Sends the read receipt message `id` asks for, after the user tapped Send
/// (#264): it goes in the outbox, with no Undo and no copy in Sent, and
/// `$MDNSent` is set and queued, in one transaction. Sent with the outbox's
/// next run; offline, it waits there. [`ReceiptError::NotAsked`] when the
/// message doesn't ask now, a second tap included.
pub fn send_read_receipt(store: &Store, id: MessageId, now: i64) -> Result<(), ReceiptError> {
    let ask = asked(store, id)?;
    let draft = receipt_draft(&ask);
    let built = build_report(
        store,
        &draft,
        DispositionReport {
            original_message_id: ask.original_message_id.clone(),
        },
    )?;
    let receipt = NewOutboxMessage {
        account_id: ask.account,
        raw: built.raw,
        // RFC 8098 §3: the MDN's envelope sender SHOULD be null. It is the
        // account's address here, as for any message: a submission server
        // (RFC 6409 §6.1) and JMAP's EmailSubmission tie MAIL FROM to the
        // signed-in identity, and many refuse `<>`, so a null sender would
        // make the receipt fail where it is wanted. A follow-up can try `<>`
        // per provider.
        envelope_from: built.envelope.from,
        envelope_to: built.envelope.to,
        message_id_header: built.message_id,
        fields: crate::drafts::text_fields_of_compose(&draft),
        not_before: now,
        scheduled: false,
        draft_message_id: None,
        draft_server_copy: None,
    };
    if store.answer_read_receipt(ask.account, ask.folder, ask.message, Some(&receipt), now)? {
        Ok(())
    } else {
        Err(ReceiptError::NotAsked)
    }
}

/// Turns down the read receipt message `id` asks for, after the user tapped
/// Don't send (#264): nothing is sent, and `$MDNSent` is set and queued so it
/// isn't asked again (RFC 8098 §5: the user may decline). As
/// [`send_read_receipt`], [`ReceiptError::NotAsked`] when it doesn't ask now.
pub fn decline_read_receipt(store: &Store, id: MessageId, now: i64) -> Result<(), ReceiptError> {
    let ask = asked(store, id)?;
    if store.answer_read_receipt(ask.account, ask.folder, ask.message, None, now)? {
        Ok(())
    } else {
        Err(ReceiptError::NotAsked)
    }
}

fn asked(store: &Store, id: MessageId) -> Result<ReceiptRequest, ReceiptError> {
    if store.get_message_header(id)?.is_none() {
        return Err(ReceiptError::NotFound);
    }
    receipt_request(store, id)?.ok_or(ReceiptError::NotAsked)
}

/// The receipt as a compose draft: to the requested address, from the
/// account's own (no identity), in the original's thread.
fn receipt_draft(ask: &ReceiptRequest) -> ComposeDraft {
    let subject = crate::calendar::one_line(&ask.subject);
    ComposeDraft {
        security: Default::default(),
        account_id: ask.account,
        to: vec![ask.send_to.clone()],
        cc: Vec::new(),
        bcc: Vec::new(),
        subject: format!("Read: {subject}"),
        // RFC 8098 §3.1: a human-readable explanation; "displayed" is all a
        // receipt says (§3.2.6.2).
        body_text: format!(
            "This is a read receipt for the message you sent to {own}\n\
             with the subject \"{subject}\".\n\n\
             It was displayed on the recipient's screen. That does not \
             mean it was read or understood.\n",
            own = ask.own_email,
        ),
        in_reply_to: ask.original_message_id.clone(),
        references: ask.original_message_id.iter().cloned().collect(),
        attachments: Vec::new(),
        forward_attachments_of: None,
        forward_excluded: Vec::new(),
        rich: None,
        priority: Default::default(),
        request_read_receipt: false,
        keep_photo_details: false,
        identity: None,
    }
}

/// Whether a keywords JSON list holds `$MDNSent`, in any case (RFC 9051
/// §2.3.2: keywords are case-insensitive; JMAP writes `$mdnsent`).
fn has_mdn_sent(keywords_json: &str) -> bool {
    serde_json::from_str::<Vec<String>>(keywords_json)
        .is_ok_and(|k| k.iter().any(|k| k.eq_ignore_ascii_case(MDN_SENT)))
}

/// Whether two addresses name one mailbox: the domain in any case, the local
/// part exactly (RFC 5321 §2.4).
fn same_mailbox(a: &str, b: &str) -> bool {
    match (a.rsplit_once('@'), b.rsplit_once('@')) {
        (Some((la, da)), Some((lb, db))) => la == lb && da.eq_ignore_ascii_case(db),
        _ => false,
    }
}

/// Whether `own` is in the message's To or Cc.
fn addressed_to(parsed: &ParsedMessage, own: &str) -> bool {
    parsed
        .to
        .iter()
        .chain(&parsed.cc)
        .any(|a| a.email.eq_ignore_ascii_case(own))
}

#[cfg(test)]
mod tests;
