//! Message actions for the apps (M1-14): read, unread, flag, unflag,
//! archive, delete and move. Applied locally at once; the queue is replayed
//! on the server by [`SyncEngine::replay_actions`] and before every folder
//! sync.

use crate::sync::{CoreEvent, ListenerAdapter, SyncEngine, SyncErrorKind, SyncFailure};
use mailcrane_core::actions::{self, Action, ActionError};
use mailcrane_core::events;
use mailcrane_store::ColourLabel;
use mailcrane_store::{AccountId, FolderId, MessageId, ThreadId};

/// What the user asked to do with a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum MessageAction {
    /// Mark as read.
    MarkRead,
    /// Mark as unread.
    MarkUnread,
    /// Flag (star).
    Flag,
    /// Remove the flag.
    Unflag,
    /// Move to the Archive folder.
    Archive,
    /// Move to Trash; delete for good if already in Trash or there is none.
    Delete,
    /// Move to another folder of the same account.
    Move {
        /// Row id of the destination folder.
        folder_id: i64,
    },
    /// Set (`on`) or clear a colour flag (#262). Separate from the star.
    ColourFlag { label: ColourFlag, on: bool },
}

/// A colour flag (#262): Thunderbird's tags, synced as the keywords
/// `$label1` to `$label5`. The names shown are the app's own (localised);
/// only the keyword is shared with other clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum ColourFlag {
    /// `$label1`, red.
    Important,
    /// `$label2`, orange.
    Work,
    /// `$label3`, green.
    Personal,
    /// `$label4`, blue.
    ToDo,
    /// `$label5`, purple.
    Later,
}

impl From<ColourFlag> for ColourLabel {
    fn from(flag: ColourFlag) -> Self {
        match flag {
            ColourFlag::Important => ColourLabel::Important,
            ColourFlag::Work => ColourLabel::Work,
            ColourFlag::Personal => ColourLabel::Personal,
            ColourFlag::ToDo => ColourLabel::ToDo,
            ColourFlag::Later => ColourLabel::Later,
        }
    }
}

impl From<ColourLabel> for ColourFlag {
    fn from(label: ColourLabel) -> Self {
        match label {
            ColourLabel::Important => ColourFlag::Important,
            ColourLabel::Work => ColourFlag::Work,
            ColourLabel::Personal => ColourFlag::Personal,
            ColourLabel::ToDo => ColourFlag::ToDo,
            ColourLabel::Later => ColourFlag::Later,
        }
    }
}

impl ColourFlag {
    /// The colour flags in any of `keywords_json` (stored keyword arrays),
    /// in Thunderbird's order, each once. Bounded and never failing.
    pub(crate) fn union_of(keywords_json: &[String]) -> Vec<ColourFlag> {
        // Each list read once (#904 review), then in Thunderbird's order.
        let mut found: Vec<ColourLabel> = keywords_json
            .iter()
            .flat_map(|k| mailcrane_core::flags::colour_flags(k))
            .collect();
        found.sort_unstable();
        found.dedup();
        found.into_iter().map(ColourFlag::from).collect()
    }

    /// The colour flags every message has, from `pairs`: each message's
    /// `keywords_json` then `local_keywords_json` (#944 review). Empty for
    /// no messages or an odd list.
    pub(crate) fn on_every(pairs: &[String]) -> Vec<ColourFlag> {
        if pairs.is_empty() || !pairs.len().is_multiple_of(2) {
            return Vec::new();
        }
        let mut all: Option<Vec<ColourFlag>> = None;
        for message in pairs.chunks(2) {
            let mine = Self::union_of(message);
            all = Some(match all {
                None => mine,
                Some(so_far) => so_far.into_iter().filter(|f| mine.contains(f)).collect(),
            });
        }
        all.unwrap_or_default()
    }
}

impl From<MessageAction> for Action {
    fn from(action: MessageAction) -> Self {
        match action {
            MessageAction::MarkRead => Action::MarkRead,
            MessageAction::MarkUnread => Action::MarkUnread,
            MessageAction::Flag => Action::Flag,
            MessageAction::Unflag => Action::Unflag,
            MessageAction::Archive => Action::Archive,
            MessageAction::Delete => Action::Delete,
            MessageAction::Move { folder_id } => Action::Move {
                to: FolderId(folder_id),
            },
            MessageAction::ColourFlag { label, on } => Action::ColourFlag {
                label: label.into(),
                on,
            },
        }
    }
}

