//! Sending (RFC 8621 §7): upload the message (RFC 8620 §6.1), import it
//! into Drafts, then submit it with `EmailSubmission/set`. On success the
//! server moves it to Sent itself (`onSuccessUpdateEmail`), so there's no
//! separate Sent copy to upload. An account without a Sent mailbox (RFC 8621
//! doesn't require one) has the imported copy destroyed instead
//! (`onSuccessDestroyEmail`).

use crate::email::{credential_url, percent_encode, JmapAddress};
use crate::http::{send, Auth, ClientConfig};
use crate::invisible::is_invisible;
use crate::joiner;
use crate::request::{call_using, MethodCall, MethodResponse};
use crate::session::Session;
use crate::{JmapError, CAP_CORE, CAP_MAIL};
use hyper::Method;
use serde_json::{json, Value};
use std::collections::HashMap;

/// The submission capability (RFC 8621 §1.3.2).
pub const CAP_SUBMISSION: &str = "urn:ietf:params:jmap:submission";

/// Largest message we upload; providers' limits are around this.
pub const MAX_UPLOAD_BYTES: usize = 50 * 1024 * 1024;

/// Most envelope recipients in one submission.
pub const MAX_RECIPIENTS: usize = 500;

/// Most identities read from one account.
pub const MAX_IDENTITIES: usize = 1000;

/// Longest identity name kept, in characters.
const MAX_NAME_CHARS: usize = 256;

/// Longest identity signature kept, in characters (#1661): a 100 KB
/// signature is cut here.
pub const MAX_SIGNATURE_CHARS: usize = 16 * 1024;

/// The properties every `Identity/get` of the list asks for (RFC 8621 §6):
/// all but `htmlSignature`, which can make the list pass
/// [`crate::MAX_CALL_RESPONSE_BYTES`] (a signature with inline `data:`
/// images, #2455). It's read in calls of its own,
/// [`identity_html_signatures`].
const IDENTITY_PROPERTIES: [&str; 7] = [
    "id",
    "name",
    "email",
    "replyTo",
    "bcc",
    "textSignature",
    "mayDelete",
];

/// Most identities whose `htmlSignature` one `Identity/get` asks for
/// (#2455): ten signatures of up to 400 KiB fit the call cap together.
const HTML_SIGNATURE_BATCH: usize = 10;

/// Most Reply-To or Bcc addresses kept per identity.
const MAX_IDENTITY_ADDRESSES: usize = 50;

/// Who the user may send as (RFC 8621 §6).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Identity {
    pub id: String,
    pub name: String,
    /// The address, or `*@domain` for a wildcard identity (RFC 8621 §6).
    pub email: String,
    /// Added as Reply-To when sending as this identity (RFC 8621 §6
    /// `replyTo`). Only addresses fit for an envelope are kept.
    pub reply_to: Vec<JmapAddress>,
    /// Added as Bcc when sending as this identity (RFC 8621 §6 `bcc`).
    pub bcc: Vec<JmapAddress>,
    /// RFC 8621 §6 `textSignature`, filtered and capped.
    pub text_signature: String,
    /// RFC 8621 §6 `htmlSignature`, capped. Untrusted HTML: it goes through
    /// the sanitiser before use.
    pub html_signature: String,
    /// RFC 8621 §6 `mayDelete`.
    pub may_delete: bool,
}

/// Every identity of the account and the state they are at (RFC 8620 §5.1).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IdentityList {
    pub state: String,
    pub list: Vec<Identity>,
}

/// How the stored identities change (RFC 8620 §5.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentityUpdate {
    /// Every identity: replace what is stored.
    Full(IdentityList),
    /// Only what changed since the stored state.
    Changes {
        /// Created or updated identities, in full.
        changed: Vec<Identity>,
        /// Ids of destroyed identities.
        destroyed: Vec<String>,
        /// The state these changes lead to.
        state: String,
    },
}

impl IdentityUpdate {
    /// The state the update leads to.
    pub fn state(&self) -> &str {
        match self {
            IdentityUpdate::Full(l) => &l.state,
            IdentityUpdate::Changes { state, .. } => state,
        }
    }
}

/// What to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    /// The whole RFC 5322 message, as `mailcrane-mime` builds it.
    pub raw: Vec<u8>,
    pub identity_id: String,
    /// SMTP envelope (RFC 8621 §7.1 `envelope`); Bcc recipients are here
    /// and not in the headers.
    pub mail_from: String,
    pub rcpt_to: Vec<String>,
    pub drafts_mailbox_id: String,
    /// Where the email goes once submitted. `None` when the account has no
    /// Sent mailbox: the imported copy is then destroyed on success, so no
    /// sent message is left looking like an unsent draft.
    pub sent_mailbox_id: Option<String>,
}

/// What the server made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sent {
    pub email_id: String,
    pub submission_id: String,
}

fn using() -> [&'static str; 3] {
    [CAP_CORE, CAP_MAIL, CAP_SUBMISSION]
}

/// An address fit for the envelope: one `@`, no spaces, controls or angle
/// brackets.
fn envelope_address(a: &str) -> bool {
    a.len() <= 320
        && a.matches('@').count() == 1
        && !a.starts_with('@')
        && !a.ends_with('@')
        && !a
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "<>,;".contains(c))
}

