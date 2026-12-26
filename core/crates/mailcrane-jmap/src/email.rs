//! Emails (RFC 8621 §4): listing a mailbox newest first, reading the list
//! properties, following changes, and downloading the raw message.

use crate::http::{send, sends_blob_credentials, Auth, ClientConfig, JmapConn};
use crate::request::{call, call_on, take, MethodCall};
use crate::session::Session;
use crate::JmapError;
use hyper::Method;
use serde_json::{json, Value};
use std::collections::HashSet;

/// Most ids asked for in one `Email/query` page or `Email/get`.
pub const MAX_PAGE: u32 = 500;

/// An address in an email header (RFC 8621 §4.1.2.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JmapAddress {
    pub name: Option<String>,
    pub email: String,
}

/// The properties the message list needs (RFC 8621 §4.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JmapEmail {
    pub id: String,
    pub blob_id: String,
    pub thread_id: String,
    pub mailbox_ids: Vec<String>,
    /// Keywords such as `$seen`, `$flagged`, `$draft` (RFC 8621 §4.1.1).
    pub keywords: Vec<String>,
    pub size: u64,
    /// `receivedAt`, unix seconds.
    pub received_at: i64,
    /// `sentAt` (the Date header), unix seconds, if given and valid.
    pub sent_at: Option<i64>,
    /// Message-ID without angle brackets.
    pub message_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub from: Vec<JmapAddress>,
    pub to: Vec<JmapAddress>,
    pub cc: Vec<JmapAddress>,
    pub subject: String,
    pub has_attachment: bool,
    /// The file names in `attachments` (RFC 8621 §4.1.4) whose disposition
    /// isn't `inline`, for search before the body is downloaded (#1441).
    /// At most [`MAX_ATTACHMENT_NAMES`], each at most 1,024 characters.
    pub attachment_names: Vec<String>,
    pub preview: String,
    /// The `X-Priority`, `Importance` and `Priority` header values as text
    /// (`header:…:asText`, RFC 8621 §4.1.2.3), for the sender's priority (#264).
    pub priority_headers: [Option<String>; 3],
}

impl JmapEmail {
    pub fn is_seen(&self) -> bool {
        self.keywords
            .iter()
            .any(|k| k.eq_ignore_ascii_case("$seen"))
    }
    pub fn is_flagged(&self) -> bool {
        self.keywords
            .iter()
            .any(|k| k.eq_ignore_ascii_case("$flagged"))
    }
}

/// One page of `Email/query`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailPage {
    pub ids: Vec<String>,
    /// For `Email/queryChanges` later; servers may not provide it.
    pub query_state: String,
    pub position: u64,
    /// The mailbox's total, if the server calculated it.
    pub total: Option<u64>,
    /// The most ids the page could hold: the limit asked for, at most
    /// [`MAX_PAGE`], or the lower one the server says it used (RFC 8620
    /// §5.5). A page with fewer reached the end of the list.
    pub limit: u64,
}

/// What changed since a state (RFC 8620 §5.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailChanges {
    pub old_state: String,
    pub new_state: String,
    pub has_more_changes: bool,
    pub created: Vec<String>,
    pub updated: Vec<String>,
    pub destroyed: Vec<String>,
}

const LIST_PROPERTIES: &[&str] = &[
    "id",
    "blobId",
    "threadId",
    "mailboxIds",
    "keywords",
    "size",
    "receivedAt",
    "sentAt",
    "messageId",
    "inReplyTo",
    "references",
    "from",
    "to",
    "cc",
    "subject",
    "hasAttachment",
    // The file names, for search before the body is downloaded (#1441).
    "attachments",
    "preview",
    // The sender's priority (#264), parsed by the core from these.
    "header:X-Priority:asText",
    "header:Importance:asText",
    "header:Priority:asText",
];

/// Most attachment names kept per email (#1441).
pub const MAX_ATTACHMENT_NAMES: usize = 100;

/// The `EmailBodyPart` properties asked for with `attachments`: only what
/// [`attachment_names`] reads (RFC 8621 §4.1.4; `bodyProperties`, §4.2).
const ATTACHMENT_PROPERTIES: &[&str] = &["name", "disposition", "type"];

/// Longest attachment name kept, in characters (#1441). A longer one is
/// left out, not cut, as IMAP sync leaves out one over 1,024 bytes.
const MAX_ATTACHMENT_NAME_CHARS: usize = 1024;

/// Whether `part` (an `EmailBodyPart` of `attachments`) is shown in place
/// rather than filed: its disposition is `inline`, or it has none and is an
/// image, audio or video (shown in the body). The full parse files those
/// parts as inline too. A `cid` alone doesn't make a part inline: the full
/// parse (mail-parser 1.0.2) shows a part with no disposition in place only
/// inside `multipart/related`, so a pdf with a Content-ID in a `mixed` is
/// filed. `attachments` doesn't say which multipart a part sits in, so a
/// non-media part inside a `related` with no disposition is counted as
/// filed here, where the full parse shows it in place; that is rare.
fn shown_in_place(part: &Value) -> bool {
    match part.get("disposition").and_then(Value::as_str) {
        Some(d) => d.eq_ignore_ascii_case("inline"),
        None => part
            .get("type")
            .and_then(Value::as_str)
            .and_then(|t| t.split('/').next())
            .is_some_and(|t| {
                ["image", "audio", "video"]
                    .iter()
                    .any(|m| t.eq_ignore_ascii_case(m))
            }),
    }
}

/// Whether `part` (an `EmailBodyPart`) has the media type `want`.
fn has_type(part: &Value, want: &str) -> bool {
    part.get("type")
        .and_then(Value::as_str)
        .is_some_and(|t| t.trim().eq_ignore_ascii_case(want))
}

/// The names of an email's `attachments` (RFC 8621 §4.1.4) that have one,
/// aren't [shown in place](shown_in_place) and aren't over
/// [`MAX_ATTACHMENT_NAME_CHARS`], in the server's order: the parts the
/// full parse files as named attachments (#1441), less the
/// [protocol parts](without_protocol_parts).
fn attachment_names(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|parts| {
            without_protocol_parts(parts)
                .filter(|p| !shown_in_place(p))
                .filter_map(|p| p.get("name").and_then(Value::as_str))
                .filter(|n| n.chars().nth(MAX_ATTACHMENT_NAME_CHARS).is_none())
                .map(|n| clean(n, MAX_ATTACHMENT_NAME_CHARS))
                .filter(|n| !n.trim().is_empty())
                .take(MAX_ATTACHMENT_NAMES)
                .collect()
        })
        .unwrap_or_default()
}

/// The signature part types the full parse leaves out (#1427, #667): PGP/MIME's
/// (RFC 3156 §5) and S/MIME's `smime.p7s` (RFC 8551 §3.5.3, and the `x-` form).
const SIGNATURE_TYPES: [&str; 3] = [
    "application/pgp-signature",
    "application/pkcs7-signature",
    "application/x-pkcs7-signature",
];

/// `attachments` less the protocol parts the full parse leaves out (#1427):
/// a signature part ([`SIGNATURE_TYPES`]), and an
/// `application/pgp-encrypted` control part with the encrypted part after
/// it (RFC 3156 §4). `attachments` doesn't say which multipart a part sits
/// in, so this goes by type and order, not by the `multipart/signed` or
/// `encrypted` parent.
fn without_protocol_parts(parts: &[Value]) -> impl Iterator<Item = &Value> {
    let mut after_control = false;
    parts.iter().filter(move |p| {
        let control = has_type(p, "application/pgp-encrypted");
        let encrypted = std::mem::replace(&mut after_control, control);
        !(control || encrypted || SIGNATURE_TYPES.iter().any(|t| has_type(p, t)))
    })
}

/// The server's `hasAttachment`, unless `attachments` holds only protocol
/// parts: the reader never lists those, so the paperclip would go once the
/// body is downloaded (#667 review).
fn has_attachment(email: &Value) -> bool {
    let flag = email
        .get("hasAttachment")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    match email.get("attachments").and_then(Value::as_array) {
        Some(parts) if !parts.is_empty() => flag && without_protocol_parts(parts).next().is_some(),
        _ => flag,
    }
}

fn clean(text: &str, max: usize) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(max)
        .collect()
}

fn strings(v: Option<&Value>, max: usize) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .take(max)
                .map(|s| clean(s.trim_start_matches('<').trim_end_matches('>'), 998))
                .collect()
        })
        .unwrap_or_default()
}