/// Which action the server refused, in `CoreEvent::ActionFailed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ActionKind {
    /// Mark as read.
    MarkRead,
    /// Mark as unread.
    MarkUnread,
    /// Flag.
    Flag,
    /// Remove the flag.
    Unflag,
    /// Move, archive or move to Trash.
    Move,
    /// Delete for good.
    Delete,
    /// Set or clear a colour flag (#262).
    ColourFlag,
}

impl From<events::ActionKind> for ActionKind {
    fn from(kind: events::ActionKind) -> Self {
        match kind {
            events::ActionKind::MarkRead => Self::MarkRead,
            events::ActionKind::MarkUnread => Self::MarkUnread,
            events::ActionKind::Flag => Self::Flag,
            events::ActionKind::Unflag => Self::Unflag,
            events::ActionKind::Move => Self::Move,
            events::ActionKind::Delete => Self::Delete,
            events::ActionKind::ColourFlag => Self::ColourFlag,
        }
    }
}

/// An action could not be applied. Nothing was changed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum ActionFailure {
    /// The account has no Archive folder.
    #[error("the account has no Archive folder")]
    NoArchiveFolder,
    /// The messages are already in Archive, or Gmail's All Mail (#579).
    #[error("already archived")]
    AlreadyArchived,
    /// A message or the destination folder doesn't exist.
    #[error("not found")]
    NotFound,
    /// The messages are in different folders.
    #[error("the messages are in different folders")]
    MixedFolders,
    /// A move of messages from several accounts (M4-14).
    #[error("the messages are in different accounts")]
    MixedAccounts,
    /// More messages than one action takes.
    #[error("too many messages")]
    TooMany,
    /// The message is being woken (its move back has started on the
    /// server): a move or delete can be made once it lands, a few seconds
    /// later. Nothing was changed. Like [`crate::snooze::SnoozeFailure::Waking`].
    #[error("the message is being woken")]
    Waking,
    /// The local database failed.
    #[error("storage failure")]
    Storage,
}

impl From<ActionError> for ActionFailure {
    fn from(error: ActionError) -> Self {
        match error {
            ActionError::NoArchiveFolder => Self::NoArchiveFolder,
            ActionError::AlreadyArchived => Self::AlreadyArchived,
            // A virtual folder (#390) is no destination; the apps never offer one.
            ActionError::UnknownMessage
            | ActionError::UnknownFolder
            | ActionError::NotADestination => Self::NotFound,
            ActionError::MixedFolders => Self::MixedFolders,
            ActionError::MixedAccounts => Self::MixedAccounts,
            ActionError::TooMany => Self::TooMany,
            ActionError::Waking => Self::Waking,
            ActionError::Store(_) => Self::Storage,
        }
    }
}

/// What a multi-select action (M4-14) applies to: messages, plus
/// conversation rows of one folder's list, each standing for its visible
/// messages in that folder.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BulkSelection {
    /// Selected message rows, from any folder or account.
    pub message_ids: Vec<i64>,
    /// The folder whose conversation rows were selected (ignored when
    /// `thread_ids` is empty).
    pub folder_id: i64,
    /// Selected conversation rows of `folder_id`.
    pub thread_ids: Vec<i64>,
}

/// What [`SyncEngine::apply_bulk_action`] did.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BulkApplied {
    /// Accounts whose queues to replay with [`SyncEngine::replay_actions`].
    pub account_ids: Vec<i64>,
    /// The messages that changed; pass them to
    /// [`SyncEngine::undo_bulk_action`] for Undo.
    pub message_ids: Vec<i64>,
    /// Some messages were deleted for good (they were in Trash, or the
    /// account has none) rather than moved to Trash.
    pub deleted_for_good: bool,
    /// Messages left as they were because they're coming back from snooze
    /// right now (#544); the app says so. A selection that is all waking
    /// fails with `Waking` instead.
    #[uniffi(default = 0)]
    pub skipped_waking: u32,
}

