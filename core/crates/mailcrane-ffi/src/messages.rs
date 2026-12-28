//! Reading stored messages, as the apps call it: `list_messages` returns one
//! page of a folder's message list, newest first; `get_message` returns one
//! message ready to show, and `get_inline_part` and `get_inline_parts` the
//! `cid:` images in it.

use mailcrane_core::secret_at_rest::KeyWrap;
use mailcrane_core::{pgp, phishing, trusted_images};
use mailcrane_mime::{parse_message, sanitize_html, Dir, SanitizeOptions, TrackerHit, TrackerKind};
use mailcrane_store::{
    BodyState, FolderId, MessageHeader, MessageId, Store, StoreError, ACCOUNT_COLOR_COUNT,
};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use crate::sync::{SyncErrorKind, SyncFailure};

/// The most rows one `list_messages` call returns, whatever the app asks for.
pub const MAX_PAGE: u32 = 500;

/// The longest subject, sender name or snippet passed to the apps, in chars.
/// Longer values are cut; a list row never shows more.
const MAX_TEXT_CHARS: usize = mailcrane_mime::limits::MAX_SHOWN_CHARS;

/// The most To, and the most Cc, recipients the reader and Print show
/// (#2725 review): each is checked as a sender's name is
/// ([`crate::sender::shown_sender_name`], with its registrable-domain and
/// IDNA work), and nothing else caps how many a received header holds, so
/// a hostile one with tens of thousands of long names would stall every
/// open. The cap is taken before the check, so it bounds the work, and the
/// rest are left out with nothing saying so. It is the most a message we
/// send may name ([`mailcrane_mime::build::MAX_RECIPIENTS`]); mail from
/// other clients can name more, and then the reader and the printout list
/// only the first this many.
pub(crate) const MAX_SHOWN_RECIPIENTS: usize = mailcrane_mime::build::MAX_RECIPIENTS;

/// How urgent the sender marked a message, or how urgent to mark one being
/// sent (#264): from `X-Priority`, `Importance` or `Priority`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, uniffi::Enum)]
pub enum Priority {
    High,
    #[default]
    Normal,
    Low,
}

impl From<mailcrane_store::Priority> for Priority {
    fn from(p: mailcrane_store::Priority) -> Self {
        match p {
            mailcrane_store::Priority::High => Self::High,
            mailcrane_store::Priority::Normal => Self::Normal,
            mailcrane_store::Priority::Low => Self::Low,
        }
    }
}

impl From<mailcrane_mime::Priority> for Priority {
    fn from(p: mailcrane_mime::Priority) -> Self {
        match p {
            mailcrane_mime::Priority::High => Self::High,
            mailcrane_mime::Priority::Normal => Self::Normal,
            mailcrane_mime::Priority::Low => Self::Low,
        }
    }
}

impl From<Priority> for mailcrane_mime::Priority {
    fn from(p: Priority) -> Self {
        match p {
            Priority::High => Self::High,
            Priority::Normal => Self::Normal,
            Priority::Low => Self::Low,
        }
    }
}

/// One row of a message list.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MessageSummary {
    /// Row id of the message.
    pub id: i64,
    /// Sender display name; empty when the message has none.
    pub from_name: String,
    /// Sender address; empty when the message has none.
    pub from_addr: String,
    /// Subject; empty when the message has none.
    pub subject: String,
    /// Short preview of the text; empty until known.
    pub snippet: String,
    /// Header date, unix seconds UTC.
    pub date: i64,
    /// Whether the message has been read (`\Seen`).
    pub is_seen: bool,
    /// Whether the message is flagged (`\Flagged`).
    pub is_flagged: bool,
    /// Whether the message has attachments.
    pub has_attachments: bool,
    /// The sender's priority (#264); the list marks High.
    pub priority: Priority,
    /// Its account, in the Unified Inbox (M4-01) and in a conversation
    /// (#571); 0 in single-folder lists.
    #[uniffi(default = 0)]
    pub account_id: i64,
    /// A colour for the account's marker (0–7), in the Unified Inbox.
    #[uniffi(default = 0)]
    pub account_color: u32,
    /// The folder this copy of the message is in. A conversation spans
    /// folders, so its actions need to know each message's (#571).
    #[uniffi(default = 0)]
    pub folder_id: i64,
    /// Its colour flags (#262), in Thunderbird's order.
    #[uniffi(default = [])]
    pub colour_flags: Vec<crate::actions::ColourFlag>,
    /// When it arrived, unix seconds UTC: the server's arrival time when
    /// known, else the header date. The order a conversation read picks its
    /// newest by (#2905), so the app can tell a message that arrived from
    /// one the read took in from the older end.
    #[uniffi(default = 0)]
    pub arrival: i64,
    /// A placeholder for a message whose headers couldn't be read (#3214):
    /// no sender or subject. The app shows its own words in the subject's
    /// place.
    #[uniffi(default = false)]
    pub unreadable: bool,
}

/// Colours for account markers.
pub const ACCOUNT_COLORS: u32 = ACCOUNT_COLOR_COUNT;

/// The automatic marker colour of an account (stable: follows the account
/// id). Used until the user chooses one (M4-20).
#[uniffi::export]
pub fn account_color(account_id: i64) -> u32 {
    u32::try_from(account_id.rem_euclid(i64::from(ACCOUNT_COLORS))).unwrap_or(0)
}

/// Every account's marker colour: the one the user chose, else the
/// automatic one. Accounts missing from the map use [`account_color`].
pub(crate) fn marker_colors(store: &Store) -> Result<HashMap<i64, u32>, StoreError> {
    Ok(store
        .list_account_colors()?
        .into_iter()
        .map(|(id, chosen)| (id.0, chosen.unwrap_or_else(|| account_color(id.0))))
        .collect())
}

/// The marker colour for `account_id` from a [`marker_colors`] map.
pub(crate) fn marker_color(colors: &HashMap<i64, u32>, account_id: i64) -> u32 {
    colors
        .get(&account_id)
        .copied()
        .unwrap_or_else(|| account_color(account_id))
}

/// Header text as one safe line: CR, LF and NUL become spaces, and the
/// result is at most [`MAX_TEXT_CHARS`] chars.
pub(crate) fn one_line(text: &str) -> String {
    text.chars()
        .take(MAX_TEXT_CHARS)
        .map(|c| {
            if matches!(c, '\r' | '\n' | '\0') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

/// Text the app shows as a line of its own: subjects, attachment names,
/// names and addresses (#314), list previews and recipient lines (#1468).
/// [`mailcrane_mime::line_chars`] (#2555): a line break or tab is a space,
/// every other control character (ESC, BEL, NUL, C1) is dropped, as are
/// bidi controls, so an override can't reverse what's shown
/// (`invoice\u{202E}fdp.exe` showing as `invoiceexe.pdf`, #315). Then at
/// most [`MAX_TEXT_CHARS`] chars.
pub(crate) fn display_line(text: &str) -> String {
    let mut line = mailcrane_mime::line_chars(text);
    if let Some((cut, _)) = line.char_indices().nth(MAX_TEXT_CHARS) {
        line.truncate(cut);
    }
    line
}

/// An address as the app shows it (#2561): each character no address can
/// hold ([`mailcrane_mime::hidden_in_address`]: a control, tab and line
/// breaks included, a line or paragraph separator, a bidi control or an
/// invisible one) is a visible U+FFFD, not dropped as [`display_line`]
/// drops it from a name, so `ceo@compa<ESC>ny.example.com` never shows as
/// the clean `ceo@company.example.com`. Nothing else changes. Then at most
/// [`MAX_TEXT_CHARS`] chars. Marked whole, then cut (#2612 review): a
/// joiner an IDN domain may hold is decided by the domain after the last
/// `@`, which a cut first could drop, so a quoted local part's joiner
/// would read as a domain's.
pub(crate) fn address_line(text: &str) -> String {
    mailcrane_mime::address_chars_cut(text, MAX_TEXT_CHARS)
}

/// Whether [`display_bare`] drops `c`: a control character (C0 and C1),
/// the line and paragraph separators U+2028 and U+2029, and anything
/// [`mailcrane_mime::is_invisible`], every default-ignorable code point
/// included.
pub(crate) fn is_hidden(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') || mailcrane_mime::is_invisible(c)
}

/// [`display_line`] for a value that is shown but should hold no hidden
/// text at all, a harvested address or a MIME type (#1696 review): CR, LF
/// and NUL become spaces, every other [`is_hidden`] character is dropped,
/// and the result is trimmed. The hidden characters go before the
/// [`MAX_TEXT_CHARS`] cut and the trim, so padding can't push the real
/// value out of what's shown.
pub(crate) fn display_bare(text: &str) -> String {
    let kept: String = text
        .chars()
        .filter_map(|c| {
            if matches!(c, '\r' | '\n' | '\0') {
                Some(' ')
            } else if is_hidden(c) {
                None
            } else {
                Some(c)
            }
        })
        .collect();
    display_line(kept.trim()).trim().to_owned()
}

/// A part's MIME type as the reader shows it next to its size: the
/// sender's Content-Type through [`display_bare`] (#1696). The app
/// also reads this value to pick an opener and to flag risky files
/// (`attachmentAsksFirst`), so the type is kept as the sender wrote it, less
/// the hidden characters, even when it isn't a `type/subtype` pair:
/// `x-javascript` stays `x-javascript` and still asks before opening, and
/// `application/java<RLO>script` becomes `application/javascript`. Only when
/// the type held something hidden besides blanks and nothing else is left
/// does it show as `application/octet-stream`, as a part with no type does.
/// An empty type, or one of blanks only (spaces, tabs, line breaks), comes
/// back empty.
fn display_mime_type(mime_type: &str) -> String {
    let shown = display_bare(mime_type);
    if !shown.is_empty() {
        shown
    } else if mime_type
        .chars()
        .any(|c| !c.is_whitespace() && is_hidden(c))
    {
        "application/octet-stream".to_owned()
    } else {
        String::new()
    }
}

/// An attachment's file name as the message view shows it (#1373): no
/// control, bidi or invisible characters
/// ([`mailcrane_mime::is_invisible`]) and every run of blanks one space, the
/// rules of the saved name, so neither can hide the real extension. The one
/// exception, which the saved name doesn't make, is a joiner a word needs
/// ([`mailcrane_mime::joiner_in_word`], the folder list's rule, #1411,
/// #2540): a zero-width joiner between two emoji or two letters of one
/// non-Latin script, a zero-width non-joiner inside a Persian word, a
/// variation selector its letter uses; none can sit next to an ASCII letter
/// or dot; at
/// most [`MAX_TEXT_CHARS`] chars, cut before the extension so the extension
/// stays. Unlike the saved name it keeps leading dots and the whole path:
/// the app checks this name for a risky extension (#1258), and `.html` must
/// still read as HTML. Empty when nothing visible is left, so the app shows
/// its own label for an unnamed attachment.
fn display_filename(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let chars: Vec<char> = name.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        let hidden =
            c.is_control() || mailcrane_mime::is_bidi_control(c) || mailcrane_mime::is_invisible(c);
        if hidden && !mailcrane_mime::joiner_in_word(&chars, i) {
            continue;
        }
        if c.is_whitespace() {
            if !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push(c);
        }
    }
    let out = out.trim();
    if out.chars().count() <= MAX_TEXT_CHARS {
        return out.to_owned();
    }
    let ext = match out.rfind('.') {
        Some(i) if i > 0 && out.len() - i <= 16 => &out[i..],
        _ => "",
    };
    let stem: String = out
        .chars()
        .take(MAX_TEXT_CHARS - ext.chars().count())
        .collect();
    // Cutting can leave a kept joiner with nothing after it.
    format!(
        "{}{ext}",
        stem.trim_end_matches([mailcrane_mime::joiner::ZWJ, '\u{200C}'])
            .trim_end()
    )
}

impl From<MessageHeader> for MessageSummary {
    fn from(m: MessageHeader) -> Self {
        let arrival = m.arrival();
        let d = m.details;
        Self {
            priority: m.priority.into(),
            arrival,
            id: m.id.0,
            from_name: crate::sender::shown_sender_name(
                d.from_name.as_deref().unwrap_or_default(),
                d.from_addr.as_deref().unwrap_or_default(),
            ),
            from_addr: crate::sender::shown_sender_addr(d.from_addr.as_deref().unwrap_or_default()),
            subject: display_line(&d.subject),
            snippet: display_line(&d.snippet),
            date: d.date,
            is_seen: d.flags.seen,
            is_flagged: d.flags.flagged,
            has_attachments: d.has_attachments,
            account_id: 0,
            account_color: 0,
            folder_id: d.folder_id.0,
            colour_flags: crate::actions::ColourFlag::union_of(&[
                d.keywords_json.clone(),
                m.local_keywords_json.clone(),
            ]),
            unreadable: m.unreadable,
        }
    }
}

/// Lists up to `limit` messages of the folder, newest first, skipping the
/// first `offset`. Pages with the same `limit` and consecutive offsets have
/// no duplicates or gaps. `limit` is capped at [`MAX_PAGE`]. An unknown
/// folder gives an empty list. Reads only the local database.
///
/// `db_path` is the same database file the app gives `SyncEngine`.
#[uniffi::export]
pub fn list_messages(
    db_path: String,
    folder_id: i64,
    offset: u32,
    limit: u32,
) -> Result<Vec<MessageSummary>, SyncFailure> {
    let store = Store::open(&db_path).map_err(|_| storage())?;
    let rows = store
        .list_messages(FolderId(folder_id), limit.min(MAX_PAGE), offset)
        .map_err(|_| storage())?;
    Ok(rows.into_iter().map(MessageSummary::from).collect())
}

/// Which of `message_ids` are still listed (#580): in folder `folder_id`,
/// or with `None` in the Unified Inbox, and not hidden by a queued move or
/// flagged `\Deleted`. For "After deleting or moving": whether the open
/// message's neighbours are still there, however much mail arrived since.
/// Reads only the local database.
#[uniffi::export]
pub fn messages_still_listed(
    db_path: String,
    folder_id: Option<i64>,
    message_ids: Vec<i64>,
) -> Result<Vec<i64>, SyncFailure> {
    let store = Store::open(&db_path).map_err(|_| storage())?;
    // A handful in practice (the open message's neighbours); capped like the page calls (AGENTS.md §3).
    let ids: Vec<MessageId> = message_ids
        .into_iter()
        .take(usize::try_from(MAX_PAGE).unwrap_or(usize::MAX))
        .map(MessageId)
        .collect();
    let listed = store
        .still_listed(&ids, folder_id.map(FolderId))
        .map_err(|_| storage())?;
    Ok(listed.into_iter().map(|m| m.0).collect())
}

/// The draft to edit when message `message_id` is tapped (#1043), or null to
/// read it: the message itself in a Drafts folder, or the account's Drafts
/// copy of a message flagged `\Draft` elsewhere (see `Store::draft_to_edit`).
/// The apps open it in compose when a message is tapped in a folder's list,
/// search, a conversation or All inboxes. Reads only the local database.
#[uniffi::export]
pub fn draft_to_edit(db_path: String, message_id: i64) -> Result<Option<i64>, SyncFailure> {
    let store = Store::open(&db_path).map_err(|_| storage())?;
    let draft = store
        .draft_to_edit(MessageId(message_id))
        .map_err(|_| storage())?;
    Ok(draft.map(|d| d.0))
}

/// The Unified Inbox (M4-01): every account's inbox, newest first, `limit`
/// (capped at [`MAX_PAGE`]) after skipping `offset`. Each row names its
/// account and marker colour. Reads only the local database.
#[uniffi::export]
pub fn list_unified_inbox(
    db_path: String,
    offset: u32,
    limit: u32,
) -> Result<Vec<MessageSummary>, SyncFailure> {
    let store = Store::open(&db_path).map_err(|_| storage())?;
    let rows = store
        .list_unified_inbox(limit.min(MAX_PAGE), offset)
        .map_err(|_| storage())?;
    let colors = marker_colors(&store).map_err(|_| storage())?;
    Ok(rows
        .into_iter()
        .map(|(header, account)| {
            let mut summary = MessageSummary::from(header);
            summary.account_id = account.0;
            summary.account_color = marker_color(&colors, account.0);
            summary
        })
        .collect())
}

/// Unread messages across every account's inbox.
#[uniffi::export]
pub fn unified_unread_count(db_path: String) -> Result<u64, SyncFailure> {
    let store = Store::open(&db_path).map_err(|_| storage())?;
    store.count_unified_unread().map_err(|_| storage())
}

/// The scheme `cid:` images are rewritten to. The app serves it from
/// [`get_inline_parts`] (one read per open, #1377) and never from the
/// network.
pub const CID_SCHEME: &str = "mailcrane-cid";

/// What a `cid:` reference becomes: this prefix plus the percent-encoded
/// content id, e.g. `mailcrane-cid://part/logo%40example.org`.
pub const CID_URL_PREFIX: &str = mailcrane_mime::CID_URL_PREFIX;

/// The longest plain-text body passed to the apps, in chars. Longer text is
/// cut; a phone can't usefully show more as one text block.
const MAX_PLAIN_CHARS: usize = 1_000_000;

/// Image types `get_inline_part` and `get_inline_parts` serve, the ones the
/// body shows. SVG is not one of them.
const INLINE_IMAGE_TYPES: &[&str] = mailcrane_mime::SHOWN_IMAGE_TYPES;

/// A sender or recipient.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MessageAddress {
    /// Display name; empty when the message has none.
    pub name: String,
    /// The address; may be empty for a malformed header.
    pub email: String,
}

/// An attached file, for the list under a message.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AttachmentInfo {
    /// The file name; empty when the sender gave none.
    pub name: String,
    /// Lower-case `type/subtype`.
    pub mime_type: String,
    /// Size in bytes after decoding.
    pub size: u64,
    /// Which part it is, for `save_attachment`.
    #[uniffi(default = "")]
    pub part_id: String,
}

/// The body of a message, ready to show.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum MessageBody {
    /// Plain text. Show it as text, never as HTML.
    Plain {
        /// The text: the new text only when [`MessageBody::Plain::quoted`] is set.
        text: String,
        /// The quoted tail of a reply, folded until the reader asks for it
        /// (#1376). `None` when there's none, or nothing but a quote.
        #[uniffi(default = None)]
        quoted: Option<String>,
    },
    /// A complete HTML document: the sanitised message HTML with a strict
    /// Content-Security-Policy. Show it only in a web view with JavaScript
    /// off and network loads blocked unless remote content was allowed.
    Html {
        /// The document: the new text only when [`MessageBody::Html::quoted_html`] is set.
        html: String,
        /// Remote images that were removed because remote content is off.
        /// This and the other counts and lists cover both documents.
        remote_blocked: u32,
        /// Tracking pixels removed (in both modes).
        trackers_removed: u32,
        /// The trackers removed, one per domain, for the "N trackers
        /// blocked" sheet (M5-01).
        trackers: Vec<TrackerInfo>,
        /// Each link and the text shown for it, to compare in the link
        /// preview (M5-07). At most 500 (`mailcrane_mime::MAX_LINKS`), and a
        /// list of exactly 500 may have been cut: later links aren't in it,
        /// so `check_tapped_link` warns on every tap then (#2270).
        #[uniffi(default = [])]
        links: Vec<LinkText>,
        /// The quoted tail of a reply as a second complete document, with the
        /// same Content-Security-Policy and remote setting, folded until the
        /// reader asks for it (#1376). Sanitised on its own. `None` when
        /// there's none, nothing but a quote, or the HTML is shown as text.
        #[uniffi(default = None)]
        quoted_html: Option<String>,
    },
    /// The body has not been downloaded yet; call `SyncEngine::fetch_body`.
    NotDownloaded,
}

/// A link in the message and the text the reader sees for it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct LinkText {
    /// The `href`, exactly as the web view reports it when tapped.
    pub href: String,
    /// The visible text, whitespace collapsed; may be empty.
    pub text: String,
}

/// A tracker removed from a message (M5-01).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TrackerInfo {
    /// The known service's name, or `None` for an unlisted tiny or hidden
    /// image.
    pub service: Option<String>,
    /// The tracker's domain; empty when the image had no web address.
    pub domain: String,
}

impl From<TrackerHit> for TrackerInfo {
    fn from(hit: TrackerHit) -> Self {
        let service = match hit.kind {
            TrackerKind::KnownService(name) => Some(display_line(&name)),
            TrackerKind::Tiny | TrackerKind::Hidden => None,
        };
        Self {
            service,
            domain: display_line(&hit.domain),
        }
    }
}

/// One message, ready to show.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MessageDetail {
    /// Row id of the message.
    pub id: i64,
    /// Row id of its folder.
    pub folder_id: i64,
    /// Sender.
    pub from: MessageAddress,
    /// Recipients; empty until the body is downloaded.
    pub to: Vec<MessageAddress>,
    /// Copy recipients; empty until the body is downloaded.
    pub cc: Vec<MessageAddress>,
    /// Header date, unix seconds UTC.
    pub date: i64,
    /// Subject; empty when the message has none.
    pub subject: String,
    /// Whether the message has been read (`\Seen`).
    pub is_seen: bool,
    /// Whether the message is flagged (`\Flagged`).
    pub is_flagged: bool,
    /// The sender's priority (#264).
    pub priority: Priority,
    /// The body.
    pub body: MessageBody,
    /// Attached files, not counting inline images shown in the body.
    pub attachments: Vec<AttachmentInfo>,
    /// What the user's provider found when it checked the sender (M5-07);
    /// `None` until the body is downloaded, or if it can't be parsed.
    #[uniffi(default = None)]
    pub sender_check: Option<SenderCheck>,
    /// Its colour flags (#262), in Thunderbird's order: on the server, or
    /// kept on this device where the server couldn't store them.
    #[uniffi(default = [])]
    pub colour_flags: Vec<crate::actions::ColourFlag>,
    /// Load the remote images without asking (#555): the From is
    /// authenticated and the user trusts it, or its exact domain.
    #[uniffi(default = false)]
    pub images_allowed: bool,
    /// The authenticated From, to offer "Always for <address>" and "Always for
    /// <domain>"; `None` offers only the one-off load (#555).
    #[uniffi(default = None)]
    pub image_trust_offer: Option<crate::trusted_images::ImageTrustOffer>,
    /// The calendar invite the message carries (#263), for the card at the
    /// top; `None` if it has none or the body isn't downloaded.
    #[uniffi(default = None)]
    pub invite: Option<crate::calendar::InviteCard>,
    /// What its OpenPGP protection says (#526); `None` if it has none or the
    /// body isn't downloaded. Shown only behind the crypto flag (#529).
    #[uniffi(default = None)]
    pub crypto: Option<crate::crypto_status::CryptoStatus>,
    /// Row id of its account: the one its folder belongs to, which an
    /// all-accounts search may not share with the screen it opened from
    /// (#1068). 0 if the folder is gone or can't be read: the app then uses
    /// its screen's account.
    #[uniffi(default = 0)]
    pub account_id: i64,
    /// The read receipt the sender asked for (#264), if the reader may offer
    /// to send it: every rule holds and it isn't answered yet. `None` if not,
    /// or the body isn't downloaded. Nothing is sent without a tap.
    #[uniffi(default = None)]
    pub receipt_request: Option<crate::receipts::ReceiptRequest>,
    /// The sender's address for "Create rule from this message" (#2672
    /// review): the stored From address as one line ([`address_line`]),
    /// even where [`MessageDetail::from`] doesn't show it because it claims
    /// another organisation by itself, so a rule can still file such mail.
    /// `""` for such an address with no organisation
    /// ([`crate::sender::rule_addr`], #2672 self-review): a rule from it
    /// would also catch the real organisation's mail.
    #[uniffi(default = "")]
    pub rule_sender: String,
    /// The address [`MessageDetail::crypto`]'s signature was checked
    /// against, for its banner (#2702): the whole stored From address, even
    /// where [`MessageDetail::from`] shows only its real domain, since a key
    /// is on file for an address, not a domain. `""` when there is none or
    /// the banner mustn't name it ([`crate::sender::crypto_addr`]).
    #[uniffi(default = "")]
    pub crypto_sender: String,
    /// The sender's name for a reply's quote line ("On <date>, <name>
    /// wrote:", #2717): the name the rows show
    /// ([`crate::sender::shown_sender_name`] on the stored From name and
    /// address), not [`MessageDetail::from`]'s, which keeps a look-alike for
    /// the reader's banner. The reply's recipients read the line with no
    /// banner, so a name that claims another organisation is `""` here, and
    /// the app quotes the address instead.
    #[uniffi(default = "")]
    pub quote_name: String,
    /// A placeholder for a message whose headers couldn't be read (#3214,
    /// #3219 review): no sender or subject. The app shows its own words in
    /// the subject's place.
    #[uniffi(default = false)]
    pub unreadable: bool,
}

/// The result of one authentication method (RFC 8601).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum AuthResult {
    /// It passed.
    Pass,
    /// It failed (for SPF, also a soft fail).
    Fail,
    /// The domain makes no claim either way.
    Neutral,
    /// Not checked, or not in the header.
    None,
    /// A temporary error while checking.
    TempError,
    /// A permanent error, such as a broken record.
    PermError,
    /// Some other result.
    Unknown,
}

impl From<phishing::AuthResult> for AuthResult {
    fn from(r: phishing::AuthResult) -> Self {
        use phishing::AuthResult as R;
        match r {
            R::Pass => Self::Pass,
            R::Fail => Self::Fail,
            R::Neutral => Self::Neutral,
            R::None => Self::None,
            R::TempError => Self::TempError,
            R::PermError => Self::PermError,
            R::Unknown => Self::Unknown,
        }
    }
}

/// What the authentication chip next to the sender says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum AuthVerdict {
    /// "Verified".
    Verified,
    /// "Not verified".
    NotVerified,
    /// "Failed".
    Failed,
}

