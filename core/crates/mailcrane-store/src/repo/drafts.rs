//! Drafts (M2-05): saved locally at once, uploaded to the Drafts folder
//! later.

use super::narrow;
use crate::{AccountId, FolderId, Store, StoreError};
use rusqlite::{params, OptionalExtension, Row};

/// Row id of a draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DraftId(pub i64);

/// The most a draft's attachments may hold together: as much as one message
/// may carry (mailcrane-mime's `MAX_ATTACHMENT_BYTES`, checked by a core test).
pub const MAX_DRAFT_ATTACHMENT_BYTES: usize = 35 * 1024 * 1024;

/// A file attached to a draft (#975).
#[derive(Clone, PartialEq, Eq)]
pub struct DraftAttachment {
    pub filename: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

impl std::fmt::Debug for DraftAttachment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // File contents and names are user data; keep them out of logs.
        f.debug_struct("DraftAttachment")
            .field("bytes", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

/// What the user typed, as the compose screen holds it: every compose field
/// (#975), so a saved draft, Undo send and Edit bring back the same message.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DraftFields {
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub body: String,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    /// The priority chosen in compose (#949).
    pub priority: crate::Priority,
    /// Ask for a read receipt (#264): the message is sent with
    /// `Disposition-Notification-To` naming its sender (RFC 8098 §2.1).
    pub request_read_receipt: bool,
    /// Send attached photos as they are, with their location, camera and
    /// owner details (#3013). `false`, the default, removes them.
    pub keep_photo_details: bool,
    /// The formatting (M2-09), as mailcrane-core writes it; `None` for plain
    /// text. `body` holds the plain version either way.
    pub rich_json: Option<String>,
    /// For a forward: the original message, whose attachments go along.
    pub forward_of: Option<crate::MessageId>,
    /// For a forward: the original's files the user removed (#1349), by
    /// position in the order the reader lists them. Empty sends them all.
    pub forward_excluded: Vec<u32>,
    /// The files attached, in order. In the outbox they're inside the built
    /// message (`raw`) instead, and this is empty.
    pub attachments: Vec<DraftAttachment>,
    /// Sign or encrypt when sent, with OpenPGP (#527) or S/MIME (#668).
    pub security: DraftSecurity,
    /// The JMAP identity chosen in compose (#1661): its id, or `None` for
    /// the account's own address (and always for IMAP accounts).
    pub identity_id: Option<String>,
    /// The address sent from as that identity: its own, or the matched
    /// address under a `*@domain` identity.
    pub identity_email: Option<String>,
}

/// The protection chosen in compose (#527, #668), kept with the draft and
/// the outbox message so Undo and Edit bring it back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DraftSecurity {
    /// Whether the user made a choice, even all off (#2492): `false` is "no
    /// choice", and the other fields are then their defaults. Without it a
    /// deliberate "Encrypt off" with Sign off reads back as no choice, and
    /// the Autocrypt recommendation turns Encrypt on again.
    pub chosen: bool,
    pub sign: bool,
    pub encrypt: bool,
    /// Which scheme signs and encrypts (#668). The columns `sign` and
    /// `encrypt` are stored in are named `pgp_sign` and `pgp_encrypt` (0048)
    /// but mean the same for either scheme.
    pub scheme: SecurityScheme,
}

/// The scheme that protects a message (#668), stored as
/// `security_scheme` (0068): 0 OpenPGP, 1 S/MIME.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum SecurityScheme {
    /// OpenPGP (RFC 9580, PGP/MIME RFC 3156): every row before 0068.
    #[default]
    OpenPgp,
    /// S/MIME 4.0 (RFC 8551).
    Smime,
}

impl SecurityScheme {
    /// The `security_scheme` column value.
    pub(crate) fn to_column(self) -> i64 {
        match self {
            SecurityScheme::OpenPgp => 0,
            SecurityScheme::Smime => 1,
        }
    }

    /// The scheme a `security_scheme` value stands for. The column's CHECK
    /// allows 0 and 1 only; anything else (an `outbox_deleted` row has no
    /// CHECK) is an error, never read as OpenPGP.
    pub(crate) fn from_column(value: i64) -> Result<Self, StoreError> {
        match value {
            0 => Ok(SecurityScheme::OpenPgp),
            1 => Ok(SecurityScheme::Smime),
            _ => Err(StoreError::Corrupt {
                column: "security_scheme",
            }),
        }
    }
}

/// A draft's `next_attempt_at` while no upload can go before an edit
/// (#2574): a To or Cc entry that doesn't parse. Saving the draft resets it
/// to now. `server_work!` in `pending_ops.rs` spells the same value out, so
/// such a draft keeps no replay polling the server.
pub const DRAFT_PARKED: i64 = i64::MAX;

/// A stored draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub id: DraftId,
    pub account_id: AccountId,
    pub fields: DraftFields,
    /// Without angle brackets; the same for every version.
    pub message_id_header: String,
    /// Where the newest uploaded copy is.
    pub server_folder_id: Option<FolderId>,
    pub server_uid: Option<u32>,
    /// Changed since the last upload.
    pub dirty: bool,
    pub attempts: u32,
    /// When the next upload may go; `DRAFT_PARKED` waits for an edit.
    pub next_attempt_at: i64,
    /// Bumped on every save.
    pub version: i64,
    pub updated_at: i64,
    /// A version changed on another device.
    pub is_conflict: bool,
}

/// Where a draft's unfinished uploads began (#2205): an APPEND whose OK was
/// lost may have stored its copy, so a copy with the draft's Message-ID at or
/// above `first_uidnext` (same folder, same UIDVALIDITY) whose content hashes
/// to one of `hashes` is this install's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftUploadFloor {
    pub folder: FolderId,
    pub uidvalidity: u32,
    /// UIDNEXT before the first try since the last upload that finished.
    pub first_uidnext: u32,
    /// UIDNEXT before the newest try, which sent `version`.
    pub uidnext: u32,
    pub version: i64,
    /// SHA-256 of each message the tries sent, the newest last.
    pub hashes: Vec<[u8; 32]>,
    /// A digest of the decoded fields of each message the tries sent, the
    /// newest last (#2515): a copy the server rewrote still matches it.
    pub field_hashes: Vec<[u8; 32]>,
}

