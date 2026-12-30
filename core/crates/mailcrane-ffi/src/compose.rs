//! Writing and sending a new message (M2-02), as the apps see it.
//!
//! The apps keep recipients as chips. [`parse_recipients`] turns typed text
//! into chips, [`validate_recipients`] checks a draft, and [`send`] builds
//! and sends it. All address and message rules live in the core.

use mailcrane_core::compose::{self as core, PreparedSend};
use mailcrane_core::secrets::SecretStore;
use mailcrane_mime::AddressProblem;
use mailcrane_store::{AccountId, SignInScope, Store};

use std::sync::atomic::{AtomicBool, Ordering};

use mailcrane_core::pgp::autocrypt::Recommendation;
use mailcrane_smime::{KeyOpsError, SmimeKeyOps};

use crate::autocrypt::AutocryptRecommendation;
use crate::secrets;
use crate::settings::SettingsFailure;
use crate::smime_keys::ForeignSmimeKeys;
use crate::sync::{SyncErrorKind, SyncFailure};

/// An account the user can send from.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AccountSummary {
    pub id: i64,
    pub email: String,
    /// Empty when the user gave no name. As From sends it: a name stored
    /// before #1775 with a bidi override comes without it (#1831).
    pub display_name: String,
    /// The account's marker colour (0–7): the one the user chose (M4-20),
    /// else the automatic one.
    #[uniffi(default = 0)]
    pub color: u32,
    /// A server signed the account out (#766): a rejected login, or a
    /// refused OAuth refresh (#663). Show "Sign in again". Read from the
    /// store's `sign_in_needed`, plus the refresh-token check for an OAuth
    /// account signed out before that was recorded.
    #[uniffi(default = false)]
    pub needs_sign_in: bool,
    /// Signed out for receiving (#766): sync and live updates make no login,
    /// so the Unified Inbox skips it and shows its sign-in (#770). A refused
    /// OAuth refresh counts for both receiving and sending.
    #[uniffi(default = false)]
    pub receiving_signed_out: bool,
    /// Signed out for sending only matters to the outbox and compose: mail
    /// still arrives (#766).
    #[uniffi(default = false)]
    pub sending_signed_out: bool,
    /// Signs in with a password, not an OAuth provider: "Sign in again"
    /// opens Update password (#766).
    #[uniffi(default = false)]
    pub signs_in_with_password: bool,
    /// The account has a server to send through: false for one kept on
    /// this device only (#289), which compose doesn't offer to send from
    /// (#1493). Unreadable: true, so a real account is never hidden and the
    /// send itself reports what's wrong.
    #[uniffi(default = true)]
    pub can_send: bool,
}

/// Lists the accounts in the database, oldest first, for the From picker.
#[uniffi::export]
pub fn list_accounts(db_path: String) -> Result<Vec<AccountSummary>, SyncFailure> {
    let storage = || SyncFailure::Failed {
        kind: SyncErrorKind::Storage,
    };
    let store = Store::open(&db_path).map_err(|_| storage())?;
    let accounts = store.list_accounts().map_err(|_| storage())?;
    let colors = crate::messages::marker_colors(&store).map_err(|_| storage())?;
    // Unreadable secure storage hides the banner rather than the accounts.
    let secrets = secrets::secret_store_for(&store).ok();
    Ok(accounts
        .into_iter()
        .map(|a| {
            // The scopes the server signed out (#766). Unreadable: none, so the
            // account still lists and syncing reports what's wrong.
            let scopes: Vec<SignInScope> = store
                .sign_in_needed(a.id)
                .map(|n| n.into_iter().map(|r| r.scope).collect())
                .unwrap_or_default();
            // A refresh token gone without a recorded sign-out (deleted before
            // this version, say) signs out every scope (#867 review).
            let token_gone = secrets.as_ref().is_some_and(|s| {
                mailcrane_core::account::credentials::needs_sign_in(&store, s.as_ref(), a.id)
                    .unwrap_or(false)
            });
            let receiving = token_gone || scopes.contains(&SignInScope::Receiving);
            let sending = token_gone || scopes.contains(&SignInScope::Sending);
            AccountSummary {
                id: a.id.0,
                needs_sign_in: token_gone || !scopes.is_empty(),
                receiving_signed_out: receiving,
                sending_signed_out: sending,
                // Unreadable: not shown as a password account (#895 review).
                signs_in_with_password: store
                    .oauth_provider(a.id)
                    .is_ok_and(|provider| provider.is_none()),
                can_send: !store.is_local_account(a.id).unwrap_or(false),
                email: a.details.email,
                display_name: mailcrane_core::account::display_name::shown_display_name(
                    &a.details.display_name,
                ),
                color: crate::messages::marker_color(&colors, a.id.0),
            }
        })
        .collect())
}

/// What is wrong with a typed recipient.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RecipientProblem {
    MissingAt,
    InvalidLocalPart,
    InvalidDomain,
    ControlCharacter,
    NonAscii,
    Malformed,
    TooLong,
    TooMany,
}

impl From<AddressProblem> for RecipientProblem {
    fn from(p: AddressProblem) -> Self {
        match p {
            AddressProblem::MissingAt => Self::MissingAt,
            AddressProblem::InvalidLocalPart => Self::InvalidLocalPart,
            AddressProblem::InvalidDomain => Self::InvalidDomain,
            AddressProblem::ControlCharacter => Self::ControlCharacter,
            AddressProblem::NonAscii => Self::NonAscii,
            AddressProblem::Malformed => Self::Malformed,
            AddressProblem::TooLong => Self::TooLong,
            AddressProblem::TooMany => Self::TooMany,
        }
    }
}

/// One typed recipient, ready to show as a chip.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RecipientEntry {
    /// The entry as typed, trimmed. Put this back in the draft unchanged.
    pub text: String,
    /// Display name; empty when there is none or the entry is invalid.
    pub name: String,
    /// The address; empty when the entry is invalid.
    pub email: String,
    /// `None` when the entry is a valid address.
    pub problem: Option<RecipientProblem>,
}

/// Typed text split into finished entries and what is still being typed.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RecipientInput {
    pub entries: Vec<RecipientEntry>,
    /// Text after the last comma or semicolon. Empty when `whole` was set.
    pub rest: String,
}

/// Splits typed recipient text at commas and semicolons (not those inside
/// quotes or `<…>`). With `whole` set, the text after the last separator is
/// an entry too; use that when the field loses focus or before sending.
#[uniffi::export]
pub fn parse_recipients(text: String, whole: bool) -> RecipientInput {
    let split = mailcrane_mime::split_address_list(&text, whole);
    let entries = split
        .entries
        .into_iter()
        .map(|e| match e.result {
            Ok(a) => RecipientEntry {
                text: e.text,
                name: a.name.unwrap_or_default(),
                email: a.email,
                problem: None,
            },
            Err(p) => RecipientEntry {
                text: e.text,
                name: String::new(),
                email: String::new(),
                problem: Some(p.into()),
            },
        })
        .collect();
    RecipientInput {
        entries,
        rest: split.rest,
    }
}

