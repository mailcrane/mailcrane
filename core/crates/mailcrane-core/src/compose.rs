//! Writing and sending a new plain-text message.
//!
//! The apps hand over a [`ComposeDraft`] with recipients exactly as typed.
//! [`validate_recipients`] checks them; [`send`] builds the message with
//! `mailcrane-mime` and sends it straight away over SMTP. M2-06 replaces the
//! direct send with the outbox.
//!
//! Sending is split into [`prepare_send`] (reads the account and password,
//! builds the message; no network) and [`send_prepared`] (talks to the
//! server), so callers that need a `Send` future don't hold the `Store`
//! across an await.

use std::collections::HashSet;
use std::time::Duration;

use mailcrane_mime::{
    build_message, parse_address_list, Address, AddressProblem, BuildError, OutgoingMessage,
    TransferEncoding,
};
use mailcrane_smtp::{Envelope, SmtpAuth, SmtpConfig, SmtpError, SmtpSecurity};
use mailcrane_store::{AccountId, Security, SignInEpoch, Store};

use crate::secrets::{SecretKey, SecretStore};

pub mod attachment_hint;
pub mod identity;
pub mod recipient_check;
pub(crate) mod reply;
pub mod signature;

pub use identity::{default_identity, identity_entries, identity_signature, ComposeIdentity};
pub use reply::{
    prepare_reply, prepare_reply_protected, prepare_reply_with_keys, ReplyError, ReplyKind,
};

/// A message the user is writing. Each recipient entry is one chip or field
/// value as typed, such as `Ann <ann@example.org>`; an entry may also hold
/// several addresses separated by commas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposeDraft {
    /// The account to send from.
    pub account_id: AccountId,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub body_text: String,
    /// For a reply: the Message-ID replied to, without angle brackets.
    pub in_reply_to: Option<String>,
    /// For a reply: the thread's Message-IDs, oldest first.
    pub references: Vec<String>,
    /// Files to attach (M2-04).
    pub attachments: Vec<mailcrane_mime::OutgoingAttachment>,
    /// For a forward: attach the original message's attachments too (read
    /// from its downloaded body when sending).
    pub forward_attachments_of: Option<mailcrane_store::MessageId>,
    /// For a forward: the original's files the user removed (#1349), by
    /// [`ForwardedFile::position`]. A position past the end is ignored.
    pub forward_excluded: Vec<u32>,
    /// Rich text (M2-09): sent as plain text plus HTML; `body_text` then
    /// holds the plain version for drafts.
    pub rich: Option<mailcrane_mime::richtext::RichDoc>,
    /// The priority to send it with (#264): High or Low write `X-Priority`
    /// and `Importance`; Normal writes nothing.
    pub priority: mailcrane_mime::Priority,
    /// Ask for a read receipt (#264): sent with `Disposition-Notification-To`
    /// naming its From (RFC 8098 §2.1). A reply or forward starts without.
    pub request_read_receipt: bool,
    /// Send attached photos as they are (#3013). `false`, the default and
    /// how a reply or forward starts, removes their location, camera and
    /// owner details from every copy that leaves the device
    /// ([`mailcrane_mime::strip_photo_details`]); the user's files and the
    /// local draft keep them.
    pub keep_photo_details: bool,
    /// Whether to sign or encrypt it, and with which scheme (#527, #668).
    /// `None` is no choice made yet, which compose may fill from the
    /// recipients' keys; `Some` with both off is a deliberate "off" that
    /// stays off (#2492). Sending reads both as plain ([`Self::protection`]).
    pub security: Option<ComposeSecurity>,
    /// The JMAP identity to send as (#1661, RFC 8621 §6): From, Reply-To
    /// and Bcc come from it, and the submission names it. `None`, and for
    /// IMAP accounts always: the account's own address.
    pub identity: Option<ComposeIdentity>,
}

/// The protection scheme of a message: OpenPGP (#527) or S/MIME (#668).
pub use mailcrane_store::SecurityScheme as Scheme;

/// Signing and encryption for a message being written (#527, #668). The default is neither,
/// with OpenPGP.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ComposeSecurity {
    /// Sign it with the sender's own key.
    pub sign: bool,
    /// Encrypt it to every recipient and the sender.
    pub encrypt: bool,
    /// The user confirmed sending it unencrypted (still signed, if `sign`)
    /// when a recipient has no key: without this, encrypting refuses with
    /// [`SendError::MissingKeys`].
    pub allow_unencrypted: bool,
    /// Which scheme signs and encrypts it (#668): kept with the draft, chosen by the user or
    /// by `crate::smime::choose_scheme`.
    pub scheme: Scheme,
}

impl ComposeDraft {
    /// The protection sending applies: the choice, or none when there is no
    /// choice (#2492), which sends plain as an all-off choice does.
    pub fn protection(&self) -> ComposeSecurity {
        self.security.unwrap_or_default()
    }
}

impl ComposeSecurity {
    /// Whether it asks for any protection.
    pub fn any(self) -> bool {
        self.sign || self.encrypt
    }
}

/// Which recipient field an entry is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RecipientField {
    To,
    Cc,
    Bcc,
}

/// An entry that is not a valid address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipientError {
    pub field: RecipientField,
    /// Position of the entry in that field's list.
    pub entry: usize,
    pub problem: AddressProblem,
}

/// The checked recipients of a draft.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Recipients {
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
}

impl Recipients {
    /// Every address once, for the SMTP envelope. Duplicates are compared
    /// ignoring case.
    fn envelope(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        self.to
            .iter()
            .chain(&self.cc)
            .chain(&self.bcc)
            .filter(|a| seen.insert(a.email.to_ascii_lowercase()))
            .map(|a| a.email.clone())
            .collect()
    }
}