/// A state string (RFC 8620 §5.1), kept exactly: one with control
/// characters or longer than 255 is no state at all (empty), so the next
/// refresh reads everything rather than send a state the server never gave.
fn state_of(v: Option<&Value>) -> String {
    v.and_then(Value::as_str)
        .filter(|s| s.len() <= 255 && !s.chars().any(char::is_control))
        .unwrap_or_default()
        .to_owned()
}

/// A single-line name: control characters, everything the shared invisible
/// list calls invisible ([`is_invisible`]: zero-width characters, bidi
/// controls, variation selectors, tag characters, blank letters, #2486) and
/// the line and paragraph separators U+2028/2029 taken out, apart from a
/// joiner or selector the text needs (`joiner::joiner_in_word`, the rule a
/// folder name follows too, #2506); capped at `max`
/// characters.
fn clean_text(v: Option<&Value>, max: usize) -> String {
    clean(v, max, true)
}

/// A signature: line breaks kept (a lone CR, NEL, VT or FF as one, a CR LF
/// as one, #2538 review), other control characters and everything
/// [`is_invisible`] lists taken out as for [`clean_text`], capped at
/// [`MAX_SIGNATURE_CHARS`].
fn clean_signature(v: Option<&Value>) -> String {
    clean(v, MAX_SIGNATURE_CHARS, false)
}

/// [`clean_text`] when `single_line`, else [`clean_signature`].
///
/// Only the first `max * 4` characters are read (#2489 review): a server
/// string can be as long as a whole response, and copying all of it into a
/// `Vec<char>` costs four bytes a character. That leaves room for three
/// dropped characters to each kept one. One more is read past that window
/// and only looked at, so a joiner at its last place is judged by the
/// character after it, as `joiner::joiner_in_word` needs.
fn clean(v: Option<&Value>, max: usize, single_line: bool) -> String {
    let window = max.saturating_mul(4);
    let mut chars: Vec<char> = v
        .and_then(Value::as_str)
        .unwrap_or_default()
        .chars()
        .take(window.saturating_add(1))
        .collect();
    if !single_line {
        // A control that breaks a line (a lone CR, NEL, VT, FF) is a line
        // feed, so the words either side stay apart (#2538 review); the CR
        // of a CR LF is left for the filter to drop, as the LF breaks the
        // line. One character for one, so the joiner rule's indexes hold.
        for i in 0..chars.len() {
            let crlf = chars[i] == '\r' && chars.get(i + 1) == Some(&'\n');
            if !crlf && matches!(chars[i], '\r' | '\u{0B}' | '\u{0C}' | '\u{85}') {
                chars[i] = '\n';
            }
        }
    }
    let mut out: String = chars
        .iter()
        .take(window)
        .enumerate()
        .filter(|&(i, &c)| {
            let separator = c == '\u{2028}' || c == '\u{2029}';
            ((!single_line && c == '\n') || !c.is_control())
                && !(single_line && separator)
                && (!is_invisible(c) || joiner::joiner_in_word(&chars, i))
        })
        .map(|(_, &c)| c)
        .take(max)
        .collect();
    // A joiner kept for the character after it, which the cut took off, now
    // joins nothing and only hides (#2486 self-review).
    while out.ends_with(['\u{200C}', '\u{200D}']) {
        out.pop();
    }
    out
}

/// An address an identity may give (#2486): fit for the envelope, and with
/// no character that hides what it is: nothing [`is_invisible`] lists, no
/// line or paragraph separator (U+2028/2029, already whitespace) and no `@`
/// lookalike (fullwidth U+FF20, small U+FE6B). The core refuses such an
/// address for a PGP key the same way (`crate::visible_address` there).
fn identity_address(a: &str) -> bool {
    envelope_address(a)
        && !a
            .chars()
            .any(|c| is_invisible(c) || matches!(c, '\u{fe6b}' | '\u{ff20}'))
}