/// The provider's SPF, DKIM and DMARC results for a message. Only the
/// `Authentication-Results` header the user's provider added is read.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SenderCheck {
    /// Whether the provider's header was found. When `false`, show no chip.
    pub trusted: bool,
    /// The chip to show; `None` exactly when `trusted` is `false`.
    pub verdict: Option<AuthVerdict>,
    /// SPF.
    pub spf: AuthResult,
    /// The domain SPF checked.
    pub spf_domain: Option<String>,
    /// DKIM.
    pub dkim: AuthResult,
    /// The domain that signed the message.
    pub dkim_domain: Option<String>,
    /// DMARC.
    pub dmarc: AuthResult,
    /// The From domain DMARC checked.
    pub dmarc_domain: Option<String>,
    /// The From name shows an address or domain from another organisation
    /// than the real From address; show a warning banner above the body.
    /// Set whether or not `trusted` is.
    #[uniffi(default = None)]
    pub display_name_warning: Option<DisplayNameWarning>,
}

/// A From name that claims to be someone the message isn't from, such as
/// `"ceo@example.com" <x@example.net>`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DisplayNameWarning {
    /// The address or domain the name shows (lowercase, tricks removed).
    pub claimed: String,
    /// The address the message is really from; only its domain when the
    /// address itself claims another organisation (#2672 review).
    pub actual: String,
    /// The claim is in the From address itself, before its last `@`, not
    /// in the name (#2672 review): `security@yourbank.example@x`.
    #[uniffi(default = false)]
    pub in_address: bool,
}

impl From<phishing::SenderCheck> for SenderCheck {
    fn from(c: phishing::SenderCheck) -> Self {
        let domain = |d: Option<String>| d.map(|d| display_line(&d)).filter(|d| !d.is_empty());
        Self {
            trusted: c.trusted,
            verdict: c.verdict.map(|v| match v {
                phishing::AuthVerdict::Verified => AuthVerdict::Verified,
                phishing::AuthVerdict::NotVerified => AuthVerdict::NotVerified,
                phishing::AuthVerdict::Failed => AuthVerdict::Failed,
            }),
            spf: c.auth.spf.into(),
            spf_domain: domain(c.auth.spf_domain),
            dkim: c.auth.dkim.into(),
            dkim_domain: domain(c.auth.dkim_domain),
            dmarc: c.auth.dmarc.into(),
            dmarc_domain: domain(c.auth.dmarc_domain),
            display_name_warning: c.display_name_warning.map(|w| DisplayNameWarning {
                // `normalise` already dropped any bidi control from the
                // claimed address; the real one is the sender's From address,
                // which may carry them in a quoted local part (#1696).
                claimed: display_line(&w.claimed),
                // Never the address's own claim again (#2672 review).
                actual: crate::sender::reader_addr(&w.actual),
                in_address: w.in_address,
            }),
        }
    }
}

/// The bytes of an inline image.
#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct InlinePart {
    /// Lower-case `type/subtype`; always an image type.
    pub mime_type: String,
    /// The decoded bytes.
    pub bytes: Vec<u8>,
}

impl std::fmt::Debug for InlinePart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print message content (AGENTS.md §4.4).
        f.debug_struct("InlinePart")
            .field("mime_type", &self.mime_type)
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

/// One inline image of a message, with the Content-ID it's served for.
#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct InlineImage {
    /// The Content-ID without angle brackets, as [`get_inline_part`] takes it.
    pub content_id: String,
    /// Lower-case `type/subtype`; always an image type.
    pub mime_type: String,
    /// The decoded bytes; empty when [`InlineImage::left_out`] is set.
    pub bytes: Vec<u8>,
    /// Too large to hand over with the others (#1377 review): not decoded,
    /// and [`get_inline_part`] reads it alone.
    pub left_out: bool,
}

impl std::fmt::Debug for InlineImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print message content (AGENTS.md §4.4).
        f.debug_struct("InlineImage")
            .field("mime_type", &self.mime_type)
            .field("bytes", &self.bytes.len())
            .field("left_out", &self.left_out)
            .finish_non_exhaustive()
    }
}

fn storage() -> SyncFailure {
    SyncFailure::Failed {
        kind: SyncErrorKind::Storage,
    }
}

/// The message isn't stored (any more): moved or deleted (#748).
fn message_gone() -> SyncFailure {
    SyncFailure::Failed {
        kind: SyncErrorKind::MessageGone,
    }
}

use mailcrane_mime::cid_url;

/// Wraps sanitised HTML in a document whose Content-Security-Policy allows
/// nothing but inline styles, `cid:` and `data:` images, and, only when
/// `allow_remote`, `https:` images. No referrer is ever sent.
///
/// The viewport is the device width with no `initial-scale`, so the app's
/// web view can zoom a fixed-width (often 600 px) newsletter out to fit the
/// screen; `initial-scale=1` kept it at full size, cut off on the right
/// (#342). Its CSS also keeps one wide element from zooming the whole message
/// out under that overview (#958): a `pre` wraps, a table cell may break a long
/// URL or token (`break-word`, so ordinary words stay whole), nested quotes
/// keep a line and some space but don't eat the width, and images never
/// exceed it.
///
/// A sender's inline style beats those rules, so the ones that keep text
/// readable are `!important` (#1346): `pre`, `code`, `tt`, `kbd` and `samp`
/// wrap even under `white-space:pre` (a `pre` breaks a long token anywhere),
/// and block elements other than tables and their cells are never wider
/// than the viewport, whatever their `width` or `min-width`. Tables keep
/// their width, so a fixed 600 or 900 px newsletter still zooms out to fit
/// as a whole (#342).
///
/// Each paragraph takes its direction from its own first strong character,
/// as `dir="auto"` would per paragraph (#1344): the body and its usual block
/// elements are `unicode-bidi:plaintext`, so an Arabic or Hebrew paragraph
/// is right-to-left beside an English one, and a line break (`<br>`, or a
/// newline in a `pre`) starts a new bidi paragraph (UAX #9 P1). Lines then
/// align to each paragraph's own start, as `text-align` is left at its
/// `start` default: setting it would undo a sender's `align="center"`.
/// A sender's `dir="ltr"` or `dir="rtl"`, on the block or an ancestor,
/// still wins: those blocks are `isolate`, which keeps the `direction` it
/// sets. A `dir="auto"` outside those keeps the per-paragraph rule; inside
/// one it's resolved as a whole, as HTML does. A block whose inline style
/// sets `direction` keeps it the same way. None of this is `!important`, so
/// a sender's inline `unicode-bidi` or `text-align` keeps winning too.
///
/// Known limits: a list item's marker and a quote's bar stay on the side
/// of the element's own direction (the device's, unless the sender set
/// one), while its text aligns to its paragraph.
///
/// `dir` is the sender's direction for the whole message, from a `dir` on
/// their `<html>` or `<body>` ([`mailcrane_mime::message_dir`], #1861): it
/// goes on this document's `<body>`, a `[dir]` ancestor of every block, so
/// the message reads as if the sender's own body were kept. It is one of
/// three fixed keywords, never the sender's text.
pub(crate) fn html_document(body: &str, dir: Option<Dir>, allow_remote: bool) -> String {
    let remote = if allow_remote { " https:" } else { "" };
    let body_open = match dir {
        Some(dir) => format!("<body dir=\"{}\">", dir.as_str()),
        None => "<body>".to_owned(),
    };
    let bidi = paragraph_direction_css();
    format!(
        "<!DOCTYPE html><html><head>\
         <meta charset=\"utf-8\">\
         <meta name=\"referrer\" content=\"no-referrer\">\
         <meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; \
         img-src {CID_SCHEME}: data:{remote}; style-src 'unsafe-inline'; \
         form-action 'none'; base-uri 'none'\">\
         <meta name=\"viewport\" content=\"width=device-width\">\
         <style>body{{margin:16px;overflow-wrap:break-word}}\
         {bidi}\
         img{{max-width:100%;height:auto}}\
         pre{{white-space:pre-wrap}}\
         pre,code,tt,kbd,samp{{white-space:pre-wrap !important}}\
         pre{{overflow-wrap:anywhere}}\
         div,p,blockquote,section,article,header,footer,main,aside,nav,ul,ol,li,dl,dd,\
         h1,h2,h3,h4,h5,h6,center,form,figure\
         {{max-width:100% !important;min-width:0 !important;box-sizing:border-box}}\
         td,th{{overflow-wrap:break-word}}\
         blockquote{{margin:.5em 0 .5em .5em;padding-left:.5em;border-left:2px solid #ccc}}</style>\
         </head>{body_open}{body}</body></html>"
    )
}

/// The block elements whose paragraphs [`html_document`] resolves alone (#1344):
/// the sanitiser's kept blocks (`sanitize/policy.rs`); HTML5 sectioning tags
/// never reach the document. Elements a sender turns into blocks with
/// `display` aren't covered: their text takes the direction of the block
/// around them.
const BIDI_BLOCKS: &[&str] = &[
    "p",
    "div",
    "li",
    "dd",
    "dt",
    "td",
    "th",
    "caption",
    "pre",
    "blockquote",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "center",
    "address",
];

/// [`html_document`]'s per-paragraph direction rules (#1344): the body and
/// [`BIDI_BLOCKS`] are `plaintext`, except where the sender set a direction,
/// by a `dir` attribute or an inline `direction`, on the block or an
/// ancestor. Those are `isolate`, which keeps that direction. Spelled out
/// without `:is()`, which an old WebView would drop with the whole rule.
fn paragraph_direction_css() -> &'static str {
    static CSS: OnceLock<String> = OnceLock::new();
    CSS.get_or_init(|| {
        let blocks = BIDI_BLOCKS.join(",");
        // `i`: HTML matches `dir` values without regard to case. The sanitiser
        // writes each kept declaration as `name:value`, lower-case name, joined
        // by `;` (`filter_style`), so these match a `direction` declaration of
        // `ltr`, `rtl` or `initial` (which is ltr) and nothing else: not a font
        // named "Direction Sans", and not `inherit`, `unset` or `revert`,
        // which set no direction of their own. Prefix matches: a later
        // `direction` in the same style, or an invalid value starting with
        // one of these, still counts as the sender's (rare; left as is).
        let styled = [
            r#"[style^="direction:ltr" i]"#,
            r#"[style^="direction:rtl" i]"#,
            r#"[style^="direction:initial" i]"#,
            r#"[style*=";direction:ltr" i]"#,
            r#"[style*=";direction:rtl" i]"#,
            r#"[style*=";direction:initial" i]"#,
        ];
        let mut sender = vec!["[dir=ltr i]".to_owned(), "[dir=rtl i]".to_owned()];
        for set in ["[dir=ltr i]", "[dir=rtl i]"].iter().chain(&styled) {
            for block in BIDI_BLOCKS {
                sender.push(format!("{set} {block}"));
            }
        }
        for set in styled {
            for block in BIDI_BLOCKS {
                sender.push(format!("{block}{set}"));
            }
        }
        format!(
            "body,{blocks}{{unicode-bidi:plaintext}}{}{{unicode-bidi:isolate}}",
            sender.join(",")
        )
    })
}

/// A recipient as the reader and Print show it: the address as the reader
/// shows the sender's ([`crate::sender::reader_addr`], #2672 self-review),
/// so one that claims another organisation by itself shows only its real
/// domain, or nothing without one; the name as the rows show a sender's
/// ([`crate::sender::shown_sender_name`] on the stored name and address,
/// #2718), so a name that claims another organisation is `""` and the
/// address shows instead: no banner ever checks a recipient. `None` when
/// neither the name nor the address shows anything, so the list never holds
/// an empty entry ("To: , Bob", #2672 review).
fn address(a: &mailcrane_mime::Address) -> Option<MessageAddress> {
    let shown = MessageAddress {
        // "" for a name that shows nothing, so the address shows (#2625).
        name: crate::sender::shown_sender_name(a.name.as_deref().unwrap_or_default(), &a.email),
        email: crate::sender::reader_addr(&a.email),
    };
    (!(shown.name.is_empty() && shown.email.is_empty())).then_some(shown)
}

/// The addresses Print names, each as one line with its hidden characters
/// marked ([`address_line`]). A printout has no banner and leaves the app,
/// so each is what the list and reader show for it, never the stored claim:
/// the From address and the recipients as the reader shows them (the real
/// domain, or no address, for one that claims another organisation by
/// itself: #2722, #2718), and every name as the rows show it.
#[derive(Debug, Default)]
pub(crate) struct PrintAddresses {
    /// The From name as the rows show it ([`crate::sender::shown_sender_name`]):
    /// a printout has no banner, so a name that claims another organisation
    /// is dropped there (#2676) though the reader keeps it beside its banner.
    pub(crate) from_name: String,
    /// The From address as the reader shows it ([`crate::sender::reader_addr`], #2722).
    pub(crate) from: String,
    pub(crate) to: Vec<MessageAddress>,
    pub(crate) cc: Vec<MessageAddress>,
}

/// Text for display: at most [`MAX_PLAIN_CHARS`] chars, with no control
/// character but line feeds and tabs and no bidi override
/// ([`mailcrane_mime::shown_chars`], #2549), so text decrypted inline or a
/// body that doesn't parse can't recolour or hide what the reader shows.
fn plain_text(text: &str) -> String {
    let capped: String = text.chars().take(MAX_PLAIN_CHARS).collect();
    mailcrane_mime::shown_chars(&capped)
}

/// What an OpenPGP message's [`AttachmentInfo::part_id`]s start with when the part is inside its
/// protected entity (#526): the part is found in the entity, opened in memory for the view
/// ([`crate::opened_cache`]), not in the stored body. A stored part id is a number, so it never starts with this.
pub(crate) const PROTECTED_PART_PREFIX: &str = "pgp/";

/// Returns one message, ready to show. HTML goes through the sanitiser and
/// comes back as a complete document (see [`MessageBody::Html`]); remote
/// images stay blocked unless `allow_remote`. A body that can't be parsed is
/// shown as its raw text. Reads only the local database.
///
/// An OpenPGP message (#526) is opened in memory first. A decrypted one's
/// body is built from the decrypted part alone, never with the unprotected
/// parts beside it (EFAIL). One that can't be decrypted, and one that's only
/// signed, are shown as received; a partly signed one has
/// `CryptoCoverage::Partial`, as its signature doesn't cover all of it.
/// Unwrapping a secret key may block, so call this off the main thread.
#[uniffi::export]
pub fn get_message(
    db_path: String,
    message_id: i64,
    allow_remote: bool,
) -> Result<MessageDetail, SyncFailure> {
    let kw = crate::key_wrap::key_wrap().ok();
    get_message_with(&db_path, message_id, allow_remote, kw.as_ref())
}

/// [`get_message`] with the key wrap to unwrap secret keys through (`None`: not installed).
/// The reader's Print builds on it too (#1407).
pub(crate) fn get_message_with(
    db_path: &str,
    message_id: i64,
    allow_remote: bool,
    kw: Option<&Arc<dyn KeyWrap>>,
) -> Result<MessageDetail, SyncFailure> {
    read_message(db_path, message_id, allow_remote, kw, true).map(|(detail, _)| detail)
}

/// [`get_message_with`], and the addresses Print names ([`PrintAddresses`]). The reader's open
/// passes `record_gossip: true`; Print, which the open came before, passes `false` (#1833).
pub(crate) fn read_message(
    db_path: &str,
    message_id: i64,
    allow_remote: bool,
    kw: Option<&Arc<dyn KeyWrap>>,
    record_gossip: bool,
) -> Result<(MessageDetail, PrintAddresses), SyncFailure> {
    let store = Store::open(db_path).map_err(|_| storage())?;
    let id = MessageId(message_id);
    let header = store
        .get_message_header(id)
        .map_err(|_| storage())?
        .ok_or_else(message_gone)?;
    let raw = match header.body_state {
        BodyState::Fetched => store.get_body(id).map_err(|_| storage())?,
        BodyState::None => None,
    };
    let d = &header.details;
    // Read once, for the Undo's account (#1068), the trusted images and the
    // invite. Extra to showing the message, so a failed read doesn't stop it
    // opening: the app then uses its screen's account, and images ask first.
    let account = store
        .get_folder(d.folder_id)
        .ok()
        .flatten()
        .map(|f| f.details.account_id);
    let mut detail = MessageDetail {
        id: message_id,
        folder_id: d.folder_id.0,
        from: MessageAddress {
            name: crate::sender::reader_name(
                d.from_name.as_deref().unwrap_or_default(),
                d.from_addr.as_deref().unwrap_or_default(),
            ),
            email: crate::sender::reader_addr(d.from_addr.as_deref().unwrap_or_default()),
        },
        to: Vec::new(),
        cc: Vec::new(),
        date: d.date,
        subject: display_line(&d.subject),
        is_seen: d.flags.seen,
        is_flagged: d.flags.flagged,
        priority: header.priority.into(),
        body: MessageBody::NotDownloaded,
        attachments: Vec::new(),
        sender_check: None,
        colour_flags: crate::actions::ColourFlag::union_of(&[
            d.keywords_json.clone(),
            header.local_keywords_json.clone(),
        ]),
        images_allowed: false,
        image_trust_offer: None,
        invite: None,
        crypto: None,
        account_id: account.map_or(0, |a| a.0),
        receipt_request: None,
        rule_sender: crate::sender::rule_addr(d.from_addr.as_deref().unwrap_or_default()),
        crypto_sender: crate::sender::crypto_addr(d.from_addr.as_deref().unwrap_or_default()),
        quote_name: String::new(),
        unreadable: header.unreadable,
    };
    // A look-alike name stays only beside the banner that names it. With no
    // sender check (no body yet, or one that doesn't parse), or a check
    // that found no look-alike in the body's own From, the name is dropped
    // as in the rows (#2674).
    let row_name = || {
        crate::sender::shown_sender_name(
            d.from_name.as_deref().unwrap_or_default(),
            d.from_addr.as_deref().unwrap_or_default(),
        )
    };
    // A reply's quote line has no banner either (#2717).
    detail.quote_name = row_name();
    let mut addresses = PrintAddresses {
        from_name: row_name(),
        from: detail.from.email.clone(),
        ..PrintAddresses::default()
    };
    let Some(raw) = raw else {
        detail.from.name = row_name();
        return Ok((detail, addresses));
    };
    // Opened once per view (#1514): the other reads of this message are served from memory.
    let opened = crate::opened_cache::open(
        &store,
        kw,
        id,
        &raw,
        d.from_addr.as_deref().unwrap_or_default(),
    );
    detail.crypto = opened.as_ref().map(|o| o.status.clone().into());
    if let Some(opened) = opened.as_ref().filter(|_| record_gossip) {
        crate::autocrypt::gossip_on_open(&store, d.folder_id, d.internal_date, &raw, opened);
    }
    let protected = Protected::of(opened.as_deref());
    // Of a decrypted message's stored parts, only those beside the protected part are its own
    // attachments: with whole coverage they're the encryption's (the control part and the
    // ciphertext). Bodies stored since #1427 have no rows for those; this hides the ones stored
    // before it, when the message is decrypted (#1427 decision 3: no migration for the rest).
    // S/MIME protects only the whole message, so its stored part is always the CMS (#667).
    let stored = if protected.own_parts_only {
        Vec::new()
    } else {
        store
            .list_attachments(id)
            .map_err(|_| storage())?
            .into_iter()
            .map(|a| a.details)
            .map(|a| Listed {
                inline: a.is_inline,
                content_id: a.content_id,
                info: AttachmentInfo {
                    name: display_filename(a.filename.as_deref().unwrap_or_default()),
                    mime_type: display_mime_type(&a.mime_type),
                    size: u64::try_from(a.size).unwrap_or(0),
                    part_id: a.part_id,
                },
            })
            .collect()
    };
    let stored_len = stored.len();
    let mut listed: Vec<Listed> = stored;
    // The decrypted entity's own, saved from the opened copy (`save_attachment`).
    if protected.opened {
        if let Some(inner) = &protected.entity {
            listed.extend(inner_listed(inner, protected.text_only));
        }
    }
    // The stored part the invite card shows (#2043): listed as a file too, it would be an
    // "Unnamed file" beside the card.
    let mut card_part: Option<String> = None;
    detail.body = match parse_message(&raw) {
        Ok(parsed) => {
            card_part = mailcrane_mime::card_part(&parsed).map(str::to_owned);
            let provider_id = store
                .provider_authserv_id_for_message(id)
                .map_err(|_| storage())?;
            let gmail = store.is_gmail_for_message(id).map_err(|_| storage())?;
            let mut check: SenderCheck =
                phishing::sender_check_for(&parsed, provider_id.as_deref(), gmail).into();
            // The banner's real sender from the whole From address (self-review):
            // the warning's copy is cut, which can drop the domain after the last `@`.
            if let (Some(w), Some(from)) =
                (check.display_name_warning.as_mut(), parsed.from.first())
            {
                w.actual = crate::sender::reader_addr(&from.email);
            }
            detail.sender_check = Some(check);
            // Trusted image senders (#555): only for an authenticated From.
            let offer =
                trusted_images::image_trust_offer_for(&parsed, provider_id.as_deref(), gmail);
            if offer.is_some() {
                if let Some(account) = account {
                    detail.images_allowed = trusted_images::images_allowed_for(
                        &store,
                        account,
                        &parsed,
                        provider_id.as_deref(),
                        gmail,
                    )
                    .map_err(|_| storage())?;
                }
            }
            detail.image_trust_offer = offer.map(|o| crate::trusted_images::ImageTrustOffer {
                address: o.address,
                domain: o.domain,
            });
            if !matches!(protected.body, ProtectedBody::Unprotected) {
                // A decrypted body never loads images without the tap (`protected_body`), so
                // neither the trust nor the offer applies to it.
                detail.images_allowed = false;
                detail.image_trust_offer = None;
            }
            // Before the invite, `to` and `cc` move out of `parsed`; only an unprotected
            // body uses it.
            let html = matches!(protected.body, ProtectedBody::Unprotected)
                .then(|| parsed.html_or_plain_html())
                .flatten();
            // Like the card, extra: if it can't be read, no offer. The outer
            // headers only, never a decrypted part's (`receipt_request_of`).
            detail.receipt_request =
                mailcrane_core::mdn::receipt_request_of(&store, &header, &parsed)
                    .ok()
                    .flatten()
                    .map(Into::into);
            // The card is extra: if it can't be read the message still opens,
            // without it.
            if let Some(invite) = parsed.invite {
                if let Some(account) = account {
                    // The From the sender check reads (#2667).
                    let from = parsed.from.first().map(|a| a.email.as_str());
                    // The header chip's verdict (#2675).
                    let failed = detail
                        .sender_check
                        .as_ref()
                        .is_some_and(|c| c.verdict == Some(AuthVerdict::Failed));
                    detail.invite =
                        crate::calendar::card_for(&store, account, invite, from, failed)
                            .ok()
                            .flatten();
                }
            }
            // At most the cap of each, before the look-alike check (#2725 review).
            let shown = |list: &[mailcrane_mime::Address]| {
                list.iter()
                    .take(MAX_SHOWN_RECIPIENTS)
                    .filter_map(address)
                    .collect()
            };
            detail.to = shown(&parsed.to);
            detail.cc = shown(&parsed.cc);
            addresses.to = detail.to.clone();
            addresses.cc = detail.cc.clone();
            match protected.body {
                ProtectedBody::Unprotected => {
                    // A trusted, authenticated sender's images load without the tap (#555),
                    // through the same sanitiser and CSP as the one-off load: `https:` only,
                    // trackers still removed.
                    let allow_remote = allow_remote || detail.images_allowed;
                    render_body(html, parsed.text_plain, allow_remote)
                }
                body => protected_body(body, protected.entity, protected.text_only, allow_remote),
            }
        }
        Err(_) => match protected.body {
            // Better to show the source as text than nothing.
            ProtectedBody::Unprotected => MessageBody::Plain {
                text: plain_text(&String::from_utf8_lossy(&raw)),
                quoted: None,
            },
            body => protected_body(body, protected.entity, protected.text_only, allow_remote),
        },
    };
    // An inline image is left out of the list only when the body shows it (#1609): an
    // iPhone photo beside a plain-text body has a Content-ID too, but nothing shows it.
    // The folded quote counts as shown: folding is only display state (#1702). The same
    // rule sets the paperclip when the body is stored (#1405).
    // The stored parts and the decrypted entity's are served from different sources
    // (`with_inline_source`), so each has its own first part per Content-ID.
    let (html, quoted) = match &detail.body {
        MessageBody::Html {
            html, quoted_html, ..
        } => (Some(html.as_str()), quoted_html.as_deref()),
        _ => (None, None),
    };
    let flags = |parts: &[Listed], shown: Option<&str>| {
        mailcrane_mime::listed_in_order(
            parts
                .iter()
                .map(|l| (l.inline, l.content_id.as_deref(), l.info.mime_type.as_str())),
            shown,
        )
    };
    let (outer, inner) = listed.split_at(stored_len);
    let mut keep = Vec::with_capacity(listed.len());
    for part in [outer, inner] {
        let in_new = flags(part, html);
        let in_quote = flags(part, quoted);
        keep.extend(in_new.into_iter().zip(in_quote).map(|(a, b)| a && b));
    }
    // Only when the card is shown: if it couldn't be built, the part stays a file, so the
    // invite is never lost from view.
    let card_part = card_part.filter(|_| detail.invite.is_some());
    for (l, keep) in outer.iter().zip(keep.iter_mut()) {
        if card_part.as_deref() == Some(l.info.part_id.as_str()) {
            *keep = false;
        }
    }
    detail.attachments = listed
        .into_iter()
        .zip(keep)
        .filter(|(_, keep)| *keep)
        .map(|(l, _)| l.info)
        .collect();
    // The banner reads the body's own From, the name the stored header: they
    // can differ (two From headers, or an ENVELOPE read another way), so the
    // banner counts only when it names what the stored name claims.
    let banner = detail
        .sender_check
        .as_ref()
        .and_then(|c| c.display_name_warning.as_ref())
        .is_some_and(|w| {
            crate::sender::name_claims(
                d.from_name.as_deref().unwrap_or_default(),
                d.from_addr.as_deref().unwrap_or_default(),
                &w.claimed,
            )
        });
    if !banner {
        detail.from.name = row_name();
    }
    Ok((detail, addresses))
}