/// Why a message was not sent, or not to everyone. In every case except
/// [`SendError::RecipientsRejected`]'s partial form (see [`SendReport`]),
/// nothing was sent and the draft is unchanged.
///
/// None of these carry server text or message content, so they are safe to
/// log, apart from the rejected addresses.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SendError {
    /// Some entries are not valid addresses.
    #[error("some recipients are invalid")]
    InvalidRecipients(Vec<RecipientError>),
    /// To, Cc and Bcc are all empty.
    #[error("no recipients")]
    NoRecipients,
    /// More recipients than one message may have.
    #[error("too many recipients")]
    TooManyRecipients,
    /// The message is too large.
    #[error("message too large")]
    TooLarge,
    /// The account doesn't exist (any more).
    #[error("account not found")]
    AccountNotFound,
    /// The account's own address can't be used as a sender.
    #[error("the account's address is invalid")]
    InvalidSender,
    /// No password is stored for the account (or it isn't text).
    #[error("no stored credentials")]
    MissingCredentials,
    /// The account is kept on this device only (#289): it has no server to
    /// send through (#1493). Permanent.
    #[error("the account has no mail server")]
    NoServer,
    /// The provider no longer accepts the account's OAuth sign-in (its
    /// refresh token expired or was revoked): the user signs in again
    /// (#663). Permanent, so the outbox doesn't keep trying.
    #[error("sign in again")]
    SignInAgain,
    /// The server wants an app-specific password for sending (`534`): the
    /// account password alone won't do (#766). Permanent.
    #[error("an app password is required")]
    AppPasswordRequired,
    /// Encryption is on and these recipients have no usable key (#527):
    /// the user removes them, imports their keys, turns encryption off, or
    /// confirms sending unencrypted ([`ComposeSecurity::allow_unencrypted`]).
    /// Nothing was queued.
    #[error("no usable encryption key for {} recipient(s)", addresses.len())]
    MissingKeys {
        /// As the draft gave them, each once.
        addresses: Vec<String>,
    },
    /// Signing or encrypting needs a key of the user's own for the sender's
    /// address, and none is usable (#527): an OpenPGP key or, with S/MIME,
    /// a certificate whose key the keystore holds (#668).
    #[error("no usable key of your own")]
    NoOwnKey,
    /// Signing was asked for a From that is an identity alias with no
    /// signing key of its own; the account's key isn't used for it (#1677
    /// decision). Send it unsigned, or from the account's address.
    #[error("this From address has no signing key of its own")]
    NoKeyForAlias,
    /// The user's own key couldn't be unlocked: the screen lock is needed,
    /// or the stored key can't be read (#527), or the keystore refused to
    /// sign with the S/MIME key (#668). Nothing was queued.
    #[error("your key couldn't be unlocked")]
    KeyUnavailable,
    /// The local database failed.
    #[error("storage failure")]
    Storage,
    /// Secure storage can't be read just now (the device is locked before
    /// its first unlock, say): temporary, so the outbox keeps the message
    /// queued and tries again (#1601).
    #[error("secure storage is locked")]
    SecretsUnavailable,
    /// The server could not be reached.
    #[error("cannot connect to the SMTP server")]
    CannotConnect,
    /// TLS failed, including an untrusted certificate.
    #[error("TLS failure")]
    TlsFailure,
    /// STARTTLS was required but not offered. Nothing was sent in clear.
    #[error("the server does not offer STARTTLS")]
    StartTlsNotOffered,
    /// The server refused the login.
    #[error("authentication failed")]
    AuthFailed,
    /// The server took too long.
    #[error("timed out")]
    Timeout,
    /// The server refused every recipient.
    #[error("all recipients were rejected")]
    RecipientsRejected { rejected: Vec<String> },
    /// The server refused the message. `temporary` means trying again later
    /// may work.
    #[error("the server refused the message")]
    Refused { temporary: bool },
    /// Something inside the app failed (for example no random numbers).
    #[error("internal failure")]
    Internal,
}

/// The result of a send that reached at least one recipient.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SendReport {
    /// Recipients the server refused; the message went to everyone else.
    pub rejected: Vec<String>,
    /// The server filed the message in Sent itself (JMAP with a Sent
    /// mailbox, RFC 8621 §7.5), so there is no copy to upload.
    pub filed_in_sent: bool,
}

/// Options for sending. The defaults are what the apps use.
#[derive(Debug, Clone)]
pub struct SendOptions {
    /// Time allowed to connect, and for each command.
    pub timeout: Duration,
    /// Extra trusted root certificates (DER), for tests against the
    /// testkit's servers. This only adds trust; it can't turn checks off.
    pub extra_root_certs: Vec<Vec<u8>>,
}

impl Default for SendOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(60),
            extra_root_certs: Vec::new(),
        }
    }
}

/// Checks every recipient entry. Returns the parsed addresses, or every
/// invalid entry, or [`SendError::NoRecipients`] when all fields are empty.
pub fn validate_recipients(draft: &ComposeDraft) -> Result<Recipients, SendError> {
    let mut errors = Vec::new();
    let mut parse = |field, entries: &[String]| {
        let mut out = Vec::new();
        for (entry, text) in entries.iter().enumerate() {
            match parse_address_list(text) {
                Ok(list) => out.extend(list),
                Err(bad) => errors.extend(bad.into_iter().map(|b| RecipientError {
                    field,
                    entry,
                    problem: b.problem,
                })),
            }
        }
        out
    };
    let recipients = Recipients {
        to: parse(RecipientField::To, &draft.to),
        cc: parse(RecipientField::Cc, &draft.cc),
        bcc: parse(RecipientField::Bcc, &draft.bcc),
    };
    if !errors.is_empty() {
        // One error per entry is enough to mark it.
        errors.dedup_by_key(|e| (e.field, e.entry));
        return Err(SendError::InvalidRecipients(errors));
    }
    if recipients.to.is_empty() && recipients.cc.is_empty() && recipients.bcc.is_empty() {
        return Err(SendError::NoRecipients);
    }
    Ok(recipients)
}

/// A built message and where to send it. Holds the password; dropped (and
/// not logged: `Debug` hides it) once sent.
#[derive(Debug)]
pub struct PreparedSend {
    transport: Transport,
    envelope: Envelope,
    message: Vec<u8>,
    /// Bcc copies of an encrypted message still to send (#527), each to its
    /// one address, before `message`: (position, address, message).
    bcc: Vec<(u32, String, Vec<u8>)>,
    /// What earlier attempts did with the other copies (#1537 review).
    copies_before: CopiesBefore,
    /// The JMAP identity chosen for it (#1661): used if it still covers
    /// the envelope's From, else one is matched by address.
    identity_id: Option<String>,
    /// Whether a JMAP server files it in Sent (RFC 8621 §7.5
    /// onSuccessUpdateEmail): not a read receipt (#264).
    file_in_sent: bool,
    /// The account's sign-in it read its credential under (#1873).
    epoch: SignInEpoch,
}

/// The Bcc copies earlier attempts finished with (#1537 review): a retry
/// sends only the rest, but still counts these.
#[derive(Debug, Default)]
pub(crate) struct CopiesBefore {
    /// How many the server accepted: someone has the message.
    pub(crate) delivered: usize,
    /// The addresses it refused for good, reported again as refused.
    pub(crate) refused: Vec<String>,
}

/// How one [`send_prepared_attempt`] went: the result, and which Bcc copies
/// the server accepted on the way, even when the main message then failed
/// (#527): a retry doesn't send those again.
#[derive(Debug)]
pub struct SendAttempt {
    pub result: Result<SendReport, SendError>,
    /// The account's sign-in the send's credential was read under (#1873):
    /// [`settle_sign_out`] records a rejection only if it still holds.
    pub epoch: SignInEpoch,
    /// Positions of the Bcc copies accepted.
    pub bcc_sent: Vec<u32>,
    /// Positions of the Bcc copies whose address was refused for good
    /// (#1537 review): done with, but not delivered.
    pub bcc_refused: Vec<u32>,
}

