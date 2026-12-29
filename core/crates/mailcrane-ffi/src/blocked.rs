//! Blocked senders (#3017): one tap bins the chosen messages and all later
//! mail from the address or domain, on every account type. The core holds
//! the rules (`mailcrane_core::blocked`); the app passes what the user chose.

use crate::actions::{expand, ActionFailure, BulkSelection, BulkUndo};
use crate::sync::{ListenerAdapter, SyncEngine};
use mailcrane_core::actions;
use mailcrane_core::blocked::{self, BlockError};
use mailcrane_store::{AccountId, MessageId, Store};

/// What a blocked entry names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum BlockedSenderKind {
    /// One address, matched exactly.
    Address,
    /// Every address at a domain and its subdomains.
    Domain,
}

impl From<BlockedSenderKind> for blocked::BlockKind {
    fn from(k: BlockedSenderKind) -> Self {
        match k {
            BlockedSenderKind::Address => Self::Address,
            BlockedSenderKind::Domain => Self::Domain,
        }
    }
}

impl From<blocked::BlockKind> for BlockedSenderKind {
    fn from(k: blocked::BlockKind) -> Self {
        match k {
            blocked::BlockKind::Address => Self::Address,
            blocked::BlockKind::Domain => Self::Domain,
        }
    }
}

/// One blocked entry.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BlockedSenderInfo {
    pub kind: BlockedSenderKind,
    /// Lower case; a domain as A-labels (`xn--…`).
    pub value: String,
    /// `value` as the user reads it: the domain in Unicode when that is safe.
    pub display: String,
    /// Unix seconds.
    pub created_at: i64,
}

/// Why a block-list call failed. Nothing was changed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum BlockFailure {
    /// The database couldn't be read or written.
    #[error("storage failed")]
    Storage,
    /// Not an address or a domain name.
    #[error("not an address or domain")]
    Invalid,
    /// One of the user's own addresses, or a domain that holds one.
    #[error("one of your own addresses")]
    OwnAddress,
    /// A free-mail domain or public suffix: block the address instead.
    #[error("a domain many people share")]
    SharedDomain,
    /// The account already has 2,000 blocked senders.
    #[error("too many blocked senders")]
    TooMany,
    /// The account has no Trash folder to move the messages to.
    #[error("the account has no Trash folder")]
    NoTrash,
    /// A chosen message is gone, or belongs to another account or folder.
    #[error("the chosen messages can't be moved")]
    Messages,
}

impl From<BlockError> for BlockFailure {
    fn from(e: BlockError) -> Self {
        match e {
            BlockError::Invalid => Self::Invalid,
            BlockError::OwnAddress => Self::OwnAddress,
            BlockError::SharedDomain => Self::SharedDomain,
            BlockError::TooMany => Self::TooMany,
            BlockError::NoTrash => Self::NoTrash,
            BlockError::OtherAccount | BlockError::Action(_) => Self::Messages,
            BlockError::Store(_) => Self::Storage,
        }
    }
}

/// A sender the chosen messages offer to block (#3025).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BlockCandidate {
    pub account_id: i64,
    /// The From address, normalised; never the display name.
    pub address: String,
    /// `address` as the user reads it, an IDN domain in Unicode.
    pub address_display: String,
    /// Its domain, or `None` for one many people share: only the address
    /// can be blocked then.
    pub domain: Option<String>,
    pub domain_display: Option<String>,
    /// The chosen messages from this sender.
    pub message_ids: Vec<i64>,
}

/// One entry to block, with the messages to move to the Trash.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BlockChoice {
    pub account_id: i64,
    pub kind: BlockedSenderKind,
    pub value: String,
    pub message_ids: Vec<i64>,
}

/// An entry [`SyncEngine::block_senders`] added.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BlockedEntry {
    pub account_id: i64,
    pub kind: BlockedSenderKind,
    pub value: String,
}

/// What [`SyncEngine::block_senders`] did; [`SyncEngine::undo_block`] takes
/// it back.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BlockApplied {
    /// Accounts whose queue to replay after the Undo window.
    pub account_ids: Vec<i64>,
    /// The messages that moved to the Trash.
    pub message_ids: Vec<i64>,
    /// The new entries; one blocked before isn't among them.
    pub added: Vec<BlockedEntry>,
    /// Messages left where they are because a snooze is ending right now.
    pub skipped_waking: u32,
}