/// How many tries' hashes a floor keeps; an older try's copy becomes a
/// conflict draft, as another client's would.
const UPLOAD_HASHES_KEPT: usize = 16;

fn hashes_blob(hashes: &[[u8; 32]]) -> Vec<u8> {
    let skip = hashes.len().saturating_sub(UPLOAD_HASHES_KEPT);
    hashes.iter().skip(skip).flatten().copied().collect()
}

fn hashes_from(blob: &[u8]) -> Vec<[u8; 32]> {
    blob.as_chunks::<32>().0.to_vec()
}

/// The floor of a draft deleted with an upload unfinished (#2205): its copies
/// in `folder` at or above `first_uidnext` are leftovers of lost OKs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftUploadLeftover {
    pub id: i64,
    pub folder: FolderId,
    pub uidvalidity: u32,
    pub first_uidnext: u32,
    /// Without angle brackets.
    pub message_id_header: String,
    /// As [`DraftUploadFloor::hashes`].
    pub hashes: Vec<[u8; 32]>,
    /// As [`DraftUploadFloor::field_hashes`] (#2823).
    pub field_hashes: Vec<[u8; 32]>,
    /// Upload passes whose copies came back unread (#2478): the
    /// server answered without the body, or refused it. Starts at 0.
    pub unread_passes: u32,
}

/// Recipient entries one per line; CR and LF inside an entry become spaces.
fn join_lines(entries: &[String]) -> String {
    entries
        .iter()
        .map(|e| e.replace(['\r', '\n'], " "))
        .filter(|e| !e.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn split_lines(text: &str) -> Vec<String> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_owned)
        .collect()
}

const COLS: &str = "id, account_id, to_list, cc_list, bcc_list, subject, body, in_reply_to, \
    references_list, message_id_header, server_folder_id, server_uid, dirty, attempts, \
    next_attempt_at, version, updated_at, is_conflict, priority, rich_json, forward_of, \
    pgp_sign, pgp_encrypt, identity_id, identity_email, forward_excluded, request_read_receipt, \
    security_scheme, security_chosen, keep_photo_details";

fn from_row(r: &Row<'_>) -> Result<Draft, StoreError> {
    let folder: Option<i64> = r.get(10)?;
    let (forward_of, forward_excluded) = forward_of_row(
        r.get::<_, Option<i64>>(20)?.map(crate::MessageId),
        r.get::<_, Option<String>>(25)?.as_deref(),
    );
    let uid: Option<i64> = r.get(11)?;
    let references: String = r.get(8)?;
    Ok(Draft {
        id: DraftId(r.get(0)?),
        account_id: AccountId(r.get(1)?),
        fields: DraftFields {
            to: split_lines(&r.get::<_, String>(2)?),
            cc: split_lines(&r.get::<_, String>(3)?),
            bcc: split_lines(&r.get::<_, String>(4)?),
            subject: r.get(5)?,
            body: r.get(6)?,
            in_reply_to: r.get(7)?,
            references: references.split_whitespace().map(str::to_owned).collect(),
            priority: crate::Priority::parse(&r.get::<_, String>(18)?),
            request_read_receipt: r.get(26)?,
            keep_photo_details: r.get(29)?,
            rich_json: r.get(19)?,
            forward_of,
            forward_excluded,
            // Read by `with_attachments`.
            attachments: Vec::new(),
            security: DraftSecurity {
                chosen: r.get(28)?,
                sign: r.get(21)?,
                encrypt: r.get(22)?,
                scheme: SecurityScheme::from_column(r.get(27)?)?,
            },
            identity_id: r.get(23)?,
            identity_email: r.get(24)?,
        },
        message_id_header: r.get(9)?,
        server_folder_id: folder.map(FolderId),
        server_uid: uid.map(|u| narrow(u, "server_uid")).transpose()?,
        dirty: r.get::<_, i64>(12)? != 0,
        attempts: narrow(r.get(13)?, "attempts")?,
        next_attempt_at: r.get(14)?,
        version: r.get(15)?,
        updated_at: r.get(16)?,
        is_conflict: r.get::<_, i64>(17)? != 0,
    })
}

/// `forward_excluded` as stored (#1349): NULL for none, otherwise a JSON array of positions.
pub(crate) fn excluded_to_column(excluded: &[u32]) -> Option<String> {
    if excluded.is_empty() {
        return None;
    }
    let list: Vec<String> = excluded.iter().map(u32::to_string).collect();
    Some(format!("[{}]", list.join(",")))
}

/// The positions in a stored `forward_excluded` (#1349), or `None` when it isn't a JSON array
/// of non-negative integers. NULL and `[]` are both "nothing left out".
pub(crate) fn excluded_from_column(column: Option<&str>) -> Option<Vec<u32>> {
    let Some(text) = column else {
        return Some(Vec::new());
    };
    let inner = text.trim().strip_prefix('[')?.strip_suffix(']')?.trim();
    if inner.is_empty() {
        return Some(Vec::new());
    }
    inner
        .split(',')
        .map(|p| p.trim().parse::<u32>().ok())
        .collect()
}

/// A forward's original and its left-out files as a row holds them. A `forward_excluded` that
/// doesn't read (a corrupt column) can't say which files the user removed, and sending one they
/// removed is the worse mistake, so the row forwards none of them: no original (#1349).
fn forward_of_row(
    forward_of: Option<crate::MessageId>,
    excluded: Option<&str>,
) -> (Option<crate::MessageId>, Vec<u32>) {
    match excluded_from_column(excluded) {
        Some(positions) => (forward_of, positions),
        None => (None, Vec::new()),
    }
}

/// How many of `attachments`, from the first, fit in a draft: [`MAX_DRAFT_ATTACHMENT_BYTES`]
/// together. A save never fails for this (#989 review): the text is what can't be lost. Only
/// files the user picked in this version are kept, never an earlier version's (the compose screen
/// already says files that large are too large to send).
fn fitting(attachments: &[DraftAttachment]) -> usize {
    let mut total = 0usize;
    attachments
        .iter()
        .take_while(|a| {
            total = total.saturating_add(a.bytes.len());
            total <= MAX_DRAFT_ATTACHMENT_BYTES
        })
        .count()
}