/// A file for the reader's list, with what `mailcrane_mime::listed_in_order` reads of it.
pub(crate) struct Listed {
    pub(crate) info: AttachmentInfo,
    pub(crate) inline: bool,
    pub(crate) content_id: Option<String>,
}

/// The opened entity's parts for the reader's list, saved from the opened copy
/// (`save_attachment`). Text only content's (#667) are listed as plain files, by name, type
/// and size: none is inline or has a Content-ID, so the body never shows one and nothing
/// previews it ([`inline_source`] serves none). Opening one is the user's choice, as for any
/// attachment, in another app.
pub(crate) fn inner_listed(inner: &mailcrane_mime::ParsedMessage, text_only: bool) -> Vec<Listed> {
    inner
        .attachments
        .iter()
        .map(|a| Listed {
            inline: !text_only && a.disposition == mailcrane_mime::Disposition::Inline,
            content_id: if text_only {
                None
            } else {
                a.content_id.clone()
            },
            info: AttachmentInfo {
                name: display_filename(a.filename.as_deref().unwrap_or_default()),
                mime_type: display_mime_type(&a.mime_type),
                size: u64::try_from(a.size).unwrap_or(0),
                part_id: format!("{PROTECTED_PART_PREFIX}{}", a.part_id),
            },
        })
        .collect()
}

/// What a protected message's body is built from (#526, #667).
pub(crate) struct Protected<'a> {
    /// Shown from the opened copy ([`crate::crypto_status::shown_content`]): decrypted, or
    /// opaque-signed S/MIME.
    opened: bool,
    /// Its stored parts are all the protection's (the ciphertext, the control part): only the
    /// opened copy's are listed.
    own_parts_only: bool,
    /// Shown as text only ([`pgp::CryptoStatus::text_only`]): no HTML, no images.
    pub(crate) text_only: bool,
    pub(crate) body: ProtectedBody<'a>,
    /// The content as a parsed MIME entity, when it is one.
    pub(crate) entity: Option<mailcrane_mime::ParsedMessage>,
}

pub(crate) enum ProtectedBody<'a> {
    /// Nothing decrypted (only signed, not decrypted, or its protection couldn't be read): the
    /// stored message, as usual. Nothing in it was decrypted, so there's nothing for unprotected
    /// parts to exfiltrate, and ciphertext the app can't open stays there to copy elsewhere.
    /// Opaque-signed S/MIME isn't this: its content is only in the signed-data.
    Unprotected,
    /// The decrypted part, or an opaque-signed S/MIME message's content: a MIME entity.
    Entity(&'a [u8]),
    /// The decrypted text of an inline block, shown as plain text only.
    Text(&'a [u8]),
}

impl<'a> Protected<'a> {
    pub(crate) fn of(opened: Option<&'a pgp::Opened>) -> Self {
        let Some(opened) = opened else {
            return Self {
                opened: false,
                own_parts_only: false,
                text_only: false,
                body: ProtectedBody::Unprotected,
                entity: None,
            };
        };
        let shown = crate::crypto_status::shown_content(opened);
        let body = match shown {
            Some(c) if c.kind == pgp::ContentKind::Entity => ProtectedBody::Entity(&c.bytes),
            Some(c) => ProtectedBody::Text(&c.bytes),
            // Only signed, or not decrypted: shown as received (see `get_message`).
            None => ProtectedBody::Unprotected,
        };
        let entity = match body {
            ProtectedBody::Entity(bytes) => parse_message(bytes).ok(),
            _ => None,
        };
        let whole = opened.status.coverage == pgp::Coverage::Whole;
        // S/MIME's CBC content is `Partial` until a signature covers it, yet nothing sits beside
        // it: S/MIME protects only the whole message.
        let smime = opened.status.scheme == pgp::Scheme::Smime;
        // Only a decrypted copy replaces the stored parts. An opaque signed S/MIME message is
        // shown from its signed content beside its stored parts; its own `smime.p7m` isn't one
        // of them, as sync's paperclip doesn't count it (#1405, #2443).
        let decrypted = opened.status.encryption == pgp::Encryption::Decrypted;
        Self {
            opened: shown.is_some(),
            own_parts_only: shown.is_some() && decrypted && (whole || smime),
            text_only: opened.status.text_only(),
            body,
            entity,
        }
    }
}

/// The body of an encrypted message: the decrypted part alone, never the unprotected parts beside
/// it (EFAIL). A trusted sender's images aren't let in without the tap here: the trust
/// is in the outer, unprotected headers.
///
/// `text_only` content (S/MIME CBC without a signature over it, #667) is its text alone, as plain
/// text: never HTML, so nothing in it loads or runs.
pub(crate) fn protected_body(
    body: ProtectedBody<'_>,
    entity: Option<mailcrane_mime::ParsedMessage>,
    text_only: bool,
    allow_remote: bool,
) -> MessageBody {
    match (body, entity) {
        (ProtectedBody::Entity(_), Some(inner)) if text_only => {
            // The HTML part as text when there is one, as the reader would have shown it; link
            // text, never addresses.
            let text = plain_text(&inner.shown_text().unwrap_or_default());
            let (text, quoted) = mailcrane_mime::split_plain_quote(&text);
            MessageBody::Plain { text, quoted }
        }
        (ProtectedBody::Entity(_), Some(inner)) => {
            render_body(inner.html_or_plain_html(), inner.text_plain, allow_remote)
        }
        (ProtectedBody::Entity(bytes) | ProtectedBody::Text(bytes), _) => {
            // Folded as an unencrypted reply is (#1376).
            let (text, quoted) =
                mailcrane_mime::split_plain_quote(&plain_text(&String::from_utf8_lossy(bytes)));
            MessageBody::Plain { text, quoted }
        }
        (ProtectedBody::Unprotected, _) => MessageBody::Plain {
            text: String::new(),
            quoted: None,
        },
    }
}

/// The body to show from a parsed message's text: HTML, sanitised into a document, else plain.
/// Callers pass [`mailcrane_mime::ParsedMessage::html_or_plain_html`], so a plain part that
/// holds an HTML document goes through the same sanitiser as a `text/html` one (#1246).
///
/// A reply's trailing quote is split off to be folded (#1376). Each HTML part goes through the
/// sanitiser on its own, and the counts and lists cover both, so a tracker or remote image in
/// the quote still shows in the chip and the banner.
fn render_body(
    text_html: Option<mailcrane_mime::UnsanitisedHtml>,
    text_plain: Option<String>,
    allow_remote: bool,
) -> MessageBody {
    match text_html {
        Some(html) => {
            let opts = SanitizeOptions {
                allow_remote_content: allow_remote,
                cid_url,
            };
            // The message's direction, read once from the whole source: the new text and the
            // quote each lose part of it, so each could find a different `<body>` (#1861, #3169
            // review). Both documents carry this one, and print, which moves the quote's body
            // into the new text's document, agrees with the reader.
            let dir = mailcrane_mime::message_dir(&html);
            let (new_text, quote) = mailcrane_mime::split_html_quote(&html);
            let clean = sanitize_html(&new_text, &opts);
            let quoted = quote.map(|q| sanitize_html(&q, &opts));
            let mut remote_blocked = clean.remote_resources_blocked;
            let mut trackers_removed = clean.trackers_removed;
            let mut trackers: Vec<TrackerInfo> =
                clean.trackers.into_iter().map(TrackerInfo::from).collect();
            let mut links = clean.links;
            let quoted_html = quoted.map(|q| {
                remote_blocked = remote_blocked.saturating_add(q.remote_resources_blocked);
                trackers_removed = trackers_removed.saturating_add(q.trackers_removed);
                for hit in q.trackers.into_iter().map(TrackerInfo::from) {
                    // One per domain across both parts, a known service's name kept.
                    match trackers.iter_mut().find(|t| t.domain == hit.domain) {
                        Some(seen) => {
                            if seen.service.is_none() {
                                seen.service = hit.service;
                            }
                        }
                        None => trackers.push(hit),
                    }
                }
                links.extend(q.links);
                html_document(&q.html, dir, allow_remote)
            });
            links.truncate(mailcrane_mime::MAX_LINKS);
            MessageBody::Html {
                html: html_document(&clean.html, dir, allow_remote),
                remote_blocked,
                trackers_removed,
                trackers,
                links: links
                    .into_iter()
                    .map(|l| LinkText {
                        href: l.href,
                        text: display_line(&l.text),
                    })
                    .collect(),
                quoted_html,
            }
        }
        None => {
            let text = plain_text(text_plain.as_deref().unwrap_or_default());
            let (text, quoted) = mailcrane_mime::split_plain_quote(&text);
            MessageBody::Plain { text, quoted }
        }
    }
}

/// A stored message, opened if it's OpenPGP-protected.
struct Stored {
    raw: Vec<u8>,
    opened: Option<Arc<pgp::Opened>>,
}

/// The stored message `id`, opened if it's OpenPGP-protected; `None` if its body isn't stored.
fn stored_or_opened(
    store: &Store,
    id: MessageId,
    kw: Option<&Arc<dyn KeyWrap>>,
) -> Result<Option<Stored>, SyncFailure> {
    let Some(raw) = store.get_body(id).map_err(|_| storage())? else {
        return Ok(None);
    };
    let from = store
        .get_message_header(id)
        .map_err(|_| storage())?
        .and_then(|h| h.details.from_addr)
        .unwrap_or_default();
    let opened = crate::opened_cache::open(store, kw, id, &raw, &from);
    Ok(Some(Stored { raw, opened }))
}

/// Returns the inline image with Content-ID `content_id` from the stored
/// body of the message, for the app's `mailcrane-cid:` handler. `None` if the
/// body isn't downloaded, no part has that id, or the part is not a
/// supported image type. Reads only the local database.
///
/// For an encrypted OpenPGP message (#526) only the decrypted entity is
/// searched, decrypted in memory once per view ([`crate::opened_cache`]): the
/// body shows nothing else, so nothing else is asked for. Unwrapping may
/// block, as for [`get_message`].
#[uniffi::export]
pub fn get_inline_part(
    db_path: String,
    message_id: i64,
    content_id: String,
) -> Result<Option<InlinePart>, SyncFailure> {
    let kw = crate::key_wrap::key_wrap().ok();
    get_inline_part_with(&db_path, message_id, &content_id, kw.as_ref())
}

fn get_inline_part_with(
    db_path: &str,
    message_id: i64,
    content_id: &str,
    kw: Option<&Arc<dyn KeyWrap>>,
) -> Result<Option<InlinePart>, SyncFailure> {
    let found = with_inline_source(db_path, message_id, kw, |source| {
        let part = source.and_then(|s| mailcrane_mime::inline_part(s, content_id).unwrap_or(None));
        part.filter(|p| INLINE_IMAGE_TYPES.contains(&p.mime_type.as_str()))
            .map(|p| InlinePart {
                mime_type: p.mime_type,
                bytes: p.bytes,
            })
    })?;
    Ok(found.flatten())
}

/// Every inline image in the stored body of the message, for the app's
/// `mailcrane-cid:` handler: one body read and one parse for all of them,
/// however many `cid:` references the HTML holds (#1377). Each entry not
/// [`InlineImage::left_out`] is what [`get_inline_part`] returns for its
/// id; the first part wins when two share one. `None` if the body isn't
/// downloaded. An empty list if
/// the body can't be parsed or has no inline images, and for a decrypted
/// inline-text OpenPGP message (no parts are shown). An encrypted message
/// that can't be decrypted now (no key wrap) is searched as received, so
/// its hidden images aren't in the list: callers that cache the list
/// should cache it per message open. An image over [`BULK_PART_MAX`]
/// bytes, or one that would take the list over [`BULK_TOTAL_MAX`], is
/// [`InlineImage::left_out`] and never decoded here (#1377 review: Apple
/// Mail gives attached photos Content-IDs too): [`get_inline_part`] reads
/// it alone, so neither the core nor the app holds every photo at once.
/// Reads only the local database, and
/// decrypts as [`get_inline_part`] does. Unwrapping may block, as for
/// [`get_message`], so call this off the main thread (not on the
/// WebView's UI thread).
#[uniffi::export]
pub fn get_inline_parts(
    db_path: String,
    message_id: i64,
) -> Result<Option<Vec<InlineImage>>, SyncFailure> {
    let kw = crate::key_wrap::key_wrap().ok();
    get_inline_parts_with(&db_path, message_id, kw.as_ref())
}

fn get_inline_parts_with(
    db_path: &str,
    message_id: i64,
    kw: Option<&Arc<dyn KeyWrap>>,
) -> Result<Option<Vec<InlineImage>>, SyncFailure> {
    with_inline_source(db_path, message_id, kw, |source| {
        // Only images are copied out: an attachment with a Content-ID is
        // skipped before it's decoded (#1555 review), and so is an image
        // over the caps (#1377 review).
        let parts = source
            .map(|s| {
                mailcrane_mime::inline_parts_capped(
                    s,
                    |t| INLINE_IMAGE_TYPES.contains(&t),
                    BULK_PART_MAX,
                    BULK_TOTAL_MAX,
                )
                .unwrap_or_default()
            })
            .unwrap_or_default();
        parts
            .into_iter()
            .map(|p| InlineImage {
                content_id: p.content_id,
                mime_type: p.mime_type,
                left_out: p.bytes.is_none(),
                bytes: p.bytes.unwrap_or_default(),
            })
            .collect()
    })
}

/// Largest image [`get_inline_parts`] hands over (#1377 review): a
/// signature logo or a newsletter picture, not an attached photo.
/// Measured on the encoded part (base64 is a third larger).
const BULK_PART_MAX: usize = 2 * 1024 * 1024;

/// Most bytes of images [`get_inline_parts`] hands over at once, which
/// the app keeps while the message is open (#1377 review). Measured on
/// the encoded parts, so somewhat less is decoded.
const BULK_TOTAL_MAX: usize = 8 * 1024 * 1024;

/// Reads the stored body of the message and calls `f` with the bytes its
/// `cid:` images come from: the decrypted entity of an encrypted OpenPGP
/// message (#526), `None` for decrypted inline text (no parts are shown),
/// otherwise the message as received. `None` if the body isn't downloaded.
fn with_inline_source<T>(
    db_path: &str,
    message_id: i64,
    kw: Option<&Arc<dyn KeyWrap>>,
    f: impl FnOnce(Option<&[u8]>) -> T,
) -> Result<Option<T>, SyncFailure> {
    let store = Store::open(db_path).map_err(|_| storage())?;
    let Some(Stored { raw, opened }) = stored_or_opened(&store, MessageId(message_id), kw)? else {
        return Ok(None);
    };
    Ok(Some(f(inline_source(&raw, opened.as_deref()))))
}

/// Where a message's `cid:` images come from ([`with_inline_source`]): `raw` as received, the
/// opened copy's entity, or nowhere.
pub(crate) fn inline_source<'a>(
    raw: &'a [u8],
    opened: Option<&'a pgp::Opened>,
) -> Option<&'a [u8]> {
    match opened {
        // Text only (#667): nothing inline is loaded.
        Some(o) if o.status.text_only() => None,
        Some(o) => match crate::crypto_status::shown_content(o) {
            Some(c) if c.kind == pgp::ContentKind::Entity => Some(&c.bytes),
            // Inline text: no parts are shown.
            Some(_) => None,
            // Nothing decrypted: shown as received.
            None => Some(raw),
        },
        None => Some(raw),
    }
}

/// The decrypted entity of the stored message `id`, for a part inside it
/// ([`PROTECTED_PART_PREFIX`]).
pub(crate) fn decrypted_entity(
    store: &Store,
    id: MessageId,
    kw: Option<&Arc<dyn KeyWrap>>,
) -> Result<EntityRead, SyncFailure> {
    let Some(Stored { opened, .. }) = stored_or_opened(store, id, kw)? else {
        return Ok(EntityRead::Absent);
    };
    Ok(match opened {
        Some(o) if served_entity(&o).is_some() => EntityRead::Decrypted(DecryptedEntity(o)),
        Some(o)
            if o.status.encryption
                == pgp::Encryption::CannotDecrypt(pgp::CannotDecrypt::AuthenticationRequired) =>
        {
            EntityRead::NeedsAuthentication
        }
        Some(o)
            if o.status.encryption
                == pgp::Encryption::CannotDecrypt(pgp::CannotDecrypt::KeysUnavailable) =>
        {
            EntityRead::KeysUnavailable
        }
        _ => EntityRead::Absent,
    })
}

/// What [`decrypted_entity`] found.
pub(crate) enum EntityRead {
    /// Decrypted now.
    Decrypted(DecryptedEntity),
    /// Not decrypted now because the keys need the user's screen lock first
    /// (#2222): unlocking and reading again decrypts it.
    NeedsAuthentication,
    /// Not decrypted because the secret keys can't be unlocked on this device
    /// any more (#2777): their platform key is gone or invalidated.
    KeysUnavailable,
    /// Not stored, not decrypted (encrypted to others, say), or not encrypted
    /// at all.
    Absent,
}

/// The opened entity whose parts are listed and saved, if any. Text only content's (#667) are
/// too, as core's `CryptoStatus::text_only` says: listed without previews ([`inner_listed`]),
/// never shown inline ([`inline_source`]), saved or opened in another app only when the user
/// asks.
pub(crate) fn served_entity(opened: &pgp::Opened) -> Option<&pgp::Content> {
    crate::crypto_status::shown_content(opened).filter(|c| c.kind == pgp::ContentKind::Entity)
}

/// A decrypted message's entity ([`decrypted_entity`]), shared with the other reads of its view.
pub(crate) struct DecryptedEntity(Arc<pgp::Opened>);

impl DecryptedEntity {
    /// The entity, headers included.
    pub(crate) fn bytes(&self) -> &[u8] {
        self.0
            .content
            .as_ref()
            .map(|c| c.bytes.as_slice())
            .unwrap_or_default()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use mailcrane_store::{Flags, NewAccount, NewFolder, NewMessageHeader, Security};

    pub(crate) fn header(folder: FolderId, uid: u32, date: i64) -> NewMessageHeader {
        NewMessageHeader {
            folder_id: folder,
            uid,
            message_id_header: None,
            in_reply_to: None,
            references_json: "[]".into(),
            thread_id: None,
            subject: format!("Message {uid}"),
            from_name: Some("Ana".into()),
            from_addr: Some("ana@example.org".into()),
            to_json: "[]".into(),
            cc_json: "[]".into(),
            date,
            internal_date: date,
            size: 100,
            flags: Flags::default(),
            keywords_json: "[]".into(),
            has_attachments: false,
            snippet: "Hello".into(),
            attachment_names: None,
        }
    }

    /// A database with one account and one folder; returns its path and the
    /// folder. The file is removed when the guard drops.
    pub(crate) fn setup() -> (tempfile::TempDir, String, FolderId) {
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
        (dir, path, folder)
    }

    #[test]
    fn lists_newest_first_in_pages_without_gaps() {
        let (_dir, path, folder) = setup();
        let store = Store::open(&path).expect("store");
        let rows: Vec<_> = (1..=7)
            .map(|n| header(folder, n, 1_000 + i64::from(n)))
            .collect();
        store.upsert_message_headers(&rows).expect("insert");
        drop(store);

        let first = list_messages(path.clone(), folder.0, 0, 3).expect("page 1");
        let second = list_messages(path.clone(), folder.0, 3, 3).expect("page 2");
        let third = list_messages(path, folder.0, 6, 3).expect("page 3");
        let subjects: Vec<_> = first
            .iter()
            .chain(&second)
            .chain(&third)
            .map(|m| m.subject.as_str())
            .collect();
        assert_eq!(
            subjects,
            [
                "Message 7",
                "Message 6",
                "Message 5",
                "Message 4",
                "Message 3",
                "Message 2",
                "Message 1"
            ]
        );
    }

    #[test]
    fn maps_flags_attachments_and_missing_sender() {
        let (_dir, path, folder) = setup();
        let store = Store::open(&path).expect("store");
        let mut m = header(folder, 1, 1_000);
        m.flags = Flags {
            seen: true,
            flagged: true,
            ..Flags::default()
        };
        m.has_attachments = true;
        m.from_name = None;
        m.from_addr = None;
        store.upsert_message_header(&m).expect("insert");
        drop(store);

        let rows = list_messages(path, folder.0, 0, 10).expect("list");
        let row = rows.first().expect("one row");
        assert!(row.is_seen && row.is_flagged && row.has_attachments);
        assert_eq!(row.from_name, "");
        assert_eq!(row.from_addr, "");
        assert_eq!(row.date, 1_000);
    }

    #[test]
    fn a_placeholder_row_is_listed_as_unreadable_in_its_place() {
        // #3214: a message whose headers couldn't be read after the last
        // attempt is listed, marked, between its neighbours, and counted read
        // until its flags say otherwise.
        let (_dir, path, folder) = setup();
        let store = Store::open(&path).expect("store");
        store
            .upsert_message_headers(&[header(folder, 1, 1_000), header(folder, 3, 3_000)])
            .expect("insert");
        store.owe_headers(folder, &[2], false, 0).expect("owe");
        store
            .store_unreadable_placeholders(folder, &[2], 9_999)
            .expect("placeholder");
        drop(store);
        let rows = list_messages(path.clone(), folder.0, 0, 10).expect("list");
        assert_eq!(rows.len(), 3);
        let placeholder = rows.iter().find(|r| r.unreadable).expect("placeholder");
        assert_eq!(placeholder.subject, "");
        assert_eq!(placeholder.from_addr, "");
        assert_eq!(placeholder.date, 1_000);
        assert!(placeholder.is_seen);
        assert_eq!(rows.iter().filter(|r| r.unreadable).count(), 1);
        // Opened, it is marked too, so the screen says what it is rather
        // than showing an empty header (#3219 review).
        let opened = get_message(path.clone(), placeholder.id, false).expect("message");
        assert!(opened.unreadable);
        assert_eq!(opened.subject, "");
        let other = rows.iter().find(|r| !r.unreadable).expect("a real row");
        assert!(
            !get_message(path, other.id, false)
                .expect("message")
                .unreadable
        );
    }

    #[test]
    fn names_never_carry_bidi_controls() {
        // "\u{202E}moc.elpmaxe@oec" would display as "ceo@example.com" (#314).
        let (_dir, path, folder) = setup();
        let store = Store::open(&path).expect("store");
        let mut m = header(folder, 1, 1_000);
        m.from_name = Some("\u{202E}moc.elpmaxe@oec".into());
        m.from_addr = Some("x\u{2066}@example.net\u{2069}".into());
        store.upsert_message_header(&m).expect("insert");
        drop(store);
        let rows = list_messages(path.clone(), folder.0, 0, 10).expect("list");
        let row = rows.first().expect("one row");
        // Shown as "ceo@example.com", a look-alike of another organisation
        // than example.net, so the row drops the name for the address
        // (#1466).
        assert_eq!(row.from_name, "");
        // #2561: in an address, each shows as U+FFFD.
        assert_eq!(row.from_addr, "x\u{FFFD}@example.net\u{FFFD}");

        // The header of the open message, To and Cc included.
        let raw = "From: =?UTF-8?Q?=E2=80=AEmoc.elpmaxe@oec?= <x@example.net>\r\n\
                   To: =?UTF-8?Q?=E2=80=ADBob=E2=81=A7?= <bob@example.org>\r\n\
                   Cc: =?UTF-8?Q?=E2=81=A8Cy=E2=81=A9=E2=80=8F?= <cy@example.org>\r\n\
                   Subject: Hi\r\n\r\nHello\r\n";
        let id = with_body(&path, folder, 2, raw.as_bytes());
        let m = get_message(path, id, false).expect("message");
        assert_eq!(m.to[0].name, "Bob");
        assert_eq!(m.cc[0].name, "Cy");
        for text in [&m.from.name, &m.to[0].name, &m.cc[0].name] {
            assert!(
                !text.chars().any(mailcrane_mime::is_bidi_control),
                "{text:?}"
            );
        }
    }

    #[test]
    fn header_text_becomes_one_bounded_line() {
        let (_dir, path, folder) = setup();
        let store = Store::open(&path).expect("store");
        let mut m = header(folder, 1, 1_000);
        m.subject = format!("Line one\r\nLine two\0{}", "x".repeat(5_000));
        m.from_name = Some("Ana\nExample".into());
        store.upsert_message_header(&m).expect("insert");
        drop(store);

        let rows = list_messages(path, folder.0, 0, 10).expect("list");
        let row = rows.first().expect("one row");
        // #2555: CR LF is one space; NUL is dropped.
        assert!(
            row.subject.starts_with("Line one Line twox"),
            "{}",
            row.subject
        );
        assert!(!row.subject.contains(['\r', '\n', '\0']));
        assert_eq!(row.subject.chars().count(), MAX_TEXT_CHARS);
        assert_eq!(row.from_name, "Ana Example");
    }

    /// #2555: the list's Subject, sender and preview keep no ESC, BEL or
    /// C1 control, so a decoded `=1B[8m` can't reach the screen.
    #[test]
    fn the_list_shows_no_control_characters() {
        let (_dir, path, folder) = setup();
        let store = Store::open(&path).expect("store");
        let mut m = header(folder, 1, 1_000);
        m.subject = "Invoice\u{1B}[8mhidden\u{7}".into();
        m.from_name = Some("Ana\u{85}\u{9B}31m".into());
        m.from_addr = Some("ana\u{1B}@example.org".into());
        m.snippet = "Pay\u{1B}]8;;x\u{7}now".into();
        store.upsert_message_header(&m).expect("insert");
        drop(store);

        let rows = list_messages(path, folder.0, 0, 10).expect("list");
        let row = rows.first().expect("one row");
        assert_eq!(row.subject, "Invoice[8mhidden");
        assert_eq!(row.from_name, "Ana 31m", "NEL is a line break");
        // #2561: an address shows it as U+FFFD, never as a clean look-alike.
        assert_eq!(row.from_addr, "ana\u{FFFD}@example.org");
        assert_eq!(row.snippet, "Pay]8;;xnow");
    }

    #[test]
    fn limit_is_capped_and_unknown_folder_is_empty() {
        let (_dir, path, folder) = setup();
        let store = Store::open(&path).expect("store");
        let rows: Vec<_> = (1..=600).map(|n| header(folder, n, i64::from(n))).collect();
        store.upsert_message_headers(&rows).expect("insert");
        drop(store);

        let page = list_messages(path.clone(), folder.0, 0, u32::MAX).expect("list");
        assert_eq!(page.len(), MAX_PAGE as usize);
        assert_eq!(list_messages(path, 9_999, 0, 10), Ok(Vec::new()));
    }

    #[test]
    fn unopenable_database_is_a_storage_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        // A directory is not a database file.
        let path = dir.path().to_string_lossy().into_owned();
        assert_eq!(
            list_messages(path, 1, 0, 10),
            Err(SyncFailure::Failed {
                kind: SyncErrorKind::Storage
            })
        );
    }

