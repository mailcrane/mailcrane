//! Method calls (RFC 8620 §3): one request with several calls, and the
//! responses matched back by call id.

use crate::http::{send, send_on, Auth, ClientConfig, JmapConn};
use crate::session::Session;
use crate::{JmapError, CAP_CORE, CAP_MAIL};
use hyper::Method;
use serde_json::{json, Value};

/// Largest method-call answer read (#1519). Its text is only half the
/// bound: the answer is parsed whole into a `serde_json::Value` tree, which
/// can take far more memory than its text (about 120 times for
/// `[{"":0},{"":0},...]`, #1519 review), so [`parse_response`] also refuses
/// an answer whose tree could pass [`MAX_TREE_BYTES`] before parsing it. An
/// honest answer fits both with room to spare: a full
/// [`crate::email::MAX_PAGE`] page of `Email/get` list properties is about
/// 1 to 2 MiB (each email's addresses, subject and 256-character preview,
/// RFC 8621 §4.1.4), and [`crate::get_text_bodies`] asks for few enough
/// emails per call that their text values fit ([`crate::TEXT_BATCH`]).
/// `Identity/get` leaves the HTML signatures to calls of a few identities
/// each (#2455). Only the folder list, which can't be split, has a cap of
/// its own, [`MAX_MAILBOX_RESPONSE_BYTES`].
pub const MAX_CALL_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

/// Largest `Mailbox/get` answer read (#2455): the folder list can't be
/// split into calls (RFC 8620 §5.1 has no paging for `/get`), and an
/// account of 10,000 folders (the most read) with long names passes
/// [`MAX_CALL_RESPONSE_BYTES`]. The session document has the same
/// cap ([`crate::session::MAX_SESSION_BYTES`]), and the tree check
/// ([`MAX_TREE_BYTES`]) applies as to every answer.
pub const MAX_MAILBOX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// Most memory the `serde_json::Value` tree of one answer (a method call's
/// or the session's) may take, as [`tree_cost`] reckons it (#1519 review).
/// An answer that could pass it is [`JmapError::TooLarge`] before it is
/// parsed.
pub const MAX_TREE_BYTES: usize = 96 * 1024 * 1024;

// The tree and the text it is parsed from, held together, stay under the
// 150 MB the spec allows for one answer (#1519).
const _: () = assert!(MAX_TREE_BYTES + MAX_CALL_RESPONSE_BYTES < 150_000_000);
const _: () = assert!(MAX_TREE_BYTES + MAX_MAILBOX_RESPONSE_BYTES < 150_000_000);
const _: () = assert!(MAX_TREE_BYTES + crate::session::MAX_SESSION_BYTES < 150_000_000);

/// An upper bound on the memory `serde_json` takes to parse `body` into a
/// `Value` tree (64-bit, no `preserve_order`), read from its bytes alone
/// without parsing them, so a hostile answer is refused before its tree is
/// built (#1519 review). It charges, conservatively:
///
/// - every value 160 bytes: its 32-byte `Value` in an array's `Vec`, which
///   grows by doubling (up to 3 times its length while it moves), or its
///   share of an object's B-tree (a 632-byte leaf of 11 `String` keys and
///   11 `Value`s that a split leaves with 5 entries or more, plus its share
///   of the 728-byte internal nodes above);
/// - every `{` 640 bytes, the first leaf an object allocates even for one
///   entry, and every `[` 128 bytes, the 4 `Value`s an array's first push
///   allocates;
/// - every string, key or value, 32 bytes of allocator overhead plus its
///   text as written, escapes included, which is never shorter than the
///   string it decodes to; and twice the longest string once more, for the
///   buffer `serde_json` decodes an escaped string into, which it keeps and
///   grows by doubling.
///
/// Values are counted from their separators: there is at most one more
/// than the commas and opening brackets outside strings. Numbers, `true`,
/// `false` and `null` are held inside their `Value`. Bytes that are not
/// JSON are counted all the same, so the bound holds for whatever part of
/// a broken answer `serde_json` parses before it fails.
pub fn tree_cost(body: &[u8]) -> usize {
    const VALUE: usize = 160;
    const OBJECT: usize = 640;
    const ARRAY: usize = 128;
    const STRING: usize = 32;
    let mut cost = VALUE;
    let mut in_string = false;
    let mut escaped = false;
    let mut string_len = 0usize;
    let mut longest = 0usize;
    for &b in body {
        let add = if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            string_len = string_len.saturating_add(1);
            longest = longest.max(string_len);
            1
        } else {
            match b {
                b'"' => {
                    in_string = true;
                    string_len = 0;
                    STRING
                }
                b',' => VALUE,
                b'{' => OBJECT + VALUE,
                b'[' => ARRAY + VALUE,
                _ => 0,
            }
        };
        cost = cost.saturating_add(add);
    }
    cost.saturating_add(longest.saturating_mul(2))
}

/// Refuses `body` as [`JmapError::TooLarge`] when its tree could pass
/// [`MAX_TREE_BYTES`] ([`tree_cost`]), before it is parsed.
pub(crate) fn check_tree_cost(body: &[u8]) -> Result<(), JmapError> {
    if tree_cost(body) > MAX_TREE_BYTES {
        Err(JmapError::TooLarge)
    } else {
        Ok(())
    }
}