/// A new message. Recipients are entries as `parse_recipients` returned
/// them (their `text`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ComposeDraft {
    pub account_id: i64,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub body_text: String,
    /// For a reply: the Message-ID replied to. Set by `prepare_reply`; keep
    /// it when sending.
    #[uniffi(default = None)]
    pub in_reply_to: Option<String>,
    /// For a reply: the thread's Message-IDs. Set by `prepare_reply`.
    #[uniffi(default = [])]
    pub references: Vec<String>,
    /// Files to attach (M2-04).
    #[uniffi(default = [])]
    pub attachments: Vec<ComposeAttachment>,
    /// For a forward: the original message, whose attachments go along.
    /// Set by `prepare_reply`; keep it when sending.
    #[uniffi(default = None)]
    pub forward_attachments_of: Option<i64>,
    /// For a forward: the original's files the user removed (#1349), by
    /// `ForwardedFile.position` from `forward_attachments`.
    #[uniffi(default = [])]
    pub forward_excluded: Vec<u32>,
    /// Rich text (M2-09). When set, the message is sent as plain text plus
    /// HTML made from it; keep `body_text` as its plain version
    /// (`rich_to_plain`) for drafts.
    #[uniffi(default = None)]
    pub rich: Option<RichDoc>,
    /// The priority to send it with (#264). High and Low mark the message;
    /// Normal adds nothing.
    pub priority: crate::messages::Priority,
    /// Whether to ask for a read receipt (#264, RFC 8098 §2.1): adds
    /// `Disposition-Notification-To` with the sender's address. Kept on a
    /// saved draft.
    #[uniffi(default = false)]
    pub request_read_receipt: bool,
    /// Whether to sign or encrypt it, with OpenPGP (#527) or S/MIME (#668);
    /// `None` sends it as it is. A protected message goes through the outbox
    /// (`send_via_outbox`, `enqueue_with_delay`, `schedule_message`).
    #[uniffi(default = None)]
    pub security: Option<ComposeSecurity>,
    /// The JMAP identity to send as (#1661): from `prepare_reply` or
    /// `default_identity`, or the user's pick in the From picker. `None`
    /// sends from the account's address. Kept on a saved draft.
    #[uniffi(default = None)]
    pub identity: Option<crate::identities::ComposeIdentity>,
    /// Send attached photos as they are (#3013). `false` removes their
    /// location, camera and owner details from every copy sent or saved to
    /// the server; the user's files and the draft on this device keep them.
    /// Kept on a saved draft. Last, so positional constructors still work.
    #[uniffi(default = false)]
    pub keep_photo_details: bool,
}

/// The signing and encryption choices for a message being sent (#527, #668).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, uniffi::Record)]
pub struct ComposeSecurity {
    /// Sign it with the sender's own key.
    pub sign: bool,
    /// Encrypt it to every recipient and the sender.
    pub encrypt: bool,
    /// The user confirmed sending it unencrypted (signed, if `sign`) when
    /// a recipient's key is missing; otherwise that send fails with
    /// `SendFailure::MissingKeys`.
    pub allow_unencrypted: bool,
    /// Which scheme signs and encrypts it (#668): the user's pick, or
    /// [`choose_scheme`]'s. `None` is OpenPGP, what a caller written before
    /// S/MIME sends (UniFFI can't default a record field to an enum value).
    /// Kept on a saved draft and a queued message; the send never switches it.
    #[uniffi(default = None)]
    pub scheme: Option<SecurityScheme>,
}

/// The scheme that signs and encrypts a message (#668).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SecurityScheme {
    /// OpenPGP (#527), with the account's own key on this device.
    OpenPgp,
    /// S/MIME, with the account's own certificate and its key in the
    /// platform keystore (`install_smime_keys`).
    Smime,
}

impl From<SecurityScheme> for core::Scheme {
    fn from(s: SecurityScheme) -> Self {
        match s {
            SecurityScheme::OpenPgp => Self::OpenPgp,
            SecurityScheme::Smime => Self::Smime,
        }
    }
}

impl From<core::Scheme> for SecurityScheme {
    fn from(s: core::Scheme) -> Self {
        match s {
            core::Scheme::OpenPgp => Self::OpenPgp,
            core::Scheme::Smime => Self::Smime,
        }
    }
}

impl From<ComposeSecurity> for core::ComposeSecurity {
    fn from(s: ComposeSecurity) -> Self {
        Self {
            sign: s.sign,
            encrypt: s.encrypt,
            allow_unencrypted: s.allow_unencrypted,
            scheme: s.scheme.map(Into::into).unwrap_or_default(),
        }
    }
}

impl From<core::ComposeSecurity> for ComposeSecurity {
    fn from(s: core::ComposeSecurity) -> Self {
        Self {
            sign: s.sign,
            encrypt: s.encrypt,
            allow_unencrypted: s.allow_unencrypted,
            scheme: Some(s.scheme.into()),
        }
    }
}

/// A run of text with the same formatting.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RichSpan {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    /// Only `https:`, `http:` and `mailto:` links are kept.
    pub link: Option<String>,
}

/// A block of rich text.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum RichBlock {
    Paragraph { spans: Vec<RichSpan> },
    BulletList { items: Vec<Vec<RichSpan>> },
    NumberedList { items: Vec<Vec<RichSpan>> },
}

/// A rich-text message body.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RichDoc {
    pub blocks: Vec<RichBlock>,
}

fn core_spans(spans: Vec<RichSpan>) -> Vec<mailcrane_mime::richtext::Span> {
    spans
        .into_iter()
        .map(|s| mailcrane_mime::richtext::Span {
            text: s.text,
            bold: s.bold,
            italic: s.italic,
            link: s.link,
        })
        .collect()
}

impl From<RichDoc> for mailcrane_mime::richtext::RichDoc {
    fn from(d: RichDoc) -> Self {
        use mailcrane_mime::richtext::Block;
        Self {
            blocks: d
                .blocks
                .into_iter()
                .map(|b| match b {
                    RichBlock::Paragraph { spans } => Block::Paragraph(core_spans(spans)),
                    RichBlock::BulletList { items } => {
                        Block::BulletList(items.into_iter().map(core_spans).collect())
                    }
                    RichBlock::NumberedList { items } => {
                        Block::NumberedList(items.into_iter().map(core_spans).collect())
                    }
                })
                .collect(),
        }
    }
}

fn ffi_spans(spans: Vec<mailcrane_mime::richtext::Span>) -> Vec<RichSpan> {
    spans
        .into_iter()
        .map(|s| RichSpan {
            text: s.text,
            bold: s.bold,
            italic: s.italic,
            link: s.link,
        })
        .collect()
}

impl From<mailcrane_mime::richtext::RichDoc> for RichDoc {
    fn from(d: mailcrane_mime::richtext::RichDoc) -> Self {
        use mailcrane_mime::richtext::Block;
        Self {
            blocks: d
                .blocks
                .into_iter()
                .map(|b| match b {
                    Block::Paragraph(spans) => RichBlock::Paragraph {
                        spans: ffi_spans(spans),
                    },
                    Block::BulletList(items) => RichBlock::BulletList {
                        items: items.into_iter().map(ffi_spans).collect(),
                    },
                    Block::NumberedList(items) => RichBlock::NumberedList {
                        items: items.into_iter().map(ffi_spans).collect(),
                    },
                })
                .collect(),
        }
    }
}

