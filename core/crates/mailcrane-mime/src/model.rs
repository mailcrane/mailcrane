//! The types `parse_message` returns. None of them expose `mail-parser`.

/// An email address with an optional display name. Both are decoded
/// (RFC 2047) and free of CR, LF and NUL.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Address {
    /// Display name, if any.
    pub name: Option<String>,
    /// The address, such as `ann@example.org`.
    pub email: String,
}

/// HTML exactly as the sender wrote it. **It has not been sanitised and must
/// never be displayed or run before it goes through the sanitiser.** The
/// type has no `Display` impl and no `Deref` to `str`, so it cannot be
/// passed where sanitised HTML is expected by accident.
#[derive(Clone, PartialEq, Eq)]
pub struct UnsanitisedHtml(String);

impl UnsanitisedHtml {
    pub(crate) fn new(html: String) -> Self {
        Self(html)
    }

    /// The raw, unsanitised HTML. Only the sanitiser should call this.
    pub fn as_unsanitised_str(&self) -> &str {
        &self.0
    }

    /// Takes the raw, unsanitised HTML. Only the sanitiser should call this.
    pub fn into_unsanitised_string(self) -> String {
        self.0
    }
}

impl std::fmt::Debug for UnsanitisedHtml {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print message content (AGENTS.md §4.4).
        write!(f, "UnsanitisedHtml({} bytes)", self.0.len())
    }
}

/// How the sender marked an attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    /// An ordinary attachment.
    Attachment,
    /// Meant to show inside the message, usually referenced by `cid:`.
    Inline,
}

/// One attached or inline file. The bytes are not kept here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentInfo {
    /// Stable id of the part within this message: its position in document
    /// order.
    pub part_id: String,
    /// Decoded file name (RFC 2047 and RFC 2231), if the sender gave one.
    pub filename: Option<String>,
    /// Lower-case `type/subtype`, `application/octet-stream` if missing.
    pub mime_type: String,
    /// Size in bytes after transfer decoding.
    pub size: usize,
    /// The Content-ID without angle brackets, for `cid:` references.
    pub content_id: Option<String>,
    /// Attachment or inline.
    pub disposition: Disposition,
}

/// How urgent the sender marked a message (#264): `X-Priority` (1-2 high,
/// 3 normal, 4-5 low; a de facto header), `Importance` and `Priority`
/// (RFC 2156 §5.3: high/normal/low and urgent/normal/non-urgent).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Priority {
    /// Urgent.
    High,
    /// No priority given, or normal.
    #[default]
    Normal,
    /// Not urgent.
    Low,
}