/// One method call: `[name, arguments, callId]`.
#[derive(Debug, Clone, PartialEq)]
pub struct MethodCall {
    pub name: String,
    pub args: Value,
    pub id: String,
}

/// One method response. `name` is `"error"` for a failed call (RFC 8620
/// §3.6.2); use [`MethodResponse::into_result`].
#[derive(Debug, Clone, PartialEq)]
pub struct MethodResponse {
    pub name: String,
    pub args: Value,
    pub id: String,
}

impl MethodResponse {
    /// The arguments, or the call's error type as [`JmapError::Method`].
    pub fn into_result(self) -> Result<Value, JmapError> {
        if self.name == "error" {
            let kind = self
                .args
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(64)
                .collect();
            Err(JmapError::Method(kind))
        } else {
            Ok(self.args)
        }
    }
}

/// Parses a response object's `methodResponses`. Anything that isn't the
/// expected shape is [`JmapError::Malformed`]; nothing panics. Nesting
/// deeper than serde_json's recursion limit (128) is `Malformed` too. Each
/// call's arguments are moved out of the parsed tree, never copied, so the
/// answer is held in memory once (#1519). An answer whose tree could pass
/// [`MAX_TREE_BYTES`] is [`JmapError::TooLarge`], refused before it is
/// parsed (#1519 review).
pub fn parse_response(body: &[u8]) -> Result<Vec<MethodResponse>, JmapError> {
    check_tree_cost(body)?;
    let mut v: Value = serde_json::from_slice(body).map_err(|_| JmapError::Malformed)?;
    let list = match v.get_mut("methodResponses").map(Value::take) {
        Some(Value::Array(list)) => list,
        _ => return Err(JmapError::Malformed),
    };
    list.into_iter()
        .map(|item| {
            let Value::Array(parts) = item else {
                return Err(JmapError::Malformed);
            };
            let Ok([name, args, id]) = <[Value; 3]>::try_from(parts) else {
                return Err(JmapError::Malformed);
            };
            let (Value::String(name), Value::String(id)) = (name, id) else {
                return Err(JmapError::Malformed);
            };
            if !args.is_object() {
                return Err(JmapError::Malformed);
            }
            Ok(MethodResponse { name, args, id })
        })
        .collect()
}

/// Sends `calls` in one request to the session's API URL, using the core
/// and mail capabilities, and returns the responses in order.
pub async fn call(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    calls: &[MethodCall],
) -> Result<Vec<MethodResponse>, JmapError> {
    call_using(session, auth, config, &[CAP_CORE, CAP_MAIL], calls).await
}

/// [`call`] with other capabilities in `using` (RFC 8620 §3.3), for
/// example submission.
pub(crate) async fn call_using(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    using: &[&str],
    calls: &[MethodCall],
) -> Result<Vec<MethodResponse>, JmapError> {
    call_over(
        None,
        session,
        auth,
        config,
        using,
        calls,
        MAX_CALL_RESPONSE_BYTES,
    )
    .await
}

/// [`call`] with an answer cap of its own, `max_response_bytes`, for the
/// one call that can't be split and may need more than
/// [`MAX_CALL_RESPONSE_BYTES`]: the folder list
/// ([`MAX_MAILBOX_RESPONSE_BYTES`], #2455).
pub(crate) async fn call_capped(
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    calls: &[MethodCall],
    max_response_bytes: usize,
) -> Result<Vec<MethodResponse>, JmapError> {
    call_over(
        None,
        session,
        auth,
        config,
        &[CAP_CORE, CAP_MAIL],
        calls,
        max_response_bytes,
    )
    .await
}

/// [`call`] over `conn`'s kept connection ([`JmapConn`], #2458). Only for
/// calls that are safe to send twice (reads): a request that fails on a
/// connection the server had closed is sent once more on a new one.
pub(crate) async fn call_on(
    conn: &JmapConn,
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    calls: &[MethodCall],
) -> Result<Vec<MethodResponse>, JmapError> {
    call_over(
        Some(conn),
        session,
        auth,
        config,
        &[CAP_CORE, CAP_MAIL],
        calls,
        MAX_CALL_RESPONSE_BYTES,
    )
    .await
}

async fn call_over(
    conn: Option<&JmapConn>,
    session: &Session,
    auth: &Auth,
    config: &ClientConfig,
    using: &[&str],
    calls: &[MethodCall],
    limit: usize,
) -> Result<Vec<MethodResponse>, JmapError> {
    let body = json!({
        "using": using,
        "methodCalls": calls.iter().map(|c| json!([c.name, c.args, c.id])).collect::<Vec<_>>(),
    });
    let bytes = serde_json::to_vec(&body).map_err(|_| JmapError::Malformed)?;
    let body = Some((bytes, "application/json"));
    let r = match conn {
        Some(conn) => {
            send_on(
                conn,
                Method::POST,
                &session.api_url,
                Some(auth),
                body,
                config,
                limit,
            )
            .await?
        }
        None => {
            send(
                Method::POST,
                &session.api_url,
                Some(auth),
                body,
                config,
                limit,
            )
            .await?
        }
    };
    match r.status {
        200..=299 => parse_response(&r.body),
        401 => Err(JmapError::Unauthorized),
        403 => Err(JmapError::Forbidden),
        other => Err(JmapError::Http(other)),
    }
}

