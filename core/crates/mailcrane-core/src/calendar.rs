//! Calendar invites (#263): what the invite card shows, and the iMIP reply
//! (RFC 6047) that Accept, Maybe and Decline send to the organizer.
//!
//! The reply goes through the outbox like any message, so undo send
//! applies ([`undo_reply`]). The answer is recorded with it, in one
//! transaction, and its state follows the outbox message (the store's
//! triggers): a reply that fails for good, or is taken back, leaves the
//! invite as it was before.
//!
//! Nothing of the invite (title, place, people) is logged: the types here
//! and in `mailcrane_mime::calendar` print without it.

use mailcrane_mime::calendar::{reply_ics, Invite, Method, PartStat, ReplyEvent};
use mailcrane_mime::{parse_message, CalendarPart};
use mailcrane_store::{
    AccountId, InviteAnswer, InviteKey, InviteReply, InviteReplyState, MessageId, NewOutboxMessage,
    OutboxId, Store, StoreError,
};

use crate::compose::{build_with_calendar, ComposeDraft, SendError};

/// The reply's subject and text part are at most this many characters.
const MAX_REPLY_TEXT_CHARS: usize = 200;

/// Why an invite couldn't be answered.
#[derive(Debug, thiserror::Error)]
pub enum InviteError {
    /// The message, its body, or an invite in it isn't there.
    #[error("no invite in this message")]
    NotFound,
    /// The invite isn't a request (a cancel, a reply, …), or its event was
    /// cancelled: there's nothing to answer.
    #[error("the invite can't be answered")]
    NotAnswerable,
    /// None of the invite's attendees is the account's address; nothing is
    /// sent.
    #[error("you are not among the invite's attendees")]
    NotAnAttendee,
    /// The invite names no organizer to answer.
    #[error("the invite has no organizer")]
    NoOrganizer,
    /// The reply couldn't be built (the organizer's address is invalid, …).
    #[error("the reply could not be built: {0}")]
    Build(#[from] SendError),
    /// The local database failed.
    #[error("store error: {0}")]
    Store(#[from] StoreError),
}

/// An invite as the card shows it, for the account the message is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteState {
    pub invite: Invite,
    /// The account's address is among the attendees.
    pub is_attendee: bool,
    /// The answer given to this version of the invite (its SEQUENCE or a
    /// later one), while it is being sent or once it was: `None` if there
    /// is none, the organizer has updated the invite since, or the reply
    /// failed or was taken back.
    pub my_answer: Option<InviteReply>,
    /// Accept, Maybe and Decline are offered: a request, not cancelled,
    /// with an organizer, the account among the attendees, and no answer
    /// to this version yet.
    pub can_reply: bool,
}

/// The invite in downloaded message `message`, if it has one. `None` also
/// when the body isn't downloaded or doesn't parse.
pub fn invite_state(store: &Store, message: MessageId) -> Result<Option<InviteState>, StoreError> {
    let Some((account, own_email, invite, _)) = load(store, message)? else {
        return Ok(None);
    };
    state_of(store, account, &own_email, invite).map(Some)
}

/// [`invite_state`] for an invite already parsed from a message of
/// `account`. `None` if the account is gone.
pub fn invite_state_for(
    store: &Store,
    account: AccountId,
    invite: Invite,
) -> Result<Option<InviteState>, StoreError> {
    let Some(a) = store.get_account(account)? else {
        return Ok(None);
    };
    state_of(store, account, &a.details.email, invite).map(Some)
}

fn state_of(
    store: &Store,
    account: AccountId,
    own_email: &str,
    invite: Invite,
) -> Result<InviteState, StoreError> {
    let is_attendee = invite.attendee(own_email).is_some();
    let my_answer = store
        .invite_reply(&key(account, &invite))?
        .filter(|r| r.sequence >= invite.sequence && r.state != InviteReplyState::Failed);
    let can_reply =
        answerable(&invite) && invite.organizer.is_some() && is_attendee && my_answer.is_none();
    Ok(InviteState {
        invite,
        is_attendee,
        my_answer,
        can_reply,
    })
}

/// Answers the invite in `message`: builds the iMIP REPLY (only the
/// account's ATTENDEE line, PARTSTAT set to `answer`, the invite's UID and
/// SEQUENCE), puts it in the outbox to go to the organizer at
/// `not_before` (0: at once; later, for undo send), and records the
/// answer. `text` is the reply's subject and short text part, as the app
/// words it ("Accepted: Weekly sync"); it is cut to one line of at most
/// 200 characters.
///
/// The account's address is matched against the attendees without case;
/// if none matches, nothing is sent ([`InviteError::NotAnAttendee`]).
pub fn reply(
    store: &Store,
    message: MessageId,
    answer: InviteAnswer,
    text: &str,
    not_before: i64,
    now: i64,
) -> Result<OutboxId, InviteError> {
    let (account, own_email, invite, message_id) =
        load(store, message)?.ok_or(InviteError::NotFound)?;
    if !answerable(&invite) {
        return Err(InviteError::NotAnswerable);
    }
    let organizer = invite.organizer.as_ref().ok_or(InviteError::NoOrganizer)?;
    let attendee = invite
        .attendee(&own_email)
        .ok_or(InviteError::NotAnAttendee)?;
    let ics = reply_ics(&ReplyEvent {
        invite: &invite,
        attendee: &attendee.address,
        attendee_name: attendee.name.as_deref(),
        answer: partstat(answer),
        now,
    })
    .ok_or(InviteError::NoOrganizer)?;
    let text = one_line(text);
    let draft = ComposeDraft {
        account_id: account,
        to: vec![organizer.address.clone()],
        cc: Vec::new(),
        bcc: Vec::new(),
        subject: text.clone(),
        body_text: text,
        in_reply_to: message_id.clone(),
        references: message_id.into_iter().collect(),
        attachments: Vec::new(),
        forward_attachments_of: None,
        rich: None,
        priority: Default::default(),
    };
    let built = build_with_calendar(
        store,
        &draft,
        Some(CalendarPart {
            method: "REPLY".into(),
            ics,
        }),
    )?;
    let id = store.insert_invite_reply(
        &key(account, &invite),
        invite.sequence,
        answer,
        &NewOutboxMessage {
            account_id: account,
            raw: built.raw,
            envelope_from: built.envelope.from,
            envelope_to: built.envelope.to,
            message_id_header: built.message_id,
            fields: crate::drafts::text_fields_of_compose(&draft),
            not_before,
            scheduled: false,
            draft_message_id: None,
            draft_server_copy: None,
        },
        now,
    )?;
    Ok(id)
}

/// Undo send for a reply: takes outbox message `id` back if it hasn't
/// started sending, and forgets the answer, so the invite offers its
/// buttons again. No draft is made: there's nothing to edit. `false` if
/// it's too late (or `id` isn't a reply).
pub fn undo_reply(store: &Store, id: OutboxId) -> Result<bool, StoreError> {
    store.undo_invite_reply(id)
}

/// Whether `raw` is an iMIP reply (its calendar part's method is REPLY).
/// Such a message is never turned back into a draft: the draft would lose
/// the calendar part, and send a plain message instead of the answer.
pub fn is_imip_reply(raw: &[u8]) -> bool {
    matches!(mailcrane_mime::imip_method(raw), Ok(Some(m)) if m == "REPLY")
}

fn answerable(invite: &Invite) -> bool {
    invite.method == Method::Request && !invite.cancelled
}

fn partstat(answer: InviteAnswer) -> PartStat {
    match answer {
        InviteAnswer::Accepted => PartStat::Accepted,
        InviteAnswer::Tentative => PartStat::Tentative,
        InviteAnswer::Declined => PartStat::Declined,
    }
}

fn key(account: AccountId, invite: &Invite) -> InviteKey {
    InviteKey {
        account_id: account,
        ical_uid: invite.uid.clone(),
        recurrence_id: invite.recurrence_id().unwrap_or_default().to_owned(),
    }
}

/// `text` on one line, without bidi controls or other control characters,
/// at most [`MAX_REPLY_TEXT_CHARS`] characters.
fn one_line(text: &str) -> String {
    let text = mailcrane_mime::strip_bidi(text);
    let words: Vec<&str> = text.split(|c: char| c.is_control()).collect();
    words
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_REPLY_TEXT_CHARS)
        .collect()
}

type Loaded = (AccountId, String, Invite, Option<String>);

/// The message's account, that account's address, the invite and the
/// message's Message-ID. `None` if any of them is missing.
fn load(store: &Store, message: MessageId) -> Result<Option<Loaded>, StoreError> {
    let Some(header) = store.get_message_header(message)? else {
        return Ok(None);
    };
    let Some(folder) = store.get_folder(header.details.folder_id)? else {
        return Ok(None);
    };
    let Some(account) = store.get_account(folder.details.account_id)? else {
        return Ok(None);
    };
    let Some(raw) = store.get_body(message)? else {
        return Ok(None);
    };
    let Ok(parsed) = parse_message(&raw) else {
        return Ok(None);
    };
    let Some(invite) = parsed.invite else {
        return Ok(None);
    };
    Ok(Some((
        folder.details.account_id,
        account.details.email,
        invite,
        parsed.message_id,
    )))
}

#[cfg(test)]
mod tests;