    // ---- get_message / get_inline_part / mark_read (M1-12) ----

    use crate::sync::{CoreEvent, CoreEventListener, SyncEngine};
    use mailcrane_store::NewAttachment;
    use std::sync::{Arc, Mutex};

    /// Stores `raw` as the body of a new message in `folder`, with the
    /// attachment metadata `parse_message` finds, as `fetch_body` does.
    pub(crate) fn with_body(path: &str, folder: FolderId, uid: u32, raw: &[u8]) -> i64 {
        with_header_and_body(path, &header(folder, uid, 1_000), raw)
    }

    /// [`with_body`] with a header row of the caller's.
    pub(crate) fn with_header_and_body(path: &str, row: &NewMessageHeader, raw: &[u8]) -> i64 {
        let store = Store::open(path).expect("store");
        let id = store.upsert_message_header(row).expect("insert");
        let Ok(parsed) = parse_message(raw) else {
            // As `parse_body` stores a body it can't parse: no file list.
            assert!(store.store_parsed_body(id, raw, 1, "", None).expect("body"));
            return id.0;
        };
        // The paperclip by the shared rule, as `parse_body` sets it (#1405),
        // and without PGP/MIME's protocol parts, as it stores them (#1427).
        let listed = !mailcrane_mime::listed_part_ids(raw, &parsed).is_empty();
        let protocol = mailcrane_mime::protocol_parts(raw);
        let attachments: Vec<NewAttachment> = parsed
            .attachments
            .into_iter()
            .filter(|a| !protocol.contains(&a.part_id))
            .map(|a| NewAttachment {
                part_id: a.part_id,
                filename: a.filename,
                mime_type: a.mime_type,
                size: i64::try_from(a.size).unwrap_or(i64::MAX),
                content_id: a.content_id,
                is_inline: a.disposition == mailcrane_mime::Disposition::Inline,
            })
            .collect();
        let files = mailcrane_store::BodyFiles {
            parts: &attachments,
            listed,
        };
        assert!(store
            .store_parsed_body(id, raw, 1, "", Some(files))
            .expect("body"));
        id.0
    }