/// The response to call `id`, as a result.
pub(crate) fn take(responses: Vec<MethodResponse>, id: &str) -> Result<Value, JmapError> {
    responses
        .into_iter()
        .find(|r| r.id == id)
        .ok_or(JmapError::Malformed)?
        .into_result()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn responses_and_errors() {
        let body = br#"{"methodResponses":[["Mailbox/get",{"list":[]},"c0"],
            ["error",{"type":"cannotCalculateChanges"},"c1"]],"sessionState":"s"}"#;
        let r = parse_response(body).expect("parse");
        assert_eq!(r.len(), 2);
        assert_eq!(take(r.clone(), "c0"), Ok(json!({"list": []})));
        assert_eq!(
            take(r.clone(), "c1"),
            Err(JmapError::Method("cannotCalculateChanges".into()))
        );
        assert_eq!(take(r, "c9"), Err(JmapError::Malformed));
        for bad in [
            &b"{}"[..],
            b"[]",
            br#"{"methodResponses":{}}"#,
            br#"{"methodResponses":[["x",{},"c0","extra"]]}"#,
            br#"{"methodResponses":[[1,{},"c0"]]}"#,
            br#"{"methodResponses":[["x",[],"c0"]]}"#,
            b"\xff\xfe",
        ] {
            assert_eq!(parse_response(bad), Err(JmapError::Malformed));
        }
    }

    /// `items` joined into one JSON array of at most `len` bytes (and within
    /// `item.len()` of it): each pass leaves room for the item and comma it
    /// pushes plus the final item and `]`.
    fn array_of(item: &str, len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        out.push(b'[');
        while out.len() + 2 * item.len() + 2 <= len {
            out.extend_from_slice(item.as_bytes());
            out.push(b',');
        }
        out.extend_from_slice(item.as_bytes());
        out.push(b']');
        out
    }

    /// #1519 review: the hostile shapes at just under the cap, whose trees
    /// would take far more memory than their text (`[{"":0},...]` about 120
    /// times), are `TooLarge`, refused on their text before any tree is
    /// built.
    #[test]
    fn hostile_shapes_under_the_cap_are_refused_before_parsing() {
        let depth = (MAX_CALL_RESPONSE_BYTES - 64) / 6;
        let mut nested = String::with_capacity(MAX_CALL_RESPONSE_BYTES);
        nested.push_str(r#"{"methodResponses":"#);
        for _ in 0..depth {
            nested.push_str(r#"{"a":"#);
        }
        nested.push('0');
        for _ in 0..depth {
            nested.push('}');
        }
        nested.push('}');
        let shapes = [
            ("nested", nested.into_bytes()),
            ("flat", array_of("0", MAX_CALL_RESPONSE_BYTES)),
            ("objects", array_of(r#"{"":0}"#, MAX_CALL_RESPONSE_BYTES)),
            ("arrays", array_of("[0]", MAX_CALL_RESPONSE_BYTES)),
            ("empty arrays", array_of("[]", MAX_CALL_RESPONSE_BYTES)),
            ("strings", array_of(r#""a""#, MAX_CALL_RESPONSE_BYTES)),
        ];
        for (name, body) in shapes {
            assert!(body.len() <= MAX_CALL_RESPONSE_BYTES, "{name}");
            assert!(tree_cost(&body) > MAX_TREE_BYTES, "{name}");
            assert_eq!(parse_response(&body), Err(JmapError::TooLarge), "{name}");
        }
    }

    /// Nesting past serde_json's recursion limit (128) is `Malformed`, not
    /// a stack overflow; and a shape whose tree fits the budget is parsed
    /// (here to `Malformed`: it has no `methodResponses`).
    #[test]
    fn shapes_within_the_tree_budget_are_parsed() {
        let deep = format!("{}0{}", "[".repeat(10_000), "]".repeat(10_000));
        assert!(tree_cost(deep.as_bytes()) <= MAX_TREE_BYTES);
        assert_eq!(parse_response(deep.as_bytes()), Err(JmapError::Malformed));
        let n = MAX_TREE_BYTES / 200;
        let objects = array_of(r#"{"":0}"#, n);
        assert!(tree_cost(&objects) <= MAX_TREE_BYTES);
        assert_eq!(parse_response(&objects), Err(JmapError::Malformed));
    }

    proptest! {
        #[test]
        fn the_parser_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = parse_response(&bytes);
        }

        #[test]
        fn json_shaped_noise_never_panics(s in r#"\{"methodResponses":\[(\[("[a-z/]{0,8}"|1|null),(\{\}|\[\]|"x"),("c[0-9]"|2)\],?){0,4}\]\}"#) {
            let _ = parse_response(s.as_bytes());
        }
    }
}