/// The senders of the selected messages and conversations, each once per
/// account. Empty when "Block sender" isn't offered: no message has a From
/// address that can be blocked, or there are more than 20 senders.
#[uniffi::export]
pub fn block_candidates(
    db_path: String,
    selection: BulkSelection,
) -> Result<Vec<BlockCandidate>, BlockFailure> {
    let store = open(&db_path)?;
    let ids = match expand(&store, selection) {
        Ok(ids) => ids,
        Err(ActionFailure::TooMany) => return Ok(Vec::new()),
        Err(_) => return Err(BlockFailure::Storage),
    };
    let found = blocked::candidates(&store, &ids).map_err(|_| BlockFailure::Storage)?;
    Ok(found
        .into_iter()
        .map(|c| BlockCandidate {
            account_id: c.account.0,
            address_display: blocked::display(blocked::BlockKind::Address, &c.address),
            address: c.address,
            domain_display: c
                .domain
                .as_deref()
                .map(|d| blocked::display(blocked::BlockKind::Domain, d)),
            domain: c.domain,
            message_ids: c.messages.into_iter().map(|m| m.0).collect(),
        })
        .collect())
}

/// Undo of [`unblock_sender`]: blocks the entry again with the time it was
/// first made, so it keeps its place in the list.
#[uniffi::export]
pub fn restore_blocked_sender(
    db_path: String,
    account_id: i64,
    entry: BlockedSenderInfo,
) -> Result<(), BlockFailure> {
    let store = open(&db_path)?;
    let row = blocked::BlockEntry {
        account: AccountId(account_id),
        kind: entry.kind.into(),
        value: entry.value,
    };
    Ok(blocked::restore(&store, &row, entry.created_at)?)
}

fn open(db_path: &str) -> Result<Store, BlockFailure> {
    Store::open(db_path).map_err(|_| BlockFailure::Storage)
}

#[uniffi::export]
impl SyncEngine {
    /// Blocks `value` on the account and moves `message_ids` (one folder of
    /// that account; may be empty) to its Trash with Undo, or marks them
    /// read when it has none. Blocking an entry again stores nothing new.
    /// Returns the account id whose queue to replay with
    /// [`SyncEngine::replay_actions`] after the Undo window, or `None` when
    /// nothing was queued. The server script follows on the next sync.
    pub fn block_sender(
        &self,
        account_id: i64,
        kind: BlockedSenderKind,
        value: String,
        message_ids: Vec<i64>,
    ) -> Result<Option<i64>, BlockFailure> {
        let store = self.open_store().map_err(|_| BlockFailure::Storage)?;
        let ids: Vec<MessageId> = message_ids.into_iter().map(MessageId).collect();
        let listener = ListenerAdapter(self.listener.clone());
        let outcome = blocked::block(
            &store,
            AccountId(account_id),
            kind.into(),
            &value,
            &ids,
            self.now(),
            actions::undo_due(self.now_ms()),
            &listener,
        )?;
        Ok(outcome.applied.filter(|a| a.queued).map(|a| a.account.0))
    }

    /// Blocks every one of `choices` and moves their messages, from any
    /// folders, to their account's Trash with Undo (#3025). All or nothing:
    /// on a failure, [`BlockFailure::NoTrash`] included, nothing changed.
    /// Replay [`BlockApplied::account_ids`] after the Undo window.
    pub fn block_senders(&self, choices: Vec<BlockChoice>) -> Result<BlockApplied, BlockFailure> {
        let store = self.open_store().map_err(|_| BlockFailure::Storage)?;
        let choices: Vec<blocked::BlockChoice> = choices
            .into_iter()
            .map(|c| blocked::BlockChoice {
                entry: blocked::BlockEntry {
                    account: AccountId(c.account_id),
                    kind: c.kind.into(),
                    value: c.value,
                },
                messages: c.message_ids.into_iter().map(MessageId).collect(),
            })
            .collect();
        let done = blocked::block_many(
            &store,
            &choices,
            self.now(),
            actions::undo_due(self.now_ms()),
            &ListenerAdapter(self.listener.clone()),
        )?;
        Ok(BlockApplied {
            account_ids: done.accounts.into_iter().map(|a| a.0).collect(),
            message_ids: done.messages.into_iter().map(|m| m.0).collect(),
            added: done
                .added
                .into_iter()
                .map(|e| BlockedEntry {
                    account_id: e.account.0,
                    kind: e.kind.into(),
                    value: e.value,
                })
                .collect(),
            skipped_waking: u32::try_from(done.skipped_waking.len()).unwrap_or(u32::MAX),
        })
    }