    pub(crate) fn fixture(dir: &str, name: &str) -> Vec<u8> {
        let path = format!(
            "{}/../../../tests/fixtures/{dir}/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read(path).expect("fixture")
    }

    pub(crate) fn html_message(html: &str) -> Vec<u8> {
        format!(
            "From: Ana <ana@example.org>\r\nTo: Bob <bob@example.com>\r\n\
             Cc: Cy <cy@example.net>\r\nSubject: Hi\r\nMIME-Version: 1.0\r\n\
             Content-Type: text/html; charset=utf-8\r\n\r\n{html}\r\n"
        )
        .into_bytes()
    }

    fn html_of(detail: &MessageDetail) -> (&str, u32) {
        match &detail.body {
            MessageBody::Html {
                html,
                remote_blocked,
                ..
            } => (html.as_str(), *remote_blocked),
            other => panic!("expected HTML, got {other:?}"),
        }
    }

    #[test]
    fn body_not_downloaded_yet() {
        let (_dir, path, folder) = setup();
        let store = Store::open(&path).expect("store");
        let id = store
            .upsert_message_header(&header(folder, 1, 1_000))
            .expect("insert");
        drop(store);
        let m = get_message(path, id.0, false).expect("message");
        assert_eq!(m.body, MessageBody::NotDownloaded);
        assert_eq!(m.subject, "Message 1");
        assert_eq!(m.from.email, "ana@example.org");
        assert_eq!(m.folder_id, folder.0);
        assert!(!m.is_seen);
    }

    #[test]
    fn a_message_carries_its_own_account() {
        // #1068: the open message hands its Undo over as its own account's,
        // not the screen's.
        let (_dir, path, _folder) = setup();
        let store = Store::open(&path).expect("store");
        let other = store
            .insert_account(&NewAccount {
                display_name: "Bob".into(),
                email: "bob@example.org".into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 587,
                smtp_security: Security::Starttls,
                username: "bob@example.org".into(),
            })
            .expect("account");
        let folder = store
            .upsert_folder(&NewFolder {
                account_id: other,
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
            .upsert_message_header(&header(folder, 1, 1_000))
            .expect("insert");
        drop(store);
        let m = get_message(path, id.0, false).expect("message");
        assert_eq!(m.account_id, other.0);
        assert_ne!(
            m.account_id, 1,
            "the first account's id would pass by chance"
        );
    }

    #[test]
    fn a_plain_reply_folds_its_trailing_quote() {
        // #1376: the attribution and quote are split off, the new text kept.
        let (_dir, path, folder) = setup();
        let id = with_body(
            &path,
            folder,
            1,
            &fixture("mime", "quote-plain-trailing.eml"),
        );
        let m = get_message(path, id, false).expect("message");
        let MessageBody::Plain { text, quoted } = &m.body else {
            panic!("expected plain text, got {:?}", m.body);
        };
        assert_eq!(text, "Thanks!");
        assert_eq!(
            quoted.as_deref().map(|q| q.replace("\r\n", "\n")).as_deref(),
            Some(
                "On Tue, 1 Dec 2026, Ben <ben@example.org> wrote:\n> line 1\n>> older line\n>line 3"
            )
        );
    }

    #[test]
    fn plain_replies_with_no_trailing_quote_show_whole() {
        let (_dir, path, folder) = setup();
        for (uid, name) in [
            (1, "quote-plain-inline.eml"),
            (2, "quote-plain-only.eml"),
            (3, "quote-plain-then-signature.eml"),
        ] {
            let id = with_body(&path, folder, uid, &fixture("mime", name));
            let m = get_message(path.clone(), id, false).expect("message");
            let MessageBody::Plain { text, quoted } = &m.body else {
                panic!("{name}: expected plain text, got {:?}", m.body);
            };
            assert_eq!(*quoted, None, "{name}");
            assert!(
                text.contains("> line 1") || text.contains("> question"),
                "{name}"
            );
        }
    }

    #[test]
    fn an_html_reply_folds_its_quote_and_counts_both_parts() {
        // #1376: a tracker in the new text and one in the quote, a remote image
        // and a link in the quote: the counts and lists cover both documents.
        let (_dir, path, folder) = setup();
        let id = with_body(&path, folder, 1, &fixture("mime", "quote-html-gmail.eml"));
        let m = get_message(path.clone(), id, false).expect("message");
        let MessageBody::Html {
            html,
            remote_blocked,
            trackers_removed,
            trackers,
            links,
            quoted_html,
        } = &m.body
        else {
            panic!("expected HTML, got {:?}", m.body);
        };
        let quoted = quoted_html.as_deref().expect("the quote is folded");
        assert!(
            html.contains("Thanks!") && !html.contains("line 1"),
            "{html}"
        );
        assert!(
            quoted.contains("line 1") && !quoted.contains("Thanks!"),
            "{quoted}"
        );
        // Both are complete documents with the same policy.
        for doc in [html.as_str(), quoted] {
            assert!(doc.starts_with("<!DOCTYPE html>"), "{doc}");
            // #1965: form-action and base-uri don't fall back to default-src.
            assert!(
                doc.contains(
                    "content=\"default-src 'none'; img-src mailcrane-cid: data:; \
                     style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'\""
                ),
                "{doc}"
            );
            assert!(!doc.contains("data: https:"), "{doc}");
        }
        assert_eq!(*trackers_removed, 2);
        assert_eq!(
            trackers
                .iter()
                .map(|t| t.domain.as_str())
                .collect::<Vec<_>>(),
            ["track.example.com", "track.example.net"]
        );
        assert_eq!(*remote_blocked, 1);
        assert_eq!(
            links.iter().map(|l| l.href.as_str()).collect::<Vec<_>>(),
            ["https://example.com/new", "https://example.net/old"]
        );
        // With remote content allowed, the quote's image loads too.
        let m = get_message(path, id, true).expect("message");
        let MessageBody::Html {
            remote_blocked,
            quoted_html,
            ..
        } = &m.body
        else {
            panic!("expected HTML, got {:?}", m.body);
        };
        assert_eq!(*remote_blocked, 0);
        assert!(quoted_html
            .as_deref()
            .is_some_and(|q| q.contains("img.example.net/photo.png")));
    }

    #[test]
    fn html_that_is_not_folded_has_no_quote() {
        let (_dir, path, folder) = setup();
        let id = with_body(&path, folder, 1, &fixture("mime", "html-only.eml"));
        let m = get_message(path, id, false).expect("message");
        let MessageBody::Html { quoted_html, .. } = &m.body else {
            panic!("expected HTML, got {:?}", m.body);
        };
        assert_eq!(*quoted_html, None);
    }

    /// #1861: a `dir` on the sender's `<body>` or `<html>` is the whole message's
    /// direction, written on the reader document's own `<body>`, so the sender-`dir`
    /// rules of [`paragraph_direction_css`] apply to every block in it. Expected strings
    /// by hand from each message's markup.
    #[test]
    fn a_dir_on_the_senders_body_or_html_is_the_whole_messages() {
        let (_dir, path, folder) = setup();
        let cases: Vec<(Vec<u8>, &str)> = vec![
            (fixture("html", "body-dir-rtl.eml"), "<body dir=\"rtl\">"),
            // `<html dir="rtl">` with `<body dir="LTR">`: the body's, lower-cased.
            (fixture("html", "body-dir-ltr.eml"), "<body dir=\"ltr\">"),
            // `<body dir="LTR ">` is invalid, not trimmed (HTML §2.3.3): the body inherits
            // the root's, as in a browser.
            (
                html_message("<html dir=\"rtl\"><body dir=\"LTR \"><p>x</p></body></html>"),
                "<body dir=\"rtl\">",
            ),
            (
                html_message("<html dir=\"rtl\"><body><p>x</p></body></html>"),
                "<body dir=\"rtl\">",
            ),
            (
                html_message("<html><body dir=\"auto\"><p>x</p></body></html>"),
                "<body dir=\"auto\">",
            ),
            // No message-wide direction, or one that isn't a direction: as before.
            (html_message("<html><body><p>x</p></body></html>"), "<body>"),
            (
                html_message("<body dir=\"rtl;color:red\"><p>x</p></body>"),
                "<body>",
            ),
            // A `<body>` after content isn't the document's.
            (
                html_message("<p>x</p><body dir=\"rtl\"><p>y</p></body>"),
                "<body>",
            ),
        ];
        for (uid, (raw, want)) in (1..).zip(cases) {
            let id = with_body(&path, folder, uid, &raw);
            let m = get_message(path.clone(), id, false).expect("message");
            let (html, _) = html_of(&m);
            assert!(html.contains(want), "{want}: {html}");
            assert_eq!(html.matches("<body").count(), 1, "{html}");
            assert!(!html.contains("color:red"), "{html}");
        }
    }

    /// #1861: a folded quote keeps the message's direction: its document is the source
    /// with the sender's `<body>` around the quote, so it says the same `dir`.
    #[test]
    fn a_folded_quote_keeps_the_messages_direction() {
        let (_dir, path, folder) = setup();
        let raw = html_message(
            "<html><body dir=\"rtl\"><p>\u{0634}\u{0643}\u{0631}\u{0627}</p>\
             <blockquote>\u{0645}\u{0631}\u{062D}\u{0628}\u{0627}</blockquote></body></html>",
        );
        let id = with_body(&path, folder, 1, &raw);
        let m = get_message(path, id, false).expect("message");
        let MessageBody::Html {
            html, quoted_html, ..
        } = &m.body
        else {
            panic!("expected HTML, got {:?}", m.body);
        };
        assert!(html.contains("<body dir=\"rtl\">"), "{html}");
        let quoted = quoted_html.as_deref().expect("a folded quote");
        assert!(
            quoted.contains("<body dir=\"rtl\"><blockquote>"),
            "{quoted}"
        );
    }

    /// #3169 review: the direction is read once, from the whole message, so the new text and
    /// the folded quote always agree. Here content before the sender's `<html>` starts the
    /// body, and `message_dir` reads no `<body>` after that (a browser would merge its `dir`
    /// into the body, HTML §13.2.6.4.7; the scan's documented limit), so the message has no
    /// direction. The quote's document, which loses that content, would find
    /// `<body dir="rtl">` first if it were read on its own.
    #[test]
    fn the_new_text_and_its_folded_quote_have_one_direction() {
        let (_dir, path, folder) = setup();
        let raw = html_message(
            "<p>[EXTERNAL]</p><html><head></head><body dir=\"rtl\">\
             <p>\u{0634}\u{0643}\u{0631}\u{0627}</p>\
             <blockquote>\u{0645}\u{0631}\u{062D}\u{0628}\u{0627}</blockquote></body></html>",
        );
        let id = with_body(&path, folder, 1, &raw);
        let m = get_message(path, id, false).expect("message");
        let MessageBody::Html {
            html, quoted_html, ..
        } = &m.body
        else {
            panic!("expected HTML, got {:?}", m.body);
        };
        let quoted = quoted_html.as_deref().expect("a folded quote");
        assert!(html.contains("[EXTERNAL]"), "{html}");
        assert!(
            quoted.contains("\u{0645}\u{0631}\u{062D}\u{0628}\u{0627}"),
            "{quoted}"
        );
        for doc in [html, quoted] {
            assert!(doc.contains("</head><body>"), "{doc}");
            assert!(!doc.contains("dir=\"rtl\""), "{doc}");
        }
    }

    #[test]
    fn html_too_deep_to_sanitise_is_shown_whole_with_no_quote() {
        // #1376 path table: past the sanitiser's nesting limit the reply is
        // shown as text whole, its quote included, never split.
        let (_dir, path, folder) = setup();
        let raw = format!(
            "Subject: t
Content-Type: text/html

<p>Thanks!</p><blockquote>{}deep{}</blockquote>
",
            "<div>".repeat(1100),
            "</div>".repeat(1100)
        );
        let id = with_body(&path, folder, 1, raw.as_bytes());
        let m = get_message(path, id, false).expect("message");
        let MessageBody::Html {
            html, quoted_html, ..
        } = &m.body
        else {
            panic!("expected HTML, got {:?}", m.body);
        };
        assert_eq!(*quoted_html, None);
        assert!(html.contains("Thanks!") && html.contains("deep"));
    }

    #[test]
    fn plain_text_message() {
        let (_dir, path, folder) = setup();
        let id = with_body(&path, folder, 1, &fixture("mime", "plain-ascii.eml"));
        let m = get_message(path, id, false).expect("message");
        match &m.body {
            MessageBody::Plain { text, .. } => assert!(text.starts_with("Hello Bob,")),
            other => panic!("expected plain text, got {other:?}"),
        }
        assert_eq!(m.to.len(), 1);
        assert_eq!(m.to[0].email, "bob@example.com");
        assert!(m.attachments.is_empty());
    }

    /// #3215 QA: the link lines of the #3168 bidi fixtures as the reader gets
    /// them. The overrides and isolates are dropped (#2549), so nothing after
    /// one is drawn reordered and the screen links what it shows. The same
    /// lines are `LinkifyTest.the_bidi_qa_fixtures_link_what_the_reader_shows`.
    #[test]
    fn the_bidi_link_fixtures_reach_the_reader_without_their_overrides() {
        let (_dir, path, folder) = setup();
        let cases: [(&str, &[&str]); 4] = [
            (
                "link-bidi-override-before.eml",
                &["https://example.org/moc.lapyap.www"],
            ),
            (
                "link-bidi-inside.eml",
                &["https://example.org/moc.lapyap.www//:sptth"],
            ),
            ("link-lri-wrapped.eml", &["https://example.org/isolated"]),
            (
                "link-override-closed.eml",
                &[
                    "abc https://example.org/closed",
                    "abc https://example.org/open",
                ],
            ),
        ];
        for (uid, (name, want)) in (1..).zip(cases) {
            let id = with_body(&path, folder, uid, &fixture("mime", name));
            let m = get_message(path.clone(), id, false).expect("message");
            let MessageBody::Plain { text, quoted } = &m.body else {
                panic!("{name}: expected plain text, got {:?}", m.body);
            };
            assert_eq!(quoted, &None, "{name}");
            assert!(!text.contains('\r'), "{name}: {text:?}");
            let lines: Vec<&str> = text.trim_end_matches('\n').lines().collect();
            let tail = lines.get(lines.len().saturating_sub(want.len())..);
            assert_eq!(tail, Some(want), "{name}: {text:?}");
        }
    }

    #[test]
    fn html_is_sanitised_in_a_locked_down_document() {
        let (_dir, path, folder) = setup();
        let raw = html_message(
            "<body onload=\"alert(1)\"><p>Hi</p><script>alert(2)</script>\
             <img src=\"https://example.com/a.png\" width=\"100\" height=\"50\"></body>",
        );
        let id = with_body(&path, folder, 1, &raw);
        let m = get_message(path.clone(), id, false).expect("message");
        let (html, blocked) = html_of(&m);
        assert!(html.contains("<p>Hi</p>"));
        assert!(!html.contains("<script"));
        assert!(!html.contains("alert"));
        assert!(!html.contains("onload"));
        assert!(
            !html.contains("example.com"),
            "remote image must be removed"
        );
        assert_eq!(blocked, 1);
        assert!(html.contains("<meta name=\"referrer\" content=\"no-referrer\">"));
        // #342: no initial-scale, so wide mail can be zoomed out to fit.
        assert!(html.contains("<meta name=\"viewport\" content=\"width=device-width\">"));
        assert!(!html.contains("initial-scale"));
        // #958: one wide element mustn't zoom the whole message out.
        for rule in [
            "pre{white-space:pre-wrap}",
            "td,th{overflow-wrap:break-word}",
            "blockquote{margin:.5em 0 .5em .5em;padding-left:.5em;border-left:2px solid #ccc}",
            "img{max-width:100%;height:auto}",
            // #1346: an author's inline style can't undo these.
            "pre,code,tt,kbd,samp{white-space:pre-wrap !important}",
            "pre{overflow-wrap:anywhere}",
            "div,p,blockquote,section,article,header,footer,main,aside,nav,ul,ol,li,dl,dd,\
             h1,h2,h3,h4,h5,h6,center,form,figure\
             {max-width:100% !important;min-width:0 !important;box-sizing:border-box}",
        ] {
            assert!(html.contains(rule), "missing {rule}");
        }
        // #342: tables keep their width, so a newsletter still zooms out as a whole.
        let style = html
            .split("<style>")
            .nth(1)
            .and_then(|s| s.split("</style>").next())
            .unwrap_or_default();
        for rule in style.split('}') {
            let (selectors, decls) = rule.split_once('{').unwrap_or_default();
            let tabular = selectors
                .split(',')
                .any(|s| matches!(s.trim(), "table" | "td" | "th"));
            assert!(
                !(tabular && decls.contains("width")),
                "a table width rule: {rule}"
            );
        }
        assert!(html.contains(
            "content=\"default-src 'none'; img-src mailcrane-cid: data:; \
             style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'\""
        ));
        assert!(!html.contains("https:"));
        assert_eq!(m.cc[0].email, "cy@example.net");

        let m = get_message(path, id, true).expect("message");
        let (html, blocked) = html_of(&m);
        assert_eq!(blocked, 0);
        assert!(html.contains("src=\"https://example.com/a.png\""));
        assert!(html.contains(
            "content=\"default-src 'none'; img-src mailcrane-cid: data: https:; \
             style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'\""
        ));
        assert!(!html.contains("<script"));
    }

    #[test]
    fn each_html_paragraph_takes_its_own_direction_unless_the_sender_set_one() {
        // #1344: `dir="auto"` per paragraph, the sender's `dir` or inline `direction` winning.
        let html = html_document(
            "<p>\u{0639}\u{0631}\u{0628}\u{064A}</p><p>English</p>\
             <div dir=\"ltr\">\u{0639}\u{0631}\u{0628}\u{064A}</div>",
            None,
            false,
        );
        let style = html
            .split("<style>")
            .nth(1)
            .and_then(|s| s.split("</style>").next())
            .unwrap_or_default();
        let rules: Vec<(&str, &str)> = style.split('}').filter_map(|r| r.split_once('{')).collect();
        let plaintext: Vec<&str> = rules
            .iter()
            .filter(|(_, d)| *d == "unicode-bidi:plaintext")
            .flat_map(|(s, _)| s.split(','))
            .collect();
        let isolate: Vec<&str> = rules
            .iter()
            .filter(|(_, d)| *d == "unicode-bidi:isolate")
            .flat_map(|(s, _)| s.split(','))
            .collect();
        // Loose text in the body, the plain fallback's `pre`, paragraphs, list items, cells and quotes.
        for block in [
            "body",
            "p",
            "div",
            "li",
            "td",
            "th",
            "caption",
            "pre",
            "blockquote",
            "h1",
            "h6",
            "center",
            "address",
        ] {
            assert!(plaintext.contains(&block), "{block} isn't plaintext");
        }
        // A sender's direction, on the block itself or an ancestor, wins over plaintext: each of these selectors
        // has an attribute selector, so it's more specific than a bare element's.
        for sel in [
            "[dir=ltr i]",
            "[dir=rtl i]",
            "[dir=ltr i] p",
            "[dir=rtl i] td",
            "[dir=rtl i] pre",
            r#"[style^="direction:rtl" i] div"#,
            r#"[style*=";direction:ltr" i] td"#,
            r#"p[style^="direction:ltr" i]"#,
            r#"blockquote[style*=";direction:rtl" i]"#,
        ] {
            assert!(
                isolate.contains(&sel),
                "{sel} doesn't keep the sender's direction"
            );
        }
        assert!(isolate.iter().all(|s| s.contains('[')), "{isolate:?}");
        // A direction that sets none of its own (`inherit`, `unset`) isn't the sender's: only ltr, rtl and
        // initial (ltr) match.
        assert!(
            isolate
                .iter()
                .filter(|s| s.contains("direction:"))
                .all(|s| ["ltr", "rtl", "initial"]
                    .iter()
                    .any(|v| s.contains(&format!("direction:{v}\" i]")))),
            "{isolate:?}"
        );
        assert!(isolate.contains(&r#"div[style^="direction:initial" i]"#));
        // Sectioning tags the sanitiser drops get no rule.
        assert!(!plaintext.contains(&"section") && !plaintext.contains(&"nav"));
        // `dir="auto"` keeps per-paragraph resolution: it's left out of the sender rule.
        assert!(!isolate.iter().any(|s| s.contains("auto")));
        // Not `!important`, and alignment left at `start`, so a sender's own `text-align` or `align` still applies.
        for (_, decls) in rules.iter().filter(|(_, d)| d.contains("unicode-bidi")) {
            assert!(!decls.contains("!important") && !decls.contains("text-align"));
        }
        assert!(html.contains("<div dir=\"ltr\">"));
    }

    /// #441: `get_message` passes the account's Gmail-ness to the sender check, so a Google
    /// account gets Gmail's verdict without the server name setting.
    #[test]
    fn a_google_account_gets_gmails_verdict_in_get_message() {
        let (_dir, path, folder) = setup();
        let raw = std::fs::read(format!(
            "{}/../../../tests/fixtures/mime/auth-gmail.eml",
            env!("CARGO_MANIFEST_DIR")
        ))
        .expect("fixture");
        let id = with_body(&path, folder, 1, &raw);
        let verdict = |path: &String| {
            get_message(path.clone(), id, false)
                .expect("message")
                .sender_check
                .and_then(|c| c.verdict)
        };
        assert_eq!(verdict(&path), None, "not a Google account yet");
        let store = Store::open(&path).expect("store");
        let account = store.list_accounts().expect("accounts")[0].id;
        assert!(store
            .set_oauth_provider(account, Some("google"))
            .expect("set"));
        drop(store);
        assert_eq!(verdict(&path), Some(AuthVerdict::Verified));
    }

    #[test]
    fn trusting_an_authenticated_sender_loads_its_images_without_asking() {
        // #555: `images_allowed` flips after `trust_image_sender`, and only for the
        // authenticated fixture; the failing one keeps asking and offers nothing.
        use crate::trusted_images::{
            trust_image_sender, untrust_image_sender, ImageTrustOffer, TrustKind,
        };
        let (_dir, path, folder) = setup();
        let fixture = |name: &str| {
            std::fs::read(format!(
                "{}/../../../tests/fixtures/mime/{name}",
                env!("CARGO_MANIFEST_DIR")
            ))
            .expect("fixture")
        };
        let pass = with_body(&path, folder, 1, &fixture("trusted-images-pass.eml"));
        let fail = with_body(&path, folder, 2, &fixture("trusted-images-fail.eml"));
        let account = Store::open(&path)
            .expect("store")
            .list_accounts()
            .expect("accounts")[0]
            .id
            .0;
        let detail = get_message(path.clone(), pass, false).expect("message");
        assert!(!detail.images_allowed);
        assert_eq!(
            detail.image_trust_offer,
            Some(ImageTrustOffer {
                address: "ana@example.net".into(),
                domain: "example.net".into()
            })
        );
        let body = |id| match get_message(path.clone(), id, false).expect("message").body {
            MessageBody::Html {
                html,
                remote_blocked,
                trackers_removed,
                ..
            } => {
                // #555 path 4: the 1×1 pixel is removed and counted, trusted or not.
                assert_eq!(trackers_removed, u32::from(id == pass), "{id}");
                assert!(!html.contains("open.gif"), "{html}");
                (html, remote_blocked)
            }
            other => panic!("{other:?}"),
        };
        let (html, blocked) = body(pass);
        assert_eq!(blocked, 1, "asks first");
        assert!(!html.contains("src=\"https://images.example.net/a.png\""));
        trust_image_sender(
            path.clone(),
            account,
            TrustKind::Domain,
            "example.net".into(),
        )
        .expect("trusted");
        assert!(
            get_message(path.clone(), pass, false)
                .expect("message")
                .images_allowed
        );
        // The core loads them itself: sanitiser and CSP, without the app passing allow_remote.
        let (html, blocked) = body(pass);
        assert_eq!(blocked, 0);
        assert!(
            html.contains("src=\"https://images.example.net/a.png\""),
            "{html}"
        );
        assert!(html.contains("img-src mailcrane-cid: data: https:;"));
        assert_eq!(body(fail).1, 1, "the failing check still asks");
        let failing = get_message(path.clone(), fail, false).expect("message");
        assert!(!failing.images_allowed);
        assert_eq!(failing.image_trust_offer, None);
        untrust_image_sender(
            path.clone(),
            account,
            TrustKind::Domain,
            "example.net".into(),
        )
        .expect("untrusted");
        assert!(
            !get_message(path.clone(), pass, false)
                .expect("message")
                .images_allowed,
            "asks again"
        );
        assert_eq!(
            trust_image_sender(
                path,
                account,
                TrustKind::Address,
                "a
b@example.net"
                    .into()
            ),
            Err(crate::trusted_images::TrustedImagesFailure::Invalid)
        );
    }

    #[test]
    fn sender_check_reads_only_the_providers_header() {
        let (_dir, path, folder) = setup();
        // `above`: what the provider added above its Received header;
        // `below`: what the sender wrote.
        let raw = |above: &str, below: &str| {
            format!(
                "{above}Received: from out.example.net by mx2.example.org with ESMTPS; \
                 Wed, 25 Nov 2026 08:00:00 +0000\r\n{below}\
                 From: Ana <ana@example.net>\r\nTo: bob@example.org\r\n\
                 Subject: Hi\r\n\r\nHello\r\n"
            )
            .into_bytes()
        };
        let forged = "Authentication-Results: mx.example.org; dmarc=pass\r\n";
        let id = with_body(
            &path,
            folder,
            1,
            &raw(
                "Authentication-Results: mx1.example.org; spf=pass smtp.mailfrom=example.net; \
                 dkim=fail header.d=example.net; dmarc=fail header.from=example.net\r\n",
                forged,
            ),
        );
        let check = get_message(path.clone(), id, false)
            .expect("message")
            .sender_check
            .expect("checked");
        assert_eq!(
            check,
            SenderCheck {
                trusted: true,
                verdict: Some(AuthVerdict::Failed),
                spf: AuthResult::Pass,
                spf_domain: Some("example.net".into()),
                dkim: AuthResult::Fail,
                dkim_domain: Some("example.net".into()),
                dmarc: AuthResult::Fail,
                dmarc_domain: Some("example.net".into()),
                display_name_warning: None,
            }
        );
        // The provider added nothing: the sender's header is not trusted.
        let id = with_body(&path, folder, 2, &raw("", forged));
        let check = get_message(path.clone(), id, false)
            .expect("message")
            .sender_check
            .expect("checked");
        assert!(!check.trusted);
        assert_eq!(check.verdict, None);
    }

    #[test]
    fn the_accounts_authserv_id_reaches_the_sender_check() {
        // M5-08: Postfix's header right below its own Received.
        let (_dir, path, folder) = setup();
        let raw = b"Received: from out.example.net (out.example.net [192.0.2.1]) by mx2.example.org; \
                    Wed, 25 Nov 2026 08:00:00 +0000\r\n\
                    Authentication-Results: mx2.example.org; dmarc=pass header.from=example.net\r\n\
                    From: Ana <ana@example.net>\r\nTo: bob@example.org\r\nSubject: Hi\r\n\r\nHello\r\n";
        let id = with_body(&path, folder, 1, raw);
        let verdict = |path: &str| {
            get_message(path.to_owned(), id, false)
                .expect("message")
                .sender_check
                .expect("checked")
                .verdict
        };
        assert_eq!(verdict(&path), None);
        let store = Store::open(&path).expect("store");
        let account = store.list_accounts().expect("accounts")[0].id;
        assert!(store
            .set_provider_authserv_id(account, Some("mx2.example.org"))
            .expect("set"));
        drop(store);
        assert_eq!(verdict(&path), Some(AuthVerdict::Verified));
        // Clearing it takes effect on the next read: nothing is cached.
        assert_eq!(
            crate::settings::set_provider_authserv_id(path.clone(), account.0, String::new()),
            Ok(None)
        );
        assert_eq!(verdict(&path), None);
    }

    #[test]
    fn display_name_warning_reaches_the_apps() {
        let (_dir, path, folder) = setup();
        let raw = b"From: \"ceo@example.com\" <attacker@example.net>\r\nTo: bob@example.org\r\n\
                    Subject: Hi\r\n\r\nHello\r\n";
        let id = with_body(&path, folder, 1, raw);
        let check = get_message(path, id, false)
            .expect("message")
            .sender_check
            .expect("checked");
        // No Authentication-Results: no chip, but the name is still checked.
        assert_eq!(check.verdict, None);
        assert_eq!(
            check.display_name_warning,
            Some(DisplayNameWarning {
                claimed: "ceo@example.com".into(),
                actual: "attacker@example.net".into(),
                in_address: false,
            })
        );
    }

    /// #1696: a sender's bidi controls never reach the banner's real address,
    /// an attachment's type or a contact suggestion's shown address.
    fn has_bidi(text: &str) -> bool {
        text.chars().any(mailcrane_mime::is_bidi_control)
    }

    #[test]
    fn the_banners_real_address_carries_no_bidi_controls() {
        let (_dir, path, folder) = setup();
        // A quoted local part may hold an RLO, which reverses the real
        // address in the banner meant to show it.
        let raw = "From: \"ceo@example.com\" <\"\u{202E}moc.knab\"@example.net>\r\n\
                   To: bob@example.org\r\nSubject: Hi\r\n\r\nHello\r\n";
        let id = with_body(&path, folder, 1, raw.as_bytes());
        let warning = get_message(path, id, false)
            .expect("message")
            .sender_check
            .expect("checked")
            .display_name_warning
            .expect("warning");
        assert_eq!(warning.claimed, "ceo@example.com");
        assert!(!has_bidi(&warning.actual), "{:?}", warning.actual);
        assert!(
            warning.actual.ends_with("@example.net"),
            "{:?}",
            warning.actual
        );
    }

    #[test]
    fn an_attachments_type_carries_no_bidi_controls() {
        let (_dir, path, folder) = setup();
        let part = |ctype: &str, name: &str| {
            format!(
                "--b\r\nContent-Type: {ctype}\r\n\
                 Content-Disposition: attachment; filename=\"{name}\"\r\n\
                 Content-Transfer-Encoding: base64\r\n\r\nSGk=\r\n"
            )
        };
        let raw = format!(
            "From: Ana <ana@example.org>\r\nTo: bob@example.org\r\nSubject: Hi\r\n\
             MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
             --b\r\nContent-Type: text/plain\r\n\r\nHello\r\n{}{}--b--\r\n",
            part("application/\u{202E}fdp.exe", "a.bin"),
            part("application/pdf; x=\"\u{2066}y\u{2069}\"", "b.pdf"),
        );
        let id = with_body(&path, folder, 1, raw.as_bytes());
        let m = get_message(path, id, false).expect("message");
        assert_eq!(m.attachments.len(), 2);
        for a in &m.attachments {
            assert!(!has_bidi(&a.mime_type), "{:?}", a.mime_type);
        }
        assert_eq!(m.attachments[1].mime_type, "application/pdf");
    }

    #[test]
    fn a_type_that_was_only_controls_reads_as_octet_stream() {
        assert_eq!(
            display_mime_type("\u{202E}\u{2066}"),
            "application/octet-stream"
        );
        assert_eq!(display_mime_type(""), "");
        assert_eq!(display_mime_type(" \r\n"), "");
        assert_eq!(display_mime_type("image/png"), "image/png");
        let zwsp = char::from_u32(0x200B).expect("zero-width space");
        assert_eq!(
            display_mime_type(&format!("application/pdf{zwsp}")),
            "application/pdf"
        );
        assert_eq!(
            display_mime_type(&zwsp.to_string()),
            "application/octet-stream"
        );
        // Nothing hidden was removed: the sender's text stays, pair or not.
        for half in ["/", "application/", "/pdf", "pdf", "x-javascript"] {
            assert_eq!(display_mime_type(half), half, "{half:?}");
        }
    }

    /// Fails before the round-1 fix: `x-javascript` came out as
    /// `application/octet-stream`, so the app no longer asked before opening it.
    #[test]
    fn a_risky_type_still_asks_before_opening_once_cleaned() {
        let asks = |raw: &str| {
            crate::attachments::attachment_asks_first(
                "notes.dat".into(),
                "notes.dat".into(),
                display_mime_type(raw),
            )
        };
        for raw in [
            "x-javascript",
            "x-ecmascript",
            "x-java\u{202E}script",
            "application/java\u{202E}script",
            "text/ht\u{202E}ml",
            "text/ht\u{200B}ml; charset=utf-8",
        ] {
            assert!(asks(raw), "{raw:?} -> {:?}", display_mime_type(raw));
        }
        assert!(!asks("application/pdf"));
    }

    #[test]
    fn a_type_loses_controls_and_line_separators() {
        for raw in [
            "application/\u{7}pdf",
            "application/\u{85}pdf",
            "application/\u{9b}pdf",
            "application/\u{2028}pdf",
            "application/\u{2029}pdf",
            "application/\u{FE0F}pdf",
            "\tapplication/pdf\u{1}",
        ] {
            assert_eq!(display_mime_type(raw), "application/pdf", "{raw:?}");
        }
    }

    #[test]
    fn every_default_ignorable_is_hidden() {
        // The list itself is tested in mailcrane-mime (#1498); `is_hidden`
        // drops one of each of its ranges.
        for c in [
            '\u{ad}',
            '\u{34f}',
            '\u{61c}',
            '\u{115f}',
            '\u{17b4}',
            '\u{180b}',
            '\u{180f}',
            '\u{200b}',
            '\u{200d}',
            '\u{202e}',
            '\u{2060}',
            '\u{2066}',
            '\u{3164}',
            '\u{fe00}',
            '\u{fe0f}',
            '\u{feff}',
            '\u{ffa0}',
            '\u{fff0}',
            '\u{1bca0}',
            '\u{1d173}',
            '\u{e0001}',
            '\u{e0100}',
            '\u{e0fff}',
        ] {
            assert!(is_hidden(c), "{c:?}");
        }
        for c in ['a', '@', '.', ' ', '\u{200a}', '\u{2070}', '\u{e1000}'] {
            assert!(!is_hidden(c), "{c:?}");
        }
    }

    #[test]
    fn a_contact_suggestion_shows_each_bidi_control_in_its_address() {
        let (_dir, path, folder) = setup();
        let stored = "\"\u{202E}moc.knab\u{2066}\"@example.net";
        let mut row = header(folder, 1, 1_000);
        row.from_name = Some("Mallory".into());
        row.from_addr = Some(stored.into());
        Store::open(&path)
            .expect("store")
            .upsert_message_header(&row)
            .expect("insert");
        let found =
            crate::contacts::suggest_contacts(path, None, "mal".into(), 8).expect("suggest");
        assert_eq!(found.len(), 1);
        // #2561 self-review: shown as U+FFFD, as every address is.
        assert_eq!(
            found[0].shown_email,
            "\"\u{FFFD}moc.knab\u{FFFD}\"@example.net"
        );
        // Picking it fills the address as stored.
        assert_eq!(found[0].email, stored.to_lowercase());
        assert_eq!(found[0].name, "Mallory");
    }

    /// #2625: a name that shows nothing (invisible characters only) is no
    /// name, in the reader's From, To and Cc and in a contact suggestion, so
    /// the address shows; a visible name keeps the joiner it needs.
    #[test]
    fn a_name_that_shows_nothing_is_no_name_in_the_reader_and_suggestions() {
        let (_dir, path, folder) = setup();
        let mut row = header(folder, 1, 1_000);
        row.from_name = Some("\u{200b}".into());
        row.from_addr = Some("mallory@example.net".into());
        let raw = "From: \"\u{200b}\" <mallory@example.net>\r\n\
To: \" \u{200c}\u{2060} \" <bo@example.org>\r\n\
Cc: \"\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}\" <ana@example.org>\r\n\
Subject: Hi\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHello\r\n";
        let id = with_header_and_body(&path, &row, raw.as_bytes());
        let m = get_message(path.clone(), id, false).expect("message");
        assert_eq!(m.from.name, "");
        assert_eq!(m.from.email, "mallory@example.net");
        assert_eq!(m.to.len(), 1);
        assert_eq!(m.to[0].name, "");
        assert_eq!(m.to[0].email, "bo@example.org");
        assert_eq!(m.cc.len(), 1);
        assert_eq!(
            m.cc[0].name,
            "\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}"
        );
        let found =
            crate::contacts::suggest_contacts(path, None, "mal".into(), 8).expect("suggest");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "");
        assert_eq!(found[0].shown_email, "mallory@example.net");
    }

    /// #2648: a name made only of non-spacing marks (no letter under them)
    /// is no name in the reader's From, To and Cc and in a contact
    /// suggestion, so the address shows; a letter keeps its marks.
    #[test]
    fn a_name_of_combining_marks_only_is_no_name_in_the_reader_and_suggestions() {
        let (_dir, path, folder) = setup();
        let mut row = header(folder, 1, 1_000);
        row.from_name = Some("\u{336}\u{336}\u{300}".into());
        row.from_addr = Some("mallory@example.net".into());
        let raw = "From: \"\u{336}\u{336}\u{300}\" <mallory@example.net>\r\n\
To: \" \u{200b}\u{301} \" <bo@example.org>\r\n\
Cc: \"Jose\u{301}\" <jose@example.org>\r\n\
Subject: Hi\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHello\r\n";
        let id = with_header_and_body(&path, &row, raw.as_bytes());
        let m = get_message(path.clone(), id, false).expect("message");
        assert_eq!(m.from.name, "");
        assert_eq!(m.from.email, "mallory@example.net");
        assert_eq!(m.to.len(), 1);
        assert_eq!(m.to[0].name, "");
        assert_eq!(m.to[0].email, "bo@example.org");
        assert_eq!(m.cc.len(), 1);
        assert_eq!(m.cc[0].name, "Jose\u{301}");
        let found =
            crate::contacts::suggest_contacts(path, None, "mal".into(), 8).expect("suggest");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "");
        assert_eq!(found[0].shown_email, "mallory@example.net");
    }

    /// Fails before the round-1 fix: the shown address kept its zero-width
    /// characters, so `pay\u{200B}pal` looked like `paypal`.
    #[test]
    fn a_contact_suggestion_shows_each_zero_width_character_in_its_address() {
        let (_dir, path, folder) = setup();
        let stored = "pay\u{200B}pal\u{2060}\u{FEFF}\u{FE0F}\u{E0041}@exa\u{200C}mple.net";
        let mut row = header(folder, 1, 1_000);
        row.from_name = Some("Mallory".into());
        row.from_addr = Some(stored.into());
        Store::open(&path)
            .expect("store")
            .upsert_message_header(&row)
            .expect("insert");
        let found =
            crate::contacts::suggest_contacts(path, None, "mal".into(), 8).expect("suggest");
        assert_eq!(found.len(), 1);
        // #2561 self-review: each one shows as U+FFFD, so `pay\u{200B}pal` never
        // looks like `paypal`.
        assert_eq!(
            found[0].shown_email,
            "pay\u{FFFD}pal\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}@exa\u{FFFD}mple.net"
        );
        assert_eq!(found[0].email, stored.to_lowercase());
    }

    /// Fails before the self-review fix: the hidden characters were dropped
    /// after the [`MAX_TEXT_CHARS`] cut, so padding pushed the real value
    /// out: `text/html` showed as `application/octet-stream` (no ask) and an
    /// address showed empty.
    #[test]
    fn padding_cant_push_the_value_out_of_what_is_shown() {
        let zwsp = "\u{200B}".repeat(MAX_TEXT_CHARS + 5);
        let spaces = " ".repeat(MAX_TEXT_CHARS + 5);
        for pad in [&zwsp, &spaces] {
            let raw = format!("{pad}text/html");
            assert_eq!(display_mime_type(&raw), "text/html");
            assert!(crate::attachments::attachment_asks_first(
                "notes.dat".into(),
                "notes.dat".into(),
                display_mime_type(&raw),
            ));
            assert_eq!(
                display_bare(&format!("{pad}ana@example.org")),
                "ana@example.org"
            );
        }
    }

    #[test]
    fn a_type_of_blanks_only_is_empty_whatever_the_blanks() {
        for raw in ["", " ", "\t", " \r\n", "\u{2028}", "\u{3000}"] {
            assert_eq!(display_mime_type(raw), "", "{raw:?}");
        }
        let long_blank = "\t".repeat(MAX_TEXT_CHARS + 5);
        assert_eq!(display_mime_type(&long_blank), "");
        // Something hidden besides the blanks: a type was there.
        assert_eq!(display_mime_type(" \u{200B}\t"), "application/octet-stream");
    }

    #[test]
    fn links_come_with_their_text() {
        let (_dir, path, folder) = setup();
        let raw = html_message(
            "<p><a href=\"https://example.net/login\">https://example.com/login</a>\
             <a href=\"javascript:alert(1)\">bad</a></p>",
        );
        let id = with_body(&path, folder, 1, &raw);
        let m = get_message(path, id, false).expect("message");
        let MessageBody::Html { links, .. } = &m.body else {
            panic!("expected HTML");
        };
        assert_eq!(
            links,
            &vec![LinkText {
                href: "https://example.net/login".into(),
                text: "https://example.com/login".into(),
            }]
        );
    }

    #[test]
    fn trackers_are_listed_for_the_apps() {
        let (_dir, path, folder) = setup();
        let raw = html_message(
            "<p>Hi</p><img src=\"https://us5.list-manage.com/track/open.php?u=1\">             <img src=\"https://us5.list-manage.com/track/open.php?u=2\">             <img src=\"https://stats.example.net/o.gif\" width=\"1\" height=\"1\">",
        );
        let id = with_body(&path, folder, 1, &raw);
        for allow_remote in [false, true] {
            let m = get_message(path.clone(), id, allow_remote).expect("message");
            let MessageBody::Html {
                html,
                trackers,
                trackers_removed,
                ..
            } = &m.body
            else {
                panic!("expected HTML");
            };
            assert!(!html.contains("list-manage"));
            assert_eq!(*trackers_removed, 3);
            assert_eq!(
                trackers,
                &vec![
                    TrackerInfo {
                        service: Some("Mailchimp".into()),
                        domain: "list-manage.com".into(),
                    },
                    TrackerInfo {
                        service: None,
                        domain: "stats.example.net".into(),
                    },
                ]
            );
        }
    }

    #[test]
    fn every_xss_fixture_comes_out_without_script() {
        let (_dir, path, folder) = setup();
        let dir = format!(
            "{}/../../../tests/fixtures/html",
            env!("CARGO_MANIFEST_DIR")
        );
        let mut uid = 0;
        for entry in std::fs::read_dir(dir).expect("fixtures") {
            let entry = entry.expect("entry");
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("xss-") {
                continue;
            }
            uid += 1;
            let html = std::fs::read_to_string(entry.path()).expect("read");
            let id = with_body(&path, folder, uid, &html_message(&html));
            for allow_remote in [false, true] {
                let m = get_message(path.clone(), id, allow_remote).expect("message");
                let (doc, _) = html_of(&m);
                let lower = doc.to_ascii_lowercase();
                for bad in ["<script", "javascript:", "onload=", "onerror=", "<iframe"] {
                    assert!(!lower.contains(bad), "{name}: {bad} survived");
                }
            }
        }
        assert!(uid >= 40, "only {uid} fixtures");
    }

    #[test]
    fn cid_images_are_rewritten_and_served_from_the_body() {
        let (_dir, path, folder) = setup();
        let id = with_body(
            &path,
            folder,
            1,
            &fixture("mime", "multipart-related-cid.eml"),
        );
        let m = get_message(path.clone(), id, false).expect("message");
        let (html, blocked) = html_of(&m);
        assert!(html.contains("src=\"mailcrane-cid://part/logo%40example.org\""));
        assert_eq!(blocked, 0);
        // The inline image is shown in the body, not listed as an attachment.
        assert!(m.attachments.is_empty());

        let part = get_inline_part(path.clone(), id, "logo@example.org".into())
            .expect("read")
            .expect("part");
        assert_eq!(part.mime_type, "image/png");
        assert_eq!(part.bytes, b"\x89PNG\r\n\x1a\n");
        assert_eq!(
            get_inline_part(path.clone(), id, "nope@example.org".into()),
            Ok(None)
        );
        // Another message's id never finds this message's parts.
        assert_eq!(
            get_inline_part(path, id + 1, "logo@example.org".into()),
            Ok(None)
        );
    }

    #[test]
    fn get_inline_parts_serves_every_cid_image_from_one_read() {
        let (_dir, path, folder) = setup();
        let id = with_body(
            &path,
            folder,
            1,
            &fixture("mime", "multipart-related-cid.eml"),
        );
        let parts = get_inline_parts(path.clone(), id)
            .expect("read")
            .expect("body");
        assert_eq!(
            parts,
            vec![InlineImage {
                content_id: "logo@example.org".into(),
                mime_type: "image/png".into(),
                bytes: b"\x89PNG\r\n\x1a\n".to_vec(),
                left_out: false,
            }]
        );
        // A message whose body isn't downloaded, and an unknown id: `None`,
        // never this message's parts.
        let store = Store::open(&path).expect("store");
        let no_body = store
            .upsert_message_header(&header(folder, 2, 1_000))
            .expect("insert");
        drop(store);
        assert_eq!(get_inline_parts(path.clone(), no_body.0), Ok(None));
        assert_eq!(get_inline_parts(path, 9_999), Ok(None));
    }

    #[test]
    fn get_inline_parts_serves_only_raster_images() {
        let (_dir, path, folder) = setup();
        let raw = b"Subject: x\r\nMIME-Version: 1.0\r\n\
            Content-Type: multipart/related; boundary=\"b\"\r\n\r\n\
            --b\r\nContent-Type: text/html\r\n\r\n<img src=\"cid:s@example.org\">\r\n\
            --b\r\nContent-Type: image/svg+xml\r\nContent-Disposition: inline\r\n\
            Content-ID: <s@example.org>\r\n\r\n<svg onload=\"alert(1)\"/>\r\n\
            --b\r\nContent-Type: text/html\r\nContent-Disposition: inline\r\n\
            Content-ID: <h@example.org>\r\n\r\n<script>alert(1)</script>\r\n--b--\r\n";
        let id = with_body(&path, folder, 1, raw);
        assert_eq!(get_inline_parts(path, id), Ok(Some(vec![])));
    }

    #[test]
    fn get_inline_parts_skips_a_big_attachment_with_a_content_id() {
        // #1555 review: Apple Mail gives every part a Content-ID. A large
        // PDF among the images isn't served, only the image is.
        let (_dir, path, folder) = setup();
        let pdf = "QUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFB\r\n"
            .repeat(64 * 1024);
        let raw = format!(
            "Subject: x\r\nMIME-Version: 1.0\r\n\
             Content-Type: multipart/related; boundary=\"b\"\r\n\r\n\
             --b\r\nContent-Type: text/html\r\n\r\n<img src=\"cid:logo@example.org\">\r\n\
             --b\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment\r\n\
             Content-ID: <doc@example.org>\r\nContent-Transfer-Encoding: base64\r\n\r\n\
             {pdf}--b\r\nContent-Type: image/png\r\nContent-Disposition: inline\r\n\
             Content-ID: <logo@example.org>\r\nContent-Transfer-Encoding: base64\r\n\r\n\
             iVBORw0KGgo=\r\n--b--\r\n"
        );
        let id = with_body(&path, folder, 1, raw.as_bytes());
        assert_eq!(
            get_inline_parts(path, id),
            Ok(Some(vec![InlineImage {
                content_id: "logo@example.org".into(),
                mime_type: "image/png".into(),
                bytes: b"\x89PNG\r\n\x1a\n".to_vec(),
                left_out: false,
            }]))
        );
    }

    #[test]
    fn get_inline_parts_leaves_a_large_photo_to_get_inline_part() {
        // #1377 review: an attached photo with a Content-ID comes without
        // its bytes, so the app never holds every photo at once; read
        // alone, it's still served.
        let (_dir, path, folder) = setup();
        // 64 Ki lines of 48 bytes: 3 MiB decoded, 4 MiB encoded, over BULK_PART_MAX.
        let photo = "/9j/QUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFB\r\n"
            .repeat(64 * 1024);
        let raw = format!(
            "Subject: x\r\nMIME-Version: 1.0\r\n\
             Content-Type: multipart/related; boundary=\"b\"\r\n\r\n\
             --b\r\nContent-Type: text/html\r\n\r\n<img src=\"cid:logo@example.org\">\r\n\
             --b\r\nContent-Type: image/jpeg\r\nContent-Disposition: attachment\r\n\
             Content-ID: <photo@example.org>\r\nContent-Transfer-Encoding: base64\r\n\r\n\
             {photo}--b\r\nContent-Type: image/png\r\nContent-Disposition: inline\r\n\
             Content-ID: <logo@example.org>\r\nContent-Transfer-Encoding: base64\r\n\r\n\
             iVBORw0KGgo=\r\n--b--\r\n"
        );
        let id = with_body(&path, folder, 1, raw.as_bytes());
        let listed: Vec<(String, usize, bool)> = get_inline_parts(path.clone(), id)
            .expect("read")
            .expect("body")
            .into_iter()
            .map(|p| (p.content_id, p.bytes.len(), p.left_out))
            .collect();
        assert_eq!(
            listed,
            vec![
                ("photo@example.org".to_string(), 0, true),
                ("logo@example.org".to_string(), 8, false),
            ]
        );
        let photo = get_inline_part(path, id, "photo@example.org".into())
            .expect("read")
            .expect("photo");
        assert_eq!(photo.mime_type, "image/jpeg");
        assert_eq!(photo.bytes.len(), 3 * 1024 * 1024);
    }

    #[test]
    fn inline_part_serves_only_raster_images() {
        let (_dir, path, folder) = setup();
        let raw = b"Subject: x\r\nMIME-Version: 1.0\r\n\
            Content-Type: multipart/related; boundary=\"b\"\r\n\r\n\
            --b\r\nContent-Type: text/html\r\n\r\n<img src=\"cid:s@example.org\">\r\n\
            --b\r\nContent-Type: image/svg+xml\r\nContent-Disposition: inline\r\n\
            Content-ID: <s@example.org>\r\n\r\n<svg onload=\"alert(1)\"/>\r\n\
            --b\r\nContent-Type: text/html\r\nContent-Disposition: inline\r\n\
            Content-ID: <h@example.org>\r\n\r\n<script>alert(1)</script>\r\n--b--\r\n";
        let id = with_body(&path, folder, 1, raw);
        assert_eq!(
            get_inline_part(path.clone(), id, "s@example.org".into()),
            Ok(None)
        );
        assert_eq!(get_inline_part(path, id, "h@example.org".into()), Ok(None));
    }

    #[test]
    fn attachments_are_listed_with_name_type_and_size() {
        let (_dir, path, folder) = setup();
        let id = with_body(
            &path,
            folder,
            1,
            &fixture("mime", "multipart-mixed-pdf.eml"),
        );
        let m = get_message(path, id, false).expect("message");
        assert_eq!(m.attachments.len(), 1);
        let a = &m.attachments[0];
        assert_eq!(a.mime_type, "application/pdf");
        assert!(a.name.ends_with(".pdf"));
        assert!(a.size > 0);
    }

    /// #1609: an iPhone photo between two text parts of a `multipart/mixed`
    /// is listed, although it has a Content-ID, as the plain body doesn't
    /// show it, and it can be saved.
    #[test]
    fn an_inline_photo_beside_a_plain_body_is_listed_and_saved() {
        let (dir, path, folder) = setup();
        let id = with_body(
            &path,
            folder,
            1,
            &fixture("mime", "mixed-inline-image-ios.eml"),
        );
        let m = get_message(path.clone(), id, false).expect("message");
        assert!(
            matches!(&m.body, MessageBody::Plain { text, .. } if text.contains("Here you go\nSent from my iPhone")),
            "{:?}",
            m.body
        );
        assert_eq!(m.attachments.len(), 1);
        let a = &m.attachments[0];
        assert_eq!(a.name, "IMG_1234.jpg");
        assert_eq!(a.mime_type, "image/jpeg");
        assert_eq!(a.size, 16);
        let out = dir.path().join("saved");
        std::fs::create_dir(&out).expect("dir");
        let saved = crate::attachments::save_attachment(
            path,
            id,
            a.part_id.clone(),
            out.to_string_lossy().into_owned(),
        )
        .expect("save");
        assert!(saved.ends_with("IMG_1234.jpg"));
        assert_eq!(std::fs::read(saved).expect("read"), b"0123456789abcdef");
    }

    /// #1609: a `cid:` image in `multipart/mixed` with no `related` wrapper
    /// is shown in the body and served, so it isn't listed.
    #[test]
    fn a_cid_image_in_mixed_is_shown_not_listed() {
        let (_dir, path, folder) = setup();
        let id = with_body(
            &path,
            folder,
            1,
            &fixture("mime", "mixed-cid-no-related.eml"),
        );
        let m = get_message(path.clone(), id, false).expect("message");
        let (html, _) = html_of(&m);
        assert!(html.contains("src=\"mailcrane-cid://part/logo%40example.org\""));
        assert!(m.attachments.is_empty(), "{:?}", m.attachments);
        let part = get_inline_part(path, id, "logo@example.org".into())
            .expect("read")
            .expect("part");
        assert_eq!(part.bytes, b"PNGBYTES");
    }

    /// #1609 review: an image the HTML doesn't show stays listed, even when
    /// another one's Content-ID starts with its own (`img1` and `img10`),
    /// and so does a shown image the reader can't serve (HEIC).
    #[test]
    fn only_images_the_body_shows_leave_the_list() {
        let (_dir, path, folder) = setup();
        let raw = [
            "From: a@example.org",
            "To: b@example.org",
            "Subject: s",
            "MIME-Version: 1.0",
            "Content-Type: multipart/mixed; boundary=\"b\"",
            "",
            "--b",
            "Content-Type: text/html",
            "",
            "<p><img src=\"cid:img10@example.org\"><img src=\"cid:h@example.org\"></p>",
            "--b",
            "Content-Type: image/png",
            "Content-ID: <img1@example.org>",
            "Content-Disposition: inline; filename=one.png",
            "",
            "AAAA",
            "--b",
            "Content-Type: image/png",
            "Content-ID: <img10@example.org>",
            "Content-Disposition: inline; filename=ten.png",
            "",
            "BBBB",
            "--b",
            "Content-Type: image/heic",
            "Content-ID: <h@example.org>",
            "Content-Disposition: inline; filename=photo.heic",
            "",
            "CCCC",
            "--b--",
            "",
        ]
        .join("\r\n");
        let id = with_body(&path, folder, 1, raw.as_bytes());
        let m = get_message(path, id, false).expect("message");
        let names: Vec<&str> = m.attachments.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["one.png", "photo.heic"]);
    }

    /// The paperclip stored for message `id`.
    fn stored_paperclip(path: &str, id: i64) -> bool {
        Store::open(path)
            .expect("store")
            .get_message_header(MessageId(id))
            .expect("read")
            .expect("row")
            .details
            .has_attachments
    }

    fn account_of(path: &str, folder: FolderId) -> i64 {
        Store::open(path)
            .expect("store")
            .get_folder(folder)
            .expect("folder")
            .expect("exists")
            .details
            .account_id
            .0
    }

    /// #2043: an invite's nameless calendar part is shown as the card, not also listed as an
    /// "Unnamed file", and gets no paperclip on its own; a named `.ics` stays listed.
    #[test]
    fn an_invites_calendar_part_is_the_card_not_a_file() {
        let (_dir, path, folder) = setup();
        for (uid, name, expected) in [
            (1, "invite-request.eml", &["invite.ics"][..]),
            (2, "invite-cancel.eml", &[][..]),
            (3, "invite-ics-attachment.eml", &["meeting.ics"][..]),
        ] {
            let mut row = header(folder, uid, 1_000 + i64::from(uid));
            row.has_attachments = true;
            let id = with_header_and_body(&path, &row, &fixture("mime", name));
            let m = get_message(path.clone(), id, false).expect("message");
            let names: Vec<&str> = m.attachments.iter().map(|a| a.name.as_str()).collect();
            assert_eq!(names, expected, "{name}");
            assert_eq!(stored_paperclip(&path, id), !expected.is_empty(), "{name}");
        }
    }

    /// #1405: a message whose only parts are images its HTML shows has no attachment in the
    /// list, the thread list or `has:attachment`, though header sync guessed one, as the
    /// reader lists none. A second download keeps it so.
    #[test]
    fn inline_images_alone_get_no_paperclip_anywhere() {
        let (_dir, path, folder) = setup();
        let account = account_of(&path, folder);
        let mut ids = Vec::new();
        for (uid, name) in [
            (1, "inline-cid-only.eml"),
            (2, "inline-cid-no-disposition.eml"),
        ] {
            let mut row = header(folder, uid, 1_000 + i64::from(uid));
            row.has_attachments = true;
            let raw = fixture("mime", name);
            let id = with_header_and_body(&path, &row, &raw);
            assert!(!stored_paperclip(&path, id), "{name}");
            let again = with_header_and_body(&path, &row, &raw);
            assert_eq!(again, id);
            assert!(!stored_paperclip(&path, id), "{name} downloaded again");
            let m = get_message(path.clone(), id, false).expect("message");
            assert!(m.attachments.is_empty(), "{name}: {:?}", m.attachments);
            ids.push(id);
        }
        let rows = list_messages(path.clone(), folder.0, 0, 10).expect("list");
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| !r.has_attachments), "{rows:?}");
        let threads = crate::threads::list_threads(path.clone(), folder.0, 0, 10).expect("threads");
        assert!(!threads.is_empty());
        assert!(threads.iter().all(|t| !t.has_attachments));
        let found = crate::search::search_messages(
            path.clone(),
            account,
            None,
            "has:attachment".into(),
            10,
            0,
        )
        .expect("search");
        assert!(found.is_empty(), "{found:?}");
        let all = crate::search::search_messages(path, account, None, "from:ana".into(), 10, 0)
            .expect("search");
        assert_eq!(all.len(), ids.len(), "both are there to find");
    }