/// The plain-text version of a rich body: lists as `- ` and `1. `, links as
/// `text <url>`. The same text is sent as the plain part.
#[uniffi::export]
pub fn rich_to_plain(doc: RichDoc) -> String {
    mailcrane_mime::richtext::to_plain(&doc.into())
}

/// Whether sending a file removes details from it (#3013), for the note next
/// to an attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PhotoDetails {
    /// A photo with location, camera or owner details, which sending
    /// removes unless the draft keeps them.
    Has,
    /// Nothing to remove: a photo without them, or not a photo.
    Clean,
    /// It looks like a photo but couldn't be checked in full (damaged, laid
    /// out in a way the strip doesn't follow, or holding data of a kind it
    /// doesn't know). Sending still removes the details the strip can find.
    Unreadable,
}

impl From<mailcrane_mime::PhotoDetails> for PhotoDetails {
    fn from(d: mailcrane_mime::PhotoDetails) -> Self {
        match d {
            mailcrane_mime::PhotoDetails::Has => Self::Has,
            mailcrane_mime::PhotoDetails::Clean => Self::Clean,
            mailcrane_mime::PhotoDetails::Unreadable => Self::Unreadable,
        }
    }
}

/// Whether sending `bytes` as an attachment removes location, camera and
/// owner details from them (#3013). From the bytes alone, never the name.
#[uniffi::export]
pub fn photo_details_status(bytes: Vec<u8>) -> PhotoDetails {
    mailcrane_mime::photo_details_status(&bytes).into()
}

/// A file attached in compose.
#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct ComposeAttachment {
    pub filename: String,
    /// `type/subtype`; anything malformed is sent as
    /// `application/octet-stream`.
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

impl std::fmt::Debug for ComposeAttachment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ComposeAttachment")
            .field("bytes", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

impl From<ComposeDraft> for core::ComposeDraft {
    fn from(d: ComposeDraft) -> Self {
        Self {
            account_id: AccountId(d.account_id),
            to: d.to,
            cc: d.cc,
            bcc: d.bcc,
            subject: d.subject,
            body_text: d.body_text,
            in_reply_to: d.in_reply_to,
            references: d.references,
            attachments: d
                .attachments
                .into_iter()
                .map(|a| mailcrane_mime::OutgoingAttachment {
                    filename: a.filename,
                    mime_type: a.mime_type,
                    bytes: a.bytes,
                })
                .collect(),
            forward_attachments_of: d.forward_attachments_of.map(mailcrane_store::MessageId),
            forward_excluded: d.forward_excluded,
            rich: d.rich.map(Into::into),
            priority: d.priority.into(),
            request_read_receipt: d.request_read_receipt,
            keep_photo_details: d.keep_photo_details,
            security: d.security.map(Into::into),
            identity: d.identity.map(Into::into),
        }
    }
}

impl From<core::ComposeDraft> for ComposeDraft {
    fn from(d: core::ComposeDraft) -> Self {
        Self {
            account_id: d.account_id.0,
            to: d.to,
            cc: d.cc,
            bcc: d.bcc,
            subject: d.subject,
            body_text: d.body_text,
            in_reply_to: d.in_reply_to,
            references: d.references,
            attachments: d
                .attachments
                .into_iter()
                .map(|a| ComposeAttachment {
                    filename: a.filename,
                    mime_type: a.mime_type,
                    bytes: a.bytes,
                })
                .collect(),
            forward_attachments_of: d.forward_attachments_of.map(|m| m.0),
            forward_excluded: d.forward_excluded,
            // Undo send and a saved draft keep the formatting (#975).
            rich: d.rich.map(Into::into),
            priority: d.priority.into(),
            request_read_receipt: d.request_read_receipt,
            security: d.security.map(Into::into),
            identity: d.identity.map(Into::into),
            keep_photo_details: d.keep_photo_details,
        }
    }
}

/// What kind of draft `prepare_reply` makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ReplyKind {
    /// To the sender (or Reply-To).
    Reply,
    /// To the sender and the other recipients, except this account.
    ReplyAll,
    /// To nobody yet, with the original included.
    Forward,
}

/// Why `prepare_reply` failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum ReplyFailure {
    /// The message or its account doesn't exist.
    #[error("message not found")]
    NotFound,
    /// The body isn't downloaded yet; call `fetch_body` first.
    #[error("body not downloaded")]
    BodyNotDownloaded,
    /// The local database failed.
    #[error("storage failure")]
    Storage,
}

/// A reply, reply-all or forward of message `message_id`, ready for the
/// compose screen: recipients, subject with `Re:`/`Fwd:`, the quoted or
/// forwarded text under `quote_header` (a localised line such as "On 24 Nov
/// 2026, at 10:42, Ana wrote:"), and the thread headers. Reads only the
/// database. An encrypted message is decrypted to quote it, with the
/// installed key wrap for OpenPGP (#527) or the installed S/MIME keys
/// (#2443), and the reply is encrypted by default with the same scheme.
#[uniffi::export]
pub fn prepare_reply(
    db_path: String,
    message_id: i64,
    kind: ReplyKind,
    quote_header: String,
) -> Result<ComposeDraft, ReplyFailure> {
    let store = Store::open(&db_path).map_err(|_| ReplyFailure::Storage)?;
    let kind = match kind {
        ReplyKind::Reply => core::ReplyKind::Reply,
        ReplyKind::ReplyAll => core::ReplyKind::ReplyAll,
        ReplyKind::Forward => core::ReplyKind::Forward,
    };
    let message = mailcrane_store::MessageId(message_id);
    let kw = crate::key_wrap::key_wrap().ok();
    let smime = crate::smime_keys::installed();
    let keys = crate::smime_keys::own_keys(kw.as_deref(), &smime);
    core::prepare_reply_with_keys(
        &store,
        keys,
        message,
        kind,
        &quote_header,
        crate::actions::now(),
    )
    .map(ComposeDraft::from)
    .map_err(|e| match e {
        core::ReplyError::NotFound => ReplyFailure::NotFound,
        core::ReplyError::BodyNotDownloaded => ReplyFailure::BodyNotDownloaded,
        core::ReplyError::Storage => ReplyFailure::Storage,
    })
}

/// The To and Cc recipients whose domain is outside `own_domains` (#3020),
/// each once, in the order written, for compose's note. `own_domains` as
/// [`crate::settings::get_recipient_checks`] gives them; an entry that isn't
/// a domain is skipped, and with none left nothing is outside. Bcc isn't
/// checked. Only the address's domain counts, never the display name.
#[uniffi::export]
pub fn compose_outside_recipients(
    own_domains: Vec<String>,
    to: Vec<String>,
    cc: Vec<String>,
) -> Vec<String> {
    let own: Vec<String> = own_domains
        .iter()
        .filter_map(|d| core::recipient_check::normalize_own_domain(d))
        .collect();
    core::recipient_check::outside_recipients(&own, &to, &cc)
}