/// A message in the simple form the rest of the app uses.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedMessage {
    /// Decoded Subject.
    pub subject: Option<String>,
    /// From.
    pub from: Vec<Address>,
    /// Sender.
    pub sender: Vec<Address>,
    /// Reply-To.
    pub reply_to: Vec<Address>,
    /// To.
    pub to: Vec<Address>,
    /// Cc.
    pub cc: Vec<Address>,
    /// Bcc.
    pub bcc: Vec<Address>,
    /// Date as seconds since the Unix epoch (UTC).
    pub date: Option<i64>,
    /// Message-ID without angle brackets.
    pub message_id: Option<String>,
    /// In-Reply-To ids without angle brackets.
    pub in_reply_to: Vec<String>,
    /// References ids without angle brackets.
    pub references: Vec<String>,
    /// Every non-empty List-Unsubscribe line as written (RFC 2369), cleaned
    /// of CR, LF and NUL, in header order (#3160). Each line is a header of
    /// its own and is parsed on its own. The last one is the instance a DKIM
    /// signature covers (RFC 6376 §5.4.2); a relay adds lines above it.
    pub list_unsubscribe: Vec<String>,
    /// List-Unsubscribe-Post as written (RFC 8058), cleaned; several lines
    /// joined with `, ` in header order.
    pub list_unsubscribe_post: Option<String>,
    /// Every `DKIM-Signature` value (RFC 6376 §3.5), cleaned, in header
    /// order (#3185). None is verified here: the provider's
    /// `Authentication-Results` says which domain passed, and
    /// [`crate::auth::dkim_signs`] reads what that domain's signatures cover.
    /// Not capped: dropping one would let a signature added above it stand
    /// in for it.
    pub dkim_signatures: Vec<String>,
    /// The id part of List-Id (RFC 2919), lower-case: `list.example.org`
    /// from `Name <list.example.org>`.
    pub list_id: Option<String>,
    /// The sender's priority, from `X-Priority`, `Importance` or `Priority`
    /// (#264); [`Priority::Normal`] when none says otherwise.
    pub priority: Priority,
    /// Where the sender asks for a read receipt to go (#264):
    /// `Disposition-Notification-To` (RFC 8098 §2.1). Empty unless the
    /// message holds exactly one such field and every address in it is valid;
    /// it may still name more than one address, which the app doesn't answer.
    pub disposition_notification_to: Vec<Address>,
    /// The address in the first `Return-Path` (RFC 5322 §3.6.7), the
    /// envelope sender the receiving server recorded; `None` when there is
    /// none, or it is `<>` (RFC 5321 §4.5.5) or isn't one address. A read
    /// receipt goes only to this address (RFC 8098 §2.1).
    pub return_path: Option<String>,
    /// The Received and Authentication-Results headers, cleaned, in their
    /// original order, topmost first (at most [`crate::limits::MAX_TRACE_HEADERS`]).
    /// Their order decides which results can be trusted: see
    /// [`crate::auth::trusted_results`].
    pub trace: Vec<crate::auth::TraceHeader>,
    /// The plain-text body, or text derived from the HTML if there is only
    /// HTML.
    pub text_plain: Option<String>,
    /// The HTML body, raw and unsanitised. `None` if the message has no
    /// HTML part.
    pub text_html: Option<UnsanitisedHtml>,
    /// Attached and inline files.
    pub attachments: Vec<AttachmentInfo>,
    /// First ~200 characters of the body text, whitespace collapsed: the
    /// HTML part's, as the reader shows that part, or the plain part's if
    /// there is no HTML part or it holds no text (#1277). Hidden HTML text,
    /// such as a preheader, is included.
    pub snippet: String,
    /// The calendar invite the message carries, if any (#263).
    pub invite: Option<crate::calendar::Invite>,
    /// The part id of the part [`Self::invite`] was read from, one of
    /// [`Self::attachments`] (#2043). `None` when there's no invite.
    pub invite_part: Option<String>,
}

impl ParsedMessage {
    /// The HTML to show: the HTML part, or, when there is none, the plain
    /// part if it holds an HTML document ([`crate::looks_like_html`],
    /// #1246). Like any HTML, it must go through the sanitiser. A sender who
    /// labels an HTML document `text/plain` gets what a `text/html` label
    /// would give, nothing more. `None` when the body is plain text.
    ///
    /// The only sanctioned way to read "the HTML to show": `text_plain`
    /// itself stays what the sender wrote (a draft reopens as written).
    #[must_use]
    pub fn html_or_plain_html(&self) -> Option<UnsanitisedHtml> {
        match (&self.text_html, &self.text_plain) {
            (Some(html), _) => Some(html.clone()),
            (None, Some(plain)) if crate::looks_like_html(plain) => {
                Some(UnsanitisedHtml::new(plain.clone()))
            }
            _ => None,
        }
    }

    /// The text to quote or index: `text_plain`, except that a plain part
    /// holding an HTML document, with no HTML part beside it, gives its
    /// visible text, one line per block (#1246).
    ///
    /// The only sanctioned way to read "the text to quote or index".
    #[must_use]
    pub fn readable_text(&self) -> Option<String> {
        match (&self.text_html, &self.text_plain) {
            (None, Some(plain)) if crate::looks_like_html(plain) => {
                Some(crate::snippet::html_to_lines(plain))
            }
            (_, plain) => plain.clone(),
        }
    }

    /// The text the reader shows, to share it (#1407): the HTML to show
    /// ([`Self::html_or_plain_html`]) sanitised with remote content off,
    /// one line per block, since the reader shows the HTML part whenever
    /// there is one: a `text/plain` alternative that says something else,
    /// such as an unfilled `{{MailBody}}` placeholder, isn't what the user
    /// read (#1277). An HTML part with no text (one image, perhaps with
    /// padding) gives [`Self::readable_text`] instead. Links keep their text,
    /// not their address. Control characters but line breaks and tabs, raw
    /// or spelled as entities, are left out ([`crate::shown_chars`], #2539).
    #[must_use]
    pub fn shown_text(&self) -> Option<String> {
        self.html_or_plain_html()
            .map(|html| crate::html_signature_text(html.as_unsanitised_str()))
            // As the snippet decides it (#1277): preheader padding alone isn't text.
            .filter(|text| !crate::snippet::snippet(text).is_empty())
            .or_else(|| self.readable_text())
            .map(|text| crate::shown_chars(&text))
    }
}
