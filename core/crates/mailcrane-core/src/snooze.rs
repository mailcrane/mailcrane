//! Snooze (M4-06): a message leaves its folder and comes back, unread, at a
//! chosen time.
//!
//! Everything happens locally first, so snoozing works offline:
//! [`snooze`] hides the message and records the wake time. [`sync_snoozes`]
//! (run with the queued actions) then moves it to a `Snoozed` folder on the
//! server, created if missing, and, when the folder's `PERMANENTFLAGS`
//! allow new keywords, sets `$snoozed-until-<UTC YYYYMMDDTHHMMZ>` so other
//! Mailcrane installs learn the wake time ([`learn_from_keywords`]).
//! Without keyword support the wake time stays on this device
//! ([`Snooze::device_only`]).
//!
//! [`wake_due`] runs when the app opens, on a timer while it is open, and in
//! background sync. It returns the messages that woke, for a notification;
//! the next [`sync_snoozes`] moves them back to their folder (or the Inbox
//! if it's gone), removes the keyword and marks them unread. Until then,
//! offline included, that folder lists them (#1840).
//!
//! An account whose sync has no snooze step (JMAP, local-only:
//! [`Store::has_snooze_replay`]) gets no [`sync_snoozes`]: its wakes and
//! unsnoozes are finished on the device instead, with a queued move back
//! that its replay carries out (#1918), and it learns nothing from keywords.

mod keyword;
mod server;

pub use keyword::{format_keyword, parse_keyword, KEYWORD_PREFIX};
pub use mailcrane_store::{Snooze, SnoozeState};
pub use server::{sync_snoozes, SnoozeReport};

use crate::events::{CoreEvent, EventListener};
use mailcrane_store::{AccountId, Folder, FolderId, MessageId, NewSnooze, Store, StoreError};

/// The folder snoozed messages wait in. An existing folder with this name
/// (any case, at the top level) is used.
pub const SNOOZED_FOLDER_NAME: &str = "Snoozed";

/// Why messages could not be snoozed. Nothing was changed.
#[derive(Debug, thiserror::Error)]
pub enum SnoozeError {
    /// One of the messages is not in the database.
    #[error("unknown message")]
    UnknownMessage,
    /// A message has no `Message-ID` header, which snooze needs to find it
    /// again after moving it.
    #[error("the message has no Message-ID")]
    NoMessageId,
    /// A message is being woken: its move back has started on the server,
    /// so it can't be snoozed again until it lands, a few seconds later
    /// (#431). Nothing was changed.
    #[error("the message is being woken")]
    Waking,
    /// More than [`crate::actions::MAX_BULK`] messages in one
    /// call (#1942). Nothing was changed.
    #[error("too many messages")]
    TooMany,
    /// The local database failed.
    #[error("store error: {0}")]
    Store(#[from] StoreError),
}

/// A message that woke, for the notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Woken {
    /// The notice to acknowledge once it is posted ([`ack_woken`], #1350).
    pub notice_id: i64,
    pub account_id: AccountId,
    /// The message's current row; `None` if none is known (#1368).
    pub message_id: Option<MessageId>,
    pub subject: String,
    pub from: String,
}

/// The account's Snoozed folder, if there is one locally.
pub fn snoozed_folder(store: &Store, account: AccountId) -> Result<Option<Folder>, StoreError> {
    Ok(crate::folder_match::snoozed(&store.list_folders(account)?).cloned())
}