/// How many people a Reply all to `message_id` reaches when that is at or
/// above its account's threshold (#3020), so the app asks before opening
/// compose; `None` when it doesn't ask, or the count can't be read (a
/// reminder is never a reason to stop a reply). Reads only the database.
#[uniffi::export]
pub fn reply_all_to_confirm(db_path: String, message_id: i64) -> Option<u32> {
    let store = Store::open(&db_path).ok()?;
    core::recipient_check::reply_all_to_confirm(&store, mailcrane_store::MessageId(message_id))
        .ok()
        .flatten()
        .map(|n| u32::try_from(n).unwrap_or(u32::MAX))
}

/// One of a forward's original files, as compose shows it (#1349).
#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct ForwardedFile {
    /// What `ComposeDraft.forward_excluded` names to leave it out.
    pub position: u32,
    /// The name it is sent with, already cleaned (#711). Still the sender's
    /// text: show it isolated, as an own file's name.
    pub filename: String,
    pub mime_type: String,
    /// Its size in bytes.
    pub size: u64,
}

impl std::fmt::Debug for ForwardedFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // File names are user data; keep them out of logs.
        f.debug_struct("ForwardedFile")
            .field("position", &self.position)
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

/// Whether compose asks "Forgot the attachment?" before sending `draft`
/// (#3019): its subject or its own body text (not a quote, signature or
/// forwarded message) mentions a file, and it carries none, of its own or
/// kept from a forward's original. The database is read only for a forward
/// whose text mentions a file. False when it can't be read: the question is
/// a reminder, never a reason not to send. Works offline.
#[uniffi::export]
pub fn compose_forgot_attachment(db_path: String, draft: ComposeDraft) -> bool {
    let draft: core::ComposeDraft = draft.into();
    if !core::attachment_hint::mentions_attachment(&draft) {
        return false;
    }
    if draft.forward_attachments_of.is_none() {
        return draft.attachments.is_empty();
    }
    let Ok(store) = Store::open(&db_path) else {
        return false;
    };
    core::attachment_hint::forgot_attachment(&store, &draft).unwrap_or(false)
}

/// The files a forward of `message_id` carries along (#1349), for compose to
/// show as chips. `own` is the files the user attached: one with the same
/// bytes as a forwarded file goes once, as theirs, so that forwarded file
/// isn't listed. `None` while the original's body isn't downloaded (or
/// doesn't read): compose then says the files will be included, as before.
/// An empty list when the original is gone; the forward is then sent without
/// its files. Reads only the database.
#[uniffi::export]
pub fn forward_attachments(
    db_path: String,
    message_id: i64,
    own: Vec<ComposeAttachment>,
) -> Result<Option<Vec<ForwardedFile>>, SendFailure> {
    let store = Store::open(&db_path).map_err(|_| SendFailure::Storage)?;
    let own: Vec<mailcrane_mime::OutgoingAttachment> = own
        .into_iter()
        .map(|a| mailcrane_mime::OutgoingAttachment {
            filename: a.filename,
            mime_type: a.mime_type,
            bytes: a.bytes,
        })
        .collect();
    let files = core::forward_attachments(&store, mailcrane_store::MessageId(message_id), &own)?;
    Ok(files.map(|files| {
        files
            .into_iter()
            .map(|f| ForwardedFile {
                position: f.position,
                filename: f.filename,
                mime_type: f.mime_type,
                size: f.size,
            })
            .collect()
    }))
}

/// Which recipient field an entry is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RecipientField {
    To,
    Cc,
    Bcc,
}

impl From<core::RecipientField> for RecipientField {
    fn from(f: core::RecipientField) -> Self {
        match f {
            core::RecipientField::To => Self::To,
            core::RecipientField::Cc => Self::Cc,
            core::RecipientField::Bcc => Self::Bcc,
        }
    }
}

/// An entry of the draft that is not a valid address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct RecipientError {
    pub field: RecipientField,
    /// Position of the entry in that field's list.
    pub entry: u32,
    pub problem: RecipientProblem,
}

impl From<core::RecipientError> for RecipientError {
    fn from(e: core::RecipientError) -> Self {
        Self {
            field: e.field.into(),
            entry: u32::try_from(e.entry).unwrap_or(u32::MAX),
            problem: e.problem.into(),
        }
    }
}

/// Checks every recipient of the draft. An empty list means none is
/// invalid; whether there is at least one is checked by `send`.
#[uniffi::export]
pub fn validate_recipients(draft: ComposeDraft) -> Vec<RecipientError> {
    match core::validate_recipients(&draft.into()) {
        Err(core::SendError::InvalidRecipients(errors)) => {
            errors.into_iter().map(Into::into).collect()
        }
        _ => Vec::new(),
    }
}

/// The message was sent.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SendResult {
    /// Recipients the server refused; everyone else got the message.
    pub rejected: Vec<String>,
    /// Not sent yet: it's in the outbox and will be retried (from
    /// `send_via_outbox`; always false from `send`).
    #[uniffi(default = false)]
    pub queued: bool,
    /// Part of it went (some Bcc copies of an encrypted message, #527) and
    /// the rest failed for good: it stays in the outbox as failed, where
    /// Retry sends only the rest. `rejected` lists the refused addresses
    /// (#1537 review).
    #[uniffi(default = false)]
    pub partly_failed: bool,
    /// Why it's queued, when that isn't the usual "try again later"
    /// (#2928). Set only by `send_via_outbox`, and only with `queued`;
    /// `None` everywhere else.
    #[uniffi(default = None)]
    pub queued_reason: Option<QueuedReason>,
}

/// Why a send was queued rather than sent (#2928), when the person should
/// hear something other than "it goes when you're back online".
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum QueuedReason {
    /// The secret store couldn't be read just then (#1601): the account's
    /// sign-in couldn't be read, so nothing connected. The outbox tries again.
    SecretsUnavailable,
}