fn addresses(v: Option<&Value>) -> Vec<JmapAddress> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .take(500)
                .filter_map(|x| {
                    Some(JmapAddress {
                        name: x
                            .get("name")
                            .and_then(Value::as_str)
                            .map(|n| clean(n, 998))
                            .filter(|n| !n.trim().is_empty()),
                        email: clean(x.get("email")?.as_str()?, 998),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn object_keys(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_object)
        .map(|o| {
            o.iter()
                .filter(|(_, on)| on.as_bool() == Some(true))
                .map(|(k, _)| k.clone())
                .take(500)
                .collect()
        })
        .unwrap_or_default()
}

/// An RFC 3339 `UTCDate`/`Date` (RFC 8620 §1.4) as unix seconds.
pub fn parse_date(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't') {
        return None;
    }
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, se) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 60 {
        return None;
    }
    // Fraction, then the zone: Z or ±hh:mm.
    let mut rest = &s[19..];
    if let Some(r) = rest.strip_prefix('.') {
        rest = r.trim_start_matches(|c: char| c.is_ascii_digit());
    }
    let offset = match rest.as_bytes().first()? {
        b'Z' | b'z' if rest.len() == 1 => 0,
        sign @ (b'+' | b'-') if rest.len() == 6 => {
            let oh: i64 = rest.get(1..3)?.parse().ok()?;
            let om: i64 = rest.get(4..6)?.parse().ok()?;
            let o = oh * 3600 + om * 60;
            if *sign == b'+' {
                o
            } else {
                -o
            }
        }
        _ => return None,
    };
    // Days from civil (Howard Hinnant, public domain).
    let yy = if mo <= 2 { y - 1 } else { y };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + h * 3600 + mi * 60 + se - offset)
}

/// Parses an `Email/get` response's list. Entries without an id are
/// skipped.
pub fn parse_emails(args: &Value) -> Result<Vec<JmapEmail>, JmapError> {
    let list = args
        .get("list")
        .and_then(Value::as_array)
        .ok_or(JmapError::Malformed)?;
    if list.len() > MAX_PAGE as usize {
        return Err(JmapError::TooLarge);
    }
    Ok(list
        .iter()
        .filter_map(|e| {
            let text = |k: &str| e.get(k).and_then(Value::as_str);
            Some(JmapEmail {
                id: text("id")?.to_owned(),
                blob_id: text("blobId").unwrap_or_default().to_owned(),
                thread_id: text("threadId").unwrap_or_default().to_owned(),
                mailbox_ids: object_keys(e.get("mailboxIds")),
                keywords: object_keys(e.get("keywords")),
                size: e.get("size").and_then(Value::as_u64).unwrap_or(0),
                received_at: text("receivedAt").and_then(parse_date).unwrap_or(0),
                sent_at: text("sentAt").and_then(parse_date),
                message_id: strings(e.get("messageId"), 1).into_iter().next(),
                in_reply_to: strings(e.get("inReplyTo"), 1).into_iter().next(),
                references: strings(e.get("references"), 100),
                from: addresses(e.get("from")),
                to: addresses(e.get("to")),
                cc: addresses(e.get("cc")),
                subject: clean(text("subject").unwrap_or_default(), 998),
                has_attachment: has_attachment(e),
                attachment_names: attachment_names(e.get("attachments")),
                preview: clean(text("preview").unwrap_or_default(), 256),
                priority_headers: [
                    text("header:X-Priority:asText").map(|v| clean(v, 64)),
                    text("header:Importance:asText").map(|v| clean(v, 64)),
                    text("header:Priority:asText").map(|v| clean(v, 64)),
                ],
            })
        })
        .collect())
}

/// A page of a mailbox's emails, newest first by `receivedAt` (RFC 8621
/// §4.4, §4.4.2).
pub async fn query_mailbox(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    mailbox_id: &str,
    position: u64,
    limit: u32,
) -> Result<EmailPage, JmapError> {
    query_mailbox_from(
        session,
        auth,
        config,
        mailbox_id,
        Start::Position(position),
        limit,
    )
    .await
}

/// Where [`query_mailbox_from`]'s page starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start<'a> {
    /// At this index of the sorted list (RFC 8620 §5.5 `position`).
    Position(u64),
    /// Right after this email (§5.5 `anchor` with `anchorOffset` 1), wherever
    /// the server sorts it now (#2548). One no longer in the mailbox fails
    /// with the `anchorNotFound` method error.
    After(&'a str),
    /// At the newest email received at or before this time, in unix seconds
    /// (RFC 8621 §4.4.1 `before`, one second later), for going on when the
    /// anchor left (#2548).
    AtOrBefore(i64),
}

/// [`query_mailbox`], from `start`.
pub async fn query_mailbox_from(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    mailbox_id: &str,
    start: Start<'_>,
    limit: u32,
) -> Result<EmailPage, JmapError> {
    let mut args = json!({
        "accountId": session.mail_account_id,
        "filter": {"inMailbox": mailbox_id},
        "sort": [{"property": "receivedAt", "isAscending": false}],
        "limit": limit.min(MAX_PAGE),
        "calculateTotal": true,
    });
    let position = match start {
        Start::Position(position) => {
            args["position"] = json!(position);
            position
        }
        // With an anchor, `position` is ignored (§5.5).
        Start::After(anchor) => {
            args["anchor"] = json!(anchor);
            args["anchorOffset"] = json!(1);
            0
        }
        // One condition with both properties holds both (RFC 8621 §4.4.1).
        Start::AtOrBefore(secs) => {
            args["filter"]["before"] = json!(crate::push::utc_date(secs.saturating_add(1)));
            0
        }
    };
    let asked = u64::from(limit.min(MAX_PAGE));
    let calls = [MethodCall {
        name: "Email/query".into(),
        args,
        id: "q0".into(),
    }];
    let args = take(call(session, auth, config, &calls).await?, "q0")?;
    let ids = args
        .get("ids")
        .and_then(Value::as_array)
        .ok_or(JmapError::Malformed)?;
    if ids.len() > MAX_PAGE as usize {
        return Err(JmapError::TooLarge);
    }
    Ok(EmailPage {
        ids: ids
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        query_state: args
            .get("queryState")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        position: args
            .get("position")
            .and_then(Value::as_u64)
            .unwrap_or(position),
        total: args.get("total").and_then(Value::as_u64),
        limit: args
            .get("limit")
            .and_then(Value::as_u64)
            .map_or(asked, |used| used.min(asked)),
    })
}

/// The ids of the account's emails whose `Message-ID` header holds
/// `message_id` (without angle brackets), at most [`MAX_PAGE`] (RFC 8621
/// §4.4.1, the `header` filter condition), for following a moved message
/// (#979). The value is sent as JSON, so it can't change the request.
pub async fn query_by_message_id(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    message_id: &str,
) -> Result<Vec<String>, JmapError> {
    let calls = [MethodCall {
        name: "Email/query".into(),
        args: json!({
            "accountId": session.mail_account_id,
            "filter": {"header": ["Message-ID", format!("<{message_id}>")]},
            "limit": MAX_PAGE,
        }),
        id: "q0".into(),
    }];
    let args = take(call(session, auth, config, &calls).await?, "q0")?;
    let ids = args
        .get("ids")
        .and_then(Value::as_array)
        .ok_or(JmapError::Malformed)?;
    if ids.len() > MAX_PAGE as usize {
        return Err(JmapError::TooLarge);
    }
    Ok(ids
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect())
}

/// Text conditions (`from`, `to` and `subject` values, then words, in that
/// order) a server search sends at most (#1572). Ones past it aren't sent,
/// so the server may match more than the query asks for; the header ones
/// come first, as a long pasted phrase would otherwise push them out.
pub const MAX_SEARCH_TERMS: usize = 20;

/// Characters of one search value sent at most (#1572).
pub const MAX_SEARCH_TERM_CHARS: usize = 256;

/// What a server search asks for (#1572), as `Email/query` filter conditions
/// (RFC 8621 §4.4.1). Each value is sent as a JSON string, never spliced
/// into the request's text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JmapSearch {
    /// Each one a `text` condition: anywhere in the headers or body.
    pub words: Vec<String>,
    pub from: Vec<String>,
    /// Each one matched against To or Cc.
    pub to: Vec<String>,
    pub subject: Vec<String>,
    /// Only emails without the `$seen` keyword.
    pub unread: bool,
    /// Only emails with the `$flagged` keyword.
    pub flagged: bool,
    /// Keywords each email must have, such as a colour label's.
    pub keywords: Vec<String>,
    /// Only emails with an attachment (`hasAttachment`). It narrows what
    /// the other conditions ask: alone it asks nothing.
    pub has_attachment: bool,
}