/// Snoozes `messages` until `wake_at` (unix seconds UTC). They are hidden
/// at once; a message already in the Snoozed folder just gets the new wake
/// time. Sends `MessagesChanged`. Returns the accounts whose server work
/// to run ([`sync_snoozes`]). More than [`crate::actions::MAX_BULK`]
/// messages are refused first (#1942). On error nothing is changed.
pub fn snooze(
    store: &Store,
    messages: &[MessageId],
    wake_at: i64,
    listener: &dyn EventListener,
) -> Result<Vec<AccountId>, SnoozeError> {
    too_many(messages.len())?;
    let mut plans = Vec::with_capacity(messages.len());
    let mut listed: Vec<FolderId> = Vec::new();
    for id in messages {
        let header = store
            .get_message_header(*id)?
            .ok_or(SnoozeError::UnknownMessage)?;
        let mid = header
            .details
            .message_id_header
            .clone()
            .filter(|m| !m.trim().is_empty())
            .ok_or(SnoozeError::NoMessageId)?;
        let folder = store
            .get_folder(header.details.folder_id)?
            .ok_or(SnoozeError::UnknownMessage)?;
        let folders = store.list_folders(folder.details.account_id)?;
        let in_snoozed = crate::folder_match::is_snoozed(&folders, &folder);
        // A woken message is listed by its destination until its move back
        // lands, by its hidden row in Snoozed (#1840): snoozed again, it
        // stays in Snoozed ([`Store::snooze_messages`]) and leaves that list.
        if in_snoozed {
            if let Some(dest) = store.woken_listed_in(*id)? {
                listed.push(dest);
            }
        }
        plans.push((
            NewSnooze {
                account_id: folder.details.account_id,
                message_id_header: mid,
                original_folder_id: (!in_snoozed).then_some(folder.id),
                hide_message: (!in_snoozed).then_some(*id),
                snapshot_from: Some(*id),
                wake_at,
            },
            folder.id,
        ));
    }
    let all: Vec<NewSnooze> = plans.iter().map(|(plan, _)| plan.clone()).collect();
    if store.snooze_messages(&all)? == mailcrane_store::Snoozing::Waking {
        return Err(SnoozeError::Waking);
    }
    let mut changed: Vec<FolderId> = Vec::new();
    let mut accounts: Vec<AccountId> = Vec::new();
    for folder in plans.iter().map(|(_, f)| f).chain(&listed) {
        if !changed.contains(folder) {
            changed.push(*folder);
        }
    }
    for (plan, _) in &plans {
        if !accounts.contains(&plan.account_id) {
            accounts.push(plan.account_id);
        }
    }
    for folder_id in changed {
        listener.on_event(CoreEvent::MessagesChanged { folder_id });
    }
    tracing::debug!(count = plans.len(), "messages snoozed");
    Ok(accounts)
}

/// Brings snoozed `messages` back now, without marking them unread.
/// Returns the accounts of the ones that were snoozed, whose server work to
/// run ([`sync_snoozes`]).
pub fn unsnooze(
    store: &Store,
    messages: &[MessageId],
    now: i64,
    listener: &dyn EventListener,
) -> Result<Vec<AccountId>, SnoozeError> {
    too_many(messages.len())?;
    let mut accounts: Vec<AccountId> = Vec::new();
    for id in messages {
        let header = store
            .get_message_header(*id)?
            .ok_or(SnoozeError::UnknownMessage)?;
        let Some(mid) = header.details.message_id_header.as_deref() else {
            continue;
        };
        let folder = store
            .get_folder(header.details.folder_id)?
            .ok_or(SnoozeError::UnknownMessage)?;
        let account = folder.details.account_id;
        // Where it goes back to, which lists it until the move lands (#1840).
        let back_in = store.snooze_destination(account, mid)?;
        if store.request_unsnooze(account, mid, now)? {
            if !accounts.contains(&account) {
                accounts.push(account);
            }
            // Hidden from Snoozed while a server wake moves it back, which
            // its destination lists it until (#1840). With no snooze replay
            // the queued move back hides it (#1918); a snooze dropped before
            // it reached the server leaves it where it is.
            let folders = store.list_folders(account)?;
            if crate::folder_match::is_snoozed(&folders, &folder)
                && store.has_snooze_replay(account)?
                && store
                    .get_snooze(account, mid)?
                    .is_some_and(|s| s.state == SnoozeState::ToWake)
            {
                store.set_message_hidden(*id, true)?;
            }
            listener.on_event(CoreEvent::MessagesChanged {
                folder_id: folder.id,
            });
            if let Some(dest) = back_in.filter(|d| *d != folder.id) {
                listener.on_event(CoreEvent::MessagesChanged { folder_id: dest });
            }
        }
    }
    Ok(accounts)
}

/// Records wake times that other installs put in keywords on messages in
/// the account's Snoozed folder (as last synced). Returns how many were new.
/// None on an account with no snooze replay (JMAP, local-only, #1918): the
/// install that set the keyword wakes it, and a second move back from here
/// would race it.
pub fn learn_from_keywords(store: &Store, account: AccountId) -> Result<usize, StoreError> {
    if !store.has_snooze_replay(account)? {
        return Ok(0);
    }
    let Some(folder) = snoozed_folder(store, account)? else {
        return Ok(0);
    };
    let mut learnt = 0;
    for m in store.messages_with_keyword_prefix(folder.id, KEYWORD_PREFIX)? {
        let Some(mid) = m.message_id_header.as_deref() else {
            continue;
        };
        // Several keywords (two installs racing): the earliest wins.
        let Some(wake_at) = m.keywords.iter().filter_map(|k| parse_keyword(k)).min() else {
            continue;
        };
        if store.learn_snooze(account, mid, wake_at, Some(m.id))? {
            learnt += 1;
        }
    }
    Ok(learnt)
}

