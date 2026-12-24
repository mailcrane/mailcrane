//! Calendar invites (#263): the invite card on `MessageDetail`, and the
//! Accept, Maybe and Decline replies. Every string from the invite goes
//! through `display_line` (one line, no bidi controls). Nothing of it is
//! logged.

use mailcrane_core::calendar::{self as core, InviteError};
use mailcrane_core::compose::SendError;
use mailcrane_mime::calendar as mime;
use mailcrane_store::{InviteReplyState, MessageId, OutboxId, Store};

use crate::actions::now;
use crate::messages::display_line;

/// What the invite asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum InviteMethod {
    /// An invitation (or an update to one) to answer.
    Request,
    /// The organizer cancelled the event: "This event was cancelled".
    Cancel,
    /// Someone's answer to an invitation.
    Reply,
    /// A counter-proposal (not answered here).
    Counter,
    /// The event, published for information.
    Publish,
}

impl From<mime::Method> for InviteMethod {
    fn from(m: mime::Method) -> Self {
        match m {
            mime::Method::Request => Self::Request,
            mime::Method::Cancel => Self::Cancel,
            mime::Method::Reply => Self::Reply,
            mime::Method::Counter => Self::Counter,
            mime::Method::Publish => Self::Publish,
        }
    }
}

/// An answer to an invite.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum InviteAnswer {
    Accepted,
    /// "Maybe".
    Tentative,
    Declined,
}

impl From<InviteAnswer> for mailcrane_store::InviteAnswer {
    fn from(a: InviteAnswer) -> Self {
        match a {
            InviteAnswer::Accepted => Self::Accepted,
            InviteAnswer::Tentative => Self::Tentative,
            InviteAnswer::Declined => Self::Declined,
        }
    }
}

impl From<mailcrane_store::InviteAnswer> for InviteAnswer {
    fn from(a: mailcrane_store::InviteAnswer) -> Self {
        match a {
            mailcrane_store::InviteAnswer::Accepted => Self::Accepted,
            mailcrane_store::InviteAnswer::Tentative => Self::Tentative,
            mailcrane_store::InviteAnswer::Declined => Self::Declined,
        }
    }
}

/// When the event starts or ends. Local times are ISO 8601 without an
/// offset (`2026-12-10T09:00:00`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum EventTime {
    /// A UTC instant.
    Utc { epoch_seconds: i64 },
    /// A wall-clock time in IANA zone `tzid`, for the app's zone database
    /// to resolve; if it doesn't know the zone, show the time as given.
    Zoned { local: String, tzid: String },
    /// A wall-clock time at a fixed offset the invite's own time zone gave;
    /// `label` is that zone's name as the invite wrote it.
    Offset {
        local: String,
        offset_minutes: i32,
        label: String,
    },
    /// The same clock time wherever the reader is.
    Floating { local: String },
    /// A whole day (`2026-12-10`).
    AllDay { date: String },
}

impl From<mime::EventTime> for EventTime {
    fn from(t: mime::EventTime) -> Self {
        match t {
            mime::EventTime::Utc { epoch } => Self::Utc {
                epoch_seconds: epoch,
            },
            mime::EventTime::Zoned { local, tzid } => Self::Zoned {
                local: display_line(&local),
                tzid: display_line(&tzid),
            },
            mime::EventTime::Offset {
                local,
                offset_minutes,
                label,
            } => Self::Offset {
                local: display_line(&local),
                offset_minutes,
                label: display_line(&label),
            },
            mime::EventTime::Floating { local } => Self::Floating {
                local: display_line(&local),
            },
            mime::EventTime::AllDay { date } => Self::AllDay {
                date: display_line(&date),
            },
        }
    }
}

/// The invite's organizer.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct InvitePerson {
    /// Empty if the invite gives no name, one that shows nothing, or one that
    /// claims another organisation's address than `email` (#2660).
    pub name: String,
    pub email: String,
}

