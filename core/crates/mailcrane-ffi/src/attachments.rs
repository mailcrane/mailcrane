//! Saving attachments for the apps (M2-04).

use mailcrane_core::attachments::{self, AttachmentError};
use std::sync::Arc;

use mailcrane_core::secret_at_rest::KeyWrap;
use mailcrane_store::{MessageId, Store};

use crate::messages::{decrypted_entity, EntityRead, PROTECTED_PART_PREFIX};

/// Why an attachment couldn't be saved.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum AttachmentFailure {
    /// The message isn't downloaded, or has no such part.
    #[error("attachment not found")]
    NotFound,
    /// The file couldn't be written, or the database failed.
    #[error("storage failure")]
    Storage,
    /// The part is inside an encrypted message whose keys need the user's
    /// screen lock first (#2222): the apps ask for it, then save again.
    #[error("authentication required")]
    AuthenticationRequired,
    /// The part is inside an encrypted message whose secret keys can't be
    /// unlocked on this device any more (#2777): the platform key that wrapped
    /// them is gone or invalidated (the screen lock was removed, say). Setting
    /// a lock again doesn't bring them back; the apps say to remove them and
    /// create or import a key again.
    #[error("keys unavailable")]
    KeysUnavailable,
}

impl From<AttachmentError> for AttachmentFailure {
    fn from(e: AttachmentError) -> Self {
        match e {
            AttachmentError::NotFound | AttachmentError::Unreadable => Self::NotFound,
            AttachmentError::Io | AttachmentError::Store(_) => Self::Storage,
        }
    }
}

/// Writes attachment `part_id` (from `MessageDetail.attachments`) of a
/// downloaded message into `dest_dir` (which must exist) under a safe name,
/// never overwriting a file, and returns the file's path. Reads only the
/// database.
///
/// A part inside an OpenPGP message's encrypted entity (#526) is decrypted
/// again, in memory, and its plaintext is written to `dest_dir`, which is
/// then on disk. The caller deletes it when it's done: the Android app
/// writes these to their own cache folder, deleted when the message closes
/// and at start-up. Unwrapping may block, so call this off the main thread.
#[uniffi::export]
pub fn save_attachment(
    db_path: String,
    message_id: i64,
    part_id: String,
    dest_dir: String,
) -> Result<String, AttachmentFailure> {
    let kw = crate::key_wrap::key_wrap().ok();
    save_attachment_with(&db_path, message_id, &part_id, &dest_dir, kw.as_ref())
}

pub(crate) fn save_attachment_with(
    db_path: &str,
    message_id: i64,
    part_id: &str,
    dest_dir: &str,
    kw: Option<&Arc<dyn KeyWrap>>,
) -> Result<String, AttachmentFailure> {
    let store = Store::open(db_path).map_err(|_| AttachmentFailure::Storage)?;
    let id = MessageId(message_id);
    let dest = std::path::Path::new(dest_dir);
    let path = match part_id.strip_prefix(PROTECTED_PART_PREFIX) {
        Some(inner) => {
            match decrypted_entity(&store, id, kw).map_err(|_| AttachmentFailure::Storage)? {
                EntityRead::Decrypted(entity) => {
                    attachments::save_attachment_from(entity.bytes(), inner, dest)?
                }
                EntityRead::NeedsAuthentication => {
                    return Err(AttachmentFailure::AuthenticationRequired)
                }
                EntityRead::KeysUnavailable => return Err(AttachmentFailure::KeysUnavailable),
                EntityRead::Absent => return Err(AttachmentFailure::NotFound),
            }
        }
        None => attachments::save_attachment(&store, id, part_id, dest)?,
    };
    Ok(path.to_string_lossy().into_owned())
}

/// A safe file name made from a sender's (see the core's rules).
#[uniffi::export]
pub fn sanitize_filename(name: String) -> String {
    attachments::sanitize_filename(&name)
}

/// Whether opening the attachment in another app asks the user first
/// (#1264): `name` is the sender's, `saved_name` the one the file was saved
/// under, `mime_type` the declared type (any case, parameters allowed).
#[uniffi::export]
pub fn attachment_asks_first(name: String, saved_name: String, mime_type: String) -> bool {
    attachments::asks_before_opening(&name, &saved_name, &mime_type)
}