impl SendAttempt {
    /// An attempt that failed before anything was handed over.
    pub fn failed(error: SendError, epoch: SignInEpoch) -> Self {
        Self {
            result: Err(error),
            epoch,
            bcc_sent: Vec::new(),
            bcc_refused: Vec::new(),
        }
    }
}

/// How an account sends: SMTP, or JMAP submission (M3-04).
#[derive(Debug)]
pub(crate) enum Transport {
    Smtp {
        config: SmtpConfig,
        auth: SmtpAuth,
    },
    Jmap {
        session_url: String,
        auth: mailcrane_jmap::Auth,
        config: mailcrane_jmap::ClientConfig,
    },
}

/// A message built for sending, without credentials: what the outbox keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltMessage {
    pub envelope: Envelope,
    /// The exact bytes to send; never a Bcc header.
    pub raw: Vec<u8>,
    /// Its Message-ID, without angle brackets.
    pub message_id: String,
    /// The JMAP identity it is sent as (#1661), when one was chosen.
    pub identity_id: Option<String>,
}

/// One of a forward's original files as compose shows it (#1349): no bytes, which stay in the
/// original until the message is sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardedFile {
    /// Where it is in the order of the original's files a forward takes
    /// along: what [`ComposeDraft::forward_excluded`] names.
    pub position: u32,
    /// The name it is sent with, cleaned as every outgoing name is (#711).
    pub filename: String,
    pub mime_type: String,
    /// Its decoded size in bytes.
    pub size: u64,
}

/// The files of forward original `message`, whose body is in `store`.
/// `None` when it can't say yet: the original's body isn't downloaded, or
/// doesn't read. An empty list when the original is gone: a saved forward
/// that outlived it is sent without its files (#989 review). A file the user
/// also attached (same bytes as one of `own`) is left out, since it goes
/// once, as theirs (#1444); with that file removed from `own` it is listed
/// again, so it never goes out unseen.
pub fn forward_attachments(
    store: &Store,
    message: mailcrane_store::MessageId,
    own: &[mailcrane_mime::OutgoingAttachment],
) -> Result<Option<Vec<ForwardedFile>>, SendError> {
    let files = match forwarded_files(store, message)? {
        Original::Gone => return Ok(Some(Vec::new())),
        Original::Unread => return Ok(None),
        Original::Files(files) => files,
    };
    Ok(Some(
        files
            .into_iter()
            .filter(|(_, a)| !sent_as_own(a, own))
            .map(|(position, a)| ForwardedFile {
                position,
                filename: mailcrane_mime::safe_filename(a.filename.as_deref().unwrap_or_default()),
                size: u64::try_from(a.bytes.len()).unwrap_or(u64::MAX),
                mime_type: a.mime_type,
            })
            .collect(),
    ))
}

/// What a forward's original holds for [`forwarded_files`].
enum Original {
    /// Deleted, or moved away, which drops the row.
    Gone,
    /// Its body isn't downloaded, or doesn't read.
    Unread,
    /// The files the reader lists, each with its position.
    Files(Vec<(u32, mailcrane_mime::AttachmentData)>),
}

/// The files a forward of `message` takes along, in its order: those the reader lists (#1405:
/// an inline PDF goes, an image the body shows doesn't) and an invite's calendar part (#2043).
fn forwarded_files(
    store: &Store,
    message: mailcrane_store::MessageId,
) -> Result<Original, SendError> {
    if store
        .get_message_header(message)
        .map_err(|_| SendError::Storage)?
        .is_none()
    {
        return Ok(Original::Gone);
    }
    let Some(raw) = store.get_body(message).map_err(|_| SendError::Storage)? else {
        return Ok(Original::Unread);
    };
    let Ok(files) = mailcrane_mime::forwarded_attachments_of(&raw) else {
        return Ok(Original::Unread);
    };
    Ok(Original::Files((0u32..).zip(files).collect()))
}

/// Whether forwarded file `a` goes as one of the user's own files instead (#1444): same bytes
/// is the same file, whatever its name. An empty file is no proof of anything.
fn sent_as_own(
    a: &mailcrane_mime::AttachmentData,
    own: &[mailcrane_mime::OutgoingAttachment],
) -> bool {
    !a.bytes.is_empty() && own.iter().any(|o| o.bytes == a.bytes)
}

/// The draft's own attachments, then the forwarded message's that the user
/// didn't remove (#1349): every file that's sent, so photos lose their
/// details here (#3013), before the message is built, signed or encrypted.
/// One that can't be checked in full loses the details that are known
/// (#3237). One that can't be read, or isn't a photo, goes as it is.
fn all_attachments(
    store: &Store,
    draft: &ComposeDraft,
) -> Result<Vec<mailcrane_mime::OutgoingAttachment>, SendError> {
    let mut out = own_and_forwarded(store, draft)?;
    if !draft.keep_photo_details {
        for file in &mut out {
            use mailcrane_mime::Stripped;
            match mailcrane_mime::strip_photo_details(&file.bytes) {
                Stripped::Removed(bytes) | Stripped::Partly(bytes) => file.bytes = bytes,
                Stripped::Clean | Stripped::Unreadable => {}
            }
        }
    }
    Ok(out)
}

/// The files [`all_attachments`] sends, as they were attached.
fn own_and_forwarded(
    store: &Store,
    draft: &ComposeDraft,
) -> Result<Vec<mailcrane_mime::OutgoingAttachment>, SendError> {
    let mut out = draft.attachments.clone();
    if let Some(original) = draft.forward_attachments_of {
        // A saved forward may outlive its original (deleted, or moved away, which drops the
        // row): it is sent without those files rather than never (#989 review). An original
        // still here whose body isn't downloaded, or doesn't read, is an error, as before.
        let files = match forwarded_files(store, original)? {
            Original::Gone => return Ok(out),
            Original::Unread => return Err(SendError::Storage),
            Original::Files(files) => files,
        };
        for (position, a) in files {
            // A file the user removed in compose stays behind. A position that names no
            // file (a body re-downloaded differently) matches nothing.
            if draft.forward_excluded.contains(&position) {
                continue;
            }
            // A file the user attached as well (saved from the original, say) goes once
            // (#1444), and compose shows it only among their own.
            if sent_as_own(&a, &draft.attachments) {
                continue;
            }
            out.push(mailcrane_mime::OutgoingAttachment {
                // The sender's raw name: building cleans it like every outgoing name, bidi controls
                // and paths included (`clean_filename`, #711).
                filename: a.filename.unwrap_or_default(),
                mime_type: a.mime_type,
                bytes: a.bytes,
            });
        }
    }
    Ok(out)
}