/// Why the message was not sent. Nothing was sent in any of these cases.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum SendFailure {
    #[error("some recipients are invalid")]
    InvalidRecipients { errors: Vec<RecipientError> },
    #[error("no recipients")]
    NoRecipients,
    #[error("too many recipients")]
    TooManyRecipients,
    #[error("message too large")]
    TooLarge,
    #[error("account not found")]
    AccountNotFound,
    #[error("the account's address is invalid")]
    InvalidSender,
    #[error("no stored credentials")]
    MissingCredentials,
    /// The account is kept on this device only and has no mail server to
    /// send through (#1493).
    #[error("the account has no mail server")]
    NoServer,
    /// The account's OAuth sign-in is no longer accepted: show "Sign in
    /// again" (#663).
    #[error("sign in again")]
    SignInAgain,
    /// The server wants an app-specific password for sending (#766).
    #[error("an app password is required")]
    AppPasswordRequired,
    #[error("storage failure")]
    Storage,
    /// Secure storage is locked for now (before the first unlock after a
    /// reboot): temporary; the outbox keeps the message queued (#1601).
    #[error("secure storage is locked")]
    SecretsUnavailable,
    #[error("cannot connect to the server")]
    CannotConnect,
    #[error("TLS failure")]
    TlsFailure,
    #[error("the server does not offer STARTTLS")]
    StartTlsNotOffered,
    #[error("authentication failed")]
    AuthFailed,
    #[error("timed out")]
    Timeout,
    #[error("all recipients were rejected")]
    RecipientsRejected { rejected: Vec<String> },
    #[error("the server refused the message")]
    Refused { temporary: bool },
    #[error("internal failure")]
    Internal,
    /// The app has not called `install_secret_store` yet.
    #[error("the core is not ready")]
    NotReady,
    /// Encryption was asked for, but these recipients have no usable key
    /// (#527). Nothing was queued; send again with `allow_unencrypted` once
    /// the user confirms.
    #[error("recipient keys are missing")]
    MissingKeys { addresses: Vec<String> },
    /// The account has no key of its own to sign or encrypt with: no
    /// OpenPGP key, or for S/MIME no certificate for the sender's address
    /// whose key is in the platform keystore.
    #[error("no own key")]
    NoOwnKey,
    /// The account's own key couldn't be unlocked (the screen lock, or the
    /// key wrap isn't installed yet), or for S/MIME the platform keystore
    /// refused or couldn't be reached (`install_smime_keys` not called yet).
    #[error("the key is unavailable")]
    KeyUnavailable,
    /// Signing was asked for a From that is an identity alias with no
    /// signing key of its own (#1677 decision): send it unsigned, or from the
    /// account's address.
    #[error("no signing key for this From address")]
    NoKeyForAlias,
}

impl From<core::SendError> for SendFailure {
    fn from(e: core::SendError) -> Self {
        use core::SendError as E;
        match e {
            E::InvalidRecipients(errors) => Self::InvalidRecipients {
                errors: errors.into_iter().map(Into::into).collect(),
            },
            E::NoRecipients => Self::NoRecipients,
            E::TooManyRecipients => Self::TooManyRecipients,
            E::TooLarge => Self::TooLarge,
            E::AccountNotFound => Self::AccountNotFound,
            E::InvalidSender => Self::InvalidSender,
            E::MissingCredentials => Self::MissingCredentials,
            E::NoServer => Self::NoServer,
            E::SignInAgain => Self::SignInAgain,
            E::AppPasswordRequired => Self::AppPasswordRequired,
            E::Storage => Self::Storage,
            E::SecretsUnavailable => Self::SecretsUnavailable,
            E::CannotConnect => Self::CannotConnect,
            E::TlsFailure => Self::TlsFailure,
            E::StartTlsNotOffered => Self::StartTlsNotOffered,
            E::AuthFailed => Self::AuthFailed,
            E::Timeout => Self::Timeout,
            E::RecipientsRejected { rejected } => Self::RecipientsRejected { rejected },
            E::Refused { temporary } => Self::Refused { temporary },
            E::Internal => Self::Internal,
            E::MissingKeys { addresses } => Self::MissingKeys { addresses },
            E::NoOwnKey => Self::NoOwnKey,
            E::NoKeyForAlias => Self::NoKeyForAlias,
            E::KeyUnavailable => Self::KeyUnavailable,
        }
    }
}

/// Validates the draft, builds the message and sends it now from the
/// draft's account in the database at `db_path`.
#[uniffi::export(async_runtime = "tokio")]
pub async fn send(db_path: String, draft: ComposeDraft) -> Result<SendResult, SendFailure> {
    crate::worker::on_worker_thread(move || async move {
        let secrets = secrets::secret_store_at(&db_path).map_err(|_| SendFailure::NotReady)?;
        send_with(
            &db_path,
            secrets.as_ref(),
            draft,
            &core::SendOptions::default(),
        )
        .await
    })
    .await
    .unwrap_or(Err(SendFailure::NotReady))
}

async fn send_with(
    db_path: &str,
    secrets: &dyn SecretStore,
    draft: ComposeDraft,
    options: &core::SendOptions,
) -> Result<SendResult, SendFailure> {
    let account = mailcrane_store::AccountId(draft.account_id);
    crate::secrets::refresh_oauth(db_path, secrets, account).await;
    let prepared = prepare(db_path, secrets, draft, options)?;
    let epoch = prepared.sign_in_epoch();
    let report = match core::send_prepared(prepared).await {
        Ok(report) => report,
        Err(core::SendError::SignInAgain) => {
            // Record it, so no further login is tried (#867 review), unless
            // the user signed in again since the credential was read (#1873).
            let error = match Store::open(db_path) {
                Ok(store) => {
                    core::settle_sign_out(&store, account, epoch, core::SendError::SignInAgain)
                }
                Err(_) => core::SendError::SignInAgain,
            };
            return Err(error.into());
        }
        Err(e) => return Err(e.into()),
    };
    Ok(SendResult {
        rejected: report.rejected,
        queued: false,
        partly_failed: false,
        queued_reason: None,
    })
}

/// In its own function so the `Store` (not `Sync`) is dropped before the
/// send awaits, keeping the future `Send`.
fn prepare(
    db_path: &str,
    secrets: &dyn SecretStore,
    draft: ComposeDraft,
    options: &core::SendOptions,
) -> Result<PreparedSend, SendFailure> {
    let draft: core::ComposeDraft = draft.into();
    // Bad recipients are reported before touching the database.
    core::validate_recipients(&draft)?;
    let store = Store::open(db_path).map_err(|_| SendFailure::Storage)?;
    Ok(core::prepare_send(&store, secrets, &draft, options)?)
}

/// The platform keystore's key operations for one protected send or scheme
/// choice (#668): the installed S/MIME keys, whose `has_key` means a usable
/// key (the platform's `key_usable`, #2452) and also notes when the keystore
/// couldn't answer (nothing installed, or a platform failure).
/// Core reads "no key" as "no certificate of your own"; [`with_smime_keys`]
/// and [`choose_scheme`] tell the two apart. Once the keystore has failed to
/// answer, every later `has_key` is false too, so core never falls back to
/// another certificate (the account's, for an alias From) in its place.
struct SendKeys<'a> {
    keys: &'a ForeignSmimeKeys,
    unreachable: AtomicBool,
}

impl<'a> SendKeys<'a> {
    fn new(keys: &'a ForeignSmimeKeys) -> Self {
        Self {
            keys,
            unreachable: AtomicBool::new(false),
        }
    }
}