/// The invite card at the top of a message.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct InviteCard {
    pub method: InviteMethod,
    /// Empty if the invite has no title.
    pub title: String,
    /// Empty if the invite gives no place.
    pub location: String,
    pub start: Option<EventTime>,
    pub end: Option<EventTime>,
    pub organizer: Option<InvitePerson>,
    /// How the event repeats, as the RRULE's FREQ keyword (`DAILY`,
    /// `WEEKLY`, `MONTHLY`, `YEARLY`, …), for the app to word; `None` if
    /// it doesn't.
    pub recurrence: Option<String>,
    /// About one changed occurrence of a repeating event.
    pub changed_occurrence: bool,
    /// The event was cancelled (a CANCEL, or a cancelled status): show
    /// "This event was cancelled" and no buttons.
    pub cancelled: bool,
    /// The account's address is among the attendees. When it isn't, the
    /// card says so instead of offering the buttons.
    pub is_attendee: bool,
    /// Offer Accept, Maybe and Decline.
    pub can_reply: bool,
    /// The answer given to this version of the invite, being sent or sent.
    pub my_answer: Option<InviteAnswer>,
    /// `my_answer` has been sent (rather than waiting in the outbox).
    pub answer_sent: bool,
    /// Who sent the invite, when it isn't the organiser's own address
    /// (#2667, #2670): the card names them under the organiser and keeps
    /// its buttons (the answer still goes to the organiser, RFC 6047 §2.3).
    /// `None` when the From is the organiser's address, and on an answer
    /// (REPLY or COUNTER), which an attendee sends.
    #[uniffi(default = None)]
    pub organiser_sender: Option<OrganiserSender>,
}

/// The sender of an invite that isn't its organiser's own address
/// ([`InviteCard::organiser_sender`]).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum OrganiserSender {
    /// Another address of the organiser's organisation (#2670), such as a
    /// second account at one free-mail provider or a colleague sending for
    /// the organiser: a neutral "Sent by <from>". `from` is the From address.
    SameOrganisation { from: String },
    /// Another organisation than the organiser's (#2667): "Sent by <from>,
    /// not by the organiser". Also when the invite has no organiser address
    /// (none, or not a `mailto:`). `from` is the From address, or "" when
    /// the message has none to compare ("an unknown sender").
    OtherOrganisation { from: String },
    /// Another organisation than the organiser's, but the From is the
    /// address the invite's `SENT-BY` names as acting for the organiser
    /// (#2675, RFC 5545 §3.2.18): a neutral "Sent by <from> for the
    /// organiser (the sender says so)". The sender writes the `SENT-BY`, so
    /// it changes the wording, never removes the line.
    OnBehalf { from: String },
    /// The organiser is a shared calendar's own address, not a person's
    /// (#2675: `<id>@group.calendar.google.com` or
    /// `<id>@resource.calendar.google.com`): a neutral "Sent by <from>; the
    /// organiser is a shared calendar". The answer still goes to the
    /// calendar.
    SharedCalendar { from: String },
    /// The organiser's own organisation, or its own address, but the sender
    /// check failed for the From (#2675): "Sent by <from>. The sender check
    /// failed for this address", as a warning. Only a `Failed` verdict: one
    /// that isn't verified is most mail.
    CheckFailed { from: String },
}

impl From<core::InviteState> for InviteCard {
    fn from(s: core::InviteState) -> Self {
        let i = s.invite;
        Self {
            method: i.method.into(),
            title: display_line(i.summary.as_deref().unwrap_or_default()),
            location: display_line(i.location.as_deref().unwrap_or_default()),
            start: i.start.map(Into::into),
            end: i.end.map(Into::into),
            // None when neither the name nor the address shows anything, so
            // the card never prints an empty "Organiser:" (#2672 review).
            organizer: i
                .organizer
                .map(|o| InvitePerson {
                    // "" for a name that shows nothing (#2625) or that claims
                    // another organisation's address than the organizer's
                    // (#2660), so the card shows the address alone.
                    name: crate::sender::shown_sender_name(
                        o.name.as_deref().unwrap_or_default(),
                        &o.address,
                    ),
                    // As the reader shows the sender's (#2672 self-review): an
                    // address claiming another organisation by itself shows only
                    // its real domain, or nothing without one.
                    email: crate::sender::reader_addr(&o.address),
                })
                .filter(|o| !(o.name.is_empty() && o.email.is_empty())),
            recurrence: i.recurrence.as_deref().map(display_line),
            changed_occurrence: i.changed_occurrence,
            cancelled: i.cancelled || i.method == mime::Method::Cancel,
            is_attendee: s.is_attendee,
            can_reply: s.can_reply,
            my_answer: s.my_answer.as_ref().map(|r| r.answer.into()),
            answer_sent: s
                .my_answer
                .is_some_and(|r| r.state == InviteReplyState::Sent),
            organiser_sender: None,
        }
    }
}