/// Validates the draft, reads the account and builds the message with a
/// fresh Message-ID. Nothing goes over the network; no password is read.
pub fn build_for_sending(store: &Store, draft: &ComposeDraft) -> Result<BuiltMessage, SendError> {
    build_with_calendar(store, draft, None)
}

/// [`build_for_sending`] with an iCalendar part after the text (#263).
pub(crate) fn build_with_calendar(
    store: &Store,
    draft: &ComposeDraft,
    calendar: Option<mailcrane_mime::CalendarPart>,
) -> Result<BuiltMessage, SendError> {
    let (message, envelope, message_id, identity_id) = outgoing(store, draft, calendar)?;
    let raw = build_message(&message).map_err(build_error)?;
    Ok(BuiltMessage {
        envelope,
        raw,
        message_id,
        identity_id,
    })
}

/// [`build_for_sending`] as a read receipt (#264, RFC 8098 §3): the text,
/// then `report`. Never asks for a receipt itself.
pub(crate) fn build_report(
    store: &Store,
    draft: &ComposeDraft,
    report: mailcrane_mime::DispositionReport,
) -> Result<BuiltMessage, SendError> {
    let (mut message, envelope, message_id, identity_id) = outgoing(store, draft, None)?;
    message.request_read_receipt = false;
    message.report = Some(report);
    let raw = build_message(&message).map_err(build_error)?;
    Ok(BuiltMessage {
        envelope,
        raw,
        message_id,
        identity_id,
    })
}

/// The message [`build_with_calendar`] builds, unbuilt, with its envelope,
/// fresh Message-ID and the identity it is sent as: validated, and with the
/// account read.
fn outgoing(
    store: &Store,
    draft: &ComposeDraft,
    calendar: Option<mailcrane_mime::CalendarPart>,
) -> Result<(OutgoingMessage, Envelope, String, Option<String>), SendError> {
    let recipients = validate_recipients(draft)?;
    let account = store
        .get_account(draft.account_id)
        .map_err(|_| SendError::Storage)?
        .ok_or(SendError::AccountNotFound)?
        .details;
    // From and Reply-To from the chosen identity (#1661); the account's own
    // address without one. Its Bcc isn't added here: compose puts it in the
    // field, and what the field holds is sent (#1675 review).
    let sender = identity::sender(
        store,
        draft.account_id,
        &account.display_name,
        &account.email,
        draft.identity.as_ref(),
    )?;
    let from = sender.from;
    let envelope = Envelope {
        from: from.email.clone(),
        to: recipients.envelope(),
    };
    let domain = from
        .email
        .rsplit_once('@')
        .map(|(_, d)| d)
        .unwrap_or_default();
    let message_id = mailcrane_mime::new_message_id(domain).map_err(|_| SendError::Internal)?;
    // Autocrypt Level 1 "The Autocrypt Header": on every message the account sends, when From
    // has a key of its own (#528, #1675 review). It never stops a send.
    let autocrypt = crate::pgp::autocrypt::outgoing_header(
        store,
        draft.account_id,
        &from.email,
        crate::pgp::autocrypt::unix_now(),
    )
    .unwrap_or_else(|e| {
        tracing::debug!(error = %e, "no Autocrypt header");
        None
    });
    let message = OutgoingMessage {
        priority: draft.priority,
        from,
        to: recipients.to,
        cc: recipients.cc,
        bcc: recipients.bcc,
        reply_to: sender.reply_to,
        subject: draft.subject.clone(),
        body_text: draft.body_text.clone(),
        // The SMTP client doesn't negotiate 8BITMIME yet, so stay 7-bit.
        encoding: TransferEncoding::QuotedPrintable,
        in_reply_to: draft.in_reply_to.clone(),
        references: draft.references.clone(),
        message_id: Some(message_id.clone()),
        is_draft: false,
        attachments: all_attachments(store, draft)?,
        rich: draft.rich.clone(),
        calendar,
        autocrypt,
        request_read_receipt: draft.request_read_receipt,
        report: None,
    };
    Ok((message, envelope, message_id, sender.identity_id))
}

fn build_error(e: BuildError) -> SendError {
    match e {
        BuildError::InvalidAddress { .. } => SendError::InvalidSender,
        BuildError::NoRecipients => SendError::NoRecipients,
        BuildError::TooManyRecipients => SendError::TooManyRecipients,
        BuildError::TooLarge => SendError::TooLarge,
        BuildError::Random | BuildError::InvalidCalendarMethod => SendError::Internal,
    }
}

/// A message built for the outbox, signed or encrypted as its draft asks
/// (#527).
pub(crate) struct ProtectedBuild {
    /// The message for To and Cc (and Bcc, when it isn't encrypted), and the
    /// Sent copy. Its envelope leaves out the Bcc recipients who get a copy
    /// of their own.
    pub built: BuiltMessage,
    /// `built.raw` is encrypted.
    pub encrypted: bool,
    /// Each Bcc recipient's own encrypted copy: the address, the message.
    pub bcc: Vec<(String, Vec<u8>)>,
}

/// [`build_for_sending`] with the draft's [`ComposeSecurity`] applied
/// (#527): the message signed or encrypted with the keys on file, in the
/// draft's [`Scheme`] (#668): OpenPGP through `kw` for the user's own secret
/// key, S/MIME through `smime` for the keystore's. A draft that asks for
/// neither is built as usual. Encrypting without a key for every recipient
/// refuses with [`SendError::MissingKeys`], unless the user confirmed sending
/// it unencrypted: then it is only signed (if asked) or sent plain. The
/// scheme is never switched here.
pub(crate) fn build_protected(
    store: &Store,
    kw: &dyn crate::secret_at_rest::KeyWrap,
    smime: &dyn crate::smime::SmimeKeyOps,
    draft: &ComposeDraft,
    now: i64,
) -> Result<ProtectedBuild, SendError> {
    let (message, envelope, message_id, identity_id) = outgoing(store, draft, None)?;
    let mut security = crate::pgp::Security {
        sign: draft.protection().sign,
        encrypt: draft.protection().encrypt,
    };
    let protect = |security| match draft.protection().scheme {
        Scheme::OpenPgp => {
            crate::pgp::protect(store, kw, draft.account_id, &message, security, now)
                .map_err(protect_error)
        }
        Scheme::Smime => {
            crate::smime::protect(store, smime, draft.account_id, &message, security, now)
                .map_err(smime_protect_error)
        }
    };
    let mut protected = protect(security);
    if draft.protection().allow_unencrypted
        && matches!(protected, Err(SendError::MissingKeys { .. }))
    {
        security.encrypt = false;
        protected = protect(security);
    }
    let Some(protected) = protected? else {
        let raw = build_message(&message).map_err(build_error)?;
        return Ok(ProtectedBuild {
            built: BuiltMessage {
                envelope,
                raw,
                message_id,
                identity_id,
            },
            encrypted: false,
            bcc: Vec::new(),
        });
    };
    let bcc: Vec<(String, Vec<u8>)> = protected
        .bcc
        .into_iter()
        .map(|copy| (copy.address, copy.raw))
        .collect();
    // A Bcc recipient with a copy of their own isn't sent the main message.
    let envelope = Envelope {
        to: envelope
            .to
            .into_iter()
            .filter(|to| {
                !bcc.iter()
                    .any(|(b, _)| b.trim().eq_ignore_ascii_case(to.trim()))
            })
            .collect(),
        ..envelope
    };
    Ok(ProtectedBuild {
        built: BuiltMessage {
            envelope,
            raw: protected.main,
            message_id,
            identity_id,
        },
        encrypted: security.encrypt,
        bcc,
    })
}

