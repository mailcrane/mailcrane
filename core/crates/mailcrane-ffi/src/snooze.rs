//! Snooze for the apps (M4-06). Snoozing and unsnoozing change the store at
//! once; the server moves happen in [`SyncEngine::replay_actions`] and before
//! every folder sync. Call [`SyncEngine::wake_due_snoozes`] when the app
//! opens, on a timer while it is open, and in background sync, then post a
//! notification for what it returns and call `replay_actions` for each
//! account.

use crate::actions::now;
use crate::sync::{ListenerAdapter, SyncEngine};
use mailcrane_core::actions::MAX_BULK;
use mailcrane_core::snooze::{self, SnoozeError};
use mailcrane_store::{MessageId, Snooze, SnoozeState};

/// Why snoozing failed. Nothing was changed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum SnoozeFailure {
    /// A message doesn't exist.
    #[error("not found")]
    NotFound,
    /// A message has no Message-ID header, so it can't be found again after
    /// moving it.
    #[error("the message has no Message-ID")]
    NoMessageId,
    /// A message is coming back from snooze right now: try again in a
    /// moment, once it has landed (#431). Nothing was changed.
    #[error("the message is being woken")]
    Waking,
    /// More than `MAX_BULK` (10 000) ids in one call (#1942). Nothing was
    /// changed.
    #[error("too many messages")]
    TooMany,
    /// The local database failed.
    #[error("storage failure")]
    Storage,
}

impl From<SnoozeError> for SnoozeFailure {
    fn from(error: SnoozeError) -> Self {
        match error {
            SnoozeError::UnknownMessage => Self::NotFound,
            SnoozeError::NoMessageId => Self::NoMessageId,
            SnoozeError::Waking => Self::Waking,
            SnoozeError::TooMany => Self::TooMany,
            SnoozeError::Store(_) => Self::Storage,
        }
    }
}

/// A message's snooze, for the message view.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SnoozeInfo {
    /// Wake time, unix seconds UTC.
    pub wake_at: i64,
    /// The wake time is known to this device only: the server can't store
    /// it, so other installs won't wake it.
    pub device_only: bool,
    /// It is being moved back on the server right now (a wake past its
    /// first step): it can't be snoozed again until it lands (#431). Not
    /// set for a wake that hasn't started or is waiting to retry.
    pub waking: bool,
    /// While waking, this copy is one the wake moves (the one in Snoozed,
    /// its original folder or the Inbox): move, archive and delete of it are
    /// refused until it lands (#504). Other copies, such as Gmail's All Mail,
    /// can still be moved.
    #[uniffi(default = false)]
    pub copy_locked: bool,
}

impl From<&Snooze> for SnoozeInfo {
    fn from(s: &Snooze) -> Self {
        Self {
            wake_at: s.wake_at,
            device_only: s.device_only(),
            waking: s.state == SnoozeState::ToWake && s.step > 0,
            copy_locked: false,
        }
    }
}

/// A message that woke, for a notification.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct WokenMessage {
    /// Its account (replay that account's queue next).
    pub account_id: i64,
    /// The message's current row; `None` if none is known (#1368).
    pub message_id: Option<i64>,
    /// Subject (may be empty).
    pub subject: String,
    /// Sender name or address (may be empty).
    pub from: String,
    /// Pass to [`SyncEngine::ack_woken_snoozes`] once the notification is
    /// posted, or deliberately not posted (#1350).
    pub notice_id: i64,
}

#[uniffi::export]
impl SyncEngine {
    /// Snoozes messages until `wake_at` (unix seconds UTC). They leave their
    /// folder at once (a `MessagesChanged` event follows); then call
    /// `replay_actions` for the account. A message already in the Snoozed
    /// folder gets the new wake time. Returns the accounts to replay. More
    /// than `MAX_BULK` (10,000) ids are refused with `TooMany` (#1942).
    pub fn snooze_messages(
        &self,
        message_ids: Vec<i64>,
        wake_at: i64,
    ) -> Result<Vec<i64>, SnoozeFailure> {
        let store = self.open_store().map_err(|_| SnoozeFailure::Storage)?;
        let ids: Vec<MessageId> = message_ids.into_iter().map(MessageId).collect();
        let listener = ListenerAdapter(self.listener.clone());
        let accounts = snooze::snooze(&store, &ids, wake_at, &listener)?;
        Ok(accounts.into_iter().map(|a| a.0).collect())
    }