/// Why answering an invite failed. Nothing was sent.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum InviteFailure {
    /// The message, its body or the invite is gone.
    #[error("no invite")]
    NotFound,
    /// The invite can't be answered (cancelled, or not a request).
    #[error("the invite can't be answered")]
    NotAnswerable,
    /// The account isn't among the attendees: "You aren't on this
    /// invite's guest list".
    #[error("not an attendee")]
    NotAnAttendee,
    /// The invite has no organizer, or the organizer's address is invalid.
    #[error("no organizer to answer")]
    NoOrganizer,
    /// Already answered: undo the reply first.
    #[error("already answered")]
    AlreadyAnswered,
    /// The reply to an earlier version is being sent: try again in a moment.
    #[error("an earlier reply is being sent")]
    EarlierReplySending,
    /// The account's own address is invalid.
    #[error("the account's address is invalid")]
    InvalidSender,
    /// The reply couldn't be built for another reason (too large, clock).
    #[error("the reply could not be built")]
    NotBuilt,
    /// The database failed.
    #[error("storage failure")]
    Storage,
}

impl From<InviteError> for InviteFailure {
    fn from(e: InviteError) -> Self {
        match e {
            InviteError::NotFound => Self::NotFound,
            InviteError::NotAnswerable => Self::NotAnswerable,
            InviteError::NotAnAttendee => Self::NotAnAttendee,
            InviteError::NoOrganizer => Self::NoOrganizer,
            InviteError::AlreadyAnswered => Self::AlreadyAnswered,
            InviteError::EarlierReplySending => Self::EarlierReplySending,
            InviteError::Build(e) => match e {
                SendError::Storage => Self::Storage,
                SendError::AccountNotFound => Self::NotFound,
                // The organizer is the only recipient.
                SendError::InvalidRecipients(_)
                | SendError::NoRecipients
                | SendError::TooManyRecipients => Self::NoOrganizer,
                SendError::InvalidSender => Self::InvalidSender,
                _ => Self::NotBuilt,
            },
            InviteError::Store(_) => Self::Storage,
        }
    }
}

/// The card for an invite parsed from a message of `account` whose From
/// address is `from`, which the sender check failed when `check_failed`
/// (its `Failed` verdict, the header chip's).
pub(crate) fn card_for(
    store: &Store,
    account: mailcrane_store::AccountId,
    invite: mime::Invite,
    from: Option<&str>,
    check_failed: bool,
) -> Result<Option<InviteCard>, mailcrane_store::StoreError> {
    let sender = organiser_sender(&invite, from, check_failed);
    Ok(
        core::invite_state_for(store, account, invite)?.map(|s| InviteCard {
            organiser_sender: sender,
            ..s.into()
        }),
    )
}

/// [`InviteCard::organiser_sender`]: anyone writes both the ORGANIZER and
/// the From, but only the From is what the phishing checks show, so a card
/// whose organiser isn't the From's address names the From too: as a
/// warning for another organisation (#2667), neutrally for the same one
/// (#2670), where a shared provider puts every account in one organisation.
/// The organisation rule is the From name check's
/// ([`mailcrane_core::phishing::address_organisation`]); addresses compare
/// by [`same_address`].
///
/// What the sender writes changes only the wording (#2675): another
/// organisation's From is named neutrally when the organiser is a shared
/// calendar or the organiser's `SENT-BY` is the From, and as a warning
/// otherwise; no list of calendar or scheduling services is kept, as a
/// genuine service and a forger send the same bytes. Only the sender check
/// is evidence, so a From of the organiser's own organisation whose check
/// failed is named as a warning; one not verified is most mail, and isn't.
fn organiser_sender(
    invite: &mime::Invite,
    from: Option<&str>,
    check_failed: bool,
) -> Option<OrganiserSender> {
    use mailcrane_core::phishing::address_organisation;
    // RFC 5546 §1.4: an attendee sends a REPLY or a COUNTER, so its From is
    // never the organiser's.
    if matches!(invite.method, mime::Method::Reply | mime::Method::Counter) {
        return None;
    }
    let Some((from, from_org)) = from.and_then(|f| address_organisation(f).map(|org| (f, org)))
    else {
        return Some(OrganiserSender::OtherOrganisation {
            from: String::new(),
        });
    };
    let organiser = invite.organizer.as_ref();
    let address = organiser.map(|o| o.address.as_str());
    // As the reader shows the sender (#2672): an address claiming another
    // organisation by itself shows only its real domain (self-review).
    let shown = crate::sender::reader_addr(from);
    if address.and_then(address_organisation).as_deref() != Some(from_org.as_str()) {
        // A failed check is evidence against the From (self-review): no
        // claim of the sender's softens the warning then.
        return Some(if check_failed {
            OrganiserSender::OtherOrganisation { from: shown }
        } else if address.is_some_and(shared_calendar) {
            OrganiserSender::SharedCalendar { from: shown }
        } else if organiser
            .and_then(|o| o.sent_by.as_deref())
            .is_some_and(|by| same_address(by, from))
        {
            OrganiserSender::OnBehalf { from: shown }
        } else {
            OrganiserSender::OtherOrganisation { from: shown }
        });
    }
    if check_failed {
        return Some(OrganiserSender::CheckFailed { from: shown });
    }
    (!address.is_some_and(|o| same_address(o, from)))
        .then_some(OrganiserSender::SameOrganisation { from: shown })
}