fn protect_error(e: crate::pgp::ProtectError) -> SendError {
    use crate::pgp::ProtectError as P;
    match e {
        P::MissingKeys { addresses } => SendError::MissingKeys { addresses },
        P::NoOwnKey => SendError::NoOwnKey,
        P::NoKeyForAlias => SendError::NoKeyForAlias,
        P::Pgp(crate::pgp::PgpError::Store(_)) => SendError::Storage,
        // No error text in logs: a key error can name a fingerprint.
        P::Pgp(_) => SendError::KeyUnavailable,
        P::Build(e) => build_error(e),
        P::TooLarge { .. } => SendError::TooLarge,
        P::Compose(mailcrane_pgp::ComposeError::TooLarge { .. }) => SendError::TooLarge,
        P::Compose(_) => {
            tracing::warn!("OpenPGP protection failed");
            SendError::Internal
        }
    }
}

fn smime_protect_error(e: crate::smime::SmimeProtectError) -> SendError {
    use crate::smime::SmimeProtectError as P;
    match e {
        P::MissingCertificates { addresses } => SendError::MissingKeys { addresses },
        P::NoOwnCertificate => SendError::NoOwnKey,
        P::NoCertificateForAlias => SendError::NoKeyForAlias,
        P::TooManyRecipients { .. } => SendError::TooManyRecipients,
        P::TooLarge { .. } => SendError::TooLarge,
        // No error text in logs: a keystore error says nothing useful and may change.
        P::KeyOps(_) => SendError::KeyUnavailable,
        P::Build(e) => build_error(e),
        P::Store(_) => SendError::Storage,
        P::Cms(_) => {
            tracing::warn!("S/MIME protection failed");
            SendError::Internal
        }
    }
}

/// The account's SMTP server and credentials (the password from the secret
/// store, never the database).
pub(crate) fn smtp_settings(
    store: &Store,
    secrets: &dyn SecretStore,
    account_id: AccountId,
    options: &SendOptions,
) -> Result<(SmtpConfig, SmtpAuth), SendError> {
    let account = store
        .get_account(account_id)
        .map_err(|_| SendError::Storage)?
        .ok_or(SendError::AccountNotFound)?
        .details;
    // A local-only account (#289) has no server and never connects; sending
    // from it fails before the network with its own error, not as a missing
    // password (#1493). A marker that can't be read is a storage failure,
    // also before the network.
    if store
        .is_local_account(account_id)
        .map_err(|_| SendError::Storage)?
    {
        return Err(SendError::NoServer);
    }
    // The password, or an OAuth access token (M3-02) that the caller
    // refreshed first.
    use crate::account::credentials::{
        credential, needs_sign_in, refresh_refused, Credential, CredentialError,
    };
    let credential = credential(store, secrets, account_id).map_err(|e| match e {
        CredentialError::Storage => SendError::Storage,
        CredentialError::Unavailable => SendError::SecretsUnavailable,
        CredentialError::Missing => SendError::MissingCredentials,
        CredentialError::Refused => SendError::AuthFailed,
        // No access token: sign in again only if the refresh token is gone
        // (#663); otherwise it couldn't be refreshed just now (offline).
        CredentialError::ReauthRequired => match needs_sign_in(store, secrets, account_id) {
            Ok(true) => SendError::SignInAgain,
            // Refused by the provider: permanent, not "couldn't connect" (#740 review).
            Ok(false) if refresh_refused(store, account_id) => SendError::AuthFailed,
            Ok(false) => SendError::CannotConnect,
            Err(CredentialError::Unavailable) => SendError::SecretsUnavailable,
            Err(_) => SendError::Storage,
        },
    })?;
    let security = match account.smtp_security {
        Security::Tls => SmtpSecurity::ImplicitTls,
        Security::Starttls => SmtpSecurity::StartTls,
    };
    let mut config = SmtpConfig::new(account.smtp_host, account.smtp_port, security);
    config.connect_timeout = options.timeout;
    config.command_timeout = options.timeout;
    config.extra_root_certs = options.extra_root_certs.clone();
    let auth = match credential {
        // Moved, not copied: the emptied original is wiped on drop (#521).
        Credential::Password(mut password) => SmtpAuth::Password {
            username: account.username,
            password: mailcrane_smtp::Secret::new(std::mem::take(&mut *password)),
        },
        Credential::OAuth(token) => SmtpAuth::XOAuth2 {
            username: account.username,
            token: mailcrane_smtp::Secret::new(token.as_str()),
        },
    };
    Ok((config, auth))
}

/// A built message with its server and credentials, ready to send.
pub(crate) fn prepared(
    transport: Transport,
    envelope: Envelope,
    message: Vec<u8>,
    epoch: SignInEpoch,
) -> PreparedSend {
    PreparedSend {
        epoch,
        transport,
        envelope,
        message,
        bcc: Vec::new(),
        copies_before: CopiesBefore::default(),
        identity_id: None,
        file_in_sent: true,
    }
}

impl PreparedSend {
    /// The sign-in its credential was read under (#1873): hand it to
    /// [`settle_sign_out`] if the server rejects the credential.
    pub fn sign_in_epoch(&self) -> SignInEpoch {
        self.epoch
    }

    /// Adds the Bcc copies still to send (#527), and what earlier attempts
    /// did with the others.
    pub(crate) fn with_bcc(
        mut self,
        bcc: Vec<(u32, String, Vec<u8>)>,
        copies_before: CopiesBefore,
    ) -> Self {
        self.bcc = bcc;
        self.copies_before = copies_before;
        self
    }

    /// Sends it as JMAP identity `identity_id` (#1661), if that identity
    /// still covers the envelope's From.
    pub(crate) fn with_identity(mut self, identity_id: Option<String>) -> Self {
        self.identity_id = identity_id;
        self
    }

    /// Kept out of Sent (#264: a read receipt): a JMAP server destroys its
    /// imported copy once it is submitted, as with no Sent mailbox.
    pub(crate) fn kept_out_of_sent(mut self, out: bool) -> Self {
        self.file_in_sent = !out;
        self
    }
}