impl SmimeKeyOps for SendKeys<'_> {
    fn sign(
        &self,
        alias: &str,
        algorithm: mailcrane_smime::SignatureAlgorithm,
        digest: &[u8],
    ) -> Result<Vec<u8>, KeyOpsError> {
        self.keys.sign(alias, algorithm, digest)
    }

    fn decrypt_key_transport(
        &self,
        alias: &str,
        padding: mailcrane_smime::KeyTransport,
        wrapped: &[u8],
    ) -> Result<zeroize::Zeroizing<Vec<u8>>, KeyOpsError> {
        self.keys.decrypt_key_transport(alias, padding, wrapped)
    }

    fn has_key(&self, alias: &str) -> bool {
        if self.unreachable.load(Ordering::Relaxed) {
            return false;
        }
        // Usable, not just present (#2452): an invalidated key is no key, so an older
        // certificate whose key works is tried, or the send is `NoOwnKey`.
        match self.keys.key_usable(alias) {
            Ok(usable) => usable,
            Err(_) => {
                self.unreachable.store(true, Ordering::Relaxed);
                false
            }
        }
    }

    /// The signer's stored chain, so the signature carries its intermediates
    /// (#2430). A chain read that fails only leaves them out: it never marks
    /// the keystore unreachable, since signing itself may still work.
    fn certificate_chain(&self, alias: &str) -> Result<Vec<Vec<u8>>, KeyOpsError> {
        self.keys.certificate_chain(alias)
    }
}

/// Runs `send` (an enqueue or schedule) with `keys` as the S/MIME key
/// operations (#668). When the keystore couldn't say whether the account's key
/// is there, a refusal for want of an own certificate is
/// [`core::SendError::KeyUnavailable`]: the key may well be there, and the user
/// must not be told to import one. Nothing is ever sent unprotected either way.
pub(crate) fn with_smime_keys<T>(
    keys: &ForeignSmimeKeys,
    send: impl FnOnce(&dyn SmimeKeyOps) -> Result<T, core::SendError>,
) -> Result<T, core::SendError> {
    let ops = SendKeys::new(keys);
    match send(&ops) {
        Err(core::SendError::NoOwnKey | core::SendError::NoKeyForAlias)
            if ops.unreachable.load(Ordering::Relaxed) =>
        {
            Err(core::SendError::KeyUnavailable)
        }
        other => other,
    }
}

/// What [`choose_scheme`] picked for a message (#668).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SchemeChoice {
    /// The scheme to protect it with; `None` when neither can protect it as
    /// asked (then offer no encryption, or the user's explicit choice fails
    /// with that scheme's error).
    pub scheme: Option<SecurityScheme>,
    /// Why S/MIME was or wasn't chosen.
    pub reason: SchemeChoiceReason,
}

/// Why [`choose_scheme`] chose as it did.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum SchemeChoiceReason {
    /// S/MIME: a certificate of the sender's own and, when encrypting, one
    /// for every recipient.
    SmimeReady,
    /// Not S/MIME: no usable certificate of the sender's own (or its key is
    /// not in the keystore).
    NoOwnCertificate,
    /// Not S/MIME: these recipients (each once, as given) have no usable
    /// certificate.
    RecipientsMissing { addresses: Vec<String> },
    /// Not S/MIME: neither the sender nor every recipient has a certificate.
    NoCommonScheme,
    /// Not S/MIME: the platform keystore couldn't say whether the sender's
    /// key is there (`install_smime_keys` not called yet, or it failed), so
    /// the sender may well have a certificate. Never ask them to import one;
    /// `scheme` is `None`, so nothing is suggested until it answers.
    KeystoreUnavailable,
}

impl From<mailcrane_core::smime::SchemeChoice> for SchemeChoice {
    fn from(c: mailcrane_core::smime::SchemeChoice) -> Self {
        use mailcrane_core::smime::ChoiceReason as R;
        Self {
            scheme: c.scheme.map(Into::into),
            reason: match c.reason {
                R::SmimeReady => SchemeChoiceReason::SmimeReady,
                R::NoOwnCertificate => SchemeChoiceReason::NoOwnCertificate,
                R::RecipientsMissing { addresses } => {
                    SchemeChoiceReason::RecipientsMissing { addresses }
                }
                R::NoCommonScheme => SchemeChoiceReason::NoCommonScheme,
            },
        }
    }
}

fn recommendation(r: AutocryptRecommendation) -> Recommendation {
    match r {
        AutocryptRecommendation::Disable => Recommendation::Disable,
        AutocryptRecommendation::Discourage => Recommendation::Discourage,
        AutocryptRecommendation::Available => Recommendation::Available,
        AutocryptRecommendation::Encrypt => Recommendation::Encrypt,
    }
}

/// Which scheme should protect a message from `from` (the address only) to
/// `recipients` (To, Cc and Bcc addresses) that is signed and, with
/// `encrypt`, encrypted (#668): S/MIME when the account has a usable
/// certificate of its own for `from` with its key in the platform keystore
/// and, when encrypting, every recipient has one; otherwise OpenPGP when
/// `autocrypt` (from `autocrypt_recommendation` for the same recipients) isn't
/// `Disable`; otherwise none, with the reason (`KeystoreUnavailable` when the
/// keystore couldn't answer, not `NoOwnCertificate`). A scheme the user set by hand
/// is theirs: this only suggests one.
///
/// It asks the platform keystore, so call it off the main thread. `NotFound`
/// for an unknown account.
#[uniffi::export]
pub fn choose_scheme(
    db_path: String,
    account_id: i64,
    from: String,
    recipients: Vec<String>,
    encrypt: bool,
    autocrypt: AutocryptRecommendation,
) -> Result<SchemeChoice, SettingsFailure> {
    choose_scheme_with(
        &db_path,
        &crate::smime_keys::installed(),
        account_id,
        &from,
        &recipients,
        encrypt,
        autocrypt,
        crate::actions::now(),
    )
}

#[allow(clippy::too_many_arguments)]
fn choose_scheme_with(
    db_path: &str,
    keys: &ForeignSmimeKeys,
    account_id: i64,
    from: &str,
    recipients: &[String],
    encrypt: bool,
    autocrypt: AutocryptRecommendation,
    now: i64,
) -> Result<SchemeChoice, SettingsFailure> {
    let store = Store::open(db_path).map_err(|_| SettingsFailure::Storage)?;
    let account = AccountId(account_id);
    if store
        .get_account(account)
        .map_err(|_| SettingsFailure::Storage)?
        .is_none()
    {
        return Err(SettingsFailure::NotFound);
    }
    let recipients: Vec<&str> = recipients.iter().map(String::as_str).collect();
    let ops = SendKeys::new(keys);
    let chosen = mailcrane_core::smime::choose_scheme(
        &store,
        &ops,
        account,
        from,
        &recipients,
        encrypt,
        recommendation(autocrypt),
        now,
    )
    .map_err(|_| SettingsFailure::Storage)?;
    let mut chosen = SchemeChoice::from(chosen);
    // Only "no certificate of your own" rests on what the keystore couldn't
    // confirm. `NoCommonScheme` also has a recipient without a certificate, so
    // S/MIME couldn't encrypt it whatever the keystore says: its OpenPGP
    // suggestion stands.
    if chosen.reason == SchemeChoiceReason::NoOwnCertificate
        && ops.unreachable.load(Ordering::Relaxed)
    {
        // No suggestion either: OpenPGP could stick on the draft for a sender
        // whose S/MIME key the keystore will find once it answers.
        chosen.scheme = None;
        chosen.reason = SchemeChoiceReason::KeystoreUnavailable;
    }
    Ok(chosen)
}