/// What [`SyncEngine::undo_bulk_action`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct BulkUndo {
    /// Messages put back.
    pub undone: u32,
    /// Messages whose action had already reached the server.
    pub too_late: u32,
}

/// The messages a selection stands for: its message rows, plus each
/// conversation row's visible messages in the selection's folder. More than
/// [`actions::MAX_BULK`] of them, counted after the conversations are
/// expanded, are refused (#1942).
pub(crate) fn expand(
    store: &mailcrane_store::Store,
    selection: BulkSelection,
) -> Result<Vec<MessageId>, ActionFailure> {
    if selection
        .message_ids
        .len()
        .saturating_add(selection.thread_ids.len())
        > actions::MAX_BULK
    {
        return Err(ActionFailure::TooMany);
    }
    let mut ids: Vec<MessageId> = selection.message_ids.into_iter().map(MessageId).collect();
    for thread in selection.thread_ids {
        let in_folder = store
            .thread_message_ids_in_folder(FolderId(selection.folder_id), ThreadId(thread))
            .map_err(|_| ActionFailure::Storage)?;
        ids.extend(in_folder);
        // Conversations stand for many messages each: stop at the first one
        // that crosses the cap rather than collecting them all (#1942).
        if ids.len() > actions::MAX_BULK {
            return Err(ActionFailure::TooMany);
        }
    }
    Ok(ids)
}

/// Unix milliseconds, for the Undo hold (#644 review). A clock before 1970
/// counts as 0.
pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Unix seconds now. A clock before 1970 counts as 0; it only delays retries.
pub(crate) fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[uniffi::export]
impl SyncEngine {
    /// Applies `action` to messages in one folder: the change shows at once
    /// (a `MessagesChanged` event follows) and is queued for the server.
    /// Returns the account id whose queue to replay with
    /// [`SyncEngine::replay_actions`], or `None` if nothing needed to change.
    /// Doesn't wait for a running sync.
    ///
    /// More than `MAX_BULK` (10,000) ids are refused with `TooMany` before
    /// any is looked up (#1942).
    pub fn apply_action(
        &self,
        message_ids: Vec<i64>,
        action: MessageAction,
    ) -> Result<Option<i64>, ActionFailure> {
        let store = self.open_store().map_err(|_| ActionFailure::Storage)?;
        let ids: Vec<MessageId> = message_ids.into_iter().map(MessageId).collect();
        let listener = ListenerAdapter(self.listener.clone());
        let applied = actions::apply_action(&store, &ids, action.into(), self.now(), &listener)?;
        Ok(applied.filter(|a| a.queued).map(|a| a.account.0))
    }

    /// [`SyncEngine::apply_action`] for an action offered with Undo (a
    /// swipe): queued, but no replay sends it for the Undo window (5 s, held
    /// 6 s because the queue keeps whole seconds), whichever path replays
    /// meanwhile: the live session, a refresh, a send (#640). Replay it with
    /// [`SyncEngine::replay_actions`] after the window.
    ///
    /// More than `MAX_BULK` (10,000) ids are refused with `TooMany` before
    /// any is looked up (#1942).
    pub fn apply_undoable_action(
        &self,
        message_ids: Vec<i64>,
        action: MessageAction,
    ) -> Result<Option<i64>, ActionFailure> {
        let store = self.open_store().map_err(|_| ActionFailure::Storage)?;
        let ids: Vec<MessageId> = message_ids.into_iter().map(MessageId).collect();
        let listener = ListenerAdapter(self.listener.clone());
        let applied = actions::apply_undoable_action(
            &store,
            &ids,
            action.into(),
            self.now(),
            actions::undo_due(self.now_ms()),
            &listener,
        )?;
        Ok(applied.filter(|a| a.queued).map(|a| a.account.0))
    }