/// Wakes every snooze due at `now` (after learning wake times from the
/// server's keywords). Their messages are hidden from the Snoozed folder
/// until [`sync_snoozes`] moves them back, and listed by the folder they go
/// back to meanwhile (#1840). One snoozed offline that the server never had
/// comes back on this device at once (#1874 QA), and one of an account with
/// no snooze replay gets a queued move back (#1918,
/// [`Store::take_due_snoozes`]). Sends `MessagesChanged` for each folder
/// whose list changed.
///
/// Returns every "back from snooze" notice the app hasn't acknowledged yet,
/// these included, for a notification (#1350): each comes back on every
/// call until [`ack_woken`], at most 3 times, while it still applies
/// (#1368), with the subject and sender its message had when it was
/// snoozed (#1386).
pub fn wake_due(
    store: &Store,
    now: i64,
    listener: &dyn EventListener,
) -> Result<Vec<Woken>, StoreError> {
    for account in store.list_accounts()? {
        learn_from_keywords(store, account.id)?;
    }
    // The rows are hidden and the notices filled in the same transaction
    // (#1368).
    let mut changed: Vec<FolderId> = Vec::new();
    for due in store.take_due_snoozes(now)? {
        // A snooze the server never had comes back here and now, in the
        // folder it never left (#1874 QA).
        for folder in [due.hidden_in, due.shown_in, due.back_in]
            .into_iter()
            .flatten()
        {
            if !changed.contains(&folder) {
                changed.push(folder);
            }
        }
    }
    for folder_id in changed {
        listener.on_event(CoreEvent::MessagesChanged { folder_id });
    }
    Ok(store
        .pending_snooze_notices(now)?
        .into_iter()
        .map(|notice| Woken {
            notice_id: notice.id,
            account_id: notice.account_id,
            message_id: notice.local_message_id,
            from: shown_sender(notice_sender(store, notice.sender, notice.local_message_id)),
            subject: notice.subject,
        })
        .collect())
}

/// `sender`, or `""` when it is an address with no organisation that shows
/// one by itself (#2672, [`crate::phishing::self_claim`]): `yourbank.example`
/// kept from `From: <yourbank.example>`, or read from the row, must not name
/// the notice. The store keeps such an address as it is (it can't run the
/// check). Only for an address: a name the row's address backs, such as
/// `Booking.com` for `noreply@booking.com` kept before #1466, stays
/// ([`notice_sender`], #2672 self-review).
fn no_self_claim(sender: String) -> String {
    if crate::phishing::self_claim(&sender).is_some() {
        String::new()
    } else {
        sender
    }
}

/// The sender as a notice shows it: one with an `@` shows each character
/// no address can hold as U+FFFD ([`mailcrane_mime::address_chars`], #2561
/// self-review), so the app's line cleaning, which drops them from a name,
/// can't show `ceo@compa<ESC>ny.example.com` as the clean
/// `ceo@company.example.com`. That covers an address with a quoted local
/// part holding a space (`"ceo office"@…`) too, and a name that reads as
/// an address, where a hidden character is as misleading. A name without
/// an `@` is left as it is.
fn shown_sender(sender: String) -> String {
    if sender.contains('@') {
        mailcrane_mime::address_chars(&sender)
    } else {
        sender
    }
}

