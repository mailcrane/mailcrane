//! Method calls (RFC 8620 §3): one request with several calls, and the
//! responses matched back by call id.

use crate::http::{send, Auth, ClientConfig};
use crate::session::Session;
use crate::{JmapError, CAP_CORE, CAP_MAIL};
use hyper::Method;
use serde_json::{json, Value};

/// Largest method-call answer read (#1519). The answer is parsed whole into
/// a `serde_json::Value` tree, and a node of it takes 32 bytes however short
/// its text: a hostile `[0,0,0,...]` costs about 16 times its own size
/// (two bytes of text per 32-byte node), so this cap keeps the worst case
/// near 64 MiB, under the 150 MB the spec allows for one answer, where the
/// old shared 32 MiB cap allowed about 512 MB. An honest answer fits with
/// room to spare: a full [`crate::email::MAX_PAGE`] page of `Email/get` list
/// properties is about 1 to 2 MiB (each email's addresses, subject and
/// 256-character preview, RFC 8621 §4.1.4), and [`crate::get_text_bodies`]
/// asks for few enough emails per call that their text values fit
/// ([`crate::TEXT_BATCH`]).
pub const MAX_CALL_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

// The worst case, 16 bytes of tree per byte of text, stays under 150 MB.
const _: () = assert!(MAX_CALL_RESPONSE_BYTES * 16 < 150_000_000);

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
/// answer is held in memory once (#1519).
pub fn parse_response(body: &[u8]) -> Result<Vec<MethodResponse>, JmapError> {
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
    let body = json!({
        "using": using,
        "methodCalls": calls.iter().map(|c| json!([c.name, c.args, c.id])).collect::<Vec<_>>(),
    });
    let bytes = serde_json::to_vec(&body).map_err(|_| JmapError::Malformed)?;
    let r = send(
        Method::POST,
        &session.api_url,
        Some(auth),
        Some((bytes, "application/json")),
        config,
        MAX_CALL_RESPONSE_BYTES,
    )
    .await?;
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

    /// #1519: the hostile shapes at just under the cap. Nesting past
    /// serde_json's recursion limit (128) is `Malformed`, not a stack
    /// overflow; a flat `[0,0,...]` parses to `Malformed` (no
    /// `methodResponses`), and the cap keeps its tree, about 16 bytes of
    /// memory per byte of text, under the spec's 150 MB.
    #[test]
    fn hostile_shapes_under_the_cap_are_malformed() {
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
        assert!(nested.len() <= MAX_CALL_RESPONSE_BYTES);
        assert_eq!(parse_response(nested.as_bytes()), Err(JmapError::Malformed));

        let mut flat = Vec::with_capacity(MAX_CALL_RESPONSE_BYTES);
        flat.push(b'[');
        while flat.len() + 3 < MAX_CALL_RESPONSE_BYTES {
            flat.extend_from_slice(b"0,");
        }
        flat.extend_from_slice(b"0]");
        assert!(flat.len() <= MAX_CALL_RESPONSE_BYTES);
        assert_eq!(parse_response(&flat), Err(JmapError::Malformed));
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