    /// [`SyncEngine::apply_bulk_action`] offered with Undo, held in the queue
    /// for the Undo window as [`SyncEngine::apply_undoable_action`] (#640).
    pub fn apply_undoable_bulk_action(
        &self,
        selection: BulkSelection,
        action: MessageAction,
    ) -> Result<BulkApplied, ActionFailure> {
        let store = self.open_store().map_err(|_| ActionFailure::Storage)?;
        let ids = expand(&store, selection)?;
        let listener = ListenerAdapter(self.listener.clone());
        let applied = actions::apply_undoable_bulk_action(
            &store,
            &ids,
            action.into(),
            self.now(),
            actions::undo_due(self.now_ms()),
            &listener,
        )?;
        Ok(BulkApplied {
            account_ids: applied.accounts.into_iter().map(|a| a.0).collect(),
            message_ids: applied.messages.into_iter().map(|m| m.0).collect(),
            deleted_for_good: applied.deleted_for_good,
            skipped_waking: u32::try_from(applied.skipped_waking.len()).unwrap_or(u32::MAX),
        })
    }

    /// When the account's next queued action may be sent, in Unix seconds:
    /// an action still in its Undo window, or one backing off. `None` with
    /// nothing queued. The app schedules a replay for it, so a held action
    /// is sent when its window ends, also after a restart (#644 review).
    pub fn next_action_due(&self, account_id: i64) -> Result<Option<i64>, ActionFailure> {
        let store = self.open_store().map_err(|_| ActionFailure::Storage)?;
        store
            .next_action_due(AccountId(account_id))
            .map_err(|_| ActionFailure::Storage)
    }

    /// Multi-select (M4-14): applies `action` to everything in `selection`,
    /// across folders and accounts, one queued op per folder. A move or
    /// delete leaves out messages coming back from snooze and counts them in
    /// `skipped_waking` (#544); everything else is all or nothing, and a
    /// selection that is all waking fails with `Waking`. Delete moves to each account's Trash, or deletes for good in
    /// Trash or without one. A move needs messages of one account
    /// (`MixedAccounts` otherwise). Doesn't wait for a running sync.
    ///
    /// More than `MAX_BULK` (10,000) ids are refused with `TooMany` before
    /// any is looked up (#1942).
    pub fn apply_bulk_action(
        &self,
        selection: BulkSelection,
        action: MessageAction,
    ) -> Result<BulkApplied, ActionFailure> {
        let store = self.open_store().map_err(|_| ActionFailure::Storage)?;
        let ids = expand(&store, selection)?;
        let listener = ListenerAdapter(self.listener.clone());
        let applied =
            actions::apply_bulk_action(&store, &ids, action.into(), self.now(), &listener)?;
        Ok(BulkApplied {
            account_ids: applied.accounts.into_iter().map(|a| a.0).collect(),
            message_ids: applied.messages.into_iter().map(|m| m.0).collect(),
            deleted_for_good: applied.deleted_for_good,
            skipped_waking: u32::try_from(applied.skipped_waking.len()).unwrap_or(u32::MAX),
        })
    }

    /// How many messages in `selection` a Delete would delete for good
    /// (already in Trash, or in an account without one), so the app can
    /// ask first. Changes nothing.
    ///
    /// More than `MAX_BULK` (10,000) ids are refused with `TooMany` before
    /// any is looked up (#1942).
    pub fn count_deleted_for_good(&self, selection: BulkSelection) -> Result<u32, ActionFailure> {
        let store = self.open_store().map_err(|_| ActionFailure::Storage)?;
        let ids = expand(&store, selection)?;
        Ok(actions::count_deleted_for_good(&store, &ids)?)
    }

    /// Undo for [`SyncEngine::apply_bulk_action`]: puts back every one of
    /// `message_ids` whose action hasn't reached the server yet.
    ///
    /// More than `MAX_BULK` (10,000) ids are refused with `TooMany` before
    /// any is looked up (#1942).
    pub fn undo_bulk_action(&self, message_ids: Vec<i64>) -> Result<BulkUndo, ActionFailure> {
        let store = self.open_store().map_err(|_| ActionFailure::Storage)?;
        let ids: Vec<MessageId> = message_ids.into_iter().map(MessageId).collect();
        let listener = ListenerAdapter(self.listener.clone());
        let undo = actions::undo_bulk(&store, &ids, &listener)?;
        Ok(BulkUndo {
            undone: undo.undone,
            too_late: undo.too_late,
        })
    }