/// An `EmailAddress[]` (RFC 8621 §4.1.2.3) of an identity: only addresses
/// fit for an envelope are kept, so a bad one is dropped (#1661).
fn identity_addresses(v: Option<&Value>) -> Vec<JmapAddress> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .take(MAX_IDENTITY_ADDRESSES)
                .filter_map(|x| {
                    let email = x.get("email")?.as_str()?;
                    if !identity_address(email) {
                        return None;
                    }
                    let name = clean_text(x.get("name"), MAX_NAME_CHARS);
                    Some(JmapAddress {
                        name: Some(name).filter(|n| !n.trim().is_empty()),
                        email: email.to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// One identity from an `Identity/get` list, or `None` if it has no id or
/// usable address.
fn parse_identity(i: &Value) -> Option<Identity> {
    let id = i.get("id")?.as_str()?;
    let email = i.get("email")?.as_str()?;
    let wildcard = email
        .strip_prefix("*@")
        .is_some_and(|d| !d.is_empty() && identity_address(&format!("x@{d}")));
    if id.is_empty() || id.len() > 255 || !(wildcard || identity_address(email)) {
        return None;
    }
    Some(Identity {
        id: id.to_owned(),
        name: clean_text(i.get("name"), MAX_NAME_CHARS),
        email: email.to_owned(),
        reply_to: identity_addresses(i.get("replyTo")),
        bcc: identity_addresses(i.get("bcc")),
        text_signature: clean_signature(i.get("textSignature")),
        html_signature: clean_signature(i.get("htmlSignature")),
        may_delete: i.get("mayDelete").and_then(Value::as_bool).unwrap_or(false),
    })
}

/// Parses an `Identity/get` response's arguments (RFC 8621 §6.1).
pub fn parse_identity_list(args: &Value) -> Result<IdentityList, JmapError> {
    let list = args
        .get("list")
        .and_then(Value::as_array)
        .ok_or(JmapError::Malformed)?;
    Ok(IdentityList {
        state: state_of(args.get("state")),
        list: list
            .iter()
            .take(MAX_IDENTITIES)
            .filter_map(parse_identity)
            .collect(),
    })
}

/// `Identity/get` for `ids` (all when `None`), with its state: every
/// property but `htmlSignature` ([`IDENTITY_PROPERTIES`]), then the HTML
/// signature of those with no text signature, the only ones compose uses
/// it for, from [`identity_html_signatures`] (#2455), unless `html` is
/// false (a send, which needs none). One with a text signature has an
/// empty HTML one, unless the server sent it anyway.
async fn identity_get(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    ids: Option<&[String]>,
    html: bool,
) -> Result<IdentityList, JmapError> {
    let calls = [MethodCall {
        name: "Identity/get".into(),
        args: json!({
            "accountId": session.mail_account_id,
            "ids": ids,
            "properties": IDENTITY_PROPERTIES,
        }),
        id: "i0".into(),
    }];
    let responses = call_using(session, auth, config, &using(), &calls).await?;
    let mut got = parse_identity_list(&find(responses, "Identity/get", "i0")?)?;
    if !html {
        return Ok(got);
    }
    let wanted: Vec<String> = got
        .list
        .iter()
        .filter(|i| i.text_signature.trim().is_empty() && i.html_signature.is_empty())
        .map(|i| i.id.clone())
        .collect();
    let mut html = identity_html_signatures(session, auth, config, &wanted).await?;
    for i in &mut got.list {
        if let Some(h) = html.remove(&i.id) {
            i.html_signature = h;
        }
    }
    Ok(got)
}

/// The `htmlSignature` of the identities `ids` (RFC 8621 §6), cleaned as
/// [`clean_signature`] cleans it, by id (#2455). They are asked for
/// [`HTML_SIGNATURE_BATCH`] at a time (no more than the server's
/// `maxObjectsInGet`), so each answer stays under the call cap; a batch
/// whose answer passes it anyway is asked for again one identity at a
/// time, and an identity whose signature alone passes it is left out: it
/// keeps an empty signature, with no error, and is asked for once per
/// sync. One the server no longer has is left out too. Other errors,
/// such as a method error (RFC 8620 §3.6.2), are the caller's: the read
/// fails and its state isn't kept, so a one-off `serverFail` never stores
/// an empty signature over a good one (#2455 self-review).
async fn identity_html_signatures(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    ids: &[String],
) -> Result<HashMap<String, String>, JmapError> {
    let per_call = session
        .max_objects_in_get
        .filter(|&n| n > 0)
        .map_or(HTML_SIGNATURE_BATCH, |n| n.min(HTML_SIGNATURE_BATCH));
    let mut found = HashMap::new();
    for chunk in ids.chunks(per_call) {
        match html_signature_get(session, auth, config, chunk).await {
            Ok(got) => found.extend(got),
            Err(JmapError::TooLarge) => {
                for id in chunk.iter().filter(|_| chunk.len() > 1) {
                    match html_signature_get(session, auth, config, std::slice::from_ref(id)).await
                    {
                        Ok(got) => found.extend(got),
                        Err(JmapError::TooLarge) => {}
                        Err(e) => return Err(e),
                    }
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok(found)
}

/// One `Identity/get` of the `htmlSignature` of `ids`: those it returns,
/// among the ones asked for.
async fn html_signature_get(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    ids: &[String],
) -> Result<HashMap<String, String>, JmapError> {
    let calls = [MethodCall {
        name: "Identity/get".into(),
        args: json!({
            "accountId": session.mail_account_id,
            "ids": ids,
            "properties": ["id", "htmlSignature"],
        }),
        id: "h0".into(),
    }];
    let responses = call_using(session, auth, config, &using(), &calls).await?;
    let args = find(responses, "Identity/get", "h0")?;
    let list = args
        .get("list")
        .and_then(Value::as_array)
        .ok_or(JmapError::Malformed)?;
    Ok(list
        .iter()
        .filter_map(|i| {
            let id = i.get("id")?.as_str()?;
            ids.iter()
                .any(|w| w == id)
                .then(|| (id.to_owned(), clean_signature(i.get("htmlSignature"))))
        })
        .collect())
}

/// The identities the user can send as, without the HTML signatures of
/// those with no text signature (#2455: a send uses none; the sync reads
/// them, [`get_identity_list`]).
pub async fn get_identities(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
) -> Result<Vec<Identity>, JmapError> {
    Ok(identity_get(session, auth, config, None, false).await?.list)
}

/// Every identity, with the state they are at (RFC 8620 §5.1).
pub async fn get_identity_list(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
) -> Result<IdentityList, JmapError> {
    identity_get(session, auth, config, None, true).await
}

/// What changed since `since_state` (`Identity/changes`, RFC 8620 §5.2),
/// with the created and updated identities read in full. When the server
/// answers `cannotCalculateChanges`, or has more changes than one call
/// returns, every identity is read again instead (`Full`).
pub async fn identity_changes(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    since_state: &str,
) -> Result<IdentityUpdate, JmapError> {
    let calls = [MethodCall {
        name: "Identity/changes".into(),
        args: json!({"accountId": session.mail_account_id, "sinceState": since_state}),
        id: "c0".into(),
    }];
    let responses = call_using(session, auth, config, &using(), &calls).await?;
    let args = match find(responses, "Identity/changes", "c0") {
        Ok(args) => args,
        Err(JmapError::Method(kind)) if kind == "cannotCalculateChanges" => {
            return Ok(IdentityUpdate::Full(
                identity_get(session, auth, config, None, true).await?,
            ));
        }
        Err(e) => return Err(e),
    };
    let ids = |k: &str| -> Vec<String> {
        args.get(k)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .filter(|i| !i.is_empty() && i.len() <= 255)
                    .take(MAX_IDENTITIES)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    let state = state_of(args.get("newState"));
    let more = args
        .get("hasMoreChanges")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if state.is_empty() || more {
        return Ok(IdentityUpdate::Full(
            identity_get(session, auth, config, None, true).await?,
        ));
    }
    let mut wanted = ids("created");
    for id in ids("updated") {
        if !wanted.contains(&id) {
            wanted.push(id);
        }
    }
    wanted.truncate(MAX_IDENTITIES);
    let mut destroyed = ids("destroyed");
    // No more ids per get than the server takes (RFC 8620 §5.1,
    // maxObjectsInGet; #1675 review).
    let per_get = session
        .max_objects_in_get
        .filter(|&n| n > 0)
        .unwrap_or(MAX_IDENTITIES);
    let mut changed = Vec::new();
    for chunk in wanted.chunks(per_get) {
        changed.extend(
            identity_get(session, auth, config, Some(chunk), true)
                .await?
                .list,
        );
    }
    // One the get didn't return (destroyed since /changes, in `notFound`)
    // or that this client refuses (a bad address) mustn't stay stored as
    // it was: it goes, as a destroyed one does.
    for id in wanted {
        if !changed.iter().any(|i| i.id == id) && !destroyed.contains(&id) {
            destroyed.push(id);
        }
    }
    Ok(IdentityUpdate::Changes {
        changed,
        destroyed,
        state,
    })
}

/// The identities to store: changes since `since_state` when there is one,
/// else every identity.
pub async fn refresh_identities(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    since_state: Option<&str>,
) -> Result<IdentityUpdate, JmapError> {
    match since_state.filter(|s| !s.is_empty()) {
        Some(since) => identity_changes(session, auth, config, since).await,
        None => Ok(IdentityUpdate::Full(
            identity_get(session, auth, config, None, true).await?,
        )),
    }
}

/// Largest upload answer read (#1519): it is `{accountId, blobId, type,
/// size}` (RFC 8620 §6.1), well under 1 KiB, and is parsed whole into a
/// `serde_json::Value`.
pub const MAX_UPLOAD_RESPONSE_BYTES: usize = 64 * 1024;

/// Uploads a blob (RFC 8620 §6.1) and returns its id. The upload URL comes
/// from the session, so it must belong to the API's organisation.
pub async fn upload(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    bytes: Vec<u8>,
    content_type: &str,
) -> Result<String, JmapError> {
    if bytes.len() > MAX_UPLOAD_BYTES {
        return Err(JmapError::TooLarge);
    }
    let filled = session
        .upload_url
        .replace("{accountId}", &percent_encode(&session.mail_account_id));
    let url = credential_url(session, &filled)?;
    let r = send(
        Method::POST,
        &url,
        Some(auth),
        Some((bytes, content_type)),
        config,
        MAX_UPLOAD_RESPONSE_BYTES,
    )
    .await?;
    match r.status {
        200..=299 => {}
        401 => return Err(JmapError::Unauthorized),
        // This upload, not the account (RFC 8620 §6.1, #814).
        403 => return Err(JmapError::BlobForbidden),
        413 => return Err(JmapError::TooLarge),
        other => return Err(JmapError::Http(other)),
    }
    let v: Value = serde_json::from_slice(&r.body).map_err(|_| JmapError::Malformed)?;
    v.get("blobId")
        .and_then(Value::as_str)
        .filter(|b| !b.is_empty() && b.len() <= 255)
        .map(str::to_owned)
        .ok_or(JmapError::Malformed)
}

/// The `Email/import` and `EmailSubmission/set` calls for one message
/// whose blob is uploaded. The submission refers to the imported email by
/// creation id (`#draft`, RFC 8620 §5.3), and on success the email leaves
/// Drafts for Sent and loses `$draft` (RFC 8621 §7.5), or, without a Sent
/// mailbox, is destroyed (`onSuccessDestroyEmail`, RFC 8621 §7.5).
pub fn send_calls(
    account_id: &str,
    blob_id: &str,
    out: &Outgoing,
) -> Result<[MethodCall; 2], JmapError> {
    if out.rcpt_to.is_empty() || out.rcpt_to.len() > MAX_RECIPIENTS {
        return Err(JmapError::TooLarge);
    }
    if !envelope_address(&out.mail_from) || !out.rcpt_to.iter().all(|r| envelope_address(r)) {
        return Err(JmapError::Malformed);
    }
    if out.identity_id.is_empty()
        || out.drafts_mailbox_id.is_empty()
        || out.sent_mailbox_id.as_deref().is_some_and(str::is_empty)
    {
        return Err(JmapError::Malformed);
    }
    let rcpt: Vec<Value> = out.rcpt_to.iter().map(|r| json!({"email": r})).collect();
    let mut submit = json!({
        "accountId": account_id,
        "create": {"send": {
            "identityId": out.identity_id,
            "emailId": "#draft",
            "envelope": {"mailFrom": {"email": out.mail_from}, "rcptTo": rcpt},
        }},
    });
    let after = match &out.sent_mailbox_id {
        Some(sent) => (
            "onSuccessUpdateEmail",
            json!({"#send": sent_update(&out.drafts_mailbox_id, sent)}),
        ),
        None => ("onSuccessDestroyEmail", json!(["#send"])),
    };
    if let Some(args) = submit.as_object_mut() {
        args.insert(after.0.into(), after.1);
    }
    Ok([
        MethodCall {
            name: "Email/import".into(),
            args: json!({
                "accountId": account_id,
                "emails": {"draft": {
                    "blobId": blob_id,
                    "mailboxIds": {out.drafts_mailbox_id.clone(): true},
                    "keywords": {"$draft": true, "$seen": true},
                }},
            }),
            id: "i0".into(),
        },
        MethodCall {
            name: "EmailSubmission/set".into(),
            args: submit,
            id: "s0".into(),
        },
    ])
}

/// The patch that files a submitted email in Sent: out of Drafts, into
/// Sent, no longer `$draft` (RFC 8621 §7.5, JSON Pointer per RFC 8620 §5.3).
fn sent_update(drafts: &str, sent: &str) -> Value {
    let token = |s: &str| s.replace('~', "~0").replace('/', "~1");
    let mut update = serde_json::Map::new();
    if drafts != sent {
        update.insert(format!("mailboxIds/{}", token(drafts)), Value::Null);
    }
    update.insert(format!("mailboxIds/{}", token(sent)), Value::Bool(true));
    update.insert("keywords/$draft".into(), Value::Null);
    Value::Object(update)
}

/// The response named `name` with call id `id`; method errors become
/// errors.
fn find(responses: Vec<MethodResponse>, name: &str, id: &str) -> Result<Value, JmapError> {
    responses
        .into_iter()
        .find(|r| r.id == id && (r.name == name || r.name == "error"))
        .ok_or(JmapError::Malformed)?
        .into_result()
}

/// The id made for creation id `cid`, or the SetError type as an error
/// (RFC 8620 §5.3 `created` / `notCreated`).
fn created_id(args: &Value, cid: &str) -> Result<String, JmapError> {
    if let Some(id) = args
        .pointer(&format!("/created/{cid}/id"))
        .and_then(Value::as_str)
    {
        return Ok(id.to_owned());
    }
    let kind = args
        .pointer(&format!("/notCreated/{cid}/type"))
        .and_then(Value::as_str)
        .ok_or(JmapError::Malformed)?;
    Err(JmapError::Method(kind.chars().take(64).collect()))
}

/// Uploads, imports and submits `out` in two requests.
///
/// If the server imports the email but refuses the submission, the imported
/// copy is destroyed again, so a failed send leaves the mailbox unchanged
/// and a retry doesn't leave another copy in Drafts (#277). When the outcome
/// of the submission is unknown (no or a malformed answer), the copy is
/// kept: the message may have gone, and then it is the Sent copy.
pub async fn send_message(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    out: &Outgoing,
) -> Result<Sent, JmapError> {
    // Check everything before uploading anything.
    send_calls(&session.mail_account_id, "check", out)?;
    let blob_id = match upload(session, auth, config, out.raw.clone(), "message/rfc822").await {
        Ok(blob_id) => blob_id,
        // RFC 8620 gives a 403 on /upload no per-blob meaning: ask the API
        // whether the account still works before calling it this message's
        // refusal (#886 review). A refused account is reported as such.
        Err(JmapError::BlobForbidden) => {
            return Err(match get_identities(session, auth, config).await {
                Ok(_) => JmapError::BlobForbidden,
                Err(e) => e,
            })
        }
        Err(e) => return Err(e),
    };
    let calls = send_calls(&session.mail_account_id, &blob_id, out)?;
    let responses = call_using(session, auth, config, &using(), &calls).await?;
    let email_id = created_id(&find(responses.clone(), "Email/import", "i0")?, "draft")?;
    match find(responses, "EmailSubmission/set", "s0").and_then(|a| created_id(&a, "send")) {
        Ok(submission_id) => Ok(Sent {
            email_id,
            submission_id,
        }),
        // The server answered that nothing was submitted (a method error,
        // RFC 8620 §3.6.2, or `notCreated`, RFC 8620 §5.3).
        Err(refused @ JmapError::Method(_)) => {
            // Best effort: if this fails too, the refusal is still what the
            // caller needs to hear, and one copy is left at worst.
            let _ = destroy_email(session, auth, config, &email_id).await;
            Err(refused)
        }
        Err(other) => Err(other),
    }
}

/// The keywords an imported email may get (RFC 8621 §4.1.1): only these
/// three, so a file can't set any other.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImportKeywords {
    /// `$seen`.
    pub seen: bool,
    /// `$answered`.
    pub answered: bool,
    /// `$flagged`.
    pub flagged: bool,
}

/// What `Email/import` did with one message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Imported {
    /// Imported as this new email id.
    Created(String),
    /// The server already has it (`alreadyExists`, RFC 8621 §4.8), as this
    /// email id if it said which.
    AlreadyExists(Option<String>),
    /// Not imported, with the SetError type (RFC 8620 §5.3, RFC 8621 §4.8)
    /// such as `tooLarge`, `invalidEmail` or `overQuota`. An error for the
    /// whole call is an `Err` instead.
    NotCreated(String),
    /// Not imported because the mailbox isn't there: `invalidProperties`
    /// naming `mailboxIds` (RFC 8621 §4.8). Another invalid property is
    /// [`Imported::NotCreated`].
    NoMailbox,
}

/// Seconds from 1970 to the year 10000, the first a `UTCDate` can't hold.
const YEAR_10000: i64 = 253_402_300_800;

/// The `Email/import` call (RFC 8621 §4.8) for one uploaded message, filed
/// in `mailbox_id` only. `received_at` is left out before 1970 or from the
/// year 10000 on; the server then uses the time it imports it.
pub fn import_call(
    account_id: &str,
    blob_id: &str,
    mailbox_id: &str,
    keywords: ImportKeywords,
    received_at: Option<i64>,
) -> MethodCall {
    let mut set = serde_json::Map::new();
    for (on, name) in [
        (keywords.seen, "$seen"),
        (keywords.answered, "$answered"),
        (keywords.flagged, "$flagged"),
    ] {
        if on {
            set.insert(name.into(), Value::Bool(true));
        }
    }
    let mut email = json!({
        "blobId": blob_id,
        "mailboxIds": {mailbox_id: true},
        "keywords": set,
    });
    if let (Some(at), Some(fields)) = (
        received_at.filter(|t| (0..YEAR_10000).contains(t)),
        email.as_object_mut(),
    ) {
        fields.insert(
            "receivedAt".into(),
            Value::String(crate::push::utc_date(at)),
        );
    }
    MethodCall {
        name: "Email/import".into(),
        args: json!({"accountId": account_id, "emails": {"m": email}}),
        id: "i0".into(),
    }
}

/// The outcome for creation id `m` in an `Email/import` answer: created,
/// already there (`alreadyExists` with its `existingId`, RFC 8621 §4.8), or
/// not created with the SetError type.
pub fn parse_import(args: &Value) -> Result<Imported, JmapError> {
    match created_id(args, "m") {
        Ok(id) => Ok(Imported::Created(id)),
        Err(JmapError::Method(kind)) if kind == "alreadyExists" => Ok(Imported::AlreadyExists(
            args.pointer("/notCreated/m/existingId")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty() && id.len() <= 255)
                .map(str::to_owned),
        )),
        Err(JmapError::Method(kind))
            if kind == "invalidProperties"
                && args
                    .pointer("/notCreated/m/properties")
                    .and_then(Value::as_array)
                    .is_some_and(|p| p.iter().any(|v| v.as_str() == Some("mailboxIds"))) =>
        {
            Ok(Imported::NoMailbox)
        }
        // `created_id` gives `Method` only for a `notCreated` entry.
        Err(JmapError::Method(kind)) => Ok(Imported::NotCreated(kind)),
        Err(e) => Err(e),
    }
}

/// Imports one uploaded message (`blob_id`) into `mailbox_id` with
/// `keywords` and `received_at` (`Email/import`, RFC 8621 §4.8). The blob is
/// uploaded first with [`upload`].
pub async fn import_email(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    blob_id: &str,
    mailbox_id: &str,
    keywords: ImportKeywords,
    received_at: Option<i64>,
) -> Result<Imported, JmapError> {
    let calls = [import_call(
        &session.mail_account_id,
        blob_id,
        mailbox_id,
        keywords,
        received_at,
    )];
    let responses = call_using(session, auth, config, &[CAP_CORE, CAP_MAIL], &calls).await?;
    parse_import(&find(responses, "Email/import", "i0")?)
}

/// Destroys one email (`Email/set`, RFC 8621 §4.6).
async fn destroy_email(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    email_id: &str,
) -> Result<(), JmapError> {
    let calls = [MethodCall {
        name: "Email/set".into(),
        args: json!({"accountId": session.mail_account_id, "destroy": [email_id]}),
        id: "d0".into(),
    }];
    let responses = call_using(session, auth, config, &[CAP_CORE, CAP_MAIL], &calls).await?;
    let args = find(responses, "Email/set", "d0")?;
    let destroyed = args
        .get("destroyed")
        .and_then(Value::as_array)
        .is_some_and(|d| d.iter().any(|i| i.as_str() == Some(email_id)));
    if destroyed {
        Ok(())
    } else {
        Err(JmapError::Malformed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_call_sends_only_the_asked_keywords_and_a_utc_date() {
        let call = import_call(
            "A1",
            "b1",
            "mb-archive",
            ImportKeywords {
                seen: true,
                answered: false,
                flagged: true,
            },
            Some(1_795_593_600),
        );
        assert_eq!(call.name, "Email/import");
        assert_eq!(
            call.args,
            json!({"accountId": "A1", "emails": {"m": {
                "blobId": "b1",
                "mailboxIds": {"mb-archive": true},
                "keywords": {"$seen": true, "$flagged": true},
                "receivedAt": "2026-11-25T08:00:00Z",
            }}})
        );
    }

    #[test]
    fn import_call_leaves_out_a_date_it_cannot_write() {
        for at in [None, Some(-1), Some(YEAR_10000), Some(i64::MAX)] {
            let call = import_call("A1", "b1", "m1", ImportKeywords::default(), at);
            assert_eq!(call.args.pointer("/emails/m/receivedAt"), None, "{at:?}");
            assert_eq!(call.args.pointer("/emails/m/keywords"), Some(&json!({})));
        }
        let last = import_call(
            "A1",
            "b1",
            "m1",
            ImportKeywords::default(),
            Some(YEAR_10000 - 1),
        );
        assert_eq!(
            last.args.pointer("/emails/m/receivedAt"),
            Some(&json!("9999-12-31T23:59:59Z"))
        );
    }

    #[test]
    fn import_answer_tells_created_already_there_and_refused() {
        assert_eq!(
            parse_import(&json!({"created": {"m": {"id": "e9"}}})).ok(),
            Some(Imported::Created("e9".into()))
        );
        assert_eq!(
            parse_import(
                &json!({"notCreated": {"m": {"type": "alreadyExists", "existingId": "e1"}}})
            )
            .ok(),
            Some(Imported::AlreadyExists(Some("e1".into())))
        );
        assert_eq!(
            parse_import(&json!({"notCreated": {"m": {"type": "alreadyExists"}}})).ok(),
            Some(Imported::AlreadyExists(None))
        );
        assert_eq!(
            parse_import(&json!({"notCreated": {"m": {"type": "overQuota"}}})).ok(),
            Some(Imported::NotCreated("overQuota".into()))
        );
        // Only `mailboxIds` among the invalid properties means no mailbox.
        assert_eq!(
            parse_import(&json!({"notCreated": {"m": {"type": "invalidProperties", "properties": ["mailboxIds"]}}})).ok(),
            Some(Imported::NoMailbox)
        );
        assert_eq!(
            parse_import(&json!({"notCreated": {"m": {"type": "invalidProperties", "properties": ["receivedAt"]}}})).ok(),
            Some(Imported::NotCreated("invalidProperties".into()))
        );
        assert!(matches!(
            parse_import(&json!({})),
            Err(JmapError::Malformed)
        ));
    }

    fn outgoing() -> Outgoing {
        Outgoing {
            raw: b"Subject: x\r\n\r\nbody\r\n".to_vec(),
            identity_id: "id-1".into(),
            mail_from: "alice@example.org".into(),
            rcpt_to: vec!["bob@example.net".into(), "hidden@example.net".into()],
            drafts_mailbox_id: "d".into(),
            sent_mailbox_id: Some("s".into()),
        }
    }

    /// #1189: an upload template on another port of the entered host is
    /// refused with `InvalidUrl` before any connection is tried.
    #[tokio::test]
    async fn an_upload_on_another_port_gets_no_credentials() {
        let session = Session {
            entered_url: url::Url::parse("https://mail.example.org/.well-known/jmap").expect("url"),
            api_url: url::Url::parse("https://mail.example.org/jmap/").expect("url"),
            download_url: String::new(),
            upload_url: "https://mail.example.org:9999/upload/{accountId}/".into(),
            username: String::new(),
            mail_account_id: "A1".into(),
            state: String::new(),
            max_objects_in_get: None,
            submission: true,
        };
        let auth = Auth::Bearer("t".into());
        let err = upload(
            &session,
            &auth,
            &ClientConfig::default(),
            b"x".to_vec(),
            "message/rfc822",
        )
        .await
        .expect_err("another port");
        assert_eq!(err, JmapError::InvalidUrl);
    }

    #[test]
    fn calls_chain_import_and_submission() {
        let [import, submit] = send_calls("A1", "B1", &outgoing()).expect("calls");
        assert_eq!(import.args["emails"]["draft"]["blobId"], "B1");
        assert_eq!(import.args["emails"]["draft"]["keywords"]["$draft"], true);
        assert_eq!(submit.args["create"]["send"]["emailId"], "#draft");
        assert_eq!(
            submit.args["create"]["send"]["envelope"]["rcptTo"][1]["email"],
            "hidden@example.net"
        );
        let update = &submit.args["onSuccessUpdateEmail"]["#send"];
        assert_eq!(update["mailboxIds/d"], Value::Null);
        assert_eq!(update["mailboxIds/s"], true);
        assert_eq!(update["keywords/$draft"], Value::Null);
        assert!(submit.args.get("onSuccessDestroyEmail").is_none());
    }

    #[test]
    fn without_a_sent_mailbox_the_copy_is_destroyed_on_success() {
        let mut out = outgoing();
        out.sent_mailbox_id = None;
        let [import, submit] = send_calls("A1", "B1", &out).expect("calls");
        assert_eq!(import.args["emails"]["draft"]["mailboxIds"]["d"], true);
        assert_eq!(submit.args["onSuccessDestroyEmail"], json!(["#send"]));
        assert!(submit.args.get("onSuccessUpdateEmail").is_none());
        out.sent_mailbox_id = Some(String::new());
        assert_eq!(
            send_calls("A1", "B1", &out).map(|_| ()),
            Err(JmapError::Malformed)
        );
    }

    #[test]
    fn bad_envelopes_are_refused() {
        let mut none = outgoing();
        none.rcpt_to.clear();
        assert_eq!(
            send_calls("A1", "B", &none).map(|_| ()),
            Err(JmapError::TooLarge)
        );
        for bad in [
            "bob",
            "bob@",
            "@x",
            "a b@x",
            "a@b@c",
            "<a@b>",
            "a@b\r\nRCPT TO:<x@y>",
        ] {
            let mut o = outgoing();
            o.rcpt_to = vec![bad.into()];
            assert_eq!(
                send_calls("A1", "B", &o).map(|_| ()),
                Err(JmapError::Malformed),
                "{bad}"
            );
        }
    }

    /// #2506: a zero-width non-joiner in an identity's name stays only where
    /// the shared rule (`joiner::joiner_in_word`) keeps it: between two
    /// letters of a script that needs it, as in the Persian `می‌خواهم`
    /// ("I want", from Unicode §23.2: ZWNJ keeps the two letters from
    /// joining). Between ASCII letters, at either end, next to an ASCII
    /// letter, or doubled, it only hides. Expected strings by hand.
    #[test]
    fn a_name_keeps_a_non_joiner_only_inside_a_word() {
        let name = |s: &str| clean_text(Some(&json!(s)), MAX_NAME_CHARS);
        let persian = "\u{645}\u{6CC}\u{200C}\u{62E}\u{648}\u{627}\u{647}\u{645}";
        assert_eq!(name(persian), persian);
        for (input, want) in [
            ("Rec\u{200C}eipts", "Receipts"),
            ("\u{200C}\u{645}\u{6CC}", "\u{645}\u{6CC}"),
            ("\u{645}\u{6CC}\u{200C}", "\u{645}\u{6CC}"),
            ("\u{645}\u{200C}a", "\u{645}a"),
            ("a\u{200C}\u{645}", "a\u{645}"),
            // Doubled: neither has a letter on both sides.
            ("\u{6CC}\u{200C}\u{200C}\u{6A9}", "\u{6CC}\u{6A9}"),
            ("\u{200C}\u{200C}\u{200C}", ""),
            // An emoji ZWJ sequence is as #2489 left it.
            (
                "\u{1F469}\u{200D}\u{1F4BB} Ann",
                "\u{1F469}\u{200D}\u{1F4BB} Ann",
            ),
            ("Ann\u{200D}", "Ann"),
        ] {
            let got = name(input);
            assert_eq!(got, want, "{input:?}");
            assert!(
                !got.starts_with('\u{200C}') && !got.ends_with('\u{200C}'),
                "{input:?}"
            );
        }
    }

    /// #2538 review: a signature from the server keeps its words apart where
    /// a control breaks the line: a lone CR, NEL, VT or FF is a line feed,
    /// a CR LF is one, and ESC is still dropped. A name, one line, drops
    /// them all.
    #[test]
    fn a_line_breaking_control_in_a_signature_is_a_line_break() {
        for (input, want) in [
            ("Ann\rSales", "Ann\nSales"),
            ("Ann\r\nSales", "Ann\nSales"),
            ("Ann\r\rSales", "Ann\n\nSales"),
            ("A.\u{85}Bob", "A.\nBob"),
            ("A.\u{0B}Bob", "A.\nBob"),
            ("A.\u{0C}Bob", "A.\nBob"),
            ("Ann\u{1B}Sales", "AnnSales"),
            ("Ann\r", "Ann\n"),
        ] {
            assert_eq!(clean_signature(Some(&json!(input))), want, "{input:?}");
        }
        assert_eq!(
            clean_text(Some(&json!("Ann\rSales")), MAX_NAME_CHARS),
            "AnnSales"
        );
    }

    /// #2489 review: a server string far longer than the cap is read only
    /// up to four times the cap, and still gives the cap's worth of its
    /// start.
    #[test]
    fn a_huge_string_is_read_only_to_a_bound() {
        let long = json!("ab\u{200B}c".repeat(MAX_SIGNATURE_CHARS * 2));
        let out = clean_signature(Some(&long));
        assert_eq!(out.chars().count(), MAX_SIGNATURE_CHARS);
        assert_eq!(
            out,
            "abc"
                .repeat(MAX_SIGNATURE_CHARS)
                .chars()
                .take(MAX_SIGNATURE_CHARS)
                .collect::<String>()
        );
        // Past four times the cap nothing is read: text after that many
        // dropped characters never shows.
        let hidden = json!(format!("{}visible", "\u{200B}".repeat(4 * MAX_NAME_CHARS)));
        assert_eq!(clean_text(Some(&hidden), MAX_NAME_CHARS), "");
        let shown = json!(format!(
            "{}visible",
            "\u{200B}".repeat(4 * MAX_NAME_CHARS - 7)
        ));
        assert_eq!(clean_text(Some(&shown), MAX_NAME_CHARS), "visible");
        // A joiner a word needs inside the bound stays.
        let word = json!(format!(
            "{}\u{645}\u{6CC}\u{200C}\u{62E}",
            "\u{200B}".repeat(100)
        ));
        assert_eq!(
            clean_text(
                Some(&json!("\u{2764}\u{FE0F}\u{200C}\u{645}")),
                MAX_NAME_CHARS
            ),
            "\u{2764}\u{FE0F}\u{200C}\u{645}"
        );
        assert_eq!(
            clean_text(Some(&word), MAX_NAME_CHARS),
            "\u{645}\u{6CC}\u{200C}\u{62E}"
        );
    }

    #[test]
    fn creation_results() {
        let ok = json!({"created": {"draft": {"id": "M9"}}});
        assert_eq!(created_id(&ok, "draft"), Ok("M9".into()));
        let refused = json!({"notCreated": {"draft": {"type": "blobNotFound"}}});
        assert_eq!(
            created_id(&refused, "draft"),
            Err(JmapError::Method("blobNotFound".into()))
        );
        assert_eq!(created_id(&json!({}), "draft"), Err(JmapError::Malformed));
    }
}