    /// Brings snoozed messages back now, without marking them unread.
    /// Returns the accounts to replay (empty if none was snoozed). More than
    /// `MAX_BULK` ids are refused with `TooMany` (#1942).
    pub fn unsnooze_messages(&self, message_ids: Vec<i64>) -> Result<Vec<i64>, SnoozeFailure> {
        let store = self.open_store().map_err(|_| SnoozeFailure::Storage)?;
        let ids: Vec<MessageId> = message_ids.into_iter().map(MessageId).collect();
        let listener = ListenerAdapter(self.listener.clone());
        let accounts = snooze::unsnooze(&store, &ids, now(), &listener)?;
        Ok(accounts.into_iter().map(|a| a.0).collect())
    }

    /// Wakes every snooze that is due (including ones made on other
    /// installs, learnt from the server) and returns every "back from
    /// snooze" notice not acknowledged yet, these included, for a
    /// notification (#1350). Each is returned again until
    /// [`Self::ack_woken_snoozes`], at most 3 times.
    pub fn wake_due_snoozes(&self) -> Result<Vec<WokenMessage>, SnoozeFailure> {
        let store = self.open_store().map_err(|_| SnoozeFailure::Storage)?;
        let listener = ListenerAdapter(self.listener.clone());
        let woken =
            snooze::wake_due(&store, now(), &listener).map_err(|_| SnoozeFailure::Storage)?;
        Ok(woken
            .into_iter()
            .map(|w| WokenMessage {
                account_id: w.account_id.0,
                message_id: w.message_id.map(|m| m.0),
                subject: crate::messages::display_line(&w.subject),
                // A name whose line shows nothing (its text cut off past
                // invisible padding) is `""`: the notice names the subject
                // alone (#2625 review).
                from: crate::sender::name_line(&w.from),
                notice_id: w.notice_id,
            })
            .collect())
    }

    /// Acknowledges "back from snooze" notices ([`WokenMessage::notice_id`])
    /// once they are posted, or deliberately not posted (#1350):
    /// [`Self::wake_due_snoozes`] doesn't return them again. Unknown ids
    /// are ignored. Only the first [`MAX_BULK`] ids are acknowledged, in one
    /// write transaction, so no list holds the database's one writer for
    /// long; the notices past it are returned again by the next wake, and the
    /// app acknowledges them then (#2843).
    pub fn ack_woken_snoozes(&self, notice_ids: Vec<i64>) -> Result<(), SnoozeFailure> {
        let store = self.open_store().map_err(|_| SnoozeFailure::Storage)?;
        let cut = notice_ids.len().min(MAX_BULK);
        snooze::ack_woken(&store, &notice_ids[..cut]).map_err(|_| SnoozeFailure::Storage)
    }

    /// The snooze of a message, if it has one.
    pub fn snooze_info(&self, message_id: i64) -> Result<Option<SnoozeInfo>, SnoozeFailure> {
        let store = self.open_store().map_err(|_| SnoozeFailure::Storage)?;
        let storage = |_| SnoozeFailure::Storage;
        let Some(header) = store
            .get_message_header(MessageId(message_id))
            .map_err(storage)?
        else {
            return Err(SnoozeFailure::NotFound);
        };
        let Some(mid) = header.details.message_id_header else {
            return Ok(None);
        };
        let Some(folder) = store
            .get_folder(header.details.folder_id)
            .map_err(storage)?
        else {
            return Err(SnoozeFailure::NotFound);
        };
        let snooze = store
            .get_snooze(folder.details.account_id, &mid)
            .map_err(storage)?;
        let Some(snooze) = snooze else {
            return Ok(None);
        };
        let mut info = SnoozeInfo::from(&snooze);
        info.copy_locked = info.waking
            && store
                .is_waking_copy(MessageId(message_id), folder.details.account_id)
                .map_err(storage)?;
        Ok(Some(info))
    }

    /// The earliest wake time of any snooze still waiting, for scheduling
    /// the next check (unix seconds UTC), or `None`. A time already past is
    /// only returned for a snooze [`Self::wake_due_snoozes`] would wake now
    /// (#1874 QA, `Store::next_snooze_wake`), so a wake never finds the next
    /// one due again at once.
    pub fn next_snooze_wake(&self) -> Result<Option<i64>, SnoozeFailure> {
        let store = self.open_store().map_err(|_| SnoozeFailure::Storage)?;
        store
            .next_snooze_wake(now())
            .map_err(|_| SnoozeFailure::Storage)
    }