/// How the account sends, with its credentials: SMTP for IMAP accounts, the
/// JMAP session for JMAP accounts.
pub(crate) fn send_settings(
    store: &Store,
    secrets: &dyn SecretStore,
    account_id: AccountId,
    options: &SendOptions,
) -> Result<Transport, SendError> {
    // Signed out for sending (#766): no login until the user signs in again.
    if store
        .needs_sign_in_for(account_id, mailcrane_store::SignInScope::Sending)
        .map_err(|_| SendError::Storage)?
    {
        return Err(SendError::SignInAgain);
    }
    let protocol = store
        .account_protocol(account_id)
        .map_err(|_| SendError::Storage)?
        .ok_or(SendError::AccountNotFound)?;
    let session_url = match protocol {
        mailcrane_store::Protocol::Imap => {
            let (config, auth) = smtp_settings(store, secrets, account_id, options)?;
            return Ok(Transport::Smtp { config, auth });
        }
        mailcrane_store::Protocol::Jmap { session_url } => session_url,
    };
    let account = store
        .get_account(account_id)
        .map_err(|_| SendError::Storage)?
        .ok_or(SendError::AccountNotFound)?
        .details;
    // A secret store that can't be read is a storage failure, as for SMTP
    // (`CredentialError::Storage`), or temporary while it's only locked
    // (#1601); only no password at all is "missing" (#1493).
    // The secret and how it signs in, from the same side of an Update
    // password (#1194 self-review).
    let (password, token) = crate::account::jmap::read_secret_and_kind(account_id, || {
        let password = secrets
            .get(&SecretKey::account_password(account_id.0))
            .map_err(|e| match e {
                crate::secrets::SecretError::Unavailable => SendError::SecretsUnavailable,
                _ => SendError::Storage,
            })?
            .ok_or(SendError::MissingCredentials)?;
        let token = store
            .jmap_signs_in_with_token(account_id)
            .map_err(|_| SendError::Storage)?;
        Ok::<_, SendError>((password, token))
    })?;
    let password =
        std::str::from_utf8(password.expose()).map_err(|_| SendError::MissingCredentials)?;
    Ok(Transport::Jmap {
        session_url,
        auth: crate::account::jmap::jmap_auth(&account.username, password, token),
        config: mailcrane_jmap::ClientConfig {
            timeout: options.timeout,
            extra_roots: options.extra_root_certs.clone(),
        },
    })
}

/// Validates the draft, reads the account and its password, and builds the
/// message. Nothing goes over the network.
pub fn prepare_send(
    store: &Store,
    secrets: &dyn SecretStore,
    draft: &ComposeDraft,
    options: &SendOptions,
) -> Result<PreparedSend, SendError> {
    // A signed or encrypted message goes through the outbox, which unlocks
    // the user's key and keeps no plaintext (#527).
    if draft.protection().any() {
        return Err(SendError::Internal);
    }
    // Before the credential is read, even if it is refreshed (#1873).
    let epoch = store.sign_in_epoch(draft.account_id);
    let built = build_for_sending(store, draft)?;
    let transport = send_settings(store, secrets, draft.account_id, options)?;
    Ok(prepared(transport, built.envelope, built.raw, epoch).with_identity(built.identity_id))
}

/// Sends a prepared message.
pub async fn send_prepared(prepared: PreparedSend) -> Result<SendReport, SendError> {
    send_prepared_attempt(prepared, |_, _| {}).await.result
}

/// [`send_prepared`], saying which Bcc copies went (#527): each copy first,
/// to its one address, then the main message. `copy_done` is called with a
/// copy's position as soon as the server accepts it (`true`) or refuses its
/// address for good (`false`), so a stop part-way (the app killed, the
/// connection lost) never sends it again.
///
/// A copy whose one address the server refuses is listed in the report's
/// `rejected`, as a refused To or Cc address is, and the rest still go. Any
/// other failure stops it there. Copies an earlier attempt finished with
/// count as they did then (#1537 review).
pub async fn send_prepared_attempt(
    prepared: PreparedSend,
    mut copy_done: impl FnMut(u32, bool),
) -> SendAttempt {
    let mut bcc_sent = Vec::new();
    let mut bcc_refused = Vec::new();
    let epoch = prepared.epoch;
    let CopiesBefore {
        delivered: delivered_before,
        refused: mut rejected,
    } = prepared.copies_before;
    let mut filed_in_sent = false;
    let last_copy = prepared.bcc.len().checked_sub(1);
    let only_copies = prepared.envelope.to.is_empty();
    for (index, (position, address, message)) in prepared.bcc.into_iter().enumerate() {
        let envelope = Envelope {
            from: prepared.envelope.from.clone(),
            to: vec![address],
        };
        // The main message is the Sent copy. With no main message (every
        // recipient a Bcc), a JMAP server files the last copy instead, which
        // the sender can read too; an IMAP account keeps the main one itself.
        let file_in_sent = only_copies && Some(index) == last_copy && prepared.file_in_sent;
        let identity = prepared.identity_id.as_deref();
        match send_one_message(
            &prepared.transport,
            &envelope,
            message,
            file_in_sent,
            identity,
        )
        .await
        {
            Ok(report) => {
                rejected.extend(report.rejected);
                filed_in_sent |= report.filed_in_sent;
                copy_done(position, true);
                bcc_sent.push(position);
            }
            Err(SendError::RecipientsRejected { rejected: refused }) => {
                // Refused for good: done with, like a refused To address,
                // but nobody got it (#1537 review).
                rejected.extend(refused);
                copy_done(position, false);
                bcc_refused.push(position);
            }
            Err(error) => {
                return SendAttempt {
                    result: Err(error),
                    epoch,
                    bcc_sent,
                    bcc_refused,
                }
            }
        }
    }
    // Someone has it, from this attempt or an earlier one (#1537 review).
    let copies_accepted = delivered_before + bcc_sent.len() > 0;
    let main = if only_copies {
        Ok(SendReport {
            rejected: Vec::new(),
            filed_in_sent,
        })
    } else {
        send_one_message(
            &prepared.transport,
            &prepared.envelope,
            prepared.message,
            prepared.file_in_sent,
            prepared.identity_id.as_deref(),
        )
        .await
    };
    let result = match main {
        Ok(mut report) => {
            rejected.append(&mut report.rejected);
            if only_copies && !copies_accepted {
                // Nobody got it.
                Err(SendError::RecipientsRejected { rejected })
            } else {
                report.rejected = rejected;
                Ok(report)
            }
        }
        // Every To and Cc refused, but a Bcc copy went: it was sent.
        Err(SendError::RecipientsRejected {
            rejected: mut refused,
        }) if copies_accepted => {
            rejected.append(&mut refused);
            Ok(SendReport {
                rejected,
                filed_in_sent: false,
            })
        }
        Err(SendError::RecipientsRejected {
            rejected: mut refused,
        }) => {
            rejected.append(&mut refused);
            Err(SendError::RecipientsRejected { rejected })
        }
        Err(error) => Err(error),
    };
    SendAttempt {
        result,
        epoch,
        bcc_sent,
        bcc_refused,
    }
}