fn write_attachments(
    tx: &rusqlite::Transaction<'_>,
    id: DraftId,
    attachments: &[DraftAttachment],
) -> Result<(), StoreError> {
    for (position, a) in attachments.iter().enumerate() {
        tx.execute(
            "INSERT INTO draft_attachments (draft_id, position, filename, mime_type, bytes) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                id.0,
                i64::try_from(position).unwrap_or(i64::MAX),
                a.filename,
                a.mime_type,
                a.bytes
            ],
        )?;
    }
    Ok(())
}

/// Whether `fields`, as a save would store them (empty recipient entries
/// dropped and line breaks in them made spaces, the references split on
/// whitespace), equal `stored` apart from the files, which
/// [`Store::same_attachments`] compares.
fn same_text(stored: &DraftFields, fields: &DraftFields) -> bool {
    // Every field named, so a new one can't be left out of the comparison.
    let DraftFields {
        to,
        cc,
        bcc,
        subject,
        body,
        in_reply_to,
        references,
        priority,
        request_read_receipt,
        keep_photo_details,
        rich_json,
        forward_of,
        forward_excluded,
        attachments: _,
        security,
        identity_id,
        identity_email,
    } = fields;
    let references = references.join(" ");
    stored.to == split_lines(&join_lines(to))
        && stored.cc == split_lines(&join_lines(cc))
        && stored.bcc == split_lines(&join_lines(bcc))
        && stored.subject == *subject
        && stored.body == *body
        && stored.in_reply_to == *in_reply_to
        && stored
            .references
            .iter()
            .map(String::as_str)
            .eq(references.split_whitespace())
        && stored.priority == *priority
        && stored.request_read_receipt == *request_read_receipt
        && stored.keep_photo_details == *keep_photo_details
        && stored.rich_json == *rich_json
        && stored.forward_of == *forward_of
        && stored.forward_excluded == *forward_excluded
        && stored.security == *security
        && stored.identity_id == *identity_id
        && stored.identity_email == *identity_email
}

/// Whether draft `d` owns a copy that pending op `o` still holds (#1476): in
/// the op's folder, with one of its UIDs or, for a copy whose UID isn't known
/// (no UIDPLUS and a failed search), the Message-ID of one of its rows when
/// that row is the folder's only one with it (another may be an older copy
/// left behind, and deleting that one isn't deleting the draft). Only the
/// op's rows that also meet `rows` (SQL on `pm`) count.
fn owns_op_copy(rows: &str) -> String {
    format!(
        "d.server_folder_id = o.folder_id AND EXISTS \
         (SELECT 1 FROM pending_op_messages pm WHERE pm.op_id = o.id AND ({rows}) \
         AND (pm.uid = d.server_uid \
         OR (d.server_uid IS NULL AND EXISTS (SELECT 1 FROM messages m WHERE m.id = pm.message_id \
             AND m.folder_id = o.folder_id AND m.uid = pm.uid \
             AND m.message_id_header = d.message_id_header \
             AND NOT EXISTS (SELECT 1 FROM messages m2 WHERE m2.folder_id = m.folder_id \
                 AND m2.message_id_header = m.message_id_header AND m2.id != m.id)))))"
    )
}

/// A move or expunge `op` was just queued inside `tx` (#1476): every draft of
/// its account that owns one of its copies is marked as going with it.
pub(crate) fn mark_retired_in_tx(
    tx: &rusqlite::Transaction<'_>,
    op: i64,
) -> Result<(), StoreError> {
    tx.execute(
        &format!(
            "UPDATE drafts SET retired_by_op = ?1 WHERE id IN (SELECT d.id FROM drafts d \
             JOIN pending_ops o ON o.id = ?1 AND o.account_id = d.account_id \
             AND o.kind IN ('move', 'expunge') WHERE {owns})",
            owns = owns_op_copy("1")
        ),
        params![op],
    )?;
    Ok(())
}

/// Op `op` completed on the server (#1476): deletes the drafts marked as going
/// with it whose copy it still holds (an Undo of one message of a bulk action
/// took that one out). Called before the op and its rows are deleted.
pub(crate) fn retire_in_tx(tx: &rusqlite::Transaction<'_>, op: i64) -> Result<usize, StoreError> {
    Ok(tx.execute(
        &format!(
            "DELETE FROM drafts WHERE id IN (SELECT d.id FROM drafts d \
             JOIN pending_ops o ON o.id = d.retired_by_op WHERE o.id = ?1 AND {owns})",
            owns = owns_op_copy("1")
        ),
        params![op],
    )?)
}

/// Message `message` of op `op` is done on the server, the rest not yet
/// (a half-done op finished in part, #1476): deletes the drafts marked as
/// going with the op whose copy is that message's. Called before its row
/// is deleted.
pub(crate) fn retire_message_in_tx(
    tx: &rusqlite::Transaction<'_>,
    op: i64,
    message: i64,
) -> Result<usize, StoreError> {
    Ok(tx.execute(
        &format!(
            "DELETE FROM drafts WHERE id IN (SELECT d.id FROM drafts d \
             JOIN pending_ops o ON o.id = d.retired_by_op WHERE o.id = ?1 AND {})",
            owns_op_copy("pm.message_id = ?2")
        ),
        params![op, message],
    )?)
}

/// Message `message` of op `old` moves to op `new` (a half-done op split,
/// #2238): the drafts marked as going with `old` whose copy is that message's
/// go with `new`. Called before the message's row changes op.
pub(crate) fn repoint_retired_in_tx(
    tx: &rusqlite::Transaction<'_>,
    old: i64,
    new: i64,
    message: i64,
) -> Result<usize, StoreError> {
    Ok(tx.execute(
        &format!(
            "UPDATE drafts SET retired_by_op = ?2 WHERE id IN (SELECT d.id FROM drafts d \
             JOIN pending_ops o ON o.id = d.retired_by_op WHERE o.id = ?1 AND {})",
            owns_op_copy("pm.message_id = ?3")
        ),
        params![old, new, message],
    )?)
}