/// The domains of Google Calendar's shared and resource calendars, whose
/// addresses are calendars, not people (#2675).
const SHARED_CALENDAR_DOMAINS: [&str; 2] =
    ["group.calendar.google.com", "resource.calendar.google.com"];

/// `address` is a shared calendar's: its domain is one of
/// [`SHARED_CALENDAR_DOMAINS`], in any ASCII case, with or without the
/// root's `.`. Exactly: Google gives these calendars no subdomain, and a
/// substring or a longer domain (`evilgroup.calendar.google.com`,
/// `group.calendar.google.com.example`) is anyone's.
fn shared_calendar(address: &str) -> bool {
    let Some((_, domain)) = address.trim().rsplit_once('@') else {
        return false;
    };
    let domain = domain.strip_suffix('.').unwrap_or(domain);
    SHARED_CALENDAR_DOMAINS
        .iter()
        .any(|d| domain.eq_ignore_ascii_case(d))
}

/// One address (#2670, criterion 4): the local part exactly as written (RFC
/// 5321 §2.4: only its server may fold it), so dots and `+tags` are not
/// folded, as no provider's aliasing is guessed; the domain label by label,
/// in any ASCII case, a punycode label matching the Unicode label it
/// decodes to. Nothing else is mapped (self-review): IDNA mapping would
/// erase a hidden character, a `%` escape, a full-width or compatibility
/// letter (`m%61il`, a soft hyphen, U+212A KELVIN SIGN), though the header
/// shows another address. One string always matches itself. False for
/// anything without an `@`.
fn same_address(a: &str, b: &str) -> bool {
    fn parts(s: &str) -> Option<(&str, &str)> {
        let (local, domain) = s.trim().rsplit_once('@')?;
        let domain = domain.strip_suffix('.').unwrap_or(domain);
        (!domain.is_empty()).then_some((local, domain))
    }
    /// The Unicode label a punycode (`xn--`) label decodes to.
    fn decoded(label: &str) -> Option<String> {
        let ascii = label.to_ascii_lowercase();
        if !label.is_ascii() || !ascii.starts_with("xn--") {
            return None;
        }
        let unicode = url::quirks::domain_to_unicode(&ascii);
        (!unicode.is_empty() && unicode != ascii).then_some(unicode)
    }
    fn same_label(x: &str, y: &str) -> bool {
        x.eq_ignore_ascii_case(y)
            || decoded(x).is_some_and(|u| u == y)
            || decoded(y).is_some_and(|u| u == x)
    }
    let (Some((local_a, domain_a)), Some((local_b, domain_b))) = (parts(a), parts(b)) else {
        return false;
    };
    local_a == local_b
        && domain_a.split('.').count() == domain_b.split('.').count()
        && domain_a
            .split('.')
            .zip(domain_b.split('.'))
            .all(|(x, y)| same_label(x, y))
}

/// Answers the invite in message `message_id`: queues the iMIP reply to
/// the organizer, sent after `delay_secs` (0: at once; the undo window
/// otherwise). `text` is the reply's subject and text part, worded by the
/// app ("Accepted: Team sync"). Returns the outbox id for
/// [`undo_invite_reply`]. Refused, with nothing sent, when the account
/// isn't among the attendees.
#[uniffi::export]
pub fn reply_to_invite(
    db_path: String,
    message_id: i64,
    answer: InviteAnswer,
    text: String,
    delay_secs: u32,
) -> Result<i64, InviteFailure> {
    let store = Store::open(&db_path).map_err(|_| InviteFailure::Storage)?;
    let now = now();
    let id = core::reply(
        &store,
        MessageId(message_id),
        answer.into(),
        &text,
        now.saturating_add(i64::from(delay_secs)),
        now,
    )?;
    Ok(id.0)
}

/// Undo for a reply: takes it back out of the outbox if it hasn't started
/// sending, and the card offers its buttons again. `false` if it's too
/// late.
#[uniffi::export]
pub fn undo_invite_reply(db_path: String, outbox_id: i64) -> Result<bool, InviteFailure> {
    let store = Store::open(&db_path).map_err(|_| InviteFailure::Storage)?;
    core::undo_reply(&store, OutboxId(outbox_id)).map_err(|_| InviteFailure::Storage)
}

#[cfg(test)]
mod tests;