impl JmapSearch {
    /// Whether it asks for nothing: no condition but the mailbox and the
    /// one that only narrows (`has_attachment`).
    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
            && self.from.is_empty()
            && self.to.is_empty()
            && self.subject.is_empty()
            && !self.unread
            && !self.flagged
            && self.keywords.is_empty()
    }
}

/// The `Email/query` filter for `search` in `mailbox_id`: a `FilterOperator`
/// `AND` of one `FilterCondition` per value (RFC 8621 §4.4.1; RFC 8620
/// §5.5), at most [`MAX_SEARCH_TERMS`] text ones, each cut to
/// [`MAX_SEARCH_TERM_CHARS`].
fn search_filter(mailbox_id: &str, search: &JmapSearch) -> Value {
    let cut = |v: &String| v.chars().take(MAX_SEARCH_TERM_CHARS).collect::<String>();
    let mut conditions = vec![json!({"inMailbox": mailbox_id})];
    let text = search
        .from
        .iter()
        .map(|v| ("from", v))
        .chain(search.to.iter().map(|v| ("to", v)))
        .chain(search.subject.iter().map(|v| ("subject", v)))
        .chain(search.words.iter().map(|v| ("text", v)))
        .filter(|(_, v)| !v.is_empty())
        .take(MAX_SEARCH_TERMS);
    for (name, value) in text {
        let value = Value::String(cut(value));
        conditions.push(if name == "to" {
            // A `to:` value matches To or Cc, as the local search does; the
            // `to` condition alone is the To header only (RFC 8621 §4.4.1).
            json!({"operator": "OR", "conditions": [{"to": value}, {"cc": value}]})
        } else {
            let mut condition = serde_json::Map::new();
            condition.insert(name.to_owned(), value);
            Value::Object(condition)
        });
    }
    if search.unread {
        conditions.push(json!({"notKeyword": "$seen"}));
    }
    if search.flagged {
        conditions.push(json!({"hasKeyword": "$flagged"}));
    }
    for keyword in &search.keywords {
        conditions.push(json!({"hasKeyword": keyword}));
    }
    if search.has_attachment {
        conditions.push(json!({"hasAttachment": true}));
    }
    json!({"operator": "AND", "conditions": conditions})
}

/// The ids of `mailbox_id`'s emails matching `search`, newest first by
/// `receivedAt` (RFC 8621 §4.4.1, §4.4.2), from `position`, at most `limit`
/// (and [`MAX_PAGE`]) of them (#1572). No total is asked for.
pub async fn query_search(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    mailbox_id: &str,
    search: &JmapSearch,
    position: u64,
    limit: u32,
) -> Result<Vec<String>, JmapError> {
    let calls = [MethodCall {
        name: "Email/query".into(),
        args: json!({
            "accountId": session.mail_account_id,
            "filter": search_filter(mailbox_id, search),
            "sort": [{"property": "receivedAt", "isAscending": false}],
            "position": position,
            "limit": limit.min(MAX_PAGE),
            "calculateTotal": false,
        }),
        id: "q0".into(),
    }];
    let args = take(call(session, auth, config, &calls).await?, "q0")?;
    let ids = args
        .get("ids")
        .and_then(Value::as_array)
        .ok_or(JmapError::Malformed)?;
    if ids.len() > MAX_PAGE as usize {
        return Err(JmapError::TooLarge);
    }
    Ok(ids
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect())
}

/// The account's email state now, from an `Email/get` for no ids (RFC 8620
/// §5.1: `state` is always returned). Taken before an `Email/query`, it's a
/// point `Email/changes` can start from that misses nothing the query
/// doesn't see (#1325).
pub async fn email_state(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
) -> Result<String, JmapError> {
    state_of_get(session, auth, config, &[]).await
}

/// The account's email state now, from an `Email/get` of one email, `id`,
/// for its id alone (RFC 8620 §5.1: `state` is always returned, also when
/// `id` is `notFound`). For a server that refuses [`email_state`]'s call
/// for no ids, or leaves its state out (#1909). Empty if the answer has no
/// `state`.
pub async fn email_state_of(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    id: &str,
) -> Result<String, JmapError> {
    state_of_get(session, auth, config, &[id]).await
}

/// The `state` of an `Email/get` of `ids`, for their id alone; empty if the
/// answer has none.
async fn state_of_get(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    ids: &[&str],
) -> Result<String, JmapError> {
    let calls = [MethodCall {
        name: "Email/get".into(),
        args: json!({
            "accountId": session.mail_account_id,
            "ids": ids,
            "properties": ["id"],
        }),
        id: "s0".into(),
    }];
    let args = take(call(session, auth, config, &calls).await?, "s0")?;
    Ok(args
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned())
}

/// The list properties of these emails (RFC 8621 §4.2), and the email state.
pub async fn get_emails(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    ids: &[String],
) -> Result<(String, Vec<JmapEmail>), JmapError> {
    get_emails_and_not_found(session, auth, config, ids)
        .await
        .map(|(state, emails, _)| (state, emails))
}

/// [`get_emails`], with the ids the server says it doesn't have (`notFound`,
/// RFC 8620 §5.1) (#2524 review). Only ids that were asked for are kept, at
/// most as many as were asked for. An id the server leaves out of both
/// `list` and `notFound` is in neither: nothing is known about it. `None`
/// when the answer has no `notFound` array at all, as a server that also
/// leaves out `state` might send: then it says nothing either way.
pub async fn get_emails_and_not_found(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    ids: &[String],
) -> Result<(String, Vec<JmapEmail>, Option<Vec<String>>), JmapError> {
    if ids.is_empty() {
        return Ok((String::new(), Vec::new(), Some(Vec::new())));
    }
    if ids.len() > MAX_PAGE as usize {
        return Err(JmapError::TooLarge);
    }
    let calls = [MethodCall {
        name: "Email/get".into(),
        args: json!({
            "accountId": session.mail_account_id,
            "ids": ids,
            "properties": LIST_PROPERTIES,
            "bodyProperties": ATTACHMENT_PROPERTIES,
        }),
        id: "g0".into(),
    }];
    let args = take(call(session, auth, config, &calls).await?, "g0")?;
    let state = args
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let emails = parse_emails(&args)?;
    Ok((state, emails, not_found(&args, ids)))
}

/// The ids of a `/get` answer's `notFound` (RFC 8620 §5.1) that were asked
/// for, each once; `None` when there is no `notFound` array.
fn not_found(args: &Value, asked: &[String]) -> Option<Vec<String>> {
    let listed = args.get("notFound").and_then(Value::as_array)?;
    let mut out: Vec<String> = Vec::new();
    for id in listed.iter().filter_map(Value::as_str) {
        if out.len() >= asked.len() {
            break;
        }
        if asked.iter().any(|a| a == id) && !out.iter().any(|o| o == id) {
            out.push(id.to_owned());
        }
    }
    Some(out)
}

/// Most bytes of one text value asked for by [`get_text_bodies`] (#2052):
/// `maxBodyValueBytes` (RFC 8621 §4.2), the same cap as an IMAP text part's.
pub const TEXT_VALUE_MAX_BYTES: usize = 262_144;

/// Most emails one `Email/get` of [`get_text_bodies`] should ask for
/// (#1519), so that a full honest answer fits
/// [`crate::MAX_CALL_RESPONSE_BYTES`] (4 MiB). Each text value is at most
/// [`TEXT_VALUE_MAX_BYTES`] (256 KiB) of text as asked (`maxBodyValueBytes`,
/// RFC 8621 §4.2), and JSON escaping makes it longer on the wire. A server
/// need escape only quotes, backslashes and control characters (RFC 8259
/// §7), which ordinary text has few of (a line break doubles, `\r\n` sent as
/// 4 bytes); one that escapes every non-ASCII character as `\uXXXX` doubles
/// 3-byte UTF-8 (CJK text) and triples 4-byte UTF-8 (a surrogate pair, 12
/// bytes), and one that escapes `<`, `>` and `&` too (as Go's encoder does)
/// makes markup longer still. Allowing 3x: 4 x 256 KiB x 3 = 3 MiB of
/// values, leaving 1 MiB for the ids, `textBody` lists and
/// `bodyStructure`s. An email with several long text parts can still pass
/// the cap: its call is `TooLarge`, and the caller asks for those emails one
/// at a time.
pub const TEXT_BATCH: usize = 4;