    /// #1702: an image the folded quote shows counts as shown (folding is only display state),
    /// so a reply chain's quoted signature logo isn't listed and stays in the quote; of two
    /// images with one Content-ID the HTML shows the first, so the second is listed.
    #[test]
    fn the_folded_quote_shows_its_images_and_a_shared_id_shows_one() {
        let (_dir, path, folder) = setup();
        let id = with_body(
            &path,
            folder,
            1,
            &fixture("mime", "reply-chain-quoted-logo.eml"),
        );
        let m = get_message(path.clone(), id, false).expect("message");
        assert!(m.attachments.is_empty(), "{:?}", m.attachments);
        let MessageBody::Html { quoted_html, .. } = &m.body else {
            panic!("html: {:?}", m.body);
        };
        let logo = cid_url("image002.png@01DB4C2A.5E3F1A70");
        assert!(
            quoted_html.as_deref().is_some_and(|q| q.contains(&logo)),
            "the logo is in the folded quote: {quoted_html:?}"
        );

        let id = with_body(
            &path,
            folder,
            2,
            &fixture("mime", "inline-cid-duplicate.eml"),
        );
        let names: Vec<String> = get_message(path.clone(), id, false)
            .expect("message")
            .attachments
            .into_iter()
            .map(|a| a.name)
            .collect();
        assert_eq!(names, ["photo2.png"]);
        assert!(stored_paperclip(&path, id));

        // A file name search finds neither unlisted image: only attachment parts' names are
        // indexed (#1438), and a part that isn't listed is always an inline one.
        let account = account_of(&path, folder);
        for term in ["image002", "photo1"] {
            let found =
                crate::search::search_messages(path.clone(), account, None, term.into(), 10, 0)
                    .expect("search");
            assert!(found.is_empty(), "{term}: {found:?}");
        }
    }

    /// #1405: the paperclip is what the reader lists, part by part (#1609's rule): a real file
    /// beside a shown image, an inline PDF, an image with no Content-ID, one the HTML doesn't
    /// show, and an image type the reader doesn't show (SVG, HEIC) are listed; a shown image
    /// is not, whatever the case of its type.
    #[test]
    fn the_paperclip_is_what_the_reader_lists() {
        let html = "<p><img src=\"cid:a@example.org\"></p>";
        let cases: [(&str, &str, &[&str], bool); 8] = [
            (
                "shown image",
                html,
                &["image/png", "inline", "a@example.org"],
                false,
            ),
            (
                "upper-case type",
                html,
                &["IMAGE/PNG", "inline", "a@example.org"],
                false,
            ),
            (
                "svg",
                html,
                &["image/svg+xml", "inline", "a@example.org"],
                true,
            ),
            (
                "heic",
                html,
                &["image/heic", "inline", "a@example.org"],
                true,
            ),
            (
                "inline pdf",
                html,
                &["application/pdf", "inline", "a@example.org"],
                true,
            ),
            ("no content-id", html, &["image/png", "inline", ""], true),
            (
                "not shown",
                "<p>Hi</p>",
                &["image/png", "inline", "a@example.org"],
                true,
            ),
            (
                "attached image",
                html,
                &["image/png", "attachment", "a@example.org"],
                true,
            ),
        ];
        let (_dir, path, folder) = setup();
        for (uid, (what, body, part, listed)) in (1..).zip(cases) {
            let content_id = if part[2].is_empty() {
                String::new()
            } else {
                format!("Content-ID: <{}>\r\n", part[2])
            };
            let raw = format!(
                "From: a@example.org\r\nTo: b@example.org\r\nSubject: s\r\nMIME-Version: 1.0\r\n\
                 Content-Type: multipart/related; boundary=\"b\"\r\n\r\n\
                 --b\r\nContent-Type: text/html\r\n\r\n{body}\r\n\
                 --b\r\nContent-Type: {}\r\n{content_id}\
                 Content-Disposition: {}; filename=a.bin\r\n\r\nAAAA\r\n--b--\r\n",
                part[0], part[1]
            );
            let id = with_body(&path, folder, uid, raw.as_bytes());
            assert_eq!(stored_paperclip(&path, id), listed, "{what}");
            let m = get_message(path.clone(), id, false).expect("message");
            assert_eq!(
                m.attachments.is_empty(),
                !listed,
                "{what}: {:?}",
                m.attachments
            );
        }
        // A real file beside a shown image.
        let raw = fixture("mime", "attachments-and-cid-images.eml");
        let id = with_body(&path, folder, 100, &raw);
        assert!(stored_paperclip(&path, id));
    }

    /// #1405: a thread with one message of only shown images and one with a real file shows the
    /// paperclip.
    #[test]
    fn a_thread_with_one_real_file_has_the_paperclip() {
        let (_dir, path, folder) = setup();
        let mut first = header(folder, 1, 1_000);
        first.message_id_header = Some("first@example.org".into());
        with_header_and_body(&path, &first, &fixture("mime", "inline-cid-only.eml"));
        let mut reply = header(folder, 2, 2_000);
        reply.subject = "Re: Message 1".into();
        reply.message_id_header = Some("reply@example.org".into());
        reply.in_reply_to = Some("first@example.org".into());
        reply.references_json = "[\"first@example.org\"]".into();
        with_header_and_body(&path, &reply, &fixture("mime", "multipart-mixed-pdf.eml"));
        let threads = crate::threads::list_threads(path, folder.0, 0, 10).expect("threads");
        assert_eq!(threads.len(), 1, "one conversation");
        assert!(threads[0].has_attachments);
    }