    /// Accounts whose server keeps colour flags on this device only, and
    /// whose notice the app hasn't shown yet (#262): `ColourFlagsLocalOnly`
    /// says so as it happens, but a replay in the background has no screen.
    pub fn pending_colour_notices(&self) -> Result<Vec<i64>, ActionFailure> {
        let store = self.open_store().map_err(|_| ActionFailure::Storage)?;
        Ok(store
            .pending_colour_notices()
            .map_err(|_| ActionFailure::Storage)?
            .into_iter()
            .map(|a| a.0)
            .collect())
    }

    /// The app showed `account_id`'s "colours are kept on this device"
    /// notice: it isn't shown again.
    pub fn colour_notice_shown(&self, account_id: i64) -> Result<(), ActionFailure> {
        let store = self.open_store().map_err(|_| ActionFailure::Storage)?;
        store
            .colour_notice_shown(AccountId(account_id))
            .map_err(|_| ActionFailure::Storage)
    }

    /// Undoes the newest action on `message_id` if it hasn't reached the
    /// server yet (the snackbar's Undo). Returns false if it's too late.
    pub fn undo_action(&self, message_id: i64) -> Result<bool, ActionFailure> {
        let store = self.open_store().map_err(|_| ActionFailure::Storage)?;
        let listener = ListenerAdapter(self.listener.clone());
        Ok(actions::undo(&store, MessageId(message_id), &listener)?)
    }

    /// Carries the account's queued actions out on the server, oldest
    /// first, then uploads its changed drafts and copies of sent messages
    /// for the Sent folder, and carries out snoozes. Ones that fail for now are
    /// retried later with back-off (5 s up to 10 minutes, on the next call or
    /// sync after that); actions the server refuses for good are undone, with
    /// an `ActionFailed` event. Returns how many actions and drafts are still
    /// waiting (drafts of an account without a Drafts folder don't count:
    /// waiting won't help them). Blocking; waits for a running sync.
    pub fn replay_actions(&self, account_id: i64) -> Result<u32, SyncFailure> {
        let account = AccountId(account_id);
        let storage = |_| crate::sync::failed(events::SyncErrorKind::Storage);
        // A local-only account (#289) has no server: its actions are already
        // done locally, so they are confirmed here instead of replayed.
        if self.is_local(account)? {
            // Only the ops that are due: one still in its Undo window stays
            // queued, so Undo works in a local account too (#644 review).
            let store = self.open_store()?;
            let at = self.now();
            let listener = ListenerAdapter(self.listener.clone());
            let mut held = 0u32;
            for op in store.pending_ops(account).map_err(storage)? {
                if op.next_attempt_at > at {
                    held = held.saturating_add(1);
                    continue;
                }
                // A move's rows go to its destination: completing it as a
                // server move would delete them, and with them the message
                // (#1456).
                if store.complete_local_move(op.id).map_err(storage)? {
                    if let Some(dest) = op.dest_folder_id {
                        events::EventListener::on_event(
                            &listener,
                            events::CoreEvent::MessagesChanged { folder_id: dest },
                        );
                    }
                    continue;
                }
                store.complete_op(op.id, true).map_err(storage)?;
            }
            return Ok(held);
        }
        // Nothing this replay can carry out now (#1828): no session opens.
        // Work waiting for the user to sign in again fails as the login
        // would have, so a caller retries it after the sign-in; no work, or
        // only work its account kind has no replay for (a JMAP draft or
        // snooze), is nothing left.
        {
            let store = self.open_store()?;
            if !store.has_server_work(account).map_err(storage)? {
                if store
                    .server_work_waits_for_sign_in(account)
                    .map_err(storage)?
                {
                    return Err(crate::sync::failed(events::SyncErrorKind::SignInAgain));
                }
                return Ok(0);
            }
        }
        // On the engine's clock (#1389), read as each step starts.
        let clock = self.clock();
        // The folder sync after a snooze move uses the engine's settings (#1387).
        let config = self.config;
        // JMAP accounts (M3-04): actions only. Drafts stay on this device and
        // snoozes are local until JMAP gets its own way to share them. The
        // folders moves went to are synced after (#1448).
        if let Some(r) = self.run_jmap(account, |s| {
            Box::pin(async move {
                let replayed = s.replay_actions(clock.now()).await?;
                s.sync_moved_into().await?;
                // Mail a sync stored here waits on the block list (#3017)
                // before it can notify, as after a folder sync.
                s.run_block_list(clock.now()).await;
                Ok(replayed.remaining)
            })
        }) {
            return r.map(|n| u32::try_from(n).unwrap_or(u32::MAX));
        }
        let remaining = self.with_session(account, |store, session, listener| {
            Box::pin(async move {
                let replayed =
                    actions::replay(store, session, listener, account, clock.now()).await?;
                let uploaded =
                    mailcrane_core::drafts::upload_drafts(store, session, account, clock.now())
                        .await?;
                let drafts_left = if uploaded.no_drafts_folder {
                    0
                } else {
                    uploaded.remaining
                };
                // Syncs Sent after a copy is saved, so an open Sent list is
                // told (#1417). Boxed, as the folder sync's future is large.
                // A copy appended whose record failed is marked saved next
                // time, not appended again (#1996).
                let appended = crate::outbox::Appended {
                    scope: store.cache_scope(),
                };
                let copies = Box::pin(mailcrane_core::outbox::save_sent_copies_remembering(
                    store,
                    session,
                    listener,
                    account,
                    clock.now(),
                    config,
                    &appended,
                ))
                .await?;
                // Boxed: the snooze sync's future is large (#459 review).
                let snoozes = Box::pin(mailcrane_core::snooze::sync_snoozes(
                    store,
                    session,
                    listener,
                    account,
                    clock.now(),
                    config,
                ))
                .await?;
                // The folders moves went to, so their counts, lists and
                // search have the moved messages (#1448, #1456); one the
                // snooze sync just synced isn't synced again.
                Box::pin(actions::sync_moved_into(
                    store,
                    session,
                    listener,
                    account,
                    config,
                    &snoozes.synced,
                ))
                .await?;
                Ok(replayed
                    .remaining
                    .saturating_add(drafts_left)
                    .saturating_add(copies.remaining)
                    .saturating_add(snoozes.remaining))
            })
        })?;
        Ok(u32::try_from(remaining).unwrap_or(u32::MAX))
    }
}