    /// The Undo of [`SyncEngine::block_senders`]: unblocks what it added and
    /// puts back the messages whose move the server hasn't been told of yet.
    pub fn undo_block(&self, applied: BlockApplied) -> Result<BulkUndo, BlockFailure> {
        let store = self.open_store().map_err(|_| BlockFailure::Storage)?;
        let done = blocked::BlockedMany {
            added: applied
                .added
                .into_iter()
                .map(|e| blocked::BlockEntry {
                    account: AccountId(e.account_id),
                    kind: e.kind.into(),
                    value: e.value,
                })
                .collect(),
            messages: applied.message_ids.into_iter().map(MessageId).collect(),
            ..Default::default()
        };
        let undo = blocked::undo_block(&store, &done, &ListenerAdapter(self.listener.clone()))?;
        Ok(BulkUndo {
            undone: undo.undone,
            too_late: undo.too_late,
        })
    }
}

/// Unblocks `value` on the account; mail already binned stays in the Trash.
/// Returns whether it was blocked.
#[uniffi::export]
pub fn unblock_sender(
    db_path: String,
    account_id: i64,
    kind: BlockedSenderKind,
    value: String,
) -> Result<bool, BlockFailure> {
    let store = open(&db_path)?;
    Ok(blocked::unblock(
        &store,
        AccountId(account_id),
        kind.into(),
        &value,
    )?)
}

/// The account's blocked senders, oldest first (within a second,
/// addresses before domains).
#[uniffi::export]
pub fn list_blocked_senders(
    db_path: String,
    account_id: i64,
) -> Result<Vec<BlockedSenderInfo>, BlockFailure> {
    let store = open(&db_path)?;
    let rows = blocked::list(&store, AccountId(account_id)).map_err(|_| BlockFailure::Storage)?;
    Ok(rows
        .into_iter()
        .map(|r| BlockedSenderInfo {
            kind: r.kind.into(),
            display: blocked::display(r.kind, &r.value),
            value: r.value,
            created_at: r.created_at,
        })
        .collect())
}