    /// The accounts with work left for the server, in id order: those
    /// `replay_actions` would find something to do for, such as a queued
    /// action or a woken snooze whose move back isn't done (#1470). The
    /// app's background retry replays each of them.
    pub fn accounts_with_server_work(&self) -> Result<Vec<i64>, SnoozeFailure> {
        let store = self.open_store().map_err(|_| SnoozeFailure::Storage)?;
        Ok(store
            .accounts_with_server_work()
            .map_err(|_| SnoozeFailure::Storage)?
            .into_iter()
            .map(|a| a.0)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::{CoreEvent, CoreEventListener};
    use mailcrane_store::{Flags, NewAccount, NewFolder, NewMessageHeader, Security, Store};

    struct Quiet;
    impl CoreEventListener for Quiet {
        fn on_event(&self, _event: CoreEvent) {}
    }

    fn setup(message_id: Option<&str>) -> (tempfile::TempDir, std::sync::Arc<SyncEngine>, i64) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("m.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = store
            .insert_account(&NewAccount {
                display_name: "Alice".into(),
                email: "alice@example.org".into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 587,
                smtp_security: Security::Starttls,
                username: "alice@example.org".into(),
            })
            .expect("account");
        let folder = store
            .upsert_folder(&NewFolder {
                account_id: account,
                remote_name: "INBOX".into(),
                display_name: "Inbox".into(),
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
        let id = store
            .upsert_message_header(&NewMessageHeader {
                folder_id: folder,
                uid: 1,
                message_id_header: message_id.map(Into::into),
                in_reply_to: None,
                references_json: "[]".into(),
                thread_id: None,
                subject: "Lunch".into(),
                from_name: Some("Ana".into()),
                from_addr: Some("ana@example.org".into()),
                to_json: "[]".into(),
                cc_json: "[]".into(),
                date: 1_000,
                internal_date: 1_000,
                size: 100,
                flags: Flags::default(),
                keywords_json: "[]".into(),
                has_attachments: false,
                snippet: "Hello".into(),
                attachment_names: None,
            })
            .expect("message");
        let engine = SyncEngine::new(path, std::sync::Arc::new(Quiet));
        (dir, engine, id.0)
    }

    #[test]
    fn snooze_and_unsnooze_through_the_engine() {
        let (_dir, engine, id) = setup(Some("lunch@example.net"));
        assert_eq!(engine.snooze_info(id), Ok(None));
        assert_eq!(engine.next_snooze_wake(), Ok(None));
        let wake = 4_000_000_000;
        assert_eq!(
            engine.snooze_messages(vec![id], wake).map(|a| a.len()),
            Ok(1)
        );
        assert_eq!(
            engine.snooze_info(id),
            Ok(Some(SnoozeInfo {
                wake_at: wake,
                device_only: false,
                waking: false,
                copy_locked: false,
            }))
        );
        assert_eq!(engine.next_snooze_wake(), Ok(Some(wake)));
        // Not on the server yet, so nothing can wake.
        assert_eq!(engine.wake_due_snoozes(), Ok(Vec::new()));
        assert_eq!(engine.unsnooze_messages(vec![id]).map(|a| a.len()), Ok(1));
        assert_eq!(engine.snooze_info(id), Ok(None));
        assert_eq!(engine.unsnooze_messages(vec![id]), Ok(Vec::new()));
    }

    /// #1874 QA: snoozed offline and still unconfirmed at its wake time (the
    /// Fixtures account never connects). On the PR's head the wake took
    /// nothing and `next_snooze_wake` kept returning the past time, so the
    /// background job rescheduled itself at once, for ever. Now it comes back
    /// on this device, and nothing is due after the wake.
    #[test]
    fn an_overdue_unconfirmed_snooze_wakes_and_is_never_due_again() {
        let (_dir, engine, id) = setup(Some("lunch@example.net"));
        let wake = now() - 60;
        assert_eq!(
            engine.snooze_messages(vec![id], wake).map(|a| a.len()),
            Ok(1)
        );
        assert_eq!(engine.next_snooze_wake(), Ok(Some(wake)), "due");
        let woken = engine.wake_due_snoozes().expect("wake");
        assert_eq!(woken.len(), 1, "it comes back");
        assert_eq!(woken[0].message_id, Some(id));
        assert_eq!(engine.snooze_info(id), Ok(None));
        assert_eq!(engine.next_snooze_wake(), Ok(None), "nothing due again");
    }

    #[test]
    fn woken_notices_come_back_until_acknowledged() {
        let (dir, engine, _id) = setup(Some("lunch@example.net"));
        let store = Store::open(dir.path().join("m.db")).expect("store");
        let account = store.list_accounts().expect("accounts")[0].id;
        let snooze = store
            .snooze_message(&mailcrane_store::NewSnooze {
                account_id: account,
                message_id_header: "lunch@example.net".into(),
                original_folder_id: None,
                hide_message: None,
                snapshot_from: None,
                wake_at: 1_000,
            })
            .expect("snooze")
            .expect("not waking");
        store.finish_snooze(snooze, true).expect("on the server");
        let woken = engine.wake_due_snoozes().expect("wake");
        assert_eq!(woken.len(), 1);
        assert_eq!(woken[0].account_id, account.0);
        // Not acknowledged: returned again with the same notice id.
        assert_eq!(engine.wake_due_snoozes().as_ref(), Ok(&woken));
        assert_eq!(
            engine.ack_woken_snoozes(vec![woken[0].notice_id, 99_999]),
            Ok(())
        );
        assert_eq!(engine.wake_due_snoozes(), Ok(Vec::new()));
    }

    /// #2843: only the first `MAX_BULK` ids of a longer list are acknowledged;
    /// the notice past the cap is delivered again. Padding ids are unknown, so
    /// they fill the list without a notice.
    #[test]
    fn ack_woken_snoozes_acknowledges_only_the_first_max_bulk() {
        let (dir, engine, _id) = setup(Some("lunch@example.net"));
        let store = Store::open(dir.path().join("m.db")).expect("store");
        let account = store.list_accounts().expect("accounts")[0].id;
        for header in ["a@example.net", "b@example.net", "c@example.net"] {
            let snooze = store
                .snooze_message(&mailcrane_store::NewSnooze {
                    account_id: account,
                    message_id_header: header.into(),
                    original_folder_id: None,
                    hide_message: None,
                    snapshot_from: None,
                    wake_at: 1_000,
                })
                .expect("snooze")
                .expect("not waking");
            store.finish_snooze(snooze, true).expect("on the server");
        }
        let notice_ids = |engine: &SyncEngine| {
            let mut ids: Vec<i64> = engine
                .wake_due_snoozes()
                .expect("wake")
                .iter()
                .map(|w| w.notice_id)
                .collect();
            ids.sort_unstable();
            ids
        };
        let all = notice_ids(&engine);
        assert_eq!(all.len(), 3, "{all:?}");
        let (first, second, third) = (all[0], all[1], all[2]);

        // MAX_BULK + 1 ids: `first` is inside the cap, `second` is the one past
        // it.
        let mut ids = vec![first];
        ids.extend(std::iter::repeat_n(-1, MAX_BULK - 1));
        ids.push(second);
        assert_eq!(ids.len(), MAX_BULK + 1);
        assert_eq!(engine.ack_woken_snoozes(ids), Ok(()));
        // Empty: fine. The cut-off notice and the untouched one come again.
        assert_eq!(engine.ack_woken_snoozes(Vec::new()), Ok(()));
        assert_eq!(notice_ids(&engine), vec![second, third]);
    }

    /// #1470: the background retry replays every account with server work,
    /// not only the ones its own wake returned.
    #[test]
    fn accounts_with_server_work_are_the_woken_and_the_queued() {
        let (dir, engine, _id) = setup(Some("lunch@example.net"));
        assert_eq!(engine.accounts_with_server_work(), Ok(Vec::new()));
        let path = dir.path().join("m.db");
        let store = Store::open(&path).expect("store");
        let new_account = |name: &str| {
            store
                .insert_account(&NewAccount {
                    display_name: name.into(),
                    email: format!("{name}@example.org"),
                    imap_host: "imap.example.org".into(),
                    imap_port: 993,
                    imap_security: Security::Tls,
                    smtp_host: "smtp.example.org".into(),
                    smtp_port: 587,
                    smtp_security: Security::Starttls,
                    username: format!("{name}@example.org"),
                })
                .expect("account")
        };
        let snooze = |account: mailcrane_store::AccountId, wake_at: i64| {
            let id = store
                .snooze_message(&mailcrane_store::NewSnooze {
                    account_id: account,
                    message_id_header: "lunch@example.net".into(),
                    original_folder_id: None,
                    hide_message: None,
                    snapshot_from: None,
                    wake_at,
                })
                .expect("snooze")
                .expect("not waking");
            store.finish_snooze(id, true).expect("on the server");
        };
        let woken = store.list_accounts().expect("accounts")[0].id;
        let queued = new_account("bob");
        let waiting = new_account("carol");
        // Woken, its move back not done yet, and no queued action.
        snooze(woken, 1_000);
        // Still waiting until far in the future: nothing for the server.
        snooze(waiting, 4_000_000_000);
        store.take_due_snoozes(2_000).expect("take");
        let db = rusqlite::Connection::open(&path).expect("db");
        let queue = |account: mailcrane_store::AccountId| {
            db.execute(
                "INSERT INTO folders (account_id, remote_name, display_name) \
                 VALUES (?1, 'Q' || ?1, 'Q')",
                [account.0],
            )
            .expect("folder");
            db.execute(
                "INSERT INTO pending_ops (account_id, kind, folder_id, next_attempt_at, created_at) \
                 VALUES (?1, 'flag', last_insert_rowid(), 0, 0)",
                [account.0],
            )
            .expect("op");
        };
        queue(queued);
        assert_eq!(
            engine.accounts_with_server_work(),
            Ok(vec![woken.0, queued.0])
        );
        // An account with both is listed once.
        queue(woken);
        assert_eq!(
            engine.accounts_with_server_work(),
            Ok(vec![woken.0, queued.0])
        );
        // Everything else `replay_actions` counts as left lists the account
        // too (#1470 review): a snooze still to be carried out, a Sent copy
        // to save, a changed draft, a folder a move went to that owes its
        // sync.
        let to_snooze = new_account("dave");
        store
            .snooze_message(&mailcrane_store::NewSnooze {
                account_id: to_snooze,
                message_id_header: "lunch@example.net".into(),
                original_folder_id: None,
                hide_message: None,
                snapshot_from: None,
                wake_at: 4_000_000_000,
            })
            .expect("snooze")
            .expect("not waking");
        let copy = new_account("erin");
        db.execute(
            "INSERT INTO outbox (account_id, raw, envelope_from, envelope_to, \
             message_id_header, state, sent_copy, next_attempt_at, created_at) \
             VALUES (?1, x'00', 'a', 'b', 'copy@example.net', 'sent', 'pending', 0, 0)",
            [copy.0],
        )
        .expect("outbox");
        let draft = new_account("frank");
        db.execute(
            "INSERT INTO drafts (account_id, message_id_header, dirty, updated_at) \
             VALUES (?1, 'draft@example.net', 1, 0)",
            [draft.0],
        )
        .expect("draft");
        let moved = new_account("grace");
        db.execute(
            "INSERT INTO folders (account_id, remote_name, display_name) \
             VALUES (?1, 'Moved', 'Moved')",
            [moved.0],
        )
        .expect("folder");
        db.execute(
            "INSERT INTO moved_into_unsynced (folder_id) VALUES (last_insert_rowid())",
            [],
        )
        .expect("moved into");
        assert_eq!(
            engine.accounts_with_server_work(),
            Ok(vec![
                woken.0,
                queued.0,
                to_snooze.0,
                copy.0,
                draft.0,
                moved.0
            ])
        );
        // A clean draft and a Sent copy already saved are nothing to do.
        db.execute("UPDATE drafts SET dirty = 0", [])
            .expect("clean");
        db.execute("UPDATE outbox SET sent_copy = 'saved'", [])
            .expect("saved");
        assert_eq!(
            engine.accounts_with_server_work(),
            Ok(vec![woken.0, queued.0, to_snooze.0, moved.0])
        );
    }

    /// #1828: an account is listed only for work its replay can carry out
    /// now. A JMAP replay does actions and synced moves only, a local-only
    /// account's replay completes its actions on the device, and a signed-out
    /// account's login isn't tried. Every expected list is written out here
    /// from those rules, never read back from the query.
    #[test]
    fn accounts_with_server_work_are_those_their_replay_can_serve() {
        use mailcrane_store::{SignInMethod, SignInScope};
        let (dir, engine, _id) = setup(Some("lunch@example.net"));
        let path = dir.path().join("m.db");
        let store = Store::open(&path).expect("store");
        let db = rusqlite::Connection::open(&path).expect("db");
        // The setup's account has no work: it stays out of every list.
        let new_account = |name: &str, kind: &str| {
            let id = store
                .insert_account(&NewAccount {
                    display_name: name.into(),
                    email: format!("{name}@example.org"),
                    imap_host: "imap.example.org".into(),
                    imap_port: 993,
                    imap_security: Security::Tls,
                    smtp_host: "smtp.example.org".into(),
                    smtp_port: 587,
                    smtp_security: Security::Starttls,
                    username: format!("{name}@example.org"),
                })
                .expect("account");
            match kind {
                // A session URL nothing answers on, and no password stored:
                // any session attempt fails.
                "jmap" => db
                    .execute(
                        "UPDATE accounts SET protocol = 'jmap', \
                         jmap_session_url = 'https://127.0.0.1:9/jmap/session' WHERE id = ?1",
                        [id.0],
                    )
                    .expect("jmap"),
                "local" => db
                    .execute("UPDATE accounts SET local_only = 1 WHERE id = ?1", [id.0])
                    .expect("local"),
                _ => 0,
            };
            id
        };
        let op = |account: mailcrane_store::AccountId| {
            db.execute(
                "INSERT INTO folders (account_id, remote_name, display_name) \
                 VALUES (?1, 'Q' || ?1, 'Q')",
                [account.0],
            )
            .expect("folder");
            db.execute(
                "INSERT INTO pending_ops (account_id, kind, folder_id, next_attempt_at, created_at) \
                 VALUES (?1, 'flag', last_insert_rowid(), 0, 0)",
                [account.0],
            )
            .expect("op");
        };
        let draft = |account: mailcrane_store::AccountId| {
            db.execute(
                "INSERT INTO drafts (account_id, message_id_header, dirty, updated_at) \
                 VALUES (?1, 'draft' || ?1 || '@example.net', 1, 0)",
                [account.0],
            )
            .expect("draft");
        };
        let moved = |account: mailcrane_store::AccountId| {
            db.execute(
                "INSERT INTO folders (account_id, remote_name, display_name) \
                 VALUES (?1, 'Moved', 'Moved')",
                [account.0],
            )
            .expect("folder");
            db.execute(
                "INSERT INTO moved_into_unsynced (folder_id) VALUES (last_insert_rowid())",
                [],
            )
            .expect("moved into");
        };
        let to_wake = |account: mailcrane_store::AccountId| {
            store
                .snooze_message(&mailcrane_store::NewSnooze {
                    account_id: account,
                    message_id_header: "lunch@example.net".into(),
                    original_folder_id: None,
                    hide_message: None,
                    snapshot_from: None,
                    wake_at: 1_000,
                })
                .expect("snooze")
                .expect("not waking");
            db.execute(
                "UPDATE snoozes SET state = 'to_wake' WHERE account_id = ?1",
                [account.0],
            )
            .expect("to wake");
        };
        let copy = |account: mailcrane_store::AccountId| {
            db.execute(
                "INSERT INTO outbox (account_id, raw, envelope_from, envelope_to, \
                 message_id_header, state, sent_copy, next_attempt_at, created_at) \
                 VALUES (?1, x'00', 'a', 'b', 'copy' || ?1 || '@example.net', 'sent', \
                 'pending', 0, 0)",
                [account.0],
            )
            .expect("outbox");
        };
        let sign_out = |account: mailcrane_store::AccountId, scope: SignInScope| {
            assert!(store
                .set_sign_in_needed(account, scope, SignInMethod::Password, 1_000)
                .expect("signed out"));
        };

        let jmap_draft = new_account("jmapdraft", "jmap");
        draft(jmap_draft);
        let jmap_op = new_account("jmapop", "jmap");
        op(jmap_op);
        let jmap_moved = new_account("jmapmoved", "jmap");
        moved(jmap_moved);
        let jmap_wake = new_account("jmapwake", "jmap");
        to_wake(jmap_wake);
        let jmap_copy = new_account("jmapcopy", "jmap");
        copy(jmap_copy);
        let jmap_sending = new_account("jmapsending", "jmap");
        op(jmap_sending);
        moved(jmap_sending);
        sign_out(jmap_sending, SignInScope::Sending);
        // Signed out of receiving with every kind of work.
        let imap_out = new_account("imapout", "imap");
        op(imap_out);
        draft(imap_out);
        moved(imap_out);
        to_wake(imap_out);
        copy(imap_out);
        sign_out(imap_out, SignInScope::Receiving);
        // Its replay still logs in to IMAP, which saves Sent copies too.
        let imap_sending = new_account("imapsending", "imap");
        copy(imap_sending);
        sign_out(imap_sending, SignInScope::Sending);
        let local_op = new_account("localop", "local");
        op(local_op);
        let local_draft = new_account("localdraft", "local");
        draft(local_draft);
        let local_wake = new_account("localwake", "local");
        to_wake(local_wake);
        // A local account never signs in: a stray row changes nothing.
        let local_out = new_account("localout", "local");
        op(local_out);
        sign_out(local_out, SignInScope::Receiving);

        let check = |expected: Vec<i64>| {
            assert_eq!(engine.accounts_with_server_work(), Ok(expected.clone()));
            for account in store.list_accounts().expect("accounts") {
                assert_eq!(
                    store.has_server_work(account.id).expect("has work"),
                    expected.contains(&account.id.0),
                    "has_server_work({}) agrees with the list",
                    account.id.0
                );
            }
        };
        check(vec![
            jmap_op.0,
            jmap_moved.0,
            imap_sending.0,
            local_op.0,
            local_out.0,
        ]);
        // No session is opened for work the JMAP replay has no step for: the
        // session URL answers nothing and no password is stored, so any
        // attempt would fail.
        assert_eq!(engine.replay_actions(jmap_draft.0), Ok(0));
        assert_eq!(engine.replay_actions(jmap_wake.0), Ok(0));
        assert_eq!(engine.replay_actions(jmap_copy.0), Ok(0));
        // Nor a login an account is signed out of: its work waits for the
        // sign-in, reported as the login's own failure would be.
        let sign_in_again = Err(crate::sync::failed(
            mailcrane_core::events::SyncErrorKind::SignInAgain,
        ));
        assert_eq!(engine.replay_actions(jmap_sending.0), sign_in_again);
        assert_eq!(engine.replay_actions(imap_out.0), sign_in_again);
        // A signed-out account with nothing its replay could do has nothing left.
        sign_out(
            store.list_accounts().expect("accounts")[0].id,
            SignInScope::Receiving,
        );
        let jmap_out = new_account("jmapout", "jmap");
        draft(jmap_out);
        sign_out(jmap_out, SignInScope::Receiving);
        let first = store.list_accounts().expect("accounts")[0].id;
        assert_eq!(engine.replay_actions(first.0), Ok(0));
        assert_eq!(engine.replay_actions(jmap_out.0), Ok(0));
        // Signed in again: listed again.
        store.clear_sign_in_needed(imap_out).expect("signed in");
        check(vec![
            jmap_op.0,
            jmap_moved.0,
            imap_out.0,
            imap_sending.0,
            local_op.0,
            local_out.0,
        ]);
        store.clear_sign_in_needed(jmap_sending).expect("signed in");
        check(vec![
            jmap_op.0,
            jmap_moved.0,
            jmap_sending.0,
            imap_out.0,
            imap_sending.0,
            local_op.0,
            local_out.0,
        ]);
    }

    #[test]
    fn errors_cross_the_boundary() {
        let (_dir, engine, id) = setup(None);
        assert_eq!(
            engine.snooze_messages(vec![id], 1),
            Err(SnoozeFailure::NoMessageId)
        );
        assert_eq!(
            engine.snooze_messages(vec![id + 100], 1),
            Err(SnoozeFailure::NotFound)
        );
        assert_eq!(engine.snooze_info(id + 100), Err(SnoozeFailure::NotFound));
    }

    /// #1942: more than `MAX_BULK` ids are refused before any is read.
    #[test]
    fn more_than_the_cap_is_refused_and_changes_nothing() {
        let (_dir, engine, id) = setup(Some("lunch@example.net"));
        let over = vec![id; mailcrane_core::actions::MAX_BULK + 1];
        assert_eq!(
            engine.snooze_messages(over.clone(), 4_000_000_000),
            Err(SnoozeFailure::TooMany)
        );
        assert_eq!(engine.unsnooze_messages(over), Err(SnoozeFailure::TooMany));
        assert_eq!(engine.snooze_info(id), Ok(None), "nothing was snoozed");
    }
}