#[cfg(test)]
#[path = "compose_smime_tests.rs"]
mod smime_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use mailcrane_core::secrets::{Secret, SecretKey, SecretStore};
    use mailcrane_store::{NewAccount, Security};

    /// Only a hang guard: a busy machine (a Gradle build, disk or memory
    /// pressure) can stall the fake servers for seconds, and a short limit
    /// would fail the test for that alone (#409, as in #362).
    const HANG_GUARD: std::time::Duration = std::time::Duration::from_secs(60);

    #[test]
    fn photo_details_status_reads_the_bytes() {
        // #3013: from the bytes alone, for the note next to an attachment.
        let path = format!(
            "{}/../../../tests/fixtures/photos/gps-camera-owner.jpg",
            env!("CARGO_MANIFEST_DIR")
        );
        let photo = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        assert_eq!(photo_details_status(photo.clone()), PhotoDetails::Has);
        assert_eq!(
            photo_details_status(b"%PDF-1.7".to_vec()),
            PhotoDetails::Clean
        );
        assert_eq!(
            photo_details_status(photo[..20].to_vec()),
            PhotoDetails::Unreadable
        );
    }

    fn draft(account_id: i64) -> ComposeDraft {
        ComposeDraft {
            security: Default::default(),
            priority: Default::default(),
            request_read_receipt: false,
            keep_photo_details: false,
            account_id,
            to: vec!["Bob <bob@example.net>".into()],
            cc: vec![],
            bcc: vec!["carol@example.com".into()],
            subject: "Hi".into(),
            body_text: "Hello".into(),
            in_reply_to: None,
            references: vec![],
            attachments: Vec::new(),
            forward_attachments_of: None,
            forward_excluded: Vec::new(),
            rich: None,
            identity: None,
        }
    }

    /// The chosen identity crosses the boundary both ways, so a saved
    /// draft and a send keep it (#1661).
    #[test]
    fn the_chosen_identity_survives_the_conversion() {
        let chosen = crate::identities::ComposeIdentity {
            identity_id: "id-admin".into(),
            email: "admin@example.org".into(),
        };
        let d = ComposeDraft {
            identity: Some(chosen.clone()),
            ..draft(1)
        };
        let back = ComposeDraft::from(core::ComposeDraft::from(d));
        assert_eq!(back.identity, Some(chosen));
    }

    /// #3019: a mention with nothing attached asks; a file, no mention, or
    /// only a quoted mention doesn't. No database is needed for these.
    #[test]
    fn forgot_attachment_asks_only_for_an_own_mention_without_a_file() {
        let no_db = String::from("/nonexistent/mailcrane-test.db");
        let mention = ComposeDraft {
            body_text: "Hi, I attached the report.".into(),
            ..draft(1)
        };
        assert!(compose_forgot_attachment(no_db.clone(), mention.clone()));
        let with_file = ComposeDraft {
            attachments: vec![ComposeAttachment {
                filename: "report.pdf".into(),
                mime_type: "application/pdf".into(),
                bytes: b"%PDF".to_vec(),
            }],
            ..mention.clone()
        };
        assert!(!compose_forgot_attachment(no_db.clone(), with_file));
        assert!(!compose_forgot_attachment(no_db.clone(), draft(1)));
        let quoted = ComposeDraft {
            body_text: "Thanks!\n\nOn Tue, Ann wrote:\n> I attached it.\n".into(),
            ..draft(1)
        };
        assert!(!compose_forgot_attachment(no_db.clone(), quoted));
        // A forward whose database can't be read never blocks a send.
        let forward = ComposeDraft {
            forward_attachments_of: Some(7),
            ..mention
        };
        assert!(!compose_forgot_attachment(no_db, forward));
    }

    #[test]
    fn parse_recipients_makes_chips_and_keeps_the_rest() {
        let got = parse_recipients("Ann <ann@example.org>, nope; \"Doe, J".into(), false);
        assert_eq!(
            got.entries,
            vec![
                RecipientEntry {
                    text: "Ann <ann@example.org>".into(),
                    name: "Ann".into(),
                    email: "ann@example.org".into(),
                    problem: None,
                },
                RecipientEntry {
                    text: "nope".into(),
                    name: String::new(),
                    email: String::new(),
                    problem: Some(RecipientProblem::MissingAt),
                },
            ]
        );
        assert_eq!(got.rest, "\"Doe, J");
        let whole = parse_recipients("x@example.org".into(), true);
        assert_eq!(whole.entries.len(), 1);
        assert!(whole.rest.is_empty());
    }

    #[test]
    fn validate_marks_bad_entries() {
        let mut d = draft(1);
        d.cc = vec!["ok@example.org".into(), "bad@".into()];
        assert_eq!(
            validate_recipients(d),
            vec![RecipientError {
                field: RecipientField::Cc,
                entry: 1,
                problem: RecipientProblem::InvalidDomain
            }]
        );
        assert!(validate_recipients(draft(1)).is_empty());
    }

    #[tokio::test]
    async fn sends_end_to_end_and_lists_accounts() {
        let smtp = mailcrane_testkit::FakeSmtp::builder()
            .start()
            .await
            .expect("fake smtp");
        let secrets = mailcrane_testkit::MemorySecretStore::new();
        let dir = tempfile::tempdir().expect("temp dir");
        let db_path = dir.path().join("mailcrane.sqlite");
        let db_path = db_path.to_str().expect("utf-8 path").to_owned();
        let id = {
            let store = Store::open(&db_path).expect("open");
            store
                .insert_account(&NewAccount {
                    display_name: "Ann".into(),
                    email: "ann@example.org".into(),
                    imap_host: "localhost".into(),
                    imap_port: 993,
                    imap_security: Security::Tls,
                    smtp_host: "localhost".into(),
                    smtp_port: smtp.addr().port(),
                    smtp_security: Security::Tls,
                    username: "ann@example.org".into(),
                })
                .expect("account")
        };
        secrets
            .put(
                &SecretKey::account_password(id.0),
                &Secret::from_string("s3cret-value".into()),
            )
            .expect("password");

        assert_eq!(
            list_accounts(db_path.clone()).expect("list"),
            vec![AccountSummary {
                id: id.0,
                email: "ann@example.org".into(),
                display_name: "Ann".into(),
                color: crate::messages::account_color(id.0),
                needs_sign_in: false,
                receiving_signed_out: false,
                sending_signed_out: false,
                signs_in_with_password: true,
                can_send: true,
            }]
        );
        // A signed-out scope shows, read from the store (#766, #770): sending
        // only leaves receiving alone, so the Unified Inbox still syncs it.
        Store::open(&db_path)
            .expect("store")
            .set_sign_in_needed(
                id,
                mailcrane_store::SignInScope::Sending,
                mailcrane_store::SignInMethod::Password,
                1,
            )
            .expect("record");
        let listed = &list_accounts(db_path.clone()).expect("list")[0];
        assert!(listed.needs_sign_in && listed.sending_signed_out);
        assert!(!listed.receiving_signed_out);
        Store::open(&db_path)
            .expect("store")
            .clear_sign_in_needed(id)
            .expect("clear");

        let options = core::SendOptions {
            timeout: HANG_GUARD,
            extra_root_certs: vec![smtp.root_cert_der().to_vec()],
        };
        let mut bad = draft(id.0);
        bad.to = vec!["nope".into()];
        assert!(matches!(
            send_with(&db_path, &secrets, bad, &options).await,
            Err(SendFailure::InvalidRecipients { .. })
        ));

        let sent = send_with(&db_path, &secrets, draft(id.0), &options)
            .await
            .expect("sent");
        assert!(sent.rejected.is_empty());
        let msgs = smtp.sent().await;
        assert_eq!(msgs.len(), 1);
        assert_eq!(
            msgs[0].envelope_to,
            vec!["bob@example.net", "carol@example.com"]
        );
    }

    /// Signs the user in again as the password is read (#1873).
    struct SignsInOnRead<'a> {
        inner: &'a mailcrane_testkit::MemorySecretStore,
        db: String,
        account: mailcrane_store::AccountId,
    }

    impl SecretStore for SignsInOnRead<'_> {
        fn put(
            &self,
            key: &SecretKey,
            value: &Secret,
        ) -> Result<(), mailcrane_core::secrets::SecretError> {
            self.inner.put(key, value)
        }
        fn get(
            &self,
            key: &SecretKey,
        ) -> Result<Option<Secret>, mailcrane_core::secrets::SecretError> {
            let got = self.inner.get(key);
            if let Ok(store) = Store::open(&self.db) {
                store.clear_sign_in_needed(self.account).expect("signed in");
            }
            got
        }
        fn delete(&self, key: &SecretKey) -> Result<(), mailcrane_core::secrets::SecretError> {
            self.inner.delete(key)
        }
        fn shared(&self) -> Option<std::sync::Arc<dyn SecretStore>> {
            None
        }
    }

    /// #1873: a 535 for a password the user has replaced since it was read
    /// is a temporary failure and signs nothing out; the same 535 with no
    /// sign-in in between is recorded.
    #[tokio::test]
    async fn a_rejection_after_signing_in_again_is_not_recorded() {
        let smtp = mailcrane_testkit::FakeSmtp::builder()
            .fault(mailcrane_testkit::Fault::RejectLogin)
            .start()
            .await
            .expect("fake smtp");
        let dir = tempfile::tempdir().expect("temp dir");
        let db_path = dir.path().join("m.sqlite").to_string_lossy().into_owned();
        let id = Store::open(&db_path)
            .expect("open")
            .insert_account(&NewAccount {
                display_name: "Ann".into(),
                email: "ann@example.org".into(),
                imap_host: "localhost".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "localhost".into(),
                smtp_port: smtp.addr().port(),
                smtp_security: Security::Tls,
                username: "ann@example.org".into(),
            })
            .expect("account");
        let inner = mailcrane_testkit::MemorySecretStore::new();
        inner
            .put(
                &SecretKey::account_password(id.0),
                &Secret::from_string("s3cret-value".into()),
            )
            .expect("password");
        let options = core::SendOptions {
            timeout: HANG_GUARD,
            extra_root_certs: vec![smtp.root_cert_der().to_vec()],
        };
        let signed_out = |db: &str| {
            Store::open(db)
                .expect("store")
                .needs_sign_in_for(id, mailcrane_store::SignInScope::Sending)
                .expect("read")
        };

        let racing = SignsInOnRead {
            inner: &inner,
            db: db_path.clone(),
            account: id,
        };
        let got = send_with(&db_path, &racing, draft(id.0), &options).await;
        assert!(
            matches!(got, Err(SendFailure::CannotConnect)),
            "temporary, not SignInAgain: {:?}",
            got.map(|_| ())
        );
        assert!(!signed_out(&db_path));

        let got = send_with(&db_path, &inner, draft(id.0), &options).await;
        assert!(matches!(got, Err(SendFailure::SignInAgain)));
        assert!(signed_out(&db_path));
    }

    #[tokio::test]
    async fn a_local_only_account_is_not_offered_to_send_from_and_cannot_send() {
        // #1493: the "Fixtures" account (#289) has no server; IMAP and JMAP
        // accounts can send.
        let dir = tempfile::tempdir().expect("temp dir");
        let db_path = dir.path().join("m.sqlite").to_string_lossy().into_owned();
        let account = |email: &str| NewAccount {
            display_name: String::new(),
            email: email.into(),
            imap_host: "127.0.0.1".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            // Nothing listens here: a connection would report `CannotConnect`.
            smtp_host: "127.0.0.1".into(),
            smtp_port: 1,
            smtp_security: Security::Tls,
            username: email.into(),
        };
        let (local, imap, jmap) = {
            let store = Store::open(&db_path).expect("open");
            (
                store
                    .insert_local_account(&account("fixtures@example.org"))
                    .expect("local"),
                store
                    .insert_account(&account("ann@example.org"))
                    .expect("imap"),
                store
                    .insert_jmap_account(
                        &account("bea@example.org"),
                        "https://127.0.0.1:1/.well-known/jmap",
                    )
                    .expect("jmap"),
            )
        };
        let can_send: Vec<(i64, bool)> = list_accounts(db_path.clone())
            .expect("list")
            .into_iter()
            .map(|a| (a.id, a.can_send))
            .collect();
        assert_eq!(
            can_send,
            vec![(local.0, false), (imap.0, true), (jmap.0, true)]
        );

        let secrets = mailcrane_testkit::MemorySecretStore::new();
        secrets
            .put(
                &SecretKey::account_password(local.0),
                &Secret::from_string("pw".into()),
            )
            .expect("password");
        let options = core::SendOptions {
            timeout: HANG_GUARD,
            extra_root_certs: Vec::new(),
        };
        assert_eq!(
            send_with(&db_path, &secrets, draft(local.0), &options).await,
            Err(SendFailure::NoServer)
        );
    }

    #[test]
    fn send_errors_map_one_to_one() {
        assert_eq!(
            SendFailure::from(core::SendError::Refused { temporary: true }),
            SendFailure::Refused { temporary: true }
        );
        assert_eq!(
            SendFailure::from(core::SendError::MissingCredentials),
            SendFailure::MissingCredentials
        );
        assert_eq!(
            SendFailure::from(core::SendError::NoServer),
            SendFailure::NoServer
        );
    }

    #[test]
    fn prepare_reply_reports_missing_messages_and_databases() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("m.db").to_string_lossy().into_owned();
        drop(Store::open(&path).expect("store"));
        assert_eq!(
            prepare_reply(path, 1, ReplyKind::Reply, "x".into()),
            Err(ReplyFailure::NotFound)
        );
        let missing = dir.path().join("no").join("such").join("m.db");
        assert_eq!(
            prepare_reply(
                missing.to_string_lossy().into_owned(),
                1,
                ReplyKind::Forward,
                String::new()
            ),
            Err(ReplyFailure::Storage)
        );
    }
}