/// Writes a new dirty draft inside `tx`, which the caller commits: on its
/// own ([`Store::create_draft`]) or with the outbox row it replaces
/// ([`Store::outbox_to_draft`], #1151).
pub(crate) fn insert_draft(
    tx: &rusqlite::Transaction<'_>,
    account: AccountId,
    fields: &DraftFields,
    message_id_header: &str,
    now: i64,
) -> Result<DraftId, StoreError> {
    tx.execute(
        "INSERT INTO drafts (account_id, to_list, cc_list, bcc_list, subject, body, \
         in_reply_to, references_list, message_id_header, next_attempt_at, updated_at, \
         priority, rich_json, forward_of, pgp_sign, pgp_encrypt, identity_id, identity_email, \
         forward_excluded, request_read_receipt, security_scheme, security_chosen, \
         keep_photo_details) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, \
         ?19, ?20, ?21, ?22)",
        params![
            account.0,
            join_lines(&fields.to),
            join_lines(&fields.cc),
            join_lines(&fields.bcc),
            fields.subject,
            fields.body,
            fields.in_reply_to,
            fields.references.join(" "),
            message_id_header,
            now,
            fields.priority.as_str(),
            fields.rich_json,
            fields.forward_of.map(|m| m.0),
            fields.security.sign,
            fields.security.encrypt,
            fields.identity_id,
            fields.identity_email,
            excluded_to_column(&fields.forward_excluded),
            fields.request_read_receipt,
            fields.security.scheme.to_column(),
            fields.security.chosen,
            fields.keep_photo_details
        ],
    )?;
    let id = DraftId(tx.last_insert_rowid());
    write_attachments(tx, id, &fields.attachments[..fitting(&fields.attachments)])?;
    Ok(id)
}

/// The draft a queued message was sent from, for Undo send (#1042).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftOrigin {
    pub account_id: AccountId,
    /// Its Message-ID, without angle brackets.
    pub message_id: String,
    /// Its uploaded copy, if it had one.
    pub server_copy: Option<ServerCopy>,
}

/// Where an uploaded copy of a draft is on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerCopy {
    pub folder: FolderId,
    pub uid: u32,
}