/// Sends one message over the account's transport. `file_in_sent`: a JMAP
/// server files it in Sent (a Bcc copy isn't, #527). `identity`: the JMAP
/// identity chosen for it (#1661).
async fn send_one_message(
    transport: &Transport,
    envelope: &Envelope,
    message: Vec<u8>,
    file_in_sent: bool,
    identity: Option<&str>,
) -> Result<SendReport, SendError> {
    let (config, auth) = match transport {
        Transport::Smtp { config, auth } => (config, auth),
        Transport::Jmap {
            session_url,
            auth,
            config,
        } => {
            let jmap = JmapSend {
                session_url,
                auth,
                config,
            };
            return send_jmap(&jmap, envelope, message, file_in_sent, identity).await;
        }
    };
    let report = mailcrane_smtp::send(config, auth, envelope, &message)
        .await
        .map_err(map_smtp)?;
    if !report.rejected.is_empty() {
        tracing::info!(
            rejected = report.rejected.len(),
            "sent, some recipients refused"
        );
    }
    Ok(SendReport {
        rejected: report.rejected,
        filed_in_sent: false,
    })
}

/// Validates, builds and sends the draft now. On any error nothing was
/// sent, except that [`SendReport::rejected`] lists recipients the server
/// refused while accepting the others.
///
/// The future borrows `store`, which is not `Sync`; callers that need a
/// `Send` future call [`prepare_send`] and [`send_prepared`] themselves.
pub async fn send(
    store: &Store,
    secrets: &dyn SecretStore,
    draft: &ComposeDraft,
    options: &SendOptions,
) -> Result<SendReport, SendError> {
    let prepared = prepare_send(store, secrets, draft, options)?;
    let epoch = prepared.sign_in_epoch();
    send_prepared(prepared)
        .await
        // The server rejected the credentials (#867 review): no more
        // logins, unless the user signed in again meanwhile (#1873).
        .map_err(|e| settle_sign_out(store, draft.account_id, epoch, e))
}

/// What a send's `error` is once [`SendError::SignInAgain`] has been
/// recorded for `account` (#1873): the error itself when the sign-out was
/// recorded; [`SendError::CannotConnect`], a temporary one, when the user
/// signed in again since the send read its credential (the rejection was
/// of the old one, so the next try sends the new, as
/// [`crate::account::stored::REPLACED_CREDENTIAL`] does for a sync); and
/// [`SendError::AccountNotFound`] when the account is gone. Any other
/// error is returned as it is.
pub fn settle_sign_out(
    store: &Store,
    account: AccountId,
    epoch: SignInEpoch,
    error: SendError,
) -> SendError {
    if !matches!(error, SendError::SignInAgain)
        || crate::account::stored::record_send_sign_out(store, account, epoch)
    {
        return error;
    }
    match store.get_account(account) {
        Ok(None) => SendError::AccountNotFound,
        _ => SendError::CannotConnect,
    }
}

/// A JMAP account's session and credentials, for [`send_jmap`].
struct JmapSend<'a> {
    session_url: &'a str,
    auth: &'a mailcrane_jmap::Auth,
    config: &'a mailcrane_jmap::ClientConfig,
}

/// The identity to submit a message from `from` with (RFC 8621 §7.5):
/// `chosen` if the server still has it and it covers `from` (its address,
/// or a `*@domain` it is under), else the identity with that exact
/// address, else a wildcard one. `None` when none covers it: never a pair
/// the server would refuse with `forbiddenFrom` (#1661).
pub(crate) fn submission_identity<'a>(
    identities: &'a [mailcrane_jmap::Identity],
    chosen: Option<&str>,
    from: &str,
) -> Option<&'a mailcrane_jmap::Identity> {
    chosen
        .and_then(|id| {
            identities
                .iter()
                .find(|i| i.id == id && identity::identity_covers(&i.email, from))
        })
        .or_else(|| {
            identities
                .iter()
                .find(|i| i.email.eq_ignore_ascii_case(from))
        })
        .or_else(|| {
            identities
                .iter()
                .find(|i| identity::wildcard_matches(&i.email, from))
        })
}

/// Sends over JMAP (RFC 8621 §7): imports the message, submits it with the
/// identity for the sender, and has the server move it from Drafts to Sent
/// on success, so no separate Sent copy is needed. RFC 8621 §2 doesn't
/// require a Sent mailbox; without one the imported copy is destroyed once
/// the submission succeeds (#276).
async fn send_jmap(
    jmap: &JmapSend<'_>,
    envelope: &Envelope,
    raw: Vec<u8>,
    file_in_sent: bool,
    chosen: Option<&str>,
) -> Result<SendReport, SendError> {
    let JmapSend {
        session_url,
        auth,
        config,
    } = *jmap;
    let session = mailcrane_jmap::discover(session_url, auth, config)
        .await
        .map_err(map_jmap)?;
    // Read again at every send, so an identity removed since the last sync
    // is never submitted (#1661, criterion 7).
    let identities = mailcrane_jmap::get_identities(&session, auth, config)
        .await
        .map_err(map_jmap)?;
    // Without one the server would refuse (`forbiddenFrom`), so say so
    // clearly instead of trying another.
    let identity =
        submission_identity(&identities, chosen, &envelope.from).ok_or(SendError::InvalidSender)?;
    let (_, mailboxes) = mailcrane_jmap::get_mailboxes(&session, auth, config)
        .await
        .map_err(map_jmap)?;
    let with_role = |role: mailcrane_jmap::MailboxRole| {
        mailboxes
            .iter()
            .find(|m| m.role == Some(role))
            .map(|m| m.id.clone())
    };
    let sent_mailbox = with_role(mailcrane_jmap::MailboxRole::Sent);
    // `Email/import` needs a mailbox (RFC 8621 §4.8). Drafts if there is
    // one; else straight into Sent; else, as the copy is destroyed on
    // success, the Inbox or any mailbox. No mailbox at all can't hold it.
    let drafts = with_role(mailcrane_jmap::MailboxRole::Drafts)
        .or_else(|| sent_mailbox.clone())
        .or_else(|| with_role(mailcrane_jmap::MailboxRole::Inbox))
        .or_else(|| mailboxes.first().map(|m| m.id.clone()))
        .ok_or(SendError::Refused { temporary: false })?;
    // A message not to file (a Bcc copy, #527) is destroyed once submitted,
    // as without a Sent mailbox.
    let sent = sent_mailbox.filter(|_| file_in_sent);
    let filed_in_sent = sent.is_some();
    let out = mailcrane_jmap::Outgoing {
        raw,
        identity_id: identity.id.clone(),
        mail_from: envelope.from.clone(),
        rcpt_to: envelope.to.clone(),
        drafts_mailbox_id: drafts,
        sent_mailbox_id: sent,
    };
    mailcrane_jmap::send_message(&session, auth, config, &out)
        .await
        .map_err(map_jmap)?;
    Ok(SendReport {
        rejected: Vec::new(),
        filed_in_sent,
    })
}