/// Most text parts read per email by [`get_text_bodies`]: an email with
/// more is left to the body download.
pub const MAX_TEXT_PARTS: usize = 16;

/// One text value of an email's `textBody` (RFC 8621 §4.1.4), decoded by the
/// server (§4.1.4 `bodyValues`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextValue {
    /// `text/html`; otherwise `text/plain`.
    pub html: bool,
    /// The value, up to [`TEXT_VALUE_MAX_BYTES`]. Empty when `truncated`
    /// and the server sent more than that.
    pub value: String,
    /// The server cut the value (`isTruncated`), or sent more than asked for.
    pub truncated: bool,
}

/// An email's readable text as [`get_text_bodies`] reads it (#2052).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailText {
    pub id: String,
    /// The reader opens the message as encrypted content: in the server's
    /// `bodyStructure`, a `multipart/encrypted` (RFC 1847 §2.2),
    /// `application/pkcs7-mime` (RFC 8551 §3.2) or `pgp-encrypted` part is
    /// the message or the first part of a multipart, before any text. Also
    /// set when the structure is missing or nested too deep to follow.
    pub encrypted: bool,
    /// The `text/plain` and `text/html` parts of `textBody`, in order.
    pub parts: Vec<TextValue>,
    /// Some text wasn't read: more than [`MAX_TEXT_PARTS`] text parts, or a
    /// text part the server gave no value for.
    pub incomplete: bool,
}

/// The `Email/get` properties [`get_text_bodies`] asks for.
const TEXT_PROPERTIES: &[&str] = &["id", "textBody", "bodyValues", "bodyStructure"];

/// How deep [`opens_encrypted`] follows `subParts`: deeper than this, the
/// email is read as encrypted, so nothing is indexed (a real message nests
/// a few levels).
const MAX_PART_DEPTH: usize = 32;

/// How many `bodyStructure` parts [`opens_encrypted`] visits before the
/// first text part: a structure with more is read as encrypted, so nothing
/// is indexed. A hostile server's answer can't make the walk run long while
/// the account is locked (#2139 review). The walk ends at the first text
/// part, so a real message with many attachments after its text is read.
const MAX_PART_NODES: usize = 1024;

/// How many `textBody` part ids [`opens_encrypted`] looks for (#2139
/// review). `textBody` is in document order (RFC 8621 §4.1.4), so the first
/// text part the walk can meet is among these.
const MAX_TEXT_BODY_IDS: usize = 256;

/// The part types whose content is ciphertext (RFC 1847 §2.2, RFC 8551
/// §3.2, RFC 3156 §4).
const ENCRYPTED_TYPES: &[&str] = &[
    "multipart/encrypted",
    "application/pkcs7-mime",
    "application/x-pkcs7-mime",
    "application/pgp-encrypted",
];

/// Whether the reader opens `part` as encrypted content, the same rule as
/// the IMAP text locator: an encrypted part that is the message itself, or
/// the first part of its multipart, with no text of `text_ids` before it.
/// An encrypted file attached after readable text is not the message.
/// `seen_text` records a `textBody` part met in document order.
fn opens_encrypted(
    part: &Value,
    first: bool,
    depth: usize,
    text_ids: &HashSet<&str>,
    seen_text: &mut bool,
    nodes_left: &mut usize,
) -> bool {
    // Past readable text, no part can make the message encrypted.
    if *seen_text {
        return false;
    }
    if depth > MAX_PART_DEPTH || *nodes_left == 0 {
        return true;
    }
    *nodes_left -= 1;
    if first && !*seen_text && ENCRYPTED_TYPES.iter().any(|t| has_type(part, t)) {
        return true;
    }
    match part.get("subParts").and_then(Value::as_array) {
        Some(children) => children.iter().enumerate().any(|(i, child)| {
            opens_encrypted(
                child,
                i == 0,
                depth.saturating_add(1),
                text_ids,
                seen_text,
                nodes_left,
            )
        }),
        None => {
            if part
                .get("partId")
                .and_then(Value::as_str)
                .is_some_and(|id| text_ids.contains(id))
            {
                *seen_text = true;
            }
            false
        }
    }
}

/// The text of these emails, without downloading them (#2052): `Email/get`
/// with `textBody` and its `bodyValues` (RFC 8621 §4.2,
/// `fetchTextBodyValues`), at most [`TEXT_VALUE_MAX_BYTES`] of each value.
/// `textBody` holds the HTML part when an email has no plain one (§4.1.4),
/// so an HTML-only email gives its HTML. No blob is downloaded and no
/// keyword changes. Emails the server doesn't return are left out. One
/// call asks for all of `ids`: with more than [`TEXT_BATCH`] an honest
/// answer may pass the call cap and be `TooLarge` (#1519).
pub async fn get_text_bodies(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    ids: &[String],
) -> Result<Vec<EmailText>, JmapError> {
    get_text_bodies_on(&JmapConn::new(), session, auth, config, ids).await
}

/// [`get_text_bodies`] over `conn`, a connection kept for several calls
/// (#2458): the first opens it, the next ones reuse it. A call that fails
/// on a connection the server had closed is sent once more on a new one
/// (`Email/get` only reads).
pub async fn get_text_bodies_on(
    conn: &JmapConn,
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    ids: &[String],
) -> Result<Vec<EmailText>, JmapError> {
    get_text_bodies_capped_on(conn, session, auth, config, ids, TEXT_VALUE_MAX_BYTES).await
}

/// The size [`get_text_bodies_capped_on`] asks for when an email's answer
/// was over the call cap at [`TEXT_VALUE_MAX_BYTES`] (#2454): a part longer
/// than this comes back cut (`isTruncated`), so an email with many large
/// parts fits the cap again.
pub const TEXT_VALUE_RETRY_BYTES: usize = 16 * 1024;

/// [`get_text_bodies_on`] asking the server for at most `max_value_bytes`
/// of each value (`maxBodyValueBytes`, RFC 8621 §4.2), at most
/// [`TEXT_VALUE_MAX_BYTES`] whatever is passed.
pub async fn get_text_bodies_capped_on(
    conn: &JmapConn,
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    ids: &[String],
    max_value_bytes: usize,
) -> Result<Vec<EmailText>, JmapError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    if ids.len() > MAX_PAGE as usize {
        return Err(JmapError::TooLarge);
    }
    let calls = [MethodCall {
        name: "Email/get".into(),
        args: json!({
            "accountId": session.mail_account_id,
            "ids": ids,
            "properties": TEXT_PROPERTIES,
            "bodyProperties": ["partId", "type", "subParts"],
            "fetchTextBodyValues": true,
            "maxBodyValueBytes": max_value_bytes.min(TEXT_VALUE_MAX_BYTES),
        }),
        id: "t0".into(),
    }];
    let args = take(call_on(conn, session, auth, config, &calls).await?, "t0")?;
    parse_text_bodies(&args)
}