    /// #1405 property: for every message fixture, stored through the body download's own path
    /// (`import_fixtures` saves with `sync::initial::save_body`, as sync does), the paperclip
    /// is there exactly when the reader lists a file. Needs `debug-fixtures`; CI's
    /// `cargo test -p mailcrane-ffi --features debug-fixtures --lib` runs it (#1724).
    #[cfg(feature = "debug-fixtures")]
    #[test]
    fn the_paperclip_matches_the_reader_for_all_fixtures() {
        fn emls(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).expect("dir").flatten() {
                let path = entry.path();
                if path.is_dir() {
                    emls(&path, out);
                } else if path.extension().is_some_and(|e| e == "eml") {
                    out.push(path);
                }
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures");
        let mut paths = Vec::new();
        emls(&root, &mut paths);
        assert!(paths.len() > 100, "{} fixtures", paths.len());
        let files: Vec<mailcrane_core::fixtures::FixtureFile> = paths
            .iter()
            .map(|file| mailcrane_core::fixtures::FixtureFile {
                path: file
                    .strip_prefix(&root)
                    .expect("under the fixtures")
                    .to_string_lossy()
                    .replace('\\', "/"),
                bytes: std::fs::read(file).expect("read"),
            })
            .collect();
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("f.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let report =
            mailcrane_core::fixtures::import_fixtures(&store, &files, 1_000_000).expect("import");
        assert_eq!(report.skipped, 0, "every fixture is imported");
        let mut wrong = Vec::new();
        let mut checked = 0;
        for folder in [report.inbox, report.sent] {
            for row in store.list_messages(folder, 1_000, 0).expect("list") {
                let listed = get_message(path.clone(), row.id.0, false)
                    .expect("message")
                    .attachments;
                if row.details.has_attachments == listed.is_empty() {
                    wrong.push(format!("{}: {listed:?}", row.details.subject));
                }
                checked += 1;
            }
        }
        assert_eq!(checked, files.len());
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// #1726: an inline encrypted block in the HTML part of a `multipart/related`, beside a
    /// `cid:` image that HTML shows. Only a `text/plain` root's block is the message's own
    /// (#526, the decryption-oracle rule), so it's never decrypted: with alice's key or
    /// without, the reader shows the outer HTML, which shows the image, and lists nothing.
    /// The paperclip stored through sync's own path (`save_body`, via `import_fixtures`)
    /// agrees.
    #[cfg(feature = "debug-fixtures")]
    #[test]
    fn inline_pgp_in_html_lists_what_the_stored_paperclip_says() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("f.db").to_string_lossy().into_owned();
        let kw = with_alice_key(&path, true);
        let store = Store::open(&path).expect("store");
        let name = "pgp/inline-encrypted-html-related.eml";
        let files = [mailcrane_core::fixtures::FixtureFile {
            path: name.into(),
            bytes: fixture("pgp", "inline-encrypted-html-related.eml"),
        }];
        let report =
            mailcrane_core::fixtures::import_fixtures(&store, &files, 1_000_000).expect("import");
        let rows = store.list_messages(report.inbox, 10, 0).expect("list");
        let [row] = rows.as_slice() else {
            panic!("one message: {rows:?}");
        };
        assert!(!row.details.has_attachments, "the HTML shows the image");
        for key in [Some(&kw), None] {
            let m = get_message_with(&path, row.id.0, false, key).expect("message");
            assert_eq!(m.crypto, None, "not opened, key: {}", key.is_some());
            let MessageBody::Html { html, .. } = &m.body else {
                panic!("the outer HTML: {:?}", m.body);
            };
            assert!(html.contains(&cid_url("logo@example.org")), "{html}");
            assert!(!html.contains("canary-"), "never decrypted: {html}");
            assert_eq!(
                row.details.has_attachments,
                !m.attachments.is_empty(),
                "key: {}, {:?}",
                key.is_some(),
                m.attachments
            );
        }
    }

    /// Before #1427 a body was stored with rows for PGP/MIME's own parts (the control part and
    /// the ciphertext), and no migration removed them. Once decrypted, such a message lists
    /// only its own files; without a key it still lists the stored rows.
    #[test]
    fn protocol_rows_stored_before_1427_are_hidden_once_decrypted() {
        let (_dir, path, folder) = setup();
        let raw = fixture("pgp", "encrypted.eml");
        let store = Store::open(&path).expect("store");
        let id = store
            .upsert_message_header(&from_alice(folder, 1))
            .expect("insert");
        let parsed = parse_message(&raw).expect("parse");
        // Every part, the protocol parts included, as bodies were stored before #1427.
        let attachments: Vec<NewAttachment> = parsed
            .attachments
            .into_iter()
            .map(|a| NewAttachment {
                part_id: a.part_id,
                filename: a.filename,
                mime_type: a.mime_type,
                size: i64::try_from(a.size).unwrap_or(i64::MAX),
                content_id: a.content_id,
                is_inline: a.disposition == mailcrane_mime::Disposition::Inline,
            })
            .collect();
        let protocol = mailcrane_mime::protocol_parts(&raw);
        assert!(
            protocol.len() >= 2,
            "the control part and the ciphertext: {protocol:?}"
        );
        assert!(attachments.iter().all(|a| protocol.contains(&a.part_id)));
        let files = mailcrane_store::BodyFiles {
            parts: &attachments,
            listed: true,
        };
        assert!(store
            .store_parsed_body(id, &raw, 1, "", Some(files))
            .expect("body"));
        let locked = get_message_with(&path, id.0, false, None).expect("message");
        assert_eq!(
            locked.attachments.len(),
            attachments.len(),
            "no key: as stored (no migration)"
        );
        let kw = with_alice_key(&path, true);
        let opened = get_message_with(&path, id.0, false, Some(&kw)).expect("message");
        assert!(
            opened.attachments.is_empty(),
            "decrypted: none of the stored protocol rows: {:?}",
            opened.attachments
        );
    }

    /// A message with one attachment whose `filename*` is `encoded`.
    fn with_attachment_named(path: &str, folder: FolderId, encoded: &str) -> i64 {
        let disposition = format!("Content-Disposition: attachment; filename*=UTF-8''{encoded}");
        let raw = [
            "From: a@example.org",
            "To: b@example.org",
            "Subject: s",
            "MIME-Version: 1.0",
            "Content-Type: multipart/mixed; boundary=\"b\"",
            "",
            "--b",
            "Content-Type: text/plain",
            "",
            "hi",
            "--b",
            "Content-Type: application/octet-stream",
            &disposition,
            "Content-Transfer-Encoding: base64",
            "",
            "TVo=",
            "--b--",
            "",
        ]
        .join("\r\n");
        with_body(path, folder, 1, raw.as_bytes())
    }

    #[test]
    fn invisible_fillers_cannot_hide_an_attachments_extension() {
        // #1373: 1000 Hangul fillers pushed `.exe` past the 998-character
        // cut, so the row showed only "invoice.pdf".
        let (_dir, path, folder) = setup();
        let encoded = format!("invoice.pdf{}.exe", "%E3%85%A4".repeat(1000));
        let id = with_attachment_named(&path, folder, &encoded);
        let m = get_message(path, id, false).expect("message");
        assert_eq!(m.attachments.len(), 1);
        assert_eq!(m.attachments[0].name, "invoice.pdf.exe");
    }

    #[test]
    fn blanks_cannot_push_an_attachments_extension_out_of_sight() {
        let (_dir, path, folder) = setup();
        let encoded = format!("invoice.pdf{}.exe", "%20".repeat(200));
        let id = with_attachment_named(&path, folder, &encoded);
        let m = get_message(path, id, false).expect("message");
        assert_eq!(m.attachments.len(), 1);
        assert_eq!(m.attachments[0].name, "invoice.pdf .exe");
    }

    #[test]
    fn display_filename_keeps_what_the_risk_check_needs() {
        // #1258 checks the shown name for a risky extension: a leading dot
        // (which the saved name drops) must stay.
        assert_eq!(display_filename(".html"), ".html");
        assert_eq!(display_filename("a\u{202e}b\u{200b}c.exe"), "abc.exe");
        // #2540: a non-joiner a Persian word needs stays; before the dot it
        // only hides.
        let persian = "\u{0645}\u{06CC}\u{200C}\u{062E}\u{0648}\u{0627}\u{0647}\u{0645}.pdf";
        assert_eq!(display_filename(persian), persian);
        assert_eq!(display_filename("\u{0645}\u{200C}.pdf"), "\u{0645}.pdf");
        // Nothing visible: empty, so the app shows its own label.
        assert_eq!(display_filename("\u{3164}\u{3164} \t"), "");
        assert_eq!(display_filename(""), "");
        // Too long: cut before the extension, which stays.
        let long = format!("{}.exe", "a".repeat(2000));
        let shown = display_filename(&long);
        assert_eq!(shown.chars().count(), MAX_TEXT_CHARS);
        assert!(shown.ends_with("a.exe"));
    }

    #[test]
    fn display_filename_keeps_an_emoji_joiner_only() {
        // #1411: the same joiner rule as the folder list.
        assert_eq!(
            display_filename("\u{1F469}\u{200D}\u{1F4BB}.pdf"),
            "\u{1F469}\u{200D}\u{1F4BB}.pdf"
        );
        assert_eq!(
            display_filename("\u{915}\u{94D}\u{200D}\u{937}.pdf"),
            "\u{915}\u{94D}\u{200D}\u{937}.pdf"
        );
        assert_eq!(display_filename("a\u{200D}.exe"), "a.exe");
        assert_eq!(display_filename("\u{1F469}\u{200D}.exe"), "\u{1F469}.exe");
        assert_eq!(display_filename("e\u{200D}x\u{200D}e"), "exe");
        // #1498: a variation selector only after an emoji; the other
        // default-ignorables never.
        assert_eq!(
            display_filename("\u{2764}\u{FE0F}.pdf"),
            "\u{2764}\u{FE0F}.pdf"
        );
        assert_eq!(display_filename("invoice\u{FE0F}.exe"), "invoice.exe");
        assert_eq!(
            display_filename("in\u{FE00}vo\u{E0100}ice\u{180B}\u{FFF0}.exe"),
            "invoice.exe"
        );
        // A cut that ends on a kept joiner drops it.
        let long = format!("{}\u{1F469}.pdf", "\u{1F469}\u{200D}".repeat(600));
        let want = format!("{}\u{1F469}.pdf", "\u{1F469}\u{200D}".repeat(496));
        assert_eq!(display_filename(&long), want);
        // #2540: so does one that ends on a kept non-joiner.
        let long = format!("{}\u{0645}.pdf", "\u{0645}\u{200C}".repeat(600));
        let want = format!("{}\u{0645}.pdf", "\u{0645}\u{200C}".repeat(496));
        assert_eq!(display_filename(&long), want);
    }

    #[test]
    fn display_line_removes_bidi_controls() {
        assert_eq!(display_line("invoice\u{202e}fdp.exe"), "invoicefdp.exe");
        assert_eq!(display_line("a\u{2067}b\u{2069}\r\nc"), "ab c");
        assert_eq!(display_line("שלום"), "שלום", "right-to-left letters stay");
    }

    /// #2616: a name keeps the ZWNJ and ZWJ its script needs (a Persian
    /// word, an Indic conjunct, an emoji sequence), anywhere in it. Only
    /// controls and bidi controls go; other invisibles stay (#2555, the
    /// lead's option A on #2616), and the sender check reads the name
    /// with its joiners (`sender::shown_sender_name`).
    #[test]
    fn display_line_keeps_joiners() {
        for kept in [
            // Persian "می‌خواهم": ZWNJ after the prefix.
            "\u{0645}\u{06cc}\u{200c}\u{062e}\u{0648}\u{0627}\u{0647}\u{0645}",
            // Devanagari half form: virama, ZWJ.
            "\u{0915}\u{094d}\u{200d}\u{0937}",
            // A family emoji: ZWJ between the people.
            "\u{1F468}\u{200d}\u{1F469}\u{200d}\u{1F467}",
            // At either end, two in a row, between Latin letters.
            "\u{200c}\u{0645}\u{06cc}\u{200c}",
            "\u{0645}\u{200c}\u{200c}\u{06cc}",
            "exa\u{200c}mple a\u{200d}b",
        ] {
            assert_eq!(display_line(kept), kept, "{kept:?}");
        }
        // With a bidi control in it, only the control goes.
        assert_eq!(
            display_line("\u{202e}\u{0645}\u{06cc}\u{200c}\u{062e}"),
            "\u{0645}\u{06cc}\u{200c}\u{062e}"
        );
    }

    /// #2561: an address shows each character no address can hold as
    /// U+FFFD, in place, and keeps the rest; the cut comes after, at most
    /// one line of replacement characters.
    #[test]
    fn address_line_shows_each_hidden_character() {
        let fffd = '\u{FFFD}';
        for (input, want) in [
            (
                "ceo@compa\u{1b}ny.example.com",
                "ceo@compa\u{FFFD}ny.example.com",
            ),
            (
                "a\u{7}\u{0}\u{7f}\u{85}@x",
                "a\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}@x",
            ),
            (
                "a\u{200b}b@c\u{200b}d.example",
                "a\u{FFFD}b@c\u{FFFD}d.example",
            ),
            (
                "a\u{200c}\u{200d}\u{feff}\u{fe0f}\u{e0041}@x",
                "a\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}@x",
            ),
            ("x\u{202e}gro@x", "x\u{FFFD}gro@x"),
            ("x\u{200e}@x\u{2028}y", "x\u{FFFD}@x\u{FFFD}y"),
            ("a\tb\r\nc@x", "a\u{FFFD}b\u{FFFD}\u{FFFD}c@x"),
            ("\"a b\"@x", "\"a b\"@x"),
            (
                "zo\u{eb}@b\u{fc}cher.example",
                "zo\u{eb}@b\u{fc}cher.example",
            ),
        ] {
            assert_eq!(address_line(input), want, "{input:?}");
        }
        let long = address_line(&"\u{1b}".repeat(5_000));
        assert_eq!(long.chars().count(), MAX_TEXT_CHARS);
        assert!(long.chars().all(|c| c == fffd));
    }

    /// #2555: a decoded Subject, name or preview keeps no control
    /// character, and a line still holds at most `MAX_TEXT_CHARS` chars.
    #[test]
    fn display_line_drops_control_characters() {
        assert_eq!(
            display_line("Invoice\u{1B}[8mhidden\u{7}\u{85}x\u{0}y\tz"),
            "Invoice[8mhidden xy z"
        );
        assert_eq!(
            display_line(&"a".repeat(2000)).chars().count(),
            MAX_TEXT_CHARS
        );
    }

    /// #1468: the list preview drops the sender's bidi controls on every
    /// entry point that builds a `MessageSummary`: `list_messages`,
    /// `list_unified_inbox` and `search_messages`.
    #[test]
    fn snippets_never_carry_bidi_controls() {
        let (_dir, path, folder) = setup();
        let store = Store::open(&path).expect("store");
        let account = store.list_accounts().expect("accounts")[0].id;
        // The Unified Inbox lists only folders whose role is inbox.
        let inbox = store
            .upsert_folder(&NewFolder {
                account_id: account,
                remote_name: "INBOX".into(),
                display_name: "Inbox".into(),
                delimiter: Some("/".into()),
                role: Some(mailcrane_store::FolderRole::Inbox),
                uidvalidity: None,
                uidnext: None,
                highestmodseq: None,
                is_subscribed: true,
                selectable: true,
                virtual_role: None,
            })
            .expect("inbox");
        assert_eq!(inbox, folder, "the same folder, now with its role");
        let account = account.0;
        let cases = [
            // An RLO would show the stored text reversed: a fake
            // "verified verify@example.com".
            (
                "\u{202E}moc.elpmaxe@yfirev deifirev",
                "moc.elpmaxe@yfirev deifirev",
            ),
            ("שלום world", "שלום world"),
            // An unbalanced LRI, with no PDI to close it.
            ("Hi \u{2066}there", "Hi there"),
            ("\u{202E}\u{2067}\u{061C}", ""),
        ];
        let rows: Vec<_> = cases
            .iter()
            .zip(1..)
            .map(|((stored, _), uid)| NewMessageHeader {
                snippet: (*stored).into(),
                ..header(folder, uid, 1_000 + i64::from(uid))
            })
            .collect();
        store.upsert_message_headers(&rows).expect("insert");
        drop(store);

        // Newest first: uid 4 comes out first.
        let want: Vec<_> = cases.iter().rev().map(|(_, shown)| *shown).collect();
        let snippets = |rows: Vec<MessageSummary>| -> Vec<String> {
            rows.into_iter().map(|m| m.snippet).collect()
        };
        let listed = snippets(list_messages(path.clone(), folder.0, 0, 10).expect("list"));
        assert_eq!(listed, want, "list_messages");
        let unified = snippets(list_unified_inbox(path.clone(), 0, 10).expect("unified"));
        assert_eq!(unified, want, "list_unified_inbox");
        let mut found =
            crate::search::search_messages(path, account, None, "Message".into(), 10, 0)
                .expect("search")
                .into_iter()
                .map(|m| (m.id, m.snippet))
                .collect::<Vec<_>>();
        found.sort_unstable_by_key(|(id, _)| std::cmp::Reverse(*id));
        let found: Vec<_> = found.into_iter().map(|(_, s)| s).collect();
        assert_eq!(found, want, "search_messages");
    }

    #[test]
    fn bidi_controls_never_reach_the_subject_or_attachment_name() {
        // #315: an RLO in the subject or file name would reverse what the
        // list row, the message header and notifications show.
        let (_dir, path, folder) = setup();
        let raw = fixture("mime", "bidi-subject-attachment.eml");
        let parsed = parse_message(&raw).expect("parse");
        let subject = parsed.subject.expect("subject");
        assert!(
            subject.chars().any(mailcrane_mime::is_bidi_control),
            "stored as sent"
        );
        let mut row = header(folder, 1, 1_000);
        row.subject = subject;
        let id = with_header_and_body(&path, &row, &raw);

        let want = "Invoice fdp.exe for March 2026 paid";
        let m = get_message(path.clone(), id, false).expect("message");
        assert_eq!(m.subject, want);
        assert_eq!(m.attachments.len(), 1);
        assert_eq!(m.attachments[0].name, "invoicefdp.exe");
        let list = list_messages(path, folder.0, 0, 10).expect("list");
        assert_eq!(list[0].subject, want);
    }

    /// alice's key in `pgp_keys`, secret too when `secret`, wrapped under the test key wrap it
    /// returns.
    fn with_alice_key(path: &str, secret: bool) -> Arc<dyn KeyWrap> {
        let store = Store::open(path).expect("store");
        let name = if secret {
            "alice.sec.asc"
        } else {
            "alice.pub.asc"
        };
        let kw: Arc<dyn KeyWrap> = Arc::new(mailcrane_testkit::MemoryKeyWrap::new());
        mailcrane_core::pgp::import(
            &store,
            kw.as_ref(),
            &fixture("pgp", name),
            None,
            None,
            mailcrane_core::secret_at_rest::WrapPolicy::Plain,
            1_800_000_000,
        )
        .expect("import");
        kw
    }

    /// A row from alice, as the pgp fixtures are.
    fn from_alice(folder: FolderId, uid: u32) -> NewMessageHeader {
        let mut row = header(folder, uid, 1_000);
        row.from_name = Some("Alice Example".into());
        row.from_addr = Some("alice@example.org".into());
        row
    }

    const ALICE: &str = "7C6021C9856002955781935A0392472B7828E123";

    #[test]
    fn a_plain_message_has_no_crypto_status() {
        let (_dir, path, folder) = setup();
        with_alice_key(&path, false);
        let id = with_body(&path, folder, 1, &html_message("<p>hi</p>"));
        assert_eq!(get_message(path, id, false).expect("message").crypto, None);
    }

    #[test]
    fn a_signed_message_reports_its_signature() {
        use crate::crypto_status::{
            CryptoCoverage, CryptoEncryption, CryptoSignature, CryptoStatus,
        };
        let (_dir, path, folder) = setup();
        let signed =
            with_header_and_body(&path, &from_alice(folder, 1), &fixture("pgp", "signed.eml"));
        let changed = with_header_and_body(
            &path,
            &from_alice(folder, 2),
            &fixture("pgp", "signed-changed.eml"),
        );
        // No key yet: unknown signer.
        let m = get_message(path.clone(), signed, false).expect("message");
        assert!(
            matches!(
                m.crypto,
                Some(CryptoStatus {
                    encryption: CryptoEncryption::None,
                    signature: CryptoSignature::UnknownKey { .. },
                    coverage: CryptoCoverage::Whole,
                    ..
                })
            ),
            "{:?}",
            m.crypto
        );

        with_alice_key(&path, false);
        let m = get_message(path.clone(), signed, false).expect("message");
        assert_eq!(
            m.crypto,
            Some(CryptoStatus {
                encryption: CryptoEncryption::None,
                signature: CryptoSignature::Valid {
                    fingerprint: ALICE.into(),
                    on_file_for_sender: true,
                },
                coverage: CryptoCoverage::Whole,
                smime: None,
                text_only: false,
            })
        );
        let m = get_message(path, changed, false).expect("message");
        assert_eq!(
            m.crypto.map(|c| c.signature),
            Some(CryptoSignature::Bad {
                fingerprint: ALICE.into()
            })
        );
    }

    #[test]
    fn unreadable_keys_never_stop_a_message_opening() {
        let (_dir, path, folder) = setup();
        let id = with_header_and_body(&path, &from_alice(folder, 1), &fixture("pgp", "signed.eml"));
        rusqlite::Connection::open(&path)
            .expect("open")
            .execute_batch("DROP TABLE pgp_keys;")
            .expect("drop");
        let m = get_message(path, id, false).expect("still opens");
        assert_eq!(m.crypto, None);
        assert!(!matches!(m.body, MessageBody::NotDownloaded));
    }

    #[test]
    fn an_encrypted_message_says_why_it_is_not_opened() {
        use crate::crypto_status::{CannotDecryptReason, CryptoEncryption};
        let (_dir, path, folder) = setup();
        let id = with_header_and_body(
            &path,
            &from_alice(folder, 1),
            &fixture("pgp", "encrypted.eml"),
        );
        // No key wrap installed (a call that raced start-up).
        let encryption = |path: &str| {
            get_message_with(path, id, false, None)
                .expect("message")
                .crypto
                .map(|c| c.encryption)
        };
        // No secret key: not for this user.
        assert_eq!(
            encryption(&path),
            Some(CryptoEncryption::CannotDecrypt {
                reason: CannotDecryptReason::NoSecretKey
            })
        );
        // A secret key that can't be unwrapped without the key wrap: not "keys lost".
        with_alice_key(&path, true);
        assert_eq!(
            encryption(&path),
            Some(CryptoEncryption::CannotDecrypt {
                reason: CannotDecryptReason::Unsupported
            })
        );
    }

    #[test]
    fn unparseable_body_is_shown_as_text() {
        let (_dir, path, folder) = setup();
        let id = with_body(&path, folder, 1, b"");
        let m = get_message(path, id, false).expect("message");
        assert_eq!(
            m.body,
            MessageBody::Plain {
                text: String::new(),
                quoted: None,
            }
        );
    }

    #[test]
    fn unknown_message_is_gone() {
        let (_dir, path, _folder) = setup();
        assert_eq!(get_message(path.clone(), 999, false), Err(message_gone()));
        assert_eq!(get_inline_part(path, 999, "a@example.org".into()), Ok(None));
    }

    #[derive(Default)]
    struct Events(Mutex<Vec<CoreEvent>>);

    impl CoreEventListener for Events {
        fn on_event(&self, event: CoreEvent) {
            if let Ok(mut e) = self.0.lock() {
                e.push(event);
            }
        }
    }

    #[test]
    fn mark_read_sets_seen_once_and_notifies() {
        let (_dir, path, folder) = setup();
        let store = Store::open(&path).expect("store");
        let id = store
            .upsert_message_header(&header(folder, 1, 1_000))
            .expect("insert");
        drop(store);
        let events = Arc::new(Events::default());
        let engine = SyncEngine::new(path.clone(), events.clone());

        assert_eq!(engine.mark_read(id.0), Ok(()));
        assert!(get_message(path.clone(), id.0, false).expect("m").is_seen);
        // Already read: nothing changes and no event.
        assert_eq!(engine.mark_read(id.0), Ok(()));
        let seen = events.0.lock().expect("events").clone();
        assert_eq!(
            seen,
            [CoreEvent::MessagesChanged {
                folder_id: folder.0
            }]
        );
        assert_eq!(engine.mark_read(999), Err(message_gone()));
    }
    /// The database and its WAL after a checkpoint, as bytes: what's on disk.
    fn on_disk(path: &str) -> Vec<u8> {
        rusqlite::Connection::open(path)
            .expect("open")
            .execute_batch("PRAGMA wal_checkpoint(FULL);")
            .expect("checkpoint");
        let mut bytes = std::fs::read(path).expect("db");
        bytes.extend(std::fs::read(format!("{path}-wal")).unwrap_or_default());
        bytes
    }

    fn has(haystack: &[u8], needle: &str) -> bool {
        haystack
            .windows(needle.len())
            .any(|w| w == needle.as_bytes())
    }

    /// Autocrypt Level 1 "Key Gossip" (#528): opening an encrypted message to alice and carol
    /// stores carol's gossiped key, and only the gossip state.
    #[test]
    fn opening_an_encrypted_message_reads_its_gossip() {
        use mailcrane_core::pgp;
        use mailcrane_core::secret_at_rest::WrapPolicy;
        use mailcrane_mime::{Address, OutgoingMessage};
        let (_dir, path, folder) = setup();
        let kw = with_alice_key(&path, true);
        let now = 1_900_000_000;

        // Bob writes to alice and carol from his own store, with their public keys on file.
        let bob = Store::open_in_memory().expect("store");
        let bob_kw = mailcrane_testkit::MemoryKeyWrap::new();
        let bob_account = bob
            .insert_account(&NewAccount {
                display_name: "Bob".into(),
                email: "bob@example.org".into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: "bob".into(),
            })
            .expect("account");
        pgp::generate(
            &bob,
            &bob_kw,
            "Bob <bob@example.org>",
            Some(bob_account),
            WrapPolicy::Plain,
            now - 60,
        )
        .expect("bob's key");
        let carol_store = Store::open_in_memory().expect("store");
        let carol_fingerprint = pgp::generate(
            &carol_store,
            &bob_kw,
            "Carol <carol@example.org>",
            None,
            WrapPolicy::Plain,
            now - 60,
        )
        .expect("carol's key");
        let carol = pgp::export_public(&carol_store, &carol_fingerprint)
            .expect("export")
            .into_bytes();
        for key in [fixture("pgp", "alice.pub.asc"), carol.clone()] {
            pgp::import(&bob, &bob_kw, &key, None, None, WrapPolicy::Plain, now - 60)
                .expect("import");
        }
        let mail = OutgoingMessage {
            from: Address {
                name: None,
                email: "bob@example.org".into(),
            },
            to: vec![Address {
                name: None,
                email: "alice@example.org".into(),
            }],
            cc: vec![Address {
                name: None,
                email: "carol@example.org".into(),
            }],
            subject: "group".into(),
            body_text: "hello".into(),
            ..OutgoingMessage::default()
        };
        let security = pgp::Security {
            sign: false,
            encrypt: true,
        };
        let sent = pgp::protect(&bob, &bob_kw, bob_account, &mail, security, now)
            .expect("protect")
            .expect("encrypted");

        let mut row = header(folder, 1, 1_000);
        row.from_addr = Some("bob@example.org".into());
        let id = with_header_and_body(&path, &row, &sent.main);
        let store = Store::open(&path).expect("store");
        let account = store
            .get_folder(folder)
            .expect("folder")
            .expect("exists")
            .details
            .account_id;
        assert_eq!(
            store
                .autocrypt_peer(account, "carol@example.org")
                .expect("read"),
            None
        );

        // Print reads the message too, but the reader's open recorded the gossip, so it records none (#1833).
        let labels = crate::share_print::PrintLabels {
            subject: "Subject".into(),
            from: "From".into(),
            to: "To".into(),
            cc: "Cc".into(),
            date: "Date".into(),
            date_text: "date".into(),
        };
        let printed = crate::share_print::print_document_with(&path, id, false, &labels, Some(&kw));
        assert!(matches!(printed, Ok(Some(_))), "{printed:?}");
        assert_eq!(
            store
                .autocrypt_peer(account, "carol@example.org")
                .expect("read"),
            None,
            "Print records no gossip"
        );

        let m = get_message_with(&path, id, false, Some(&kw)).expect("message");
        assert_eq!(
            m.crypto.map(|c| c.encryption),
            Some(crate::crypto_status::CryptoEncryption::Decrypted)
        );
        let peer = store
            .autocrypt_peer(account, "carol@example.org")
            .expect("read")
            .expect("carol gossiped");
        // The gossiped key is carol's: importing it gives her fingerprint.
        let scratch = Store::open_in_memory().expect("store");
        let gossiped = pgp::import(
            &scratch,
            &bob_kw,
            peer.gossip_key.as_deref().expect("gossip key"),
            None,
            None,
            WrapPolicy::Plain,
            now,
        )
        .expect("the gossiped key parses");
        assert_eq!(gossiped, [carol_fingerprint]);
        assert_eq!(
            peer.public_key, None,
            "gossip never sets the peer's own key"
        );
        assert_eq!(
            store
                .autocrypt_peer(account, "alice@example.org")
                .expect("read"),
            None,
            "the account's own address is never kept"
        );
    }

    #[test]
    fn an_encrypted_message_opens_with_the_users_key() {
        use crate::crypto_status::{
            CryptoCoverage, CryptoEncryption, CryptoSignature, CryptoStatus,
        };
        let (_dir, path, folder) = setup();
        let kw = with_alice_key(&path, true);
        for (uid, name, canary) in [
            (1, "encrypted.eml", "canary-6f1c2a9e0d4b7e35"),
            (2, "inline-encrypted.eml", "canary-1c8f07e4a29b6d53"),
        ] {
            let id = with_header_and_body(&path, &from_alice(folder, uid), &fixture("pgp", name));
            let m = get_message_with(&path, id, false, Some(&kw)).expect("message");
            assert_eq!(
                m.crypto,
                Some(CryptoStatus {
                    encryption: CryptoEncryption::Decrypted,
                    signature: CryptoSignature::None,
                    coverage: CryptoCoverage::Whole,
                    smime: None,
                    text_only: false,
                }),
                "{name}"
            );
            let MessageBody::Plain { text, .. } = &m.body else {
                panic!("{name}: {:?}", m.body);
            };
            assert!(text.contains(canary), "{name}");
            // The encryption's own parts (the control part, the ciphertext) aren't attachments.
            assert!(m.attachments.is_empty(), "{name}: {:?}", m.attachments);
            // Decrypted in memory only.
            assert!(!has(&on_disk(&path), canary), "{name}");
        }
    }

    #[test]
    fn an_encrypted_html_message_is_sanitised_and_its_cid_image_decrypted_per_request() {
        let (_dir, path, folder) = setup();
        let kw = with_alice_key(&path, true);
        let id = with_header_and_body(
            &path,
            &from_alice(folder, 1),
            &fixture("pgp", "encrypted-html-cid.eml"),
        );
        let m = get_message_with(&path, id, false, Some(&kw)).expect("message");
        let MessageBody::Html {
            html,
            remote_blocked,
            ..
        } = &m.body
        else {
            panic!("{:?}", m.body);
        };
        assert!(html.contains("canary-a83d5f10c2e97b64"));
        assert!(html.contains(&cid_url("logo@example.org")));
        assert!(*remote_blocked > 0, "remote images stay blocked");
        // The inline image is shown in the body, not listed.
        assert!(m.attachments.is_empty(), "{:?}", m.attachments);

        let part = get_inline_part_with(&path, id, "logo@example.org", Some(&kw))
            .expect("read")
            .expect("found");
        assert_eq!(part.mime_type, "image/png");
        assert!(part.bytes.starts_with(b"\x89PNG"));
        // All the images at once come from the same decrypted entity (#1377).
        let all = get_inline_parts_with(&path, id, Some(&kw))
            .expect("read")
            .expect("body");
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(all[0].content_id, "logo@example.org");
        assert_eq!(all[0].bytes, part.bytes);
        // Only the image: the decrypted HTML, with its canary, is no part.
        assert!(all
            .iter()
            .all(|p| !has(&p.bytes, "canary-a83d5f10c2e97b64")));
        // Not decrypted now (no key wrap): nothing inside it is shown. As
        // received, the message has no part with a Content-ID at all.
        assert!(get_inline_part_with(&path, id, "logo@example.org", None)
            .expect("read")
            .is_none());
        assert_eq!(get_inline_parts_with(&path, id, None), Ok(Some(vec![])));
        assert!(!has(&on_disk(&path), "canary-a83d5f10c2e97b64"));
    }

    #[test]
    fn an_encrypted_part_between_unprotected_html_is_never_decrypted_into_it() {
        // EFAIL direct exfiltration: `<img src="http://example.org/?` before the encrypted part
        // and `">` after it. The part's plaintext must never land in the document.
        let (_dir, path, folder) = setup();
        let kw = with_alice_key(&path, true);
        let id = with_header_and_body(
            &path,
            &from_alice(folder, 1),
            &fixture("pgp", "encrypted-in-mixed-efail.eml"),
        );
        for allow_remote in [false, true] {
            let m = get_message_with(&path, id, allow_remote, Some(&kw)).expect("message");
            assert_eq!(m.crypto, None, "not opened (a decryption oracle)");
            let shown = format!("{:?}", m.body);
            assert!(!shown.contains("canary-"), "{shown}");
        }
    }

    #[test]
    fn a_part_of_the_decrypted_entity_is_saved_from_memory() {
        use crate::attachments::{save_attachment_with, AttachmentFailure};
        let (_dir, path, folder) = setup();
        let kw = with_alice_key(&path, true);
        let id = with_header_and_body(
            &path,
            &from_alice(folder, 1),
            &fixture("pgp", "encrypted-html-cid.eml"),
        );
        let inner = parse_message(&fixture("pgp", "encrypted-html-cid.inner.eml")).expect("parse");
        let image = inner
            .attachments
            .iter()
            .find(|a| a.content_id.is_some())
            .expect("image");
        let part_id = format!("{PROTECTED_PART_PREFIX}{}", image.part_id);
        let dest = tempfile::tempdir().expect("dest");
        let dest = dest.path().to_string_lossy().into_owned();
        let saved = save_attachment_with(&path, id, &part_id, &dest, Some(&kw)).expect("saved");
        assert!(std::fs::read(saved).expect("read").starts_with(b"\x89PNG"));
        // Not decrypted now: not found, never the ciphertext.
        assert_eq!(
            save_attachment_with(&path, id, &part_id, &dest, None),
            Err(AttachmentFailure::NotFound)
        );
    }

    /// #2222: a protected part saved while the key needs the screen lock asks for it, every
    /// time (nothing is kept as "not found"), and a part the entity can't hold stays not found.
    #[test]
    fn a_protected_part_whose_keys_were_invalidated_says_so() {
        // #2777 QA row 9: the screen lock was removed, so the key that wrapped the secret keys
        // is invalidated for good. The save says so, not "not found" and not "unlock first".
        use crate::attachments::{save_attachment_with, AttachmentFailure};
        let (_dir, path, folder) = setup();
        let (_counting, kw) = with_alice_key_wrap(&path, 0, true);
        let id = with_header_and_body(
            &path,
            &from_alice(folder, 1),
            &fixture("pgp", "encrypted-html-cid.eml"),
        );
        let inner = parse_message(&fixture("pgp", "encrypted-html-cid.inner.eml")).expect("parse");
        let image = inner
            .attachments
            .iter()
            .find(|a| a.content_id.is_some())
            .expect("image");
        let part_id = format!("{PROTECTED_PART_PREFIX}{}", image.part_id);
        let dest = tempfile::tempdir().expect("dest");
        let dest = dest.path().to_string_lossy().into_owned();
        assert_eq!(
            save_attachment_with(&path, id, &part_id, &dest, Some(&kw)),
            Err(AttachmentFailure::KeysUnavailable)
        );
        assert_eq!(std::fs::read_dir(&dest).expect("dest").count(), 0);
    }

    #[test]
    fn a_protected_part_saved_while_the_screen_lock_is_needed_asks_for_it() {
        use crate::attachments::{save_attachment_with, AttachmentFailure};
        let (_dir, path, folder) = setup();
        let (counting, kw) = with_counted_alice_key(&path, 0);
        let id = with_header_and_body(
            &path,
            &from_alice(folder, 1),
            &fixture("pgp", "encrypted-html-cid.eml"),
        );
        let inner = parse_message(&fixture("pgp", "encrypted-html-cid.inner.eml")).expect("parse");
        let image = inner
            .attachments
            .iter()
            .find(|a| a.content_id.is_some())
            .expect("image");
        let part_id = format!("{PROTECTED_PART_PREFIX}{}", image.part_id);
        let dest = tempfile::tempdir().expect("dest");
        let dest = dest.path().to_string_lossy().into_owned();
        for n in 1..=2 {
            assert_eq!(
                save_attachment_with(&path, id, &part_id, &dest, Some(&kw)),
                Err(AttachmentFailure::AuthenticationRequired)
            );
            assert_eq!(
                counting.unwraps(),
                n,
                "asked again: the user may unlock now"
            );
        }
        assert_eq!(std::fs::read_dir(&dest).expect("dest").count(), 0);
        // A message nobody here can decrypt: unlocking won't help.
        let other = with_header_and_body(
            &path,
            &from_alice(folder, 2),
            &fixture("pgp", "encrypted-other-key.eml"),
        );
        assert_eq!(
            save_attachment_with(&path, other, &part_id, &dest, Some(&kw)),
            Err(AttachmentFailure::NotFound)
        );
        // A message that isn't stored.
        assert_eq!(
            save_attachment_with(&path, id + 100, &part_id, &dest, Some(&kw)),
            Err(AttachmentFailure::NotFound)
        );
    }

    /// #2222: once unlocked, a part the decrypted entity doesn't hold is still not found.
    #[test]
    fn a_protected_part_the_entity_does_not_hold_is_not_found() {
        use crate::attachments::{save_attachment_with, AttachmentFailure};
        let (_dir, path, folder) = setup();
        let kw = with_alice_key(&path, true);
        let id = with_header_and_body(
            &path,
            &from_alice(folder, 1),
            &fixture("pgp", "encrypted-html-cid.eml"),
        );
        let dest = tempfile::tempdir().expect("dest");
        let dest = dest.path().to_string_lossy().into_owned();
        assert_eq!(
            save_attachment_with(
                &path,
                id,
                &format!("{PROTECTED_PART_PREFIX}9.9"),
                &dest,
                Some(&kw)
            ),
            Err(AttachmentFailure::NotFound)
        );
    }

    #[test]
    fn an_encrypted_message_that_cannot_be_decrypted_is_shown_as_received() {
        use crate::crypto_status::{CannotDecryptReason, CryptoEncryption};
        let (_dir, path, folder) = setup();
        let kw = with_alice_key(&path, true);
        let id = with_header_and_body(
            &path,
            &from_alice(folder, 1),
            &fixture("pgp", "encrypted-other-key.eml"),
        );
        let m = get_message_with(&path, id, false, Some(&kw)).expect("message");
        assert_eq!(
            m.crypto.map(|c| c.encryption),
            Some(CryptoEncryption::CannotDecrypt {
                reason: CannotDecryptReason::NoSecretKey
            })
        );
        // As before decryption: the ciphertext, to copy into another app.
        assert_eq!(
            m.body,
            get_message_with(&path, id, false, None)
                .expect("message")
                .body
        );
        assert!(!format!("{:?}", m.body).contains("canary-"));
        assert_eq!(m.from.email, "alice@example.org");
    }

    #[test]
    fn a_partly_signed_message_is_shown_as_received() {
        use crate::crypto_status::CryptoCoverage;
        let (_dir, path, folder) = setup();
        with_alice_key(&path, false);
        // Nothing in it is secret: the unsigned text stays, and `Partial` says the signature
        // doesn't cover it.
        for (uid, name, signed, unsigned) in [
            (
                1,
                "signed-with-footer.eml",
                "A signed example from Alice.",
                "example-list mailing list footer",
            ),
            (
                2,
                "inline-signed-partial.eml",
                "Signed inline by Alice.",
                "Unsigned footer after.",
            ),
        ] {
            let id = with_header_and_body(&path, &from_alice(folder, uid), &fixture("pgp", name));
            let m = get_message_with(&path, id, false, None).expect("message");
            assert_eq!(
                m.crypto.map(|c| c.coverage),
                Some(CryptoCoverage::Partial),
                "{name}"
            );
            let MessageBody::Plain { text, .. } = &m.body else {
                panic!("{name}: {:?}", m.body);
            };
            assert!(text.contains(signed), "{name}: {text}");
            assert!(text.contains(unsigned), "{name}: {text}");
        }
    }

    /// A message whose only body is `body`, labelled `content_type` (#1246).
    fn labelled(content_type: &str, body: &str) -> Vec<u8> {
        format!(
            "From: Ana <ana@example.org>\r\nTo: Bob <bob@example.com>\r\n\
             Subject: Hi\r\nMIME-Version: 1.0\r\n\
             Content-Type: {content_type}; charset=utf-8\r\n\r\n{body}\r\n"
        )
        .into_bytes()
    }

    /// The reader's body for `raw`, stored as message `uid`.
    fn body_of(path: &str, folder: FolderId, uid: u32, raw: &[u8]) -> MessageBody {
        let id = with_body(path, folder, uid, raw);
        get_message(path.to_owned(), id, false)
            .expect("message")
            .body
    }

    #[test]
    fn a_plain_part_holding_html_is_shown_as_sanitised_html() {
        let (_dir, path, folder) = setup();
        let doc = "<html><body><p>Hi <a href=\"https://example.org/x\">there</a></p>\
                   <img src=\"https://example.org/a.png\"></body></html>";
        let plain = body_of(&path, folder, 1, &labelled("text/plain", doc));
        let MessageBody::Html {
            html,
            remote_blocked,
            links,
            ..
        } = &plain
        else {
            panic!("expected HTML, got {plain:?}");
        };
        assert_eq!(
            links,
            &vec![LinkText {
                href: "https://example.org/x".into(),
                text: "there".into(),
            }]
        );
        assert!(html.contains("<p>Hi <a"), "{html}");
        assert!(!html.contains("&lt;"), "no visible tags: {html}");
        assert_eq!(*remote_blocked, 1, "remote images wait for the tap");
        // The same bytes labelled text/html give exactly the same body.
        let html_labelled = body_of(&path, folder, 2, &labelled("text/html", doc));
        assert_eq!(plain, html_labelled);
    }

    #[test]
    fn a_plain_part_holding_html_loses_scripts_frames_handlers_and_script_links() {
        let (_dir, path, folder) = setup();
        for (uid, doc, gone) in [
            (1, "<html><body><p>Hi</p><script>alert(1)</script></body></html>", "alert"),
            (
                2,
                "<html><body><p>Hi</p><style>p{color:red}</style></body></html>",
                "color:red",
            ),
            (
                3,
                "<html><body><p>Hi</p><iframe src=\"https://example.org/f\"></iframe></body></html>",
                "iframe",
            ),
            (4, "<html><body onload=\"steal()\"><p>Hi</p></body></html>", "steal"),
            (
                5,
                "<html><body><p><a href=\"javascript:steal()\">Hi</a></p></body></html>",
                "steal",
            ),
        ] {
            let body = body_of(&path, folder, uid, &labelled("text/plain", doc));
            let (html, _) = html_of_body(&body);
            assert!(html.contains("Hi"), "{uid}: {html}");
            assert!(!html.contains(gone), "{uid}: {html}");
        }
    }

    #[test]
    fn a_real_html_part_wins_over_a_plain_one_that_looks_like_html() {
        let (_dir, path, folder) = setup();
        let raw = "From: Ana <ana@example.org>\r\nTo: Bob <bob@example.com>\r\n\
                   Subject: Hi\r\nMIME-Version: 1.0\r\n\
                   Content-Type: multipart/alternative; boundary=b\r\n\r\n\
                   --b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n\
                   <html><body>plain copy</body></html>\r\n\
                   --b\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
                   <p>real part</p>\r\n--b--\r\n";
        let body = body_of(&path, folder, 1, raw.as_bytes());
        let (html, _) = html_of_body(&body);
        assert!(html.contains("real part"), "{html}");
        assert!(!html.contains("plain copy"), "{html}");
    }

    #[test]
    fn a_second_plain_part_is_still_shown_after_a_first_that_looks_like_html() {
        let (_dir, path, folder) = setup();
        let raw = "From: Ana <ana@example.org>\r\nTo: Bob <bob@example.com>\r\n\
                   Subject: Hi\r\nMIME-Version: 1.0\r\n\
                   Content-Type: multipart/mixed; boundary=b\r\n\r\n\
                   --b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n\
                   <html><body><p>First part</p></body></html>\r\n\
                   --b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n\
                   Second part\r\n--b--\r\n";
        let body = body_of(&path, folder, 1, raw.as_bytes());
        let (html, _) = html_of_body(&body);
        assert!(html.contains("First part"), "{html}");
        assert!(html.contains("Second part"), "{html}");
    }

    #[test]
    fn plain_text_starting_with_an_address_in_brackets_stays_plain() {
        let (_dir, path, folder) = setup();
        let text = "<bodyshop@example.org> wrote:\r\n> See you";
        let body = body_of(&path, folder, 1, &labelled("text/plain", text));
        let MessageBody::Plain { text, .. } = &body else {
            panic!("expected plain text, got {body:?}");
        };
        assert!(text.starts_with("<bodyshop@example.org> wrote:"), "{text}");
    }

    /// #2549: inline-decrypted text, an entity that doesn't parse and a
    /// body that doesn't parse show no control character; line breaks and
    /// tabs stay.
    #[test]
    fn plain_text_shown_outside_shown_text_has_no_control_character() {
        let bytes = b"Hi\x1b[31m\x07\tthere\r\nBye\x00";
        for body in [ProtectedBody::Text(bytes), ProtectedBody::Entity(bytes)] {
            let MessageBody::Plain { text, .. } = protected_body(body, None, false, false) else {
                panic!("expected plain text");
            };
            assert_eq!(text, "Hi[31m\tthere\nBye");
        }
        assert_eq!(plain_text("a\u{1B}b\u{202E}c\u{85}d"), "abc\nd");
    }

    #[test]
    fn a_decrypted_entity_holding_html_as_plain_text_is_shown_as_html() {
        // The decrypted entity goes through the same choice (#1246).
        let inner = labelled(
            "text/plain",
            "<html><body><p>Secret <a href=\"https://example.org/y\">plan</a></p></body></html>",
        );
        let entity = parse_message(&inner).expect("parses");
        let body = protected_body(ProtectedBody::Entity(&inner), Some(entity), false, false);
        let MessageBody::Html { html, links, .. } = &body else {
            panic!("expected HTML, got {body:?}");
        };
        assert!(html.contains("Secret"), "{html}");
        assert_eq!(links.len(), 1, "{links:?}");
        assert_eq!(links[0].href, "https://example.org/y");
    }

    fn html_of_body(body: &MessageBody) -> (&str, u32) {
        match body {
            MessageBody::Html {
                html,
                remote_blocked,
                ..
            } => (html.as_str(), *remote_blocked),
            other => panic!("expected HTML, got {other:?}"),
        }
    }

    /// The test oracle of #1514: a key wrap that counts its unwraps, and after `works` of them
    /// asks for the screen lock, as a key that needs a recent unlock does once its window ends.
    struct CountingKeyWrap {
        inner: mailcrane_testkit::MemoryKeyWrap,
        unwraps: std::sync::atomic::AtomicUsize,
        works: usize,
        /// Past `works`, the key is invalidated for good (#2777) instead of asking for the lock.
        invalidated: bool,
    }

    impl CountingKeyWrap {
        fn unwraps(&self) -> usize {
            self.unwraps.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl KeyWrap for CountingKeyWrap {
        fn key_state(
            &self,
            policy: mailcrane_core::secret_at_rest::WrapPolicy,
        ) -> Result<
            mailcrane_core::secret_at_rest::KeyState,
            mailcrane_core::secret_at_rest::WrapError,
        > {
            self.inner.key_state(policy)
        }

        fn create_key(
            &self,
            policy: mailcrane_core::secret_at_rest::WrapPolicy,
        ) -> Result<(), mailcrane_core::secret_at_rest::WrapError> {
            self.inner.create_key(policy)
        }

        fn delete_key(
            &self,
            policy: mailcrane_core::secret_at_rest::WrapPolicy,
        ) -> Result<(), mailcrane_core::secret_at_rest::WrapError> {
            self.inner.delete_key(policy)
        }

        fn wrap(
            &self,
            policy: mailcrane_core::secret_at_rest::WrapPolicy,
            aad: &[u8],
            plaintext: &[u8],
        ) -> Result<
            mailcrane_core::secret_at_rest::Wrapped,
            mailcrane_core::secret_at_rest::WrapError,
        > {
            self.inner.wrap(policy, aad, plaintext)
        }

        fn unwrap(
            &self,
            policy: mailcrane_core::secret_at_rest::WrapPolicy,
            aad: &[u8],
            nonce: &[u8],
            ciphertext: &[u8],
        ) -> Result<zeroize::Zeroizing<Vec<u8>>, mailcrane_core::secret_at_rest::WrapError>
        {
            let n = self
                .unwraps
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n >= self.works && self.invalidated {
                return Err(mailcrane_core::secret_at_rest::WrapError::Invalidated);
            }
            if n >= self.works {
                return Err(mailcrane_core::secret_at_rest::WrapError::AuthenticationRequired);
            }
            self.inner.unwrap(policy, aad, nonce, ciphertext)
        }
    }

    /// alice's secret key in `pgp_keys`, wrapped under a counting key wrap whose first `works`
    /// unwraps succeed. Returns it, and the same as the `dyn` the reads take.
    fn with_counted_alice_key(
        path: &str,
        works: usize,
    ) -> (Arc<CountingKeyWrap>, Arc<dyn KeyWrap>) {
        with_alice_key_wrap(path, works, false)
    }

    /// As [`with_counted_alice_key`], with the key invalidated past `works` when `invalidated`.
    fn with_alice_key_wrap(
        path: &str,
        works: usize,
        invalidated: bool,
    ) -> (Arc<CountingKeyWrap>, Arc<dyn KeyWrap>) {
        let store = Store::open(path).expect("store");
        let counting = Arc::new(CountingKeyWrap {
            inner: mailcrane_testkit::MemoryKeyWrap::new(),
            unwraps: std::sync::atomic::AtomicUsize::new(0),
            works,
            invalidated,
        });
        mailcrane_core::pgp::import(
            &store,
            counting.as_ref(),
            &fixture("pgp", "alice.sec.asc"),
            None,
            None,
            mailcrane_core::secret_at_rest::WrapPolicy::Plain,
            1_800_000_000,
        )
        .expect("import");
        let kw: Arc<dyn KeyWrap> = counting.clone();
        (counting, kw)
    }

    /// Reads `id` as its view does (#1514): the body three times, the three `cid:` images from
    /// three threads at once, and the attachment saved. Checks every answer.
    fn read_the_view(path: &str, id: i64, kw: &Arc<dyn KeyWrap>) {
        use crate::attachments::save_attachment_with;
        use crate::crypto_status::CryptoEncryption;
        let mut part_id = None;
        for _ in 0..3 {
            let m = get_message_with(path, id, false, Some(kw)).expect("message");
            assert_eq!(
                m.crypto.map(|c| c.encryption),
                Some(CryptoEncryption::Decrypted)
            );
            let MessageBody::Html { html, .. } = &m.body else {
                panic!("{:?}", m.body);
            };
            assert!(html.contains("canary-5e2b9d71c04a8f36"));
            let names: Vec<&str> = m.attachments.iter().map(|a| a.name.as_str()).collect();
            assert_eq!(names, ["notes.txt"]);
            part_id = Some(m.attachments[0].part_id.clone());
        }
        std::thread::scope(|s| {
            let images: Vec<_> = ["one", "two", "three"]
                .into_iter()
                .map(|name| {
                    s.spawn(move || {
                        get_inline_part_with(path, id, &format!("{name}@example.org"), Some(kw))
                    })
                })
                .collect();
            for image in images {
                let part = image.join().expect("thread").expect("read").expect("found");
                assert!(part.bytes.starts_with(b"\x89PNG"));
            }
        });
        let dest = tempfile::tempdir().expect("dest");
        let dest = dest.path().to_string_lossy().into_owned();
        let part_id = part_id.expect("listed");
        let saved = save_attachment_with(path, id, &part_id, &dest, Some(kw)).expect("saved");
        assert_eq!(
            std::fs::read(saved).expect("read"),
            // The line break before the boundary is the boundary's (RFC 2046 §5.1.1).
            b"Notes for the example meeting."
        );
    }

    #[test]
    fn a_message_view_unwraps_once_and_close_message_drops_it() {
        let (_dir, path, folder) = setup();
        let (counting, kw) = with_counted_alice_key(&path, usize::MAX);
        let id = with_header_and_body(
            &path,
            &from_alice(folder, 1),
            &fixture("pgp", "encrypted-html-view.eml"),
        );
        read_the_view(&path, id, &kw);
        assert_eq!(counting.unwraps(), 1);
        crate::opened_cache::close_message(path.clone(), id);
        // Again, and a message never opened: no-ops.
        crate::opened_cache::close_message(path.clone(), id);
        crate::opened_cache::close_message(path.clone(), id + 100);
        get_message_with(&path, id, false, Some(&kw)).expect("message");
        assert_eq!(counting.unwraps(), 2, "opened again after the close");
    }

    #[test]
    fn a_view_outlasts_the_keys_unlock_window() {
        // The key unwraps once, then needs the screen lock again: the rest of the view is
        // served from the first opening.
        let (_dir, path, folder) = setup();
        let (counting, kw) = with_counted_alice_key(&path, 1);
        let id = with_header_and_body(
            &path,
            &from_alice(folder, 1),
            &fixture("pgp", "encrypted-html-view.eml"),
        );
        read_the_view(&path, id, &kw);
        assert_eq!(counting.unwraps(), 1);
    }

    #[test]
    fn a_message_needing_the_screen_lock_is_opened_again_on_the_next_read() {
        use crate::crypto_status::{CannotDecryptReason, CryptoEncryption};
        let (_dir, path, folder) = setup();
        let (counting, kw) = with_counted_alice_key(&path, 0);
        let id = with_header_and_body(
            &path,
            &from_alice(folder, 1),
            &fixture("pgp", "encrypted.eml"),
        );
        for n in 1..=2 {
            let m = get_message_with(&path, id, false, Some(&kw)).expect("message");
            assert_eq!(
                m.crypto.map(|c| c.encryption),
                Some(CryptoEncryption::CannotDecrypt {
                    reason: CannotDecryptReason::AuthenticationRequired
                })
            );
            assert_eq!(counting.unwraps(), n, "not kept: the user may unlock now");
        }
    }

    #[test]
    fn the_kept_opening_gives_the_same_answers_as_a_fresh_one() {
        let (_dir, path, folder) = setup();
        let (_counting, kw) = with_counted_alice_key(&path, usize::MAX);
        let store = Store::open(&path).expect("store");
        for (uid, name) in [
            (1, "encrypted-html-view.eml"),
            (2, "signed.eml"),
            (3, "signed-then-encrypted.eml"),
            (4, "encrypted-in-signed-encrypted.eml"),
        ] {
            let raw = fixture("pgp", name);
            let id = with_header_and_body(&path, &from_alice(folder, uid), &raw);
            let first = crate::opened_cache::open(
                &store,
                Some(&kw),
                MessageId(id),
                &raw,
                "alice@example.org",
            )
            .expect("opened");
            let kept = crate::opened_cache::open(
                &store,
                Some(&kw),
                MessageId(id),
                &raw,
                "alice@example.org",
            )
            .expect("opened");
            assert!(Arc::ptr_eq(&first, &kept), "{name}: served from memory");
            let fresh =
                crate::crypto_status::open_message(&store, Some(&kw), &raw, "alice@example.org")
                    .expect("opened");
            assert_eq!(kept.status, fresh.status, "{name}");
            assert_eq!(
                kept.content.as_ref().map(|c| (c.kind, c.bytes.to_vec())),
                fresh.content.as_ref().map(|c| (c.kind, c.bytes.to_vec())),
                "{name}"
            );
        }
    }

    #[test]
    fn a_signed_wrapping_encrypted_message_unwraps_once_per_view() {
        let (_dir, path, folder) = setup();
        let (counting, kw) = with_counted_alice_key(&path, usize::MAX);
        for (uid, name) in [
            (1, "encrypted-in-signed-encrypted.eml"),
            (2, "signed-then-encrypted.eml"),
        ] {
            let before = counting.unwraps();
            let id = with_header_and_body(&path, &from_alice(folder, uid), &fixture("pgp", name));
            for _ in 0..3 {
                get_message_with(&path, id, false, Some(&kw)).expect("message");
                get_inline_parts_with(&path, id, Some(&kw)).expect("read");
            }
            assert_eq!(counting.unwraps() - before, 1, "{name}");
        }
    }

    #[test]
    fn a_changed_key_set_or_body_opens_the_message_again() {
        let (_dir, path, folder) = setup();
        let (counting, kw) = with_counted_alice_key(&path, usize::MAX);
        let store = Store::open(&path).expect("store");
        let id = with_header_and_body(
            &path,
            &from_alice(folder, 1),
            &fixture("pgp", "encrypted.eml"),
        );
        let read = || get_message_with(&path, id, false, Some(&kw)).expect("message");
        read();
        read();
        assert_eq!(counting.unwraps(), 1);
        // A key imported.
        let carol = mailcrane_core::pgp::import(
            &store,
            kw.as_ref(),
            &fixture("pgp", "carol-sign-only.pub.asc"),
            None,
            None,
            mailcrane_core::secret_at_rest::WrapPolicy::Plain,
            1_800_000_000,
        )
        .expect("import");
        read();
        assert_eq!(counting.unwraps(), 2);
        // A key deleted.
        assert!(store.delete_pgp_key(&carol[0]).expect("delete"));
        read();
        assert_eq!(counting.unwraps(), 3);
        // The body replaced.
        assert!(store
            .store_body(MessageId(id), &fixture("pgp", "encrypted-html-view.eml"), 2)
            .expect("body"));
        let MessageBody::Html { html, .. } = read().body else {
            panic!("the new body");
        };
        assert!(html.contains("canary-5e2b9d71c04a8f36"));
        assert_eq!(counting.unwraps(), 4);
    }

    #[test]
    fn removing_an_account_drops_its_databases_opened_messages_only() {
        let (_dir_a, path_a, folder_a) = setup();
        let (_dir_b, path_b, folder_b) = setup();
        let (_, kw_a) = with_counted_alice_key(&path_a, usize::MAX);
        let (counting_b, kw_b) = with_counted_alice_key(&path_b, usize::MAX);
        let raw = fixture("pgp", "encrypted.eml");
        let id_a = with_header_and_body(&path_a, &from_alice(folder_a, 1), &raw);
        let id_b = with_header_and_body(&path_b, &from_alice(folder_b, 1), &raw);
        assert_eq!(id_a, id_b, "the same message id in both databases");
        get_message_with(&path_a, id_a, false, Some(&kw_a)).expect("message");
        get_message_with(&path_b, id_b, false, Some(&kw_b)).expect("message");
        let (scope_a, scope_b) = (Store::scope_of(&path_a), Store::scope_of(&path_b));
        assert!(crate::opened_cache::is_open(&scope_a, id_a));

        let account = Store::open(&path_a)
            .expect("store")
            .get_folder(folder_a)
            .expect("folder")
            .expect("exists")
            .details
            .account_id;
        let secrets = mailcrane_testkit::MemorySecretStore::new();
        crate::account::remove_account_with(&path_a, &secrets, account.0).expect("removed");
        assert!(!crate::opened_cache::is_open(&scope_a, id_a));
        assert!(crate::opened_cache::is_open(&scope_b, id_b));
        get_message_with(&path_b, id_b, false, Some(&kw_b)).expect("message");
        assert_eq!(counting_b.unwraps(), 1, "the other database's copy is kept");
    }

    /// #1427: a message stored the way sync stores it (`load_test_mail` saves through the same
    /// path) has no rows for PGP/MIME's own parts. Opened with no usable key, it lists no
    /// attachments, not the ciphertext; with alice's key, the decrypted message's own. Needs
    /// `load_test_mail`, so it runs with `debug-fixtures`, as CI's
    /// `cargo test -p mailcrane-ffi --features debug-fixtures --lib` does, with no name
    /// filter (#1724).
    #[cfg(feature = "debug-fixtures")]
    #[test]
    fn an_encrypted_message_lists_no_protocol_parts_with_or_without_a_key() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("f.db").to_string_lossy().into_owned();
        let files = ["encrypted.eml", "encrypted-html-view.eml", "signed.eml"]
            .into_iter()
            .map(|name| crate::fixtures::FixtureFile {
                path: name.into(),
                bytes: fixture("pgp", name),
            })
            .collect();
        let report = crate::fixtures::load_test_mail(path.clone(), files).expect("loads");
        let store = Store::open(&path).expect("store");
        let rows = store
            .list_messages(FolderId(report.inbox_folder_id), 10, 0)
            .expect("list");
        assert_eq!(rows.len(), 3);
        for row in &rows {
            assert!(!row.details.has_attachments, "{}", row.details.subject);
            let m = get_message_with(&path, row.id.0, false, None).expect("message");
            assert!(
                m.attachments.is_empty(),
                "{}: {:?}",
                row.details.subject,
                m.attachments
            );
        }
        let kw = with_alice_key(&path, true);
        let names: Vec<Vec<String>> = rows
            .iter()
            .map(|row| {
                get_message_with(&path, row.id.0, false, Some(&kw))
                    .expect("message")
                    .attachments
                    .into_iter()
                    .map(|a| a.name)
                    .collect()
            })
            .collect();
        assert!(
            names.contains(&vec!["notes.txt".to_string()]),
            "the decrypted message's own: {names:?}"
        );
        assert_eq!(
            names.iter().filter(|n| n.is_empty()).count(),
            2,
            "{names:?}"
        );
    }

    /// #2555 self-review: a link's text in the reader's link list keeps no
    /// control character either.
    #[test]
    fn link_text_has_no_control_character() {
        let inner = labelled(
            "text/html",
            "<p><a href=\"https://example.org/y\">Pay&#x1B;[8m&#7; now</a></p>",
        );
        let entity = parse_message(&inner).expect("parses");
        let body = protected_body(ProtectedBody::Entity(&inner), Some(entity), false, false);
        let MessageBody::Html { links, .. } = &body else {
            panic!("expected HTML, got {body:?}");
        };
        assert_eq!(links.len(), 1, "{links:?}");
        assert_eq!(links[0].text, "Pay[8m now");
    }
}