/// Whether mail from `address` is blocked on the account, by its address or
/// its domain (or a parent domain). False for something that isn't an address.
#[uniffi::export]
pub fn is_blocked(db_path: String, account_id: i64, address: String) -> Result<bool, BlockFailure> {
    let store = open(&db_path)?;
    blocked::is_blocked(&store, AccountId(account_id), &address).map_err(|_| BlockFailure::Storage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::{CoreEvent, CoreEventListener};
    use mailcrane_store::{
        Flags, FolderId, FolderRole, NewAccount, NewFolder, NewMessageHeader, Security,
    };

    struct Quiet;
    impl CoreEventListener for Quiet {
        fn on_event(&self, _event: CoreEvent) {}
    }

    fn folder(store: &Store, account: AccountId, name: &str, role: Option<FolderRole>) -> FolderId {
        store
            .upsert_folder(&NewFolder {
                account_id: account,
                remote_name: name.into(),
                display_name: name.into(),
                delimiter: Some("/".into()),
                role,
                uidvalidity: None,
                uidnext: None,
                highestmodseq: None,
                is_subscribed: true,
                selectable: true,
                virtual_role: None,
            })
            .expect("folder")
    }

    fn store_message(path: &str, folder_id: FolderId, uid: u32, from: &str) -> i64 {
        let store = Store::open(path).expect("store");
        let id = store
            .upsert_message_header(&NewMessageHeader {
                folder_id,
                uid,
                message_id_header: Some(format!("m{uid}@example.net")),
                in_reply_to: None,
                references_json: "[]".into(),
                thread_id: None,
                subject: "Hi".into(),
                from_name: Some("Bea".into()),
                from_addr: Some(from.into()),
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
        id.0
    }

    #[test]
    fn block_list_and_unblock() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("m.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = store
            .insert_account(&NewAccount {
                display_name: "A".into(),
                email: "a@example.org".into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: "a@example.org".into(),
            })
            .expect("account");
        let inbox = folder(&store, account, "INBOX", Some(FolderRole::Inbox));
        folder(&store, account, "Trash", Some(FolderRole::Trash));
        drop(store);
        let message = store_message(&path, inbox, 1, "bea@example.net");
        let engine = SyncEngine::new(path.clone(), std::sync::Arc::new(Quiet));
        let a = account.0;

        assert_eq!(
            engine.block_sender(
                a,
                BlockedSenderKind::Address,
                " Ann@Example.ORG ".into(),
                vec![]
            ),
            Ok(None),
            "no message chosen, nothing queued"
        );
        assert_eq!(
            engine.block_sender(
                a,
                BlockedSenderKind::Domain,
                "bücher.example".into(),
                vec![]
            ),
            Ok(None)
        );
        assert_eq!(
            engine.block_sender(
                a,
                BlockedSenderKind::Address,
                "ann@example.org".into(),
                vec![]
            ),
            Ok(None),
            "again: a no-op"
        );
        for (kind, value, failure) in [
            (
                BlockedSenderKind::Address,
                "A@example.org",
                BlockFailure::OwnAddress,
            ),
            (
                BlockedSenderKind::Domain,
                "example.org",
                BlockFailure::OwnAddress,
            ),
            (
                BlockedSenderKind::Domain,
                "gmail.com",
                BlockFailure::SharedDomain,
            ),
            (
                BlockedSenderKind::Address,
                "not an address",
                BlockFailure::Invalid,
            ),
        ] {
            assert_eq!(
                engine.block_sender(a, kind, value.into(), vec![]),
                Err(failure),
                "{value}"
            );
        }
        assert_eq!(
            engine.block_sender(
                a,
                BlockedSenderKind::Address,
                "b@example.net".into(),
                vec![999]
            ),
            Err(BlockFailure::Messages)
        );
        assert_eq!(
            engine.block_sender(
                a,
                BlockedSenderKind::Address,
                "bea@example.net".into(),
                vec![message]
            ),
            Ok(Some(a)),
            "the chosen message's move is queued"
        );
        assert_eq!(
            Store::open(&path)
                .expect("store")
                .count_pending_ops(account)
                .expect("ops"),
            1
        );

        let listed = list_blocked_senders(path.clone(), a).expect("list");
        // Oldest first, and the clock may tick between the calls: sorted.
        let mut values: Vec<(BlockedSenderKind, &str)> =
            listed.iter().map(|b| (b.kind, b.value.as_str())).collect();
        values.sort_by_key(|&(_, v)| v);
        assert_eq!(
            values,
            [
                (BlockedSenderKind::Address, "ann@example.org"),
                (BlockedSenderKind::Address, "bea@example.net"),
                (BlockedSenderKind::Domain, "xn--bcher-kva.example"),
            ]
        );
        assert_eq!(
            is_blocked(path.clone(), a, "ANN@example.org".into()),
            Ok(true)
        );
        assert_eq!(
            is_blocked(path.clone(), a, "x@news.bücher.example".into()),
            Ok(true)
        );
        assert_eq!(
            is_blocked(path.clone(), a, "joann@example.org".into()),
            Ok(false)
        );
        assert_eq!(is_blocked(path.clone(), a, "nonsense".into()), Ok(false));

        assert_eq!(
            unblock_sender(
                path.clone(),
                a,
                BlockedSenderKind::Address,
                "Ann@Example.org".into()
            ),
            Ok(true)
        );
        assert_eq!(
            unblock_sender(
                path.clone(),
                a,
                BlockedSenderKind::Address,
                "ann@example.org".into()
            ),
            Ok(false)
        );
        assert_eq!(
            unblock_sender(path.clone(), a, BlockedSenderKind::Domain, "".into()),
            Err(BlockFailure::Invalid)
        );

        // #3025: what a selection offers, block all of it, and undo.
        let mail = store_message(&path, inbox, 2, "x@news.b\u{fc}cher.example");
        let selection = |ids: Vec<i64>| BulkSelection {
            message_ids: ids,
            folder_id: inbox.0,
            thread_ids: vec![],
        };
        let offered = block_candidates(path.clone(), selection(vec![mail])).expect("offered");
        assert_eq!(
            offered,
            [BlockCandidate {
                account_id: a,
                address: "x@news.xn--bcher-kva.example".into(),
                address_display: "x@news.b\u{fc}cher.example".into(),
                domain: Some("news.xn--bcher-kva.example".into()),
                domain_display: Some("news.b\u{fc}cher.example".into()),
                message_ids: vec![mail],
            }]
        );
        let applied = engine
            .block_senders(vec![BlockChoice {
                account_id: a,
                kind: BlockedSenderKind::Address,
                value: "x@news.xn--bcher-kva.example".into(),
                message_ids: vec![mail],
            }])
            .expect("blocked");
        assert_eq!((applied.account_ids.len(), applied.added.len()), (1, 1));
        assert_eq!(applied.message_ids, [mail]);
        assert_eq!(
            engine.undo_block(applied),
            Ok(BulkUndo {
                undone: 1,
                too_late: 0
            })
        );
        let left = list_blocked_senders(path.clone(), a).expect("list");
        let idn = left
            .iter()
            .find(|b| b.kind == BlockedSenderKind::Domain)
            .expect("the domain entry");
        assert_eq!(idn.display, "b\u{fc}cher.example");
        assert_eq!(left.len(), 2, "the undone one is gone");
        unblock_sender(path.clone(), a, idn.kind, idn.value.clone()).expect("unblock");
        restore_blocked_sender(path.clone(), a, idn.clone()).expect("restore");
        assert_eq!(list_blocked_senders(path.clone(), a), Ok(left.clone()));
        assert_eq!(is_blocked(path, a, "ann@example.org".into()), Ok(false));
    }
}