pub(crate) fn map_jmap(err: mailcrane_jmap::JmapError) -> SendError {
    use mailcrane_jmap::JmapError as J;
    match err {
        J::Network | J::InvalidUrl | J::NotJmap => SendError::CannotConnect,
        J::Tls => SendError::TlsFailure,
        // HTTP 401: the server rejected the password (RFC 9110 §15.5.2).
        // `SignInAgain` has the send paths record it for sending, so no
        // send or retry resends it (#1814 review), as SMTP's explicit
        // rejection does (#766).
        // A token-only server refusing the password is the same rejection
        // (#1194): resending it can lock the account too.
        J::Unauthorized | J::TokenRequired => SendError::SignInAgain,
        // HTTP 403: logged in, but not allowed (RFC 9110 §15.5.4).
        J::Forbidden => SendError::AuthFailed,
        // The server refused this message's upload, not the account (#814).
        J::BlobForbidden => SendError::Refused { temporary: false },
        J::Timeout => SendError::Timeout,
        J::Http(code) if code >= 500 => SendError::Refused { temporary: true },
        _ => SendError::Refused { temporary: false },
    }
}

pub(crate) fn map_smtp(err: SmtpError) -> SendError {
    match err {
        SmtpError::CannotConnect => SendError::CannotConnect,
        SmtpError::TlsFailure => SendError::TlsFailure,
        SmtpError::StartTlsNotOffered => SendError::StartTlsNotOffered,
        // Only the explicit rejection asks to sign in again, for sending (#766).
        SmtpError::CredentialsRejected => SendError::SignInAgain,
        SmtpError::AuthFailed => SendError::AuthFailed,
        SmtpError::AppPasswordRequired => SendError::AppPasswordRequired,
        SmtpError::Timeout => SendError::Timeout,
        SmtpError::RecipientsRejected { rejected } => SendError::RecipientsRejected { rejected },
        SmtpError::Temporary { .. } => SendError::Refused { temporary: true },
        SmtpError::Permanent { .. } => SendError::Refused { temporary: false },
        // Addresses were checked by `validate_recipients`, so this means the
        // account's own address or username is unusable.
        SmtpError::InvalidInput => SendError::InvalidSender,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(to: &[&str], cc: &[&str], bcc: &[&str]) -> ComposeDraft {
        let v = |s: &[&str]| s.iter().map(|x| (*x).to_owned()).collect();
        ComposeDraft {
            security: Default::default(),
            priority: Default::default(),
            request_read_receipt: false,
            keep_photo_details: false,
            account_id: AccountId(1),
            to: v(to),
            cc: v(cc),
            bcc: v(bcc),
            subject: "Hi".into(),
            body_text: "Body".into(),
            in_reply_to: None,
            references: vec![],
            attachments: Vec::new(),
            forward_attachments_of: None,
            forward_excluded: Vec::new(),
            rich: None,
            identity: None,
        }
    }

    #[test]
    fn validate_reports_each_bad_entry_with_its_field() {
        let d = draft(
            &["Ann <ann@example.org>", "nope"],
            &["x@example.org, y@"],
            &["ok@example.net"],
        );
        assert_eq!(
            validate_recipients(&d),
            Err(SendError::InvalidRecipients(vec![
                RecipientError {
                    field: RecipientField::To,
                    entry: 1,
                    problem: AddressProblem::MissingAt
                },
                RecipientError {
                    field: RecipientField::Cc,
                    entry: 0,
                    problem: AddressProblem::InvalidDomain
                },
            ]))
        );
    }

    /// Holds one password for every account.
    struct OnePassword;

    impl SecretStore for OnePassword {
        // Not shared: work runs in the caller (#1816).
        fn shared(&self) -> Option<std::sync::Arc<dyn SecretStore>> {
            None
        }
        fn put(
            &self,
            _: &SecretKey,
            _: &crate::secrets::Secret,
        ) -> Result<(), crate::secrets::SecretError> {
            Ok(())
        }
        fn get(
            &self,
            _: &SecretKey,
        ) -> Result<Option<crate::secrets::Secret>, crate::secrets::SecretError> {
            Ok(Some(crate::secrets::Secret::new(b"pw".to_vec())))
        }
        fn delete(&self, _: &SecretKey) -> Result<(), crate::secrets::SecretError> {
            Ok(())
        }
    }

    #[test]
    fn a_local_only_account_never_gets_smtp_settings() {
        let store = Store::open_in_memory().expect("store");
        let account = |email: &str| mailcrane_store::NewAccount {
            display_name: "A".into(),
            email: email.into(),
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.org".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: "a".into(),
        };
        let remote = store.insert_account(&account("a@example.org")).expect("a");
        let local = store
            .insert_local_account(&account("fixtures@example.org"))
            .expect("local");
        let options = SendOptions::default();
        assert!(smtp_settings(&store, &OnePassword, remote, &options).is_ok());
        // Even with a server and a password, a local-only account is refused
        // before anything connects, as having no server (#1493).
        assert!(matches!(
            smtp_settings(&store, &OnePassword, local, &options),
            Err(SendError::NoServer)
        ));
        // Send now, without the outbox, says the same (#1493).
        let from_local = ComposeDraft {
            account_id: local,
            ..draft(&["b@example.org"], &[], &[])
        };
        assert!(matches!(
            prepare_send(&store, &OnePassword, &from_local, &options),
            Err(SendError::NoServer)
        ));
    }

    #[test]
    fn validate_needs_a_recipient() {
        assert_eq!(
            validate_recipients(&draft(&[], &[" "], &[])),
            Err(SendError::NoRecipients)
        );
        let ok = validate_recipients(&draft(&[], &[], &["b@example.org"])).expect("valid");
        assert_eq!(ok.bcc.len(), 1);
    }

    #[test]
    fn envelope_has_each_address_once() {
        let d = draft(
            &["a@example.org, B@example.org"],
            &["b@example.org"],
            &["c@example.org", "A@EXAMPLE.ORG"],
        );
        let r = validate_recipients(&d).expect("valid");
        assert_eq!(
            r.envelope(),
            vec!["a@example.org", "B@example.org", "c@example.org"]
        );
    }
}