impl Store {
    /// The local message with `uid` in `folder`, if synced.
    pub fn message_at(
        &self,
        folder: FolderId,
        uid: u32,
    ) -> Result<Option<crate::MessageId>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT id FROM messages WHERE folder_id = ?1 AND uid = ?2",
                params![folder.0, uid],
                |r| r.get(0),
            )
            .optional()?
            .map(crate::MessageId))
    }

    /// Creates a draft for `account` with `message_id_header` (new and
    /// unique). It is dirty, so the next upload sends it.
    pub fn create_draft(
        &self,
        account: AccountId,
        fields: &DraftFields,
        message_id_header: &str,
        now: i64,
    ) -> Result<DraftId, StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        let id = insert_draft(&tx, account, fields, message_id_header, now)?;
        tx.commit()?;
        Ok(id)
    }

    /// Moves draft `id` to `account` (#1254): a new draft with `fields` and
    /// `message_id_header`, the old row deleted and an Expunge of its server
    /// copy queued on its own account, all in one transaction, so a failure
    /// changes nothing (AGENTS.md §3). `None` if `id` doesn't exist.
    pub fn move_draft(
        &self,
        id: DraftId,
        account: AccountId,
        fields: &DraftFields,
        message_id_header: &str,
        now: i64,
    ) -> Result<Option<DraftId>, StoreError> {
        let tx = self.write_tx()?;
        let Some(old) = self.draft_row(id)? else {
            return Ok(None);
        };
        let moved = insert_draft(&tx, account, fields, message_id_header, now)?;
        tx.execute("DELETE FROM drafts WHERE id = ?1", params![id.0])?;
        if let (Some(folder), Some(uid)) = (old.server_folder_id, old.server_uid) {
            let local: Option<i64> = tx
                .query_row(
                    "SELECT id FROM messages WHERE folder_id = ?1 AND uid = ?2",
                    params![folder.0, uid],
                    |r| r.get(0),
                )
                .optional()?;
            super::pending_ops::queue_in_tx(
                &tx,
                old.account_id,
                crate::OpKind::Expunge,
                folder,
                None,
                &[crate::OpMessage {
                    message_id: crate::MessageId(local.unwrap_or(0)),
                    uid,
                }],
                now,
                now,
            )?;
        }
        tx.commit()?;
        Ok(Some(moved))
    }

    /// Saves new content for a draft and marks it for upload (now, without
    /// back-off: the user is active). Returns whether it exists.
    ///
    /// Content equal to what is stored, as it would be stored, makes no new
    /// version (#1476): closing compose on a draft opened from the Drafts
    /// folder doesn't make it dirty, so no upload adds a copy back. A draft
    /// already waiting to upload is still sent now. A real change also clears
    /// a mark from a queued delete or move of its copy: the user is still
    /// working on it, so it is kept, and uploaded once that op is done or
    /// undone ([`Store::held_drafts`]).
    pub fn update_draft(
        &self,
        id: DraftId,
        fields: &DraftFields,
        now: i64,
    ) -> Result<bool, StoreError> {
        let tx = self.write_tx()?;
        let Some(stored) = self.draft_row(id)? else {
            return Ok(false);
        };
        let files = &fields.attachments[..fitting(&fields.attachments)];
        if same_text(&stored.fields, fields) && self.same_attachments(id, files)? {
            tx.execute(
                "UPDATE drafts SET attempts = 0, next_attempt_at = ?2 WHERE id = ?1 AND dirty = 1",
                params![id.0, now],
            )?;
            tx.commit()?;
            return Ok(true);
        }
        let n = tx.execute(
            "UPDATE drafts SET to_list = ?2, cc_list = ?3, bcc_list = ?4, subject = ?5, \
             body = ?6, in_reply_to = ?7, references_list = ?8, dirty = 1, attempts = 0, \
             next_attempt_at = ?9, version = version + 1, updated_at = ?9, priority = ?10, \
             rich_json = ?11, forward_of = ?12, pgp_sign = ?13, pgp_encrypt = ?14, \
             identity_id = ?15, identity_email = ?16, forward_excluded = ?17, retired_by_op = NULL, \
             request_read_receipt = ?18, security_scheme = ?19, security_chosen = ?20, \
             keep_photo_details = ?21 WHERE id = ?1",
            params![
                id.0,
                join_lines(&fields.to),
                join_lines(&fields.cc),
                join_lines(&fields.bcc),
                fields.subject,
                fields.body,
                fields.in_reply_to,
                fields.references.join(" "),
                now,
                fields.priority.as_str(),
                fields.rich_json,
                fields.forward_of.map(|m| m.0),
                fields.security.sign,
                fields.security.encrypt,
                fields.identity_id,
                fields.identity_email,
                excluded_to_column(&fields.forward_excluded),
                fields.request_read_receipt,
                fields.security.scheme.to_column(),
                fields.security.chosen,
                fields.keep_photo_details
            ],
        )?;
        // The new version's attachments replace the old ones, as many as fit.
        if n > 0 {
            tx.execute(
                "DELETE FROM draft_attachments WHERE draft_id = ?1",
                params![id.0],
            )?;
            write_attachments(&tx, id, &fields.attachments[..fitting(&fields.attachments)])?;
        }
        tx.commit()?;
        Ok(n > 0)
    }

    /// A draft that came from the server (opened from the Drafts folder, or
    /// a version changed on another device): stored clean, owning `copy`.
    pub fn import_draft(
        &self,
        account: AccountId,
        fields: &DraftFields,
        message_id_header: &str,
        copy: ServerCopy,
        is_conflict: bool,
        now: i64,
    ) -> Result<DraftId, StoreError> {
        let id = self.create_draft(account, fields, message_id_header, now)?;
        self.conn.execute(
            "UPDATE drafts SET server_folder_id = ?2, server_uid = ?3, dirty = 0, \
             is_conflict = ?4 WHERE id = ?1",
            params![id.0, copy.folder.0, copy.uid, is_conflict],
        )?;
        Ok(id)
    }

    /// The draft with its attachments, read together: never one version's text with another's
    /// files (#989 review).
    pub fn get_draft(&self, id: DraftId) -> Result<Option<Draft>, StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        let draft = self
            .draft_row(id)?
            .map(|d| self.with_attachments(d))
            .transpose()?;
        tx.commit()?;
        Ok(draft)
    }

    /// What Undo send needs to restore draft `id` as the same draft (#1042):
    /// its account, Message-ID and server copy, if it exists, without reading
    /// its files.
    pub fn draft_origin(&self, id: DraftId) -> Result<Option<DraftOrigin>, StoreError> {
        Ok(self.draft_row(id)?.map(|d| DraftOrigin {
            account_id: d.account_id,
            message_id: d.message_id_header,
            server_copy: d
                .server_folder_id
                .zip(d.server_uid)
                .map(|(folder, uid)| ServerCopy { folder, uid }),
        }))
    }

    /// The account a draft belongs to, if it exists (without reading its files).
    pub fn draft_account(&self, id: DraftId) -> Result<Option<AccountId>, StoreError> {
        Ok(self.draft_row(id)?.map(|d| d.account_id))
    }

    /// The draft's row, **without its attachments**: for what needs only the row.
    fn draft_row(&self, id: DraftId) -> Result<Option<Draft>, StoreError> {
        let sql = format!("SELECT {COLS} FROM drafts WHERE id = ?1");
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(params![id.0])?;
        rows.next()?.map(from_row).transpose()
    }

    /// Whether draft `id`'s stored files are `files`: names, types and sizes
    /// first, so a change there reads no file, then the bytes one file at a
    /// time.
    fn same_attachments(&self, id: DraftId, files: &[DraftAttachment]) -> Result<bool, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT filename, mime_type, length(bytes) FROM draft_attachments \
             WHERE draft_id = ?1 ORDER BY position",
        )?;
        let stored = stmt
            .query_map(params![id.0], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let same_shape = stored.len() == files.len()
            && stored.iter().zip(files).all(|((name, mime, len), f)| {
                *name == f.filename
                    && *mime == f.mime_type
                    && usize::try_from(*len).is_ok_and(|len| len == f.bytes.len())
            });
        if !same_shape {
            return Ok(false);
        }
        let mut stmt = self
            .conn
            .prepare("SELECT bytes FROM draft_attachments WHERE draft_id = ?1 ORDER BY position")?;
        let mut rows = stmt.query(params![id.0])?;
        for f in files {
            let Some(r) = rows.next()? else {
                return Ok(false);
            };
            if r.get::<_, Vec<u8>>(0)? != f.bytes {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// `draft` with its attachments read.
    fn with_attachments(&self, mut draft: Draft) -> Result<Draft, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT filename, mime_type, bytes FROM draft_attachments WHERE draft_id = ?1 \
             ORDER BY position",
        )?;
        let rows = stmt.query_map(params![draft.id.0], |r| {
            Ok(DraftAttachment {
                filename: r.get(0)?,
                mime_type: r.get(1)?,
                bytes: r.get(2)?,
            })
        })?;
        draft.fields.attachments = rows.collect::<Result<_, _>>()?;
        Ok(draft)
    }

    /// The draft with this Message-ID (without angle brackets), if any, **without its
    /// attachments** (finding it needs only the row; [`Self::get_draft`] reads them).
    pub fn find_draft(&self, message_id_header: &str) -> Result<Option<Draft>, StoreError> {
        let id: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM drafts WHERE message_id_header = ?1",
                params![message_id_header],
                |r| r.get(0),
            )
            .optional()?;
        match id {
            Some(id) => self.draft_row(DraftId(id)),
            None => Ok(None),
        }
    }

    /// The account's drafts, most recently changed first, **without their attachments**
    /// (`fields.attachments` is empty; #989 review): a list, a count or the uploader's queue never
    /// holds every draft's files at once. [`Self::get_draft`] reads one draft with them.
    pub fn list_drafts(&self, account: AccountId) -> Result<Vec<Draft>, StoreError> {
        let sql = format!(
            "SELECT {COLS} FROM drafts WHERE account_id = ?1 ORDER BY updated_at DESC, id DESC"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(params![account.0])?;
        let mut drafts = Vec::new();
        while let Some(r) = rows.next()? {
            drafts.push(from_row(r)?);
        }
        Ok(drafts)
    }

    /// The drafts matching `fts`, an FTS5 `MATCH` expression of quoted terms
    /// as message search builds it (#1300), most recently changed first, at
    /// most `limit`, **without their attachments**. Only `account`'s drafts
    /// if set, and only those of accounts whose address or name contains
    /// `account_name` (`account:`, as message search reads it). With
    /// `folder` (`in:`, its value and whether it names the Drafts role), a
    /// draft counts as in its account's Drafts folder: it is kept when the
    /// value names that role or is part of that folder's name, as message
    /// search reads `in:`. With `has_attachment`, only drafts with files.
    /// Drafts that go with a queued delete or move are
    /// left out, as the Local drafts list leaves them out, and so is a draft
    /// already listed as a message: one of `shown` in its account is its
    /// stored server copy, or has its `Message-ID` (another copy of it, as
    /// message search keeps one copy of each message).
    ///
    /// Drafts have no index: the in-scope ones are put in a `TEMP` FTS5 table
    /// with `messages_fts`'s tokenizer and columns, so a draft matches exactly
    /// when a message with the same text would (diacritics, prefixes,
    /// phrases, column filters). `to_text` holds the To, Cc and Bcc lines:
    /// a message's holds only To and Cc, but a draft's Bcc is the user's own,
    /// so `to:` finds a draft by a Bcc recipient (#1740 review),
    /// `from_text` the name and address it goes out with (its JMAP
    /// identity's name, else the account's, as sending reads them; #1740
    /// self-review), `attachment_names` the names
    /// of its files, as `messages_fts` holds a message's. The table lives
    /// only in this call's transaction: the schema doesn't change.
    #[allow(clippy::too_many_arguments)]
    pub fn search_drafts(
        &self,
        account: Option<AccountId>,
        account_name: Option<&str>,
        folder: Option<(&str, bool)>,
        fts: &str,
        has_attachment: bool,
        shown: &[crate::MessageId],
        limit: u32,
    ) -> Result<Vec<Draft>, StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute_batch(
            "DROP TABLE IF EXISTS temp.draft_search; \
             CREATE VIRTUAL TABLE temp.draft_search USING fts5(\
                 subject, from_text, to_text, body_text, attachment_names, \
                 tokenize = 'unicode61 remove_diacritics 2')",
        )?;
        let shown = format!(
            "[{}]",
            shown
                .iter()
                .map(|id| id.0.to_string())
                .collect::<Vec<_>>()
                .join(",")
        );
        tx.execute(
            &format!(
                "INSERT INTO temp.draft_search \
                     (rowid, subject, from_text, to_text, body_text, attachment_names) \
                 SELECT d.id, d.subject, \
                     coalesce(nullif(trim((SELECT i.name FROM jmap_identities i \
                         WHERE i.account_id = d.account_id AND i.identity_id = d.identity_id)), ''), \
                         a.display_name) \
                     || ' ' || coalesce(nullif(d.identity_email, ''), a.email), \
                     d.to_list || ' ' || d.cc_list || ' ' || d.bcc_list, d.body, \
                     coalesce((SELECT group_concat(da.filename, ' ') FROM \
                         (SELECT filename FROM draft_attachments WHERE draft_id = d.id \
                         ORDER BY position) da), '') \
                 FROM drafts d JOIN accounts a ON a.id = d.account_id \
                 WHERE (?1 IS NULL OR d.account_id = ?1) \
                 AND (?2 IS NULL \
                     OR lower(a.email) LIKE '%' || lower(?2) || '%' ESCAPE '\\' \
                     OR lower(a.display_name) LIKE '%' || lower(?2) || '%' ESCAPE '\\' \
                     OR lower(shown_name(a.display_name)) LIKE '%' || lower(?2) || '%' ESCAPE '\\') \
                 AND NOT EXISTS (SELECT 1 FROM pending_ops o WHERE o.id = d.retired_by_op \
                     AND {owns}) \
                 AND (?4 IS NULL OR ?5 \
                     OR EXISTS (SELECT 1 FROM folders f WHERE f.account_id = d.account_id \
                         AND f.role = 'drafts' \
                         AND lower(f.display_name) LIKE '%' || lower(?4) || '%' ESCAPE '\\')) \
                 AND (NOT ?6 OR EXISTS (SELECT 1 FROM draft_attachments x WHERE x.draft_id = d.id)) \
                 AND NOT EXISTS (SELECT 1 FROM messages m JOIN folders f ON f.id = m.folder_id \
                     WHERE f.account_id = d.account_id \
                     AND m.id IN (SELECT value FROM json_each(?3)) \
                     AND ((m.folder_id = d.server_folder_id AND m.uid = d.server_uid) \
                         OR (d.message_id_header <> '' \
                             AND m.message_id_header = d.message_id_header)))",
                owns = owns_op_copy("1")
            ),
            params![
                account.map(|a| a.0),
                account_name.map(super::search::like_literal),
                shown,
                folder.map(|(name, _)| super::search::like_literal(name)),
                folder.is_some_and(|(_, drafts)| drafts),
                has_attachment,
            ],
        )?;
        let sql = format!(
            "SELECT {COLS} FROM drafts WHERE id IN \
             (SELECT rowid FROM temp.draft_search WHERE draft_search MATCH ?1) \
             ORDER BY updated_at DESC, id DESC LIMIT ?2"
        );
        let mut drafts = Vec::new();
        {
            let mut stmt = tx.prepare(&sql)?;
            let mut rows = stmt.query(params![fts, limit])?;
            while let Some(r) = rows.next()? {
                drafts.push(from_row(r)?);
            }
        }
        tx.execute_batch("DROP TABLE temp.draft_search")?;
        tx.commit()?;
        Ok(drafts)
    }

    /// The account's drafts that go with a queued delete or move of their copy
    /// (#1476): the draft goes once that op is done, and the Local drafts list
    /// leaves them out. An Undo makes them ordinary drafts again.
    pub fn retiring_drafts(&self, account: AccountId) -> Result<Vec<DraftId>, StoreError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT d.id FROM drafts d JOIN pending_ops o ON o.id = d.retired_by_op \
             WHERE d.account_id = ?1 AND {owns}",
            owns = owns_op_copy("1")
        ))?;
        let rows = stmt.query_map(params![account.0], |r| r.get(0).map(DraftId))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The account's drafts whose copy a queued delete or move still holds
    /// (#1476), whether they go with it or were edited since: no upload sends
    /// them meanwhile, since replacing the copy would take it from under that
    /// op (and from an Undo of it). An edited one uploads once the op is done
    /// or undone.
    pub fn held_drafts(&self, account: AccountId) -> Result<Vec<DraftId>, StoreError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT DISTINCT d.id FROM drafts d JOIN pending_ops o \
             ON o.account_id = d.account_id AND o.kind IN ('move', 'expunge') \
             WHERE d.account_id = ?1 AND {owns}",
            owns = owns_op_copy("1")
        ))?;
        let rows = stmt.query_map(params![account.0], |r| r.get(0).map(DraftId))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// UIDs in `folder` that belong to drafts other than `except`.
    pub fn draft_uids_in(&self, folder: FolderId, except: DraftId) -> Result<Vec<u32>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT server_uid FROM drafts WHERE server_folder_id = ?1 AND id != ?2 \
             AND server_uid IS NOT NULL",
        )?;
        let mut rows = stmt.query(params![folder.0, except.0])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(narrow(r.get(0)?, "server_uid")?);
        }
        Ok(out)
    }

    /// Records an upload of `version`: the draft's copy is now `copy` (or
    /// unknown, without UIDPLUS and a failed search). Clears `dirty` only if
    /// nothing was saved since that version was sent.
    pub fn draft_uploaded(
        &self,
        id: DraftId,
        version: i64,
        folder: FolderId,
        uid: Option<u32>,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE drafts SET server_folder_id = ?2, server_uid = ?3, attempts = 0, \
             dirty = CASE WHEN version = ?4 THEN 0 ELSE dirty END, \
             upload_folder_id = NULL, upload_uidvalidity = NULL, upload_first_uidnext = NULL, \
             upload_uidnext = NULL, upload_version = NULL, upload_hashes = NULL, \
             upload_field_hashes = NULL WHERE id = ?1",
            params![id.0, folder.0, uid, version],
        )?;
        Ok(())
    }

    /// Records an upload of `version` to `folder` whose copy's UID is
    /// unknown (#2484: no UIDPLUS, and the search after the APPEND found no
    /// new copy or gave no answer). As [`Store::draft_uploaded`] with no
    /// UID, but the floor stays: it is the only record of that copy, so the
    /// next upload of this version adopts it, a newer version's upload
    /// deletes it, and a delete or send of the draft leaves it to
    /// [`Store::draft_upload_leftovers`].
    pub fn draft_uploaded_copy_unknown(
        &self,
        id: DraftId,
        version: i64,
        folder: FolderId,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE drafts SET server_folder_id = ?2, server_uid = NULL, attempts = 0, \
             dirty = CASE WHEN version = ?3 THEN 0 ELSE dirty END WHERE id = ?1",
            params![id.0, folder.0, version],
        )?;
        Ok(())
    }

    /// Records where a draft whose copy's UID is unknown has that copy
    /// (#2484, #2514 review): `Some(folder)` when a floor is its record,
    /// `None` when nothing records it, so the draft counts as never
    /// uploaded. A draft whose copy's UID is known is left as it is.
    pub fn draft_copy_uid_unknown(
        &self,
        id: DraftId,
        folder: Option<FolderId>,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE drafts SET server_folder_id = ?2 WHERE id = ?1 AND server_uid IS NULL",
            params![id.0, folder.map(|f| f.0)],
        )?;
        Ok(())
    }

    /// [`Store::draft_uploaded`] for an upload that left copies the server
    /// wouldn't send (#2476 review): in the same transaction, the draft's
    /// floor goes to [`Store::draft_upload_leftovers`] first, as a deleted
    /// draft's does, so the next upload pass still deletes those copies once
    /// it can read them, rather than meet them later as another client's.
    /// Only with the new copy's UID known: with it unknown, the floor stays
    /// ([`Store::draft_uploaded_copy_unknown`], #2484), as a leftover could
    /// match that copy and delete it.
    pub fn draft_uploaded_leaving_leftovers(
        &self,
        id: DraftId,
        version: i64,
        folder: FolderId,
        uid: u32,
    ) -> Result<(), StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        Self::leave_upload_leftovers(&tx, id)?;
        tx.execute(
            "UPDATE drafts SET server_folder_id = ?2, server_uid = ?3, attempts = 0, \
             dirty = CASE WHEN version = ?4 THEN 0 ELSE dirty END, \
             upload_folder_id = NULL, upload_uidvalidity = NULL, upload_first_uidnext = NULL, \
             upload_uidnext = NULL, upload_version = NULL, upload_hashes = NULL, \
             upload_field_hashes = NULL WHERE id = ?1",
            params![id.0, folder.0, uid, version],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Moves the draft's floor to [`Store::draft_upload_leftovers`] and
    /// clears it, in one transaction (#2476 review).
    pub fn leave_draft_upload_leftovers(&self, id: DraftId) -> Result<(), StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        Self::leave_upload_leftovers(&tx, id)?;
        tx.execute(
            "UPDATE drafts SET upload_folder_id = NULL, upload_uidvalidity = NULL, \
             upload_first_uidnext = NULL, upload_uidnext = NULL, upload_version = NULL, \
             upload_hashes = NULL, upload_field_hashes = NULL WHERE id = ?1",
            params![id.0],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The row the `drafts_upload_leftover` trigger (migration 0065) writes
    /// for a deleted draft, written for a live one.
    fn leave_upload_leftovers(
        tx: &rusqlite::Transaction<'_>,
        id: DraftId,
    ) -> Result<(), StoreError> {
        tx.execute(
            "INSERT INTO draft_upload_leftovers \
             (account_id, folder_id, uidvalidity, first_uidnext, message_id_header, hashes, \
             field_hashes) \
             SELECT account_id, upload_folder_id, upload_uidvalidity, upload_first_uidnext, \
             message_id_header, coalesce(upload_hashes, x''), \
             coalesce(upload_field_hashes, x'') FROM drafts \
             WHERE id = ?1 AND upload_folder_id IS NOT NULL \
             AND upload_uidvalidity IS NOT NULL AND upload_first_uidnext IS NOT NULL",
            params![id.0],
        )?;
        Ok(())
    }

    /// Where the draft's unfinished uploads began, or `None` when none is
    /// unfinished (#2205).
    pub fn draft_upload_floor(&self, id: DraftId) -> Result<Option<DraftUploadFloor>, StoreError> {
        let row = self
            .conn
            .query_row(
                "SELECT upload_folder_id, upload_uidvalidity, upload_first_uidnext, \
                 upload_uidnext, upload_version, upload_hashes, upload_field_hashes FROM drafts WHERE id = ?1",
                params![id.0],
                |r| {
                    Ok((
                        r.get::<_, Option<i64>>(0)?,
                        r.get::<_, Option<i64>>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                        r.get::<_, Option<i64>>(4)?,
                        r.get::<_, Option<Vec<u8>>>(5)?,
                        r.get::<_, Option<Vec<u8>>>(6)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            Some(folder),
            Some(validity),
            Some(first),
            Some(next),
            Some(version),
            blob,
            field_blob,
        )) = row
        else {
            return Ok(None);
        };
        Ok(Some(DraftUploadFloor {
            folder: FolderId(folder),
            uidvalidity: narrow(validity, "upload_uidvalidity")?,
            first_uidnext: narrow(first, "upload_first_uidnext")?,
            uidnext: narrow(next, "upload_uidnext")?,
            version,
            hashes: hashes_from(&blob.unwrap_or_default()),
            field_hashes: hashes_from(&field_blob.unwrap_or_default()),
        }))
    }

    /// Floors of the account's drafts deleted with an upload unfinished
    /// (#2205), oldest first: their copies at or above the floor are still to
    /// remove.
    pub fn draft_upload_leftovers(
        &self,
        account: AccountId,
    ) -> Result<Vec<DraftUploadLeftover>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, folder_id, uidvalidity, first_uidnext, message_id_header, hashes, \
             unread_passes, field_hashes FROM draft_upload_leftovers \
             WHERE account_id = ?1 ORDER BY id",
        )?;
        let mut rows = stmt.query(params![account.0])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(DraftUploadLeftover {
                id: r.get(0)?,
                folder: FolderId(r.get(1)?),
                uidvalidity: narrow(r.get(2)?, "uidvalidity")?,
                first_uidnext: narrow(r.get(3)?, "first_uidnext")?,
                message_id_header: r.get(4)?,
                hashes: hashes_from(&r.get::<_, Vec<u8>>(5)?),
                unread_passes: narrow(r.get(6)?, "unread_passes")?,
                field_hashes: hashes_from(&r.get::<_, Vec<u8>>(7)?),
            });
        }
        Ok(out)
    }

    /// Entry `id`'s copies came back unread in a pass at `now` (#2478): adds
    /// one to its count, which stops at `u32::MAX`, only when at least
    /// `spacing` seconds have passed since the pass that last counted (#2517),
    /// so a short outage costs one. A clock that went back never counts, and a
    /// last time in the future (a clock that jumped ahead, then was set right)
    /// is taken as now, not kept: it would freeze the count (#2794 review).
    /// Returns the count (0 when the entry is gone).
    pub fn note_draft_upload_leftover_unread(
        &self,
        id: i64,
        now: i64,
        spacing: i64,
    ) -> Result<u32, StoreError> {
        let count: Option<i64> = self
            .conn
            .query_row(
                "UPDATE draft_upload_leftovers \
                 SET unread_passes = CASE WHEN unread_last_at = 0 OR (?2 >= unread_last_at AND ?2 - unread_last_at >= ?3) \
                         THEN min(unread_passes + 1, 4294967295) ELSE unread_passes END, \
                     unread_last_at = CASE WHEN unread_last_at = 0 OR ?2 < unread_last_at \
                             OR ?2 - unread_last_at >= ?3 \
                         THEN ?2 ELSE unread_last_at END \
                 WHERE id = ?1 RETURNING unread_passes",
                params![id, now, spacing],
                |r| r.get(0),
            )
            .optional()?;
        count.map_or(Ok(0), |c| narrow(c, "unread_passes"))
    }

    /// The leftovers of [`Store::draft_upload_leftovers`] entry `id` are gone,
    /// or can no longer be told apart.
    pub fn forget_draft_upload_leftover(&self, id: i64) -> Result<(), StoreError> {
        self.conn.execute(
            "DELETE FROM draft_upload_leftovers WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    /// Records where an upload try begins, before its APPEND (#2205), or
    /// with `None` that no try is unfinished. [`Store::draft_uploaded`]
    /// clears it too.
    pub fn set_draft_upload_floor(
        &self,
        id: DraftId,
        floor: Option<&DraftUploadFloor>,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE drafts SET upload_folder_id = ?2, upload_uidvalidity = ?3, \
             upload_first_uidnext = ?4, upload_uidnext = ?5, upload_version = ?6, \
             upload_hashes = ?7, upload_field_hashes = ?8 WHERE id = ?1",
            params![
                id.0,
                floor.map(|f| f.folder.0),
                floor.map(|f| f.uidvalidity),
                floor.map(|f| f.first_uidnext),
                floor.map(|f| f.uidnext),
                floor.map(|f| f.version),
                floor.map(|f| hashes_blob(&f.hashes)),
                floor.map(|f| hashes_blob(&f.field_hashes))
            ],
        )?;
        Ok(())
    }

    /// The upload failed for now: try again at `next_attempt_at`, or with
    /// `DRAFT_PARKED` once the draft is saved again.
    pub fn defer_draft(
        &self,
        id: DraftId,
        attempts: u32,
        next_attempt_at: i64,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE drafts SET attempts = ?2, next_attempt_at = ?3 WHERE id = ?1",
            params![id.0, attempts, next_attempt_at],
        )?;
        Ok(())
    }

    /// Parks `version` of the draft until its next save (`DRAFT_PARKED`,
    /// #2574). Only that version: a save since then keeps its own retry
    /// time, so a fix made meanwhile isn't parked with it (#2609 review).
    pub fn park_draft(&self, id: DraftId, version: i64) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE drafts SET attempts = ?3, next_attempt_at = ?4 WHERE id = ?1 AND version = ?2",
            params![id.0, version, u32::MAX, DRAFT_PARKED],
        )?;
        Ok(())
    }

    /// Deletes the draft. Returns where its server copy was, so the caller
    /// can delete that too.
    pub fn delete_draft(&self, id: DraftId) -> Result<Option<ServerCopy>, StoreError> {
        let copy = self.draft_row(id)?.and_then(|d| {
            Some(ServerCopy {
                folder: d.server_folder_id?,
                uid: d.server_uid?,
            })
        });
        self.conn
            .execute("DELETE FROM drafts WHERE id = ?1", params![id.0])?;
        Ok(copy)
    }
}