/// The sender a "back from snooze" notice names: the one it kept, unless
/// that is a From name claiming another organisation than the message's
/// real address (`"security@yourbank.example" <x@attacker.example>`), which
/// gives way to the address, as in the list and new-mail notifications
/// (#1466, [`crate::phishing::display_name_warning`]).
///
/// The store already keeps the address for any name the check could fire
/// on (`kept_sender_sql` in `mailcrane-store`'s `repo/snooze.rs`), so this
/// only matters for a snooze kept before that: its address is read from the
/// message's row. With no row left, or if reading it fails, the kept sender
/// stays: a failed read mustn't fail the wake, which has already counted a
/// delivery for every notice (#1466 review).
///
/// A kept name that shows nothing ([`mailcrane_mime::line_shows_nothing`]:
/// `"\u{200b}"`, the Braille blank, a control, or visible text past 998
/// chars of padding) gives way to the address too,
/// or to `""` when there is no row to read it from, so the app names the
/// message by its subject alone rather than by a blank sender (#2625
/// review). Since #2649 the store keeps the address for such a name when
/// the snooze is saved, so this only matters for a snooze kept before.
///
/// When the row has no usable address (none, or one without an
/// organisation), a kept name holding an address or a domain is a claim
/// nothing backs (#2665, [`crate::phishing::unbacked_claim`]): it gives way
/// to the address, or to `""`, as in the rows. With no row this can't be
/// told from a kept address, so the kept sender stays, as above.
///
/// An address that shows another organisation by itself names nothing
/// ([`no_self_claim`], #2672): the row's address when it is named, or the
/// kept sender when it is that address. With no row the kept sender is
/// checked so too: since #1466 the store keeps the address for any name
/// with a dot, so a kept text that could claim a domain is an address.
fn notice_sender(store: &Store, kept: String, message: Option<MessageId>) -> String {
    let blank = mailcrane_mime::line_shows_nothing(&kept);
    let unbacked = |addr: &str| {
        crate::phishing::unbacked_claim(&kept, addr).is_some()
            || crate::phishing::unbacked_claim(&mailcrane_mime::strip_bidi(&kept), addr).is_some()
    };
    let kept_or_nothing = |kept: String| if blank { String::new() } else { kept };
    let header = match message.map(|id| store.get_message_header(id)) {
        Some(Ok(Some(header))) => header,
        Some(Err(e)) => {
            tracing::warn!(error = %e, "snooze notice: reading the message failed");
            return no_self_claim(kept_or_nothing(kept));
        }
        Some(Ok(None)) | None => return no_self_claim(kept_or_nothing(kept)),
    };
    let Some(addr) = header.details.from_addr.as_deref() else {
        return if unbacked("") {
            String::new()
        } else {
            no_self_claim(kept_or_nothing(kept))
        };
    };
    if blank {
        return no_self_claim(addr.to_owned());
    }
    // As the apps' rows check it (`mailcrane-ffi`'s `sender.rs`, #2584):
    // the kept text as stored and with bidi controls removed, against the
    // whole address with each hidden character a U+FFFD, so a mark or a
    // zero-width character in its domain makes it another organisation's
    // there too. Checking the kept text itself, not the row's name, keeps a
    // name with other blanks around it (SQL TRIM removes spaces only) from
    // slipping past.
    // The address as stored is what the notice names: [`shown_sender`]
    // shows its hidden characters as U+FFFD, where a stripped one would
    // show a clean look-alike (#2561 self-review).
    let marked = mailcrane_mime::address_chars(addr);
    let look_alike = |text: &str| crate::phishing::display_name_warning(text, &marked).is_some();
    if look_alike(&kept) || look_alike(&mailcrane_mime::strip_bidi(&kept)) || unbacked(&marked) {
        return no_self_claim(addr.to_owned());
    }
    // A name the address backs stays; the address itself is checked.
    if kept.trim() == addr.trim() {
        return no_self_claim(kept);
    }
    kept
}

/// Acknowledges "back from snooze" notices the app has posted, or decided
/// not to (#1350): [`wake_due`] doesn't return them again. Unknown ids are
/// ignored. Not capped: [`wake_due`] can return more than
/// [`crate::actions::MAX_BULK`] notices, and refusing their ids would leave
/// them unacknowledged for good (#1942).
pub fn ack_woken(store: &Store, notice_ids: &[i64]) -> Result<(), StoreError> {
    store.ack_snooze_notices(notice_ids).map(|_| ())
}

/// Refuses a list longer than [`crate::actions::MAX_BULK`], before any of it
/// is looked up (#1942).
fn too_many(len: usize) -> Result<(), SnoozeError> {
    if len > crate::actions::MAX_BULK {
        return Err(SnoozeError::TooMany);
    }
    Ok(())
}

/// The account's snoozes (`None`: every account's), soonest first.
pub fn list_snoozed(store: &Store, account: Option<AccountId>) -> Result<Vec<Snooze>, StoreError> {
    store.list_snoozes(account)
}

#[cfg(test)]
mod tests {
    use super::shown_sender;

    /// #2561 self-review: every sender with an `@` shows its hidden
    /// characters, an address with a quoted local part holding a space
    /// included; a name without one is left as it is.
    #[test]
    fn a_sender_with_an_at_sign_shows_its_hidden_characters() {
        for (sender, shown) in [
            (
                "ceo@compa\u{200b}ny.example.com",
                "ceo@compa\u{FFFD}ny.example.com",
            ),
            (
                "\"ceo office\"@compa\u{1b}ny.example.com",
                "\"ceo office\"@compa\u{FFFD}ny.example.com",
            ),
            ("x@atta\u{200e}cker.example", "x@atta\u{FFFD}cker.example"),
            ("Ann\u{200e} Lee", "Ann\u{200e} Lee"),
        ] {
            assert_eq!(shown_sender(sender.to_owned()), shown, "{sender:?}");
        }
    }
}