impl From<events::CoreEvent> for CoreEvent {
    fn from(event: events::CoreEvent) -> Self {
        match event {
            events::CoreEvent::FolderChanged { folder_id } => Self::FolderChanged {
                folder_id: folder_id.0,
            },
            events::CoreEvent::MessagesChanged { folder_id } => Self::MessagesChanged {
                folder_id: folder_id.0,
            },
            events::CoreEvent::SyncError { account_id, kind } => Self::SyncError {
                account_id: account_id.0,
                kind: kind.into(),
            },
            events::CoreEvent::ActionFailed {
                account_id,
                action,
                message_ids,
                reason,
            } => Self::ActionFailed {
                account_id: account_id.0,
                action: action.into(),
                message_ids: message_ids.into_iter().map(|m| m.0).collect(),
                reason: SyncErrorKind::from(reason),
            },
            events::CoreEvent::ColourFlagsLocalOnly { account_id } => Self::ColourFlagsLocalOnly {
                account_id: account_id.0,
            },
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod colour_tests {
    use super::ColourFlag;

    #[test]
    fn on_every_is_the_colours_each_message_has_on_the_server_or_here() {
        // #944 review: message 1 has Work on the server and Later here;
        // message 2 has Work here only.
        let pairs = [
            r#"["$label2"]"#.to_owned(),
            r#"["$label5"]"#.to_owned(),
            "[]".to_owned(),
            r#"["$label2"]"#.to_owned(),
        ];
        assert_eq!(ColourFlag::on_every(&pairs), [ColourFlag::Work]);
        assert!(ColourFlag::on_every(&[]).is_empty());
        assert!(ColourFlag::on_every(&pairs[..3]).is_empty(), "odd list");
    }
}
