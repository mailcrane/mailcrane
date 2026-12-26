//! Blocked senders (#3017): one tap bins the chosen messages and all later
//! mail from the address or domain, on every account type. The core holds
//! the rules (`mailcrane_core::blocked`); the app passes what the user chose.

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
            BlockError::OtherAccount | BlockError::Action(_) => Self::Messages,
            BlockError::Store(_) => Self::Storage,
        }
    }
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
        let message = store
            .upsert_message_header(&NewMessageHeader {
                folder_id: inbox,
                uid: 1,
                message_id_header: Some("m1@example.net".into()),
                in_reply_to: None,
                references_json: "[]".into(),
                thread_id: None,
                subject: "Hi".into(),
                from_name: Some("Bea".into()),
                from_addr: Some("bea@example.net".into()),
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
        drop(store);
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
                vec![message.0]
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
        assert_eq!(is_blocked(path, a, "ann@example.org".into()), Ok(false));
    }
}