/// Reads [`get_text_bodies`]' answer.
pub fn parse_text_bodies(args: &Value) -> Result<Vec<EmailText>, JmapError> {
    let list = args
        .get("list")
        .and_then(Value::as_array)
        .ok_or(JmapError::Malformed)?;
    if list.len() > MAX_PAGE as usize {
        return Err(JmapError::TooLarge);
    }
    Ok(list
        .iter()
        .filter_map(|e| {
            let id = e.get("id").and_then(Value::as_str)?.to_owned();
            let text_body = e
                .get("textBody")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let text_ids: HashSet<&str> = text_body
                .iter()
                .take(MAX_TEXT_BODY_IDS)
                // Only readable text ends the walk: an inline image listed in
                // `textBody` (§4.1.4) is not text before the encrypted part.
                .filter(|p| has_type(p, "text/plain") || has_type(p, "text/html"))
                .filter_map(|p| p.get("partId").and_then(Value::as_str))
                .collect();
            // The server's own parse of the parts, the one its `textBody`
            // comes from. No structure (missing or `null`), or one too large
            // to follow before its text: read as encrypted, so nothing is
            // indexed.
            let mut nodes_left = MAX_PART_NODES;
            let encrypted = e
                .get("bodyStructure")
                .filter(|root| root.is_object())
                .is_none_or(|root| {
                    opens_encrypted(root, true, 0, &text_ids, &mut false, &mut nodes_left)
                });
            let values = e.get("bodyValues");
            let mut parts = Vec::new();
            let mut incomplete = false;
            for part in text_body {
                // Images and other media in `textBody` have no text.
                let html = has_type(part, "text/html");
                if !html && !has_type(part, "text/plain") {
                    continue;
                }
                if parts.len() >= MAX_TEXT_PARTS {
                    incomplete = true;
                    break;
                }
                let value = part
                    .get("partId")
                    .and_then(Value::as_str)
                    .and_then(|p| values?.get(p));
                let Some(text) = value.and_then(|v| v.get("value")).and_then(Value::as_str) else {
                    incomplete = true;
                    continue;
                };
                // A server that sends more than asked for: keep none of it.
                let over = text.len() > TEXT_VALUE_MAX_BYTES;
                let truncated = over
                    || value
                        .and_then(|v| v.get("isTruncated"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                parts.push(TextValue {
                    html,
                    value: if over { String::new() } else { text.to_owned() },
                    truncated,
                });
            }
            Some(EmailText {
                id,
                encrypted,
                parts,
                incomplete,
            })
        })
        .collect())
}

/// What changed since `since_state` (RFC 8620 §5.2). A server that can't
/// tell answers `cannotCalculateChanges`, returned as
/// [`JmapError::Method`]; the caller then resyncs.
pub async fn email_changes(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    since_state: &str,
    max_changes: u32,
) -> Result<EmailChanges, JmapError> {
    let calls = [MethodCall {
        name: "Email/changes".into(),
        args: json!({
            "accountId": session.mail_account_id,
            "sinceState": since_state,
            "maxChanges": max_changes.clamp(1, MAX_PAGE),
        }),
        id: "c0".into(),
    }];
    let args = take(call(session, auth, config, &calls).await?, "c0")?;
    let list = |k: &str| strings(args.get(k), MAX_PAGE as usize * 2);
    Ok(EmailChanges {
        old_state: args
            .get("oldState")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        new_state: args
            .get("newState")
            .and_then(Value::as_str)
            .ok_or(JmapError::Malformed)?
            .to_owned(),
        has_more_changes: args
            .get("hasMoreChanges")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        created: list("created"),
        updated: list("updated"),
        destroyed: list("destroyed"),
    })
}

/// Fills the session's download template (RFC 8620 §6.2): `{accountId}`,
/// `{blobId}`, `{name}` and `{type}`, each percent-encoded.
pub fn download_url(session: &Session, blob_id: &str) -> Result<url::Url, JmapError> {
    let enc = percent_encode;
    let filled = session
        .download_url
        .replace("{accountId}", &enc(&session.mail_account_id))
        .replace("{blobId}", &enc(blob_id))
        .replace("{name}", "message.eml")
        .replace("{type}", "message%2Frfc822");
    credential_url(session, &filled)
}

/// Resolves a server-given template URL against the API URL. Templates come
/// from the server, so the credentials go only where the entered URL's may
/// ([`crate::http::sends_credentials`]) or to a blob host a named quirk
/// allows ([`sends_blob_credentials`], #1172), and only over `https:`.
pub(crate) fn credential_url(session: &Session, given: &str) -> Result<url::Url, JmapError> {
    let url = session
        .api_url
        .join(given)
        .map_err(|_| JmapError::InvalidUrl)?;
    // #2567: `parse_session` refuses a template with userinfo that resolves
    // as written; this catches one that only does once filled in.
    if url.scheme() != "https"
        || crate::session::url_has_userinfo(&url)
        || !sends_blob_credentials(&session.entered_url, &url)
    {
        return Err(JmapError::InvalidUrl);
    }
    Ok(url)
}

/// Percent-encodes everything but RFC 3986 unreserved characters.
pub(crate) fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Downloads a blob: the raw message for parsing by `mailcrane-mime`.
pub async fn download_blob(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    blob_id: &str,
) -> Result<Vec<u8>, JmapError> {
    let url = download_url(session, blob_id)?;
    let r = send(
        Method::GET,
        &url,
        Some(auth),
        None,
        config,
        crate::MAX_RESPONSE_BYTES,
    )
    .await?;
    match r.status {
        200..=299 => Ok(r.body),
        401 => Err(JmapError::Unauthorized),
        // This blob, not the account (RFC 8620 §6.2, #814).
        403 => Err(JmapError::BlobForbidden),
        other => Err(JmapError::Http(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 8621 §4.4.1: one condition per value under an `AND` operator,
    /// the mailbox first; written by hand, not taken from the code (#1572).
    #[test]
    fn a_search_filter_has_one_condition_per_value() {
        let search = JmapSearch {
            words: vec!["invoice".into(), "say \"hi\" {x}\n\\".into()],
            from: vec!["ana".into()],
            to: vec!["bo".into()],
            subject: vec!["März 🦀".into()],
            unread: true,
            flagged: true,
            keywords: vec!["$label1".into()],
            has_attachment: true,
        };
        assert_eq!(
            search_filter("mb-inbox", &search),
            json!({"operator": "AND", "conditions": [
                {"inMailbox": "mb-inbox"},
                {"from": "ana"},
                {"operator": "OR", "conditions": [{"to": "bo"}, {"cc": "bo"}]},
                {"subject": "März 🦀"},
                {"text": "invoice"},
                {"text": "say \"hi\" {x}\n\\"},
                {"notKeyword": "$seen"},
                {"hasKeyword": "$flagged"},
                {"hasKeyword": "$label1"},
                {"hasAttachment": true},
            ]})
        );
        assert!(!search.is_empty());
        assert!(JmapSearch::default().is_empty());
        // An attachment only narrows: alone it asks nothing.
        let narrowing = JmapSearch {
            has_attachment: true,
            ..JmapSearch::default()
        };
        assert!(narrowing.is_empty());
    }

    #[test]
    fn a_search_filter_caps_its_terms_and_their_length() {
        let search = JmapSearch {
            words: (0..100).map(|i| format!("w{i}")).collect(),
            from: vec!["ana".into()],
            ..JmapSearch::default()
        };
        let filter = search_filter("mb", &search);
        let conditions = filter["conditions"].as_array().cloned().unwrap_or_default();
        // The mailbox, the `from` (header values first, so a long phrase
        // can't push it out), then the first words up to the cap.
        assert_eq!(conditions.len(), 1 + MAX_SEARCH_TERMS);
        assert_eq!(conditions[1], json!({"from": "ana"}));
        assert_eq!(conditions[2], json!({"text": "w0"}));
        assert_eq!(conditions[MAX_SEARCH_TERMS], json!({"text": "w18"}));
        let long = JmapSearch {
            words: vec!["é".repeat(10_000)],
            ..JmapSearch::default()
        };
        let filter = search_filter("mb", &long);
        let word = filter["conditions"][1]["text"].as_str().unwrap_or_default();
        assert_eq!(word.chars().count(), MAX_SEARCH_TERM_CHARS);
    }

    #[test]
    fn dates() {
        assert_eq!(parse_date("2026-11-25T08:00:00Z"), Some(1_795_593_600));
        assert_eq!(parse_date("2026-11-25T09:00:00+01:00"), Some(1_795_593_600));
        assert_eq!(parse_date("2026-11-25T08:00:00.123Z"), Some(1_795_593_600));
        assert_eq!(parse_date("2026-11-25T03:00:00-05:00"), Some(1_795_593_600));
        for bad in [
            "",
            "2026-11-25",
            "2026-13-01T00:00:00Z",
            "2026-11-25T08:00:00",
            "nope nope nope nope",
        ] {
            assert_eq!(parse_date(bad), None, "{bad}");
        }
    }

    #[test]
    fn emails_parse() {
        let args = json!({"state": "e1", "list": [{
            "id": "M1", "blobId": "B1", "threadId": "T1",
            "mailboxIds": {"inbox": true, "old": false},
            "keywords": {"$seen": true, "$flagged": true},
            "size": 1234, "receivedAt": "2026-11-25T08:00:00Z", "sentAt": "2026-11-25T09:00:00+01:00",
            "messageId": ["<m1@example.org>"], "inReplyTo": null, "references": ["a@x", "b@x"],
            "from": [{"name": "Ana", "email": "ana@example.org"}],
            "to": [{"name": null, "email": "bob@example.net"}],
            "subject": "Hi\r\nthere", "hasAttachment": true, "preview": "Hello"
        }, {"noid": true}]});
        let list = parse_emails(&args).expect("parse");
        assert_eq!(list.len(), 1);
        let e = &list[0];
        assert_eq!(e.mailbox_ids, ["inbox"]);
        assert!(e.is_seen() && e.is_flagged());
        assert_eq!(e.received_at, 1_795_593_600);
        assert_eq!(e.sent_at, Some(1_795_593_600));
        assert_eq!(e.message_id.as_deref(), Some("m1@example.org"));
        assert_eq!(e.references, ["a@x", "b@x"]);
        assert_eq!(e.from[0].name.as_deref(), Some("Ana"));
        assert_eq!(e.to[0].name, None);
        assert_eq!(e.subject, "Hi  there", "no line breaks");
        assert!(e.attachment_names.is_empty(), "no attachments property");
        assert_eq!(parse_emails(&json!({})), Err(JmapError::Malformed));
    }

    /// #2524 review: `notFound` keeps only ids asked for, each once; a
    /// missing or malformed one is none, apart from an empty one.
    #[test]
    fn not_found_parses() {
        let asked = ["M1".to_owned(), "M2".to_owned()];
        let args = json!({"notFound": ["M2", "X9", "M2", 7, "M1", "M1"]});
        assert_eq!(
            not_found(&args, &asked),
            Some(vec!["M2".to_owned(), "M1".to_owned()])
        );
        assert_eq!(not_found(&json!({"notFound": []}), &asked), Some(vec![]));
        assert_eq!(not_found(&json!({}), &asked), None);
        assert_eq!(not_found(&json!({"notFound": null}), &asked), None);
        assert_eq!(not_found(&json!({"notFound": {"M1": true}}), &asked), None);
    }

    /// #2052: the text parts of `textBody` with their values; media parts are
    /// skipped, a cut or oversized value is marked, a part with no value
    /// makes the email incomplete, and the top-level type says encrypted.
    #[test]
    fn text_bodies_parse() {
        let big = "x".repeat(TEXT_VALUE_MAX_BYTES + 1);
        let args = json!({"list": [
            {"id": "M1", "bodyStructure": {"type": "multipart/mixed", "subParts": [
                {"partId": "1", "type": "text/plain"},
                {"partId": "2", "type": "image/png"},
                {"partId": "3", "type": "TEXT/HTML"},
                {"partId": "4", "type": "application/pkcs7-mime"}]},
             "textBody": [
                {"partId": "1", "type": "text/plain"},
                {"partId": "2", "type": "image/png"},
                {"partId": "3", "type": "TEXT/HTML"}],
             "bodyValues": {
                "1": {"value": "hello", "isTruncated": false},
                "3": {"value": "<p>cut", "isTruncated": true}}},
            {"id": "M2", "bodyStructure": {"type": "Multipart/Encrypted", "subParts": [
                {"partId": "1", "type": "application/pgp-encrypted"},
                {"partId": "2", "type": "application/octet-stream"}]},
             "textBody": [], "bodyValues": {}},
            {"id": "M3", "bodyStructure": {"type": "multipart/mixed", "subParts": [
                {"partId": "1", "type": "text/plain"}, {"partId": "9", "type": "text/plain"}]},
             "textBody": [
                {"partId": "1", "type": "text/plain"},
                {"partId": "9", "type": "text/plain"}],
             "bodyValues": {"1": {"value": big}}},
            {"noid": true}
        ]});
        let list = parse_text_bodies(&args).expect("parse");
        assert_eq!(list.len(), 3);
        assert!(!list[0].encrypted && !list[0].incomplete);
        assert_eq!(
            list[0].parts,
            [
                TextValue {
                    html: false,
                    value: "hello".into(),
                    truncated: false
                },
                TextValue {
                    html: true,
                    value: "<p>cut".into(),
                    truncated: true
                }
            ]
        );
        assert!(list[1].encrypted && list[1].parts.is_empty());
        assert!(list[2].incomplete, "part 9 has no value");
        assert!(list[2].parts[0].truncated && list[2].parts[0].value.is_empty());
        assert_eq!(parse_text_bodies(&json!({})), Err(JmapError::Malformed));
        // S/MIME as the first part of a multipart, before its footer text,
        // is the message (RFC 8551 §3.2); so is a missing or too deep
        // structure.
        let mut deep = json!({"partId": "1", "type": "text/plain"});
        for _ in 0..=MAX_PART_DEPTH {
            deep = json!({"type": "multipart/mixed", "subParts": [deep]});
        }
        let args = json!({"list": [
            {"id": "S1", "bodyStructure": {"type": "multipart/mixed", "subParts": [
                {"type": "multipart/alternative", "subParts": [
                    {"partId": "1", "type": "application/x-pkcs7-mime"}]},
                {"partId": "2", "type": "text/plain"}]},
             "textBody": [{"partId": "2", "type": "text/plain"}],
             "bodyValues": {"2": {"value": "footer"}}},
            {"id": "S2", "textBody": [], "bodyValues": {}},
            {"id": "S3", "bodyStructure": deep,
             "textBody": [{"partId": "1", "type": "text/plain"}],
             "bodyValues": {"1": {"value": "deep"}}}
        ]});
        let list = parse_text_bodies(&args).expect("parse");
        assert!(list.iter().all(|e| e.encrypted), "{list:?}");
        // #2139 review: a hostile structure too wide to walk before any
        // text is read as encrypted rather than walked in full while the
        // account is locked.
        let wide: Vec<Value> = (0..MAX_PART_NODES)
            .map(|i| json!({"partId": format!("w{i}"), "type": "image/png"}))
            .collect();
        let args = json!({"list": [
            {"id": "W1", "bodyStructure": {"type": "multipart/mixed", "subParts": wide},
             "textBody": [{"partId": "zz", "type": "text/plain"}],
             "bodyValues": {"zz": {"value": "never met"}}}
        ]});
        let list = parse_text_bodies(&args).expect("parse");
        assert!(list[0].encrypted, "{list:?}");
        // Text first, then more parts than the cap: the walk ends at the
        // text, so the email is read. So is one with more `textBody` ids
        // than are looked up, its text first.
        let mut many = vec![json!({"partId": "t", "type": "text/plain"})];
        many.extend(
            (0..=MAX_PART_NODES).map(|i| json!({"partId": format!("a{i}"), "type": "image/png"})),
        );
        let long: Vec<Value> = (0..=MAX_TEXT_BODY_IDS)
            .map(|i| json!({"partId": format!("a{i}"), "type": "image/png"}))
            .collect();
        let mut long_text = vec![json!({"partId": "t", "type": "text/plain"})];
        long_text.extend(long);
        let args = json!({"list": [
            {"id": "W2", "bodyStructure": {"type": "multipart/mixed", "subParts": many},
             "textBody": [{"partId": "t", "type": "text/plain"}],
             "bodyValues": {"t": {"value": "text"}}},
            {"id": "L1", "bodyStructure": {"type": "multipart/mixed", "subParts": many},
             "textBody": long_text, "bodyValues": {"t": {"value": "text"}}}
        ]});
        let list = parse_text_bodies(&args).expect("parse");
        assert!(list.iter().all(|e| !e.encrypted), "{list:?}");
        // A `null` structure is no structure; an inline image listed in
        // `textBody` ahead of S/MIME is not readable text before it.
        let args = json!({"list": [
            {"id": "N1", "bodyStructure": null,
             "textBody": [{"partId": "1", "type": "text/plain"}],
             "bodyValues": {"1": {"value": "x"}}},
            {"id": "I1", "bodyStructure": {"type": "multipart/mixed", "subParts": [
                {"partId": "1", "type": "image/png"},
                {"type": "multipart/mixed", "subParts": [
                    {"partId": "2", "type": "application/pkcs7-mime"}]}]},
             "textBody": [{"partId": "1", "type": "image/png"}], "bodyValues": {}}
        ]});
        let list = parse_text_bodies(&args).expect("parse");
        assert!(list.iter().all(|e| e.encrypted), "{list:?}");
        let many: Vec<Value> = (0..=MAX_TEXT_PARTS)
            .map(|i| json!({"partId": i.to_string(), "type": "text/plain"}))
            .collect();
        let values: serde_json::Map<String, Value> = (0..=MAX_TEXT_PARTS)
            .map(|i| (i.to_string(), json!({"value": "a"})))
            .collect();
        let args = json!({"list": [{"id": "M4", "textBody": many, "bodyValues": values}]});
        let list = parse_text_bodies(&args).expect("parse");
        assert!(list[0].incomplete);
        assert_eq!(list[0].parts.len(), MAX_TEXT_PARTS);
    }

    /// #1441: the names of the `attachments` that are filed, not shown in
    /// place, in the server's order, cleaned; a name over 1,024 characters
    /// is left out.
    #[test]
    fn attachment_names_parse() {
        let fits = "a".repeat(1024);
        let long = "b".repeat(1025);
        let args = json!({"list": [{"id": "M1", "attachments": [
            {"name": "report.pdf", "disposition": "attachment", "type": "application/pdf"},
            {"name": "logo.png", "disposition": "inline", "type": "image/png"},
            {"name": "LOGO2.PNG", "disposition": "INLINE", "type": "image/png"},
            {"name": "cid.png", "disposition": null, "type": "application/octet-stream", "cid": "c@x"},
            {"name": "shown.gif", "type": "IMAGE/gif"},
            {"name": "shown.mp4", "disposition": null, "type": "video/mp4", "cid": null},
            {"name": "photo.jpg", "disposition": "attachment", "type": "image/jpeg", "cid": "p@x"},
            {"name": null, "disposition": "attachment", "type": "text/plain"},
            {"name": "   ", "type": "text/plain"},
            {"name": "no-disposition.txt", "disposition": null, "type": "text/plain"},
            {"name": "two\r\nlines.txt", "type": "text/plain"},
            {"name": fits, "type": "text/plain"},
            {"name": long, "type": "text/plain"},
            {"type": "text/plain"}
        ]}, {"id": "M2", "attachments": null}, {"id": "M3", "attachments": [
            {"name": 5}
        ]}]});
        let list = parse_emails(&args).expect("parse");
        assert_eq!(
            list[0].attachment_names[..5],
            [
                "report.pdf",
                "cid.png",
                "photo.jpg",
                "no-disposition.txt",
                "two  lines.txt"
            ],
            "a cid alone doesn't make a part inline"
        );
        assert_eq!(list[0].attachment_names[5], "a".repeat(1024));
        assert_eq!(
            list[0].attachment_names.len(),
            6,
            "the longer one is left out"
        );
        assert!(list[1].attachment_names.is_empty());
        assert!(list[2].attachment_names.is_empty());

        let many: Vec<Value> = (0..150)
            .map(|i| json!({"name": format!("f{i}.txt"), "disposition": "attachment"}))
            .collect();
        let list =
            parse_emails(&json!({"list": [{"id": "M1", "attachments": many}]})).expect("parse");
        assert_eq!(list[0].attachment_names.len(), MAX_ATTACHMENT_NAMES);
        assert_eq!(list[0].attachment_names[99], "f99.txt");
    }

    /// #1654 review: PGP/MIME protocol parts aren't indexed, as the full
    /// parse drops them (#1427); a file next to them still is.
    #[test]
    fn attachment_names_leave_out_pgp_protocol_parts() {
        let args = json!({"list": [{"id": "M1", "attachments": [
            {"name": "keep.pdf", "disposition": "attachment", "type": "application/pdf"},
            {"name": "signature.asc", "type": "application/pgp-signature"},
            {"type": "Application/PGP-Encrypted"},
            {"name": "encrypted.asc", "disposition": "attachment", "type": "application/octet-stream"},
            {"name": "msg.asc", "type": "application/octet-stream"},
            {"name": "after.pdf", "type": "application/pdf"}
        ]}]});
        let list = parse_emails(&args).expect("parse");
        assert_eq!(
            list[0].attachment_names,
            ["keep.pdf", "msg.asc", "after.pdf"]
        );
    }

    /// #667 review: an S/MIME signature (`smime.p7s`, either type) is a
    /// protocol part, as the full parse has it: not indexed, and no
    /// paperclip when it's the only attachment, so neither goes once the
    /// body is downloaded. A file beside it keeps both.
    #[test]
    fn smime_signatures_are_protocol_parts() {
        let p7s = |t: &str| json!({"name": "smime.p7s", "disposition": "attachment", "type": t});
        let args = json!({"list": [
            {"id": "M1", "hasAttachment": true, "attachments": [p7s("application/pkcs7-signature")]},
            {"id": "M2", "hasAttachment": true, "attachments": [p7s("Application/X-PKCS7-Signature")]},
            {"id": "M3", "hasAttachment": true, "attachments": [
                {"name": "keep.pdf", "disposition": "attachment", "type": "application/pdf"},
                p7s("application/pkcs7-signature")
            ]},
            {"id": "M4", "hasAttachment": true},
            {"id": "M5", "hasAttachment": false, "attachments": [
                {"name": "keep.pdf", "disposition": "attachment", "type": "application/pdf"}
            ]}
        ]});
        let list = parse_emails(&args).expect("parse");
        let got: Vec<(bool, Vec<String>)> = list
            .iter()
            .map(|e| (e.has_attachment, e.attachment_names.clone()))
            .collect();
        assert_eq!(
            got,
            [
                (false, vec![]),
                (false, vec![]),
                (true, vec!["keep.pdf".to_string()]),
                (true, vec![]),
                (false, vec!["keep.pdf".to_string()]),
            ]
        );
    }

    fn session(entered: &str, api: &str, download: &str, upload: &str) -> Session {
        Session {
            entered_url: url::Url::parse(entered).expect("url"),
            api_url: url::Url::parse(api).expect("url"),
            download_url: download.into(),
            upload_url: upload.into(),
            username: String::new(),
            mail_account_id: "A 1".into(),
            state: String::new(),
            max_objects_in_get: None,
            submission: true,
        }
    }

    #[test]
    fn download_urls_are_filled_and_encoded() {
        let session = session(
            "https://mail.example.org/.well-known/jmap",
            "https://mail.example.org/api/",
            "https://mail.example.org/d/{accountId}/{blobId}/{name}?type={type}",
            "",
        );
        assert_eq!(
            download_url(&session, "b/../x").expect("url").as_str(),
            "https://mail.example.org/d/A%201/b%2F..%2Fx/message.eml?type=message%2Frfc822"
        );
        let elsewhere = Session {
            download_url: "https://evil.example.net/{blobId}".into(),
            ..session.clone()
        };
        assert_eq!(download_url(&elsewhere, "b"), Err(JmapError::InvalidUrl));
        let plain = Session {
            download_url: "http://mail.example.org/{blobId}".into(),
            ..session
        };
        assert_eq!(download_url(&plain, "b"), Err(JmapError::InvalidUrl));
    }

    /// #1678, #1695: a template on a PSL-only tenant's or a generic second
    /// level's sibling gets no credentials.
    #[test]
    fn templates_stay_within_the_list_and_generic_second_levels() {
        for (entered, bad) in [
            (
                "https://alice.pythonanywhere.com/.well-known/jmap",
                "https://evil.pythonanywhere.com/{blobId}",
            ),
            (
                "https://alice.org.de/.well-known/jmap",
                "https://mallory.org.de/{blobId}",
            ),
            (
                "https://alice.com.nl/.well-known/jmap",
                "https://mallory.com.nl/{blobId}",
            ),
        ] {
            let api = entered.replace(".well-known/jmap", "jmap/");
            let s = session(entered, &api, bad, bad);
            assert_eq!(download_url(&s, "b"), Err(JmapError::InvalidUrl), "{bad}");
            assert_eq!(credential_url(&s, bad), Err(JmapError::InvalidUrl), "{bad}");
        }
    }

    /// #1191: a template on another tenant of a shared hosting suffix gets
    /// no credentials.
    #[test]
    fn templates_stay_with_the_entered_tenant() {
        let bad = "https://mallory.workers.dev/{blobId}";
        let s = session(
            "https://alice.workers.dev/.well-known/jmap",
            "https://alice.workers.dev/jmap/",
            bad,
            bad,
        );
        assert_eq!(download_url(&s, "b"), Err(JmapError::InvalidUrl));
        assert_eq!(credential_url(&s, bad), Err(JmapError::InvalidUrl));
    }

    /// #1172 (and #1169): download and upload templates go to the entered
    /// host, its subdomains or siblings under a suffix we positively know,
    /// never another registrant or a sibling under an unknown suffix,
    /// whatever host the API is on.
    #[test]
    fn templates_stay_with_the_entered_host() {
        let entered = "https://example.co.uk/.well-known/jmap";
        let api = "https://api.example.co.uk/jmap/";
        let own = session(
            entered,
            api,
            "https://blobs.example.co.uk/{blobId}",
            "/up/{accountId}/",
        );
        assert_eq!(
            download_url(&own, "b").expect("a subdomain").as_str(),
            "https://blobs.example.co.uk/b"
        );
        assert_eq!(
            credential_url(&own, &own.upload_url)
                .expect("relative")
                .as_str(),
            "https://api.example.co.uk/up/%7BaccountId%7D/"
        );
        for bad in [
            "https://x.other.co.uk/{blobId}",
            "https://co.uk/{blobId}",
            "https://badexample.co.uk/{blobId}",
        ] {
            let s = session(entered, api, bad, bad);
            assert_eq!(download_url(&s, "b"), Err(JmapError::InvalidUrl), "{bad}");
            assert_eq!(credential_url(&s, bad), Err(JmapError::InvalidUrl), "{bad}");
        }
        // A sibling blob host under a known suffix is the same registrant.
        let sibling = session(
            "https://api.example.com/jmap/session",
            "https://api.example.com/jmap/",
            "https://blobs.example.com/{blobId}",
            "https://blobs.example.com/up/",
        );
        assert!(download_url(&sibling, "b").is_ok());
        // Under com.pl, which isn't on our list, it might not be.
        let narrow = session(
            "https://api.example.com.pl/jmap/session",
            "https://api.example.com.pl/jmap/",
            "https://blobs.example.com.pl/{blobId}",
            "https://blobs.example.com.pl/up/",
        );
        assert_eq!(download_url(&narrow, "b"), Err(JmapError::InvalidUrl));
        assert_eq!(
            credential_url(&narrow, &narrow.upload_url),
            Err(JmapError::InvalidUrl)
        );
    }

    /// #1189: a download or upload template on another port of the entered
    /// host gets no credentials; the entered port does.
    #[test]
    fn templates_stay_on_the_entered_port() {
        let entered = "https://mail.example.org/.well-known/jmap";
        let api = "https://mail.example.org/jmap/";
        let bad = "https://mail.example.org:9999/{blobId}";
        let s = session(entered, api, bad, bad);
        assert_eq!(download_url(&s, "b"), Err(JmapError::InvalidUrl));
        assert_eq!(credential_url(&s, bad), Err(JmapError::InvalidUrl));
        let explicit = "https://blobs.mail.example.org:443/{blobId}";
        let s = session(entered, api, explicit, explicit);
        assert_eq!(
            download_url(&s, "b").expect("the default port").as_str(),
            "https://blobs.mail.example.org/b"
        );
        // Fastmail's quirk holds on 443 only.
        let fastmail = session(
            "https://fastmail.com/.well-known/jmap",
            "https://api.fastmail.com/jmap/api/",
            "https://www.fastmailusercontent.com:8443/jmap/download/{blobId}",
            "",
        );
        assert_eq!(download_url(&fastmail, "b"), Err(JmapError::InvalidUrl));
    }

    /// #1172: Fastmail's downloads on www.fastmailusercontent.com pass
    /// through the named quirk; the same host for another server doesn't.
    #[test]
    fn fastmail_downloads_use_the_named_quirk() {
        let download = "https://www.fastmailusercontent.com/jmap/download/{accountId}/{blobId}/{name}?type={type}";
        let fastmail = session(
            "https://fastmail.com/.well-known/jmap",
            "https://api.fastmail.com/jmap/api/",
            download,
            "https://api.fastmail.com/jmap/upload/{accountId}/",
        );
        assert!(download_url(&fastmail, "b").is_ok());
        assert!(credential_url(&fastmail, &fastmail.upload_url).is_ok());
        let other = session(
            "https://example.org/.well-known/jmap",
            "https://example.org/api/",
            download,
            "",
        );
        assert_eq!(download_url(&other, "b"), Err(JmapError::InvalidUrl));
    }

    /// A method-call answer as a server sends it (RFC 8620 §3.4), for the
    /// size checks below.
    fn answer(args: Value) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "methodResponses": [["Email/get", args, "c0"]],
            "sessionState": "s1",
        }))
        .expect("json")
    }

    /// #1519: a full page of honest `Email/get` list properties fits the
    /// call cap and parses. The field sizes come from RFC 8621 and RFC 5322,
    /// generously, not from the cap: a 256-character preview of 3-byte
    /// characters (§4.1.4), a long subject, four addresses, a 20-deep
    /// `references` chain and three attachments with long names.
    #[test]
    fn a_full_page_of_list_properties_fits_the_call_cap() {
        let address = |n: usize| json!({"name": format!("Ana Example {n}"), "email": format!("ana.example.{n}@mail.example.org")});
        let message_id = |n: usize| format!("{n}.1234567890abcdef.thread@mail.example.org");
        let list: Vec<Value> = (0..MAX_PAGE as usize)
            .map(|i| {
                json!({
                    "id": format!("M{i:024}"),
                    "blobId": format!("B{i:063}"),
                    "threadId": format!("T{i:024}"),
                    "mailboxIds": {"mb-inbox": true, "mb-projects": true},
                    "keywords": {"$seen": true, "$flagged": true, "$answered": true},
                    "size": 2_000_000,
                    "receivedAt": "2026-11-25T08:00:00Z",
                    "sentAt": "2026-11-25T09:00:00+01:00",
                    "messageId": [message_id(i)],
                    "inReplyTo": [message_id(i + 1)],
                    "references": (0..20).map(message_id).collect::<Vec<_>>(),
                    "from": [address(0)],
                    "to": [address(1), address(2)],
                    "cc": [address(3)],
                    "subject": "Quarterly planning: ".repeat(10),
                    "hasAttachment": true,
                    "attachments": (0..3).map(|n| json!({
                        "name": format!("{n}-{}.pdf", "annual-report-draft".repeat(4)),
                        "disposition": "attachment",
                        "type": "application/pdf",
                    })).collect::<Vec<_>>(),
                    "preview": "\u{4e2d}".repeat(256),
                    "header:X-Priority:asText": "1 (Highest)",
                    "header:Importance:asText": "high",
                    "header:Priority:asText": "urgent",
                })
            })
            .collect();
        let body = answer(json!({"accountId": "A1", "state": "s1", "list": list, "notFound": []}));
        assert!(
            body.len() < crate::MAX_CALL_RESPONSE_BYTES / 2,
            "{} bytes",
            body.len()
        );
        // Its tree fits the budget with room to spare too (#1519 review).
        let cost = crate::tree_cost(&body);
        assert!(cost < crate::MAX_TREE_BYTES / 4, "{cost} bytes of tree");
        let args =
            crate::request::take(crate::parse_response(&body).expect("parse"), "c0").expect("args");
        assert_eq!(parse_emails(&args).map(|e| e.len()), Ok(MAX_PAGE as usize));
    }

    /// #1519: the biggest honest [`get_text_bodies`] batch fits the call cap
    /// and parses: [`TEXT_BATCH`] emails, each with one text value of
    /// [`TEXT_VALUE_MAX_BYTES`] of emoji that the server escapes as
    /// surrogate pairs, `\uXXXX\uXXXX` (three times their UTF-8 size), with
    /// its `textBody` and a `bodyStructure` of a dozen attachments.
    #[test]
    fn the_biggest_honest_text_batch_fits_the_call_cap() {
        // 4-byte characters, as many as fit the cap of UTF-8 bytes.
        let chars = TEXT_VALUE_MAX_BYTES / 4;
        let escaped = "\\ud83d\\ude00".repeat(chars);
        let list: Vec<String> = (0..TEXT_BATCH)
            .map(|i| {
                let attachments: Vec<String> = (0..12)
                    .map(|n| format!(r#"{{"partId":"{}","type":"application/pdf"}}"#, n + 2))
                    .collect();
                format!(
                    r#"{{"id":"M{i:024}","textBody":[{{"partId":"1","type":"text/plain"}}],"bodyValues":{{"1":{{"value":"{escaped}","isEncodingProblem":false,"isTruncated":true}}}},"bodyStructure":{{"type":"multipart/mixed","subParts":[{{"partId":"1","type":"text/plain"}},{}]}}}}"#,
                    attachments.join(",")
                )
            })
            .collect();
        let body = format!(
            r#"{{"methodResponses":[["Email/get",{{"accountId":"A1","state":"s1","list":[{}],"notFound":[]}},"t0"]],"sessionState":"s1"}}"#,
            list.join(",")
        );
        assert!(
            body.len() < crate::MAX_CALL_RESPONSE_BYTES,
            "{} bytes",
            body.len()
        );
        let cost = crate::tree_cost(body.as_bytes());
        assert!(cost < crate::MAX_TREE_BYTES / 4, "{cost} bytes of tree");
        let args =
            crate::request::take(crate::parse_response(body.as_bytes()).expect("parse"), "t0")
                .expect("args");
        let texts = parse_text_bodies(&args).expect("texts");
        assert_eq!(texts.len(), TEXT_BATCH);
        assert!(texts
            .iter()
            .all(|t| t.parts.len() == 1 && t.parts[0].value.chars().count() == chars));
    }
}
