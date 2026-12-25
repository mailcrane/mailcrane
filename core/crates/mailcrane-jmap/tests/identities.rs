//! Identities (RFC 8621 §6) and their changes (RFC 8620 §5.2), #1661,
//! against the testkit's fake.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use mailcrane_jmap::{
    discover, get_identities, get_identity_list, identity_changes, parse_identity_list,
    refresh_identities, send_message, Auth, ClientConfig, IdentityUpdate, JmapError, Outgoing,
    Session, MAX_CALL_RESPONSE_BYTES, MAX_SIGNATURE_CHARS,
};
use mailcrane_testkit::FakeJmap;
use serde_json::json;
use std::time::Duration;

const HANG_GUARD: Duration = Duration::from_secs(60);

async fn setup() -> (FakeJmap, ClientConfig, Auth, Session) {
    let server = FakeJmap::builder().start().await.expect("server");
    let cfg = ClientConfig {
        timeout: HANG_GUARD,
        extra_roots: vec![server.root_cert_der().to_vec()],
    };
    let auth = Auth::Bearer("token".into());
    let session = discover(&server.base_url(), &auth, &cfg)
        .await
        .expect("session");
    (server, cfg, auth, session)
}

fn admin() -> serde_json::Value {
    json!({"id": "id-admin", "name": "Admin", "email": "admin@example.org",
        "replyTo": [{"name": "Desk", "email": "desk@example.org"}],
        "bcc": [{"name": null, "email": "archive@example.org"}],
        "textSignature": "Admin team", "htmlSignature": "<b>Admin</b>", "mayDelete": true})
}

#[test]
fn every_field_is_read_filtered_and_capped() {
    let long = "x".repeat(100 * 1024);
    let args = json!({"state": "i7", "list": [
        {"id": "id-1", "name": "A\u{202E}li\u{0007}ce", "email": "alice@example.org",
         "replyTo": [{"name": "Desk", "email": "desk@example.org"},
                     {"name": "Bad", "email": "not an address"},
                     {"name": "Inject", "email": "a@b\r\nRCPT TO:<x@y>"}],
         "bcc": [{"email": "archive@example.org"}, {"email": "@nowhere"}],
         "textSignature": format!("Line 1\nLine\u{0000} 2\u{2066}{long}"),
         "htmlSignature": "<p>Hi</p>", "mayDelete": true},
        {"id": "id-wild", "name": "Any", "email": "*@example.com"},
        {"id": "id-bad", "name": "Bad", "email": "bad address"},
        {"name": "No id", "email": "x@example.org"}
    ]});
    let parsed = parse_identity_list(&args).expect("list");
    assert_eq!(parsed.state, "i7");
    assert_eq!(parsed.list.len(), 2, "{:?}", parsed.list);
    let a = &parsed.list[0];
    assert_eq!(a.name, "Alice");
    assert_eq!(a.reply_to.len(), 1);
    assert_eq!(a.reply_to[0].email, "desk@example.org");
    assert_eq!(a.reply_to[0].name.as_deref(), Some("Desk"));
    assert_eq!(a.bcc.len(), 1);
    assert_eq!(a.bcc[0].email, "archive@example.org");
    assert!(a.text_signature.starts_with("Line 1\nLine 2x"));
    assert_eq!(a.text_signature.chars().count(), MAX_SIGNATURE_CHARS);
    assert_eq!(a.html_signature, "<p>Hi</p>");
    assert!(a.may_delete);
    let w = &parsed.list[1];
    assert_eq!(w.email, "*@example.com");
    assert!(w.reply_to.is_empty() && w.bcc.is_empty() && !w.may_delete);
}

/// One character of each invisible class (#2486): a variation selector, a tag character, U+17B4,
/// a Hangul filler, a zero-width space and a bidi control.
const HIDDEN: [char; 6] = [
    '\u{fe0f}',
    '\u{e0041}',
    '\u{17b4}',
    '\u{3164}',
    '\u{200b}',
    '\u{202e}',
];

/// The identity `parse_identity_list` reads from `identity`, if any.
fn one(identity: serde_json::Value) -> Option<mailcrane_jmap::Identity> {
    let args = json!({"state": "s", "list": [identity]});
    parse_identity_list(&args)
        .expect("list")
        .list
        .into_iter()
        .next()
}

/// #2486: an identity name, and a Reply-To or Bcc name, drop every invisible character from the
/// shared list and U+2028/2029, wherever they are; visible scripts stay.
#[test]
fn a_name_drops_every_invisible_class() {
    for c in HIDDEN.into_iter().chain(['\u{2028}', '\u{2029}']) {
        for name in [
            format!("{c}Ann Example"),
            format!("Ann{c} Example"),
            format!("Ann Example{c}"),
        ] {
            let i = one(json!({"id": "i1", "name": name, "email": "ann@example.com",
                "replyTo": [{"name": name, "email": "reply@example.com"}],
                "bcc": [{"name": name, "email": "bcc@example.com"}]}))
            .expect("kept");
            assert_eq!(i.name, "Ann Example", "{name:?}");
            assert_eq!(
                i.reply_to[0].name.as_deref(),
                Some("Ann Example"),
                "{name:?}"
            );
            assert_eq!(i.bcc[0].name.as_deref(), Some("Ann Example"), "{name:?}");
        }
    }
    let visible = "Zoë 山田 שרה e\u{301}";
    let i = one(json!({"id": "i1", "name": visible, "email": "ann@example.com"})).expect("kept");
    assert_eq!(i.name, visible);
}

/// #2486: a text or HTML signature drops every invisible character and keeps its line breaks.
#[test]
fn a_signature_drops_invisible_characters_and_keeps_line_breaks() {
    for c in HIDDEN {
        let i = one(
            json!({"id": "i1", "name": "Ann", "email": "ann@example.com",
            "textSignature": format!("-- \nAnn{c}\n{c}Example{c}"),
            "htmlSignature": format!("<p>Ann{c}</p>\n<p>{c}Example</p>")}),
        )
        .expect("kept");
        assert_eq!(i.text_signature, "-- \nAnn\nExample", "{c:?}");
        assert_eq!(i.html_signature, "<p>Ann</p>\n<p>Example</p>", "{c:?}");
    }
}

/// #2486: a joiner a word needs (ZWNJ in a Persian word) and an emoji's ZWJ and VS16 stay, in
/// a name and a signature; between ASCII letters they go.
#[test]
fn a_needed_joiner_or_emoji_selector_is_kept() {
    for text in [
        "\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}",
        "\u{1F469}\u{200D}\u{1F4BB} Ann \u{2764}\u{FE0F}",
    ] {
        let i = one(json!({"id": "i1", "name": text, "email": "ann@example.com",
            "textSignature": format!("-- \n{text}")}))
        .expect("kept");
        assert_eq!(i.name, text);
        assert_eq!(i.text_signature, format!("-- \n{text}"));
    }
    let i = one(
        json!({"id": "i1", "name": "Rec\u{200d}ei\u{200c}pts\u{fe0f}",
        "email": "ann@example.com"}),
    )
    .expect("kept");
    assert_eq!(i.name, "Receipts");
    // Not an emoji or one script's letters: a ZWJ between Latin letters or
    // dashes, a selector after punctuation.
    for (text, shown) in [
        ("\u{e9}\u{200d}\u{e9}", "\u{e9}\u{e9}"),
        ("\u{2014}\u{200d}\u{2014}", "\u{2014}\u{2014}"),
        ("\u{3002}\u{fe0f}", "\u{3002}"),
    ] {
        let i = one(json!({"id": "i1", "name": text, "email": "ann@example.com"})).expect("kept");
        assert_eq!(i.name, shown, "{text:?}");
    }
}

/// #2486 self-review: a joiner kept for the letter after it doesn't end a
/// name the cut shortened.
#[test]
fn a_cut_name_does_not_end_in_a_joiner() {
    let name = format!("{}\u{200c}\u{62e}\u{648}", "\u{645}".repeat(255));
    let i = one(json!({"id": "i1", "name": name, "email": "ann@example.com"})).expect("kept");
    assert_eq!(i.name, "\u{645}".repeat(255));
}

/// #2486: an identity whose address holds an invisible character, U+2028/2029, a second `@` or an
/// `@` lookalike (U+FF20, U+FE6B) is left out, and a Reply-To or Bcc address like that is dropped.
/// A wildcard identity stays.
#[test]
fn an_address_with_a_hidden_character_or_a_second_at_is_refused() {
    let mut bad: Vec<String> = HIDDEN
        .into_iter()
        .chain(['\u{2028}', '\u{2029}'])
        .map(|c| format!("an{c}n@example.com"))
        .collect();
    bad.extend([
        "ann@x@example.com".to_owned(),
        "ann\u{ff20}x@example.com".to_owned(),
        "ann\u{fe6b}x@example.com".to_owned(),
    ]);
    for email in &bad {
        assert_eq!(
            one(json!({"id": "i1", "name": "Ann", "email": email})),
            None,
            "{email:?}"
        );
        let i = one(
            json!({"id": "i1", "name": "Ann", "email": "ann@example.com",
            "replyTo": [{"email": email}, {"email": "reply@example.com"}],
            "bcc": [{"email": email}]}),
        )
        .expect("the identity's own address is fine");
        assert_eq!(i.reply_to.len(), 1, "{email:?}");
        assert_eq!(i.reply_to[0].email, "reply@example.com");
        assert!(i.bcc.is_empty(), "{email:?}");
    }
    let w = one(json!({"id": "i1", "name": "Any", "email": "*@example.com"})).expect("kept");
    assert_eq!(w.email, "*@example.com");
}

#[tokio::test]
async fn the_list_comes_with_its_state() {
    let (server, cfg, auth, session) = setup().await;
    server.put_identity(admin());
    let list = get_identity_list(&session, &auth, &cfg)
        .await
        .expect("list");
    assert_eq!(list.state, server.identity_state());
    let emails: Vec<&str> = list.list.iter().map(|i| i.email.as_str()).collect();
    assert_eq!(emails, ["alice@example.org", "admin@example.org"]);
    assert_eq!(list.list[1].bcc[0].email, "archive@example.org");
}

#[tokio::test]
async fn changes_apply_created_updated_and_destroyed() {
    let (server, cfg, auth, session) = setup().await;
    server.put_identity(admin());
    let since = server.identity_state();
    server.put_identity(json!({"id": "id-sales", "name": "Sales", "email": "sales@example.org"}));
    server.put_identity(json!({"id": "id-admin", "name": "Admins", "email": "admin@example.org"}));
    server.remove_identity("id-1");
    let update = identity_changes(&session, &auth, &cfg, &since)
        .await
        .expect("changes");
    let IdentityUpdate::Changes {
        changed,
        destroyed,
        state,
    } = update
    else {
        panic!("changes, not a full list: {update:?}");
    };
    assert_eq!(state, server.identity_state());
    let mut names: Vec<&str> = changed.iter().map(|i| i.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["Admins", "Sales"]);
    assert_eq!(destroyed, ["id-1"]);
}

#[tokio::test]
async fn cannot_calculate_changes_falls_back_to_a_full_get() {
    let (server, cfg, auth, session) = setup().await;
    let since = server.identity_state();
    server.put_identity(admin());
    server.forget_identity_changes();
    let update = identity_changes(&session, &auth, &cfg, &since)
        .await
        .expect("changes");
    let IdentityUpdate::Full(list) = update else {
        panic!("a full list: {update:?}");
    };
    assert_eq!(list.list.len(), 2);
    assert_eq!(list.state, server.identity_state());
    // With no stored state, refreshing reads everything too.
    let first = refresh_identities(&session, &auth, &cfg, None)
        .await
        .expect("first");
    assert!(matches!(first, IdentityUpdate::Full(ref l) if l.list.len() == 2));
}

#[tokio::test]
async fn without_submission_there_is_no_identity_capability() {
    let server = FakeJmap::builder().start().await.expect("server");
    server.drop_submission();
    let cfg = ClientConfig {
        timeout: HANG_GUARD,
        extra_roots: vec![server.root_cert_der().to_vec()],
    };
    let auth = Auth::Bearer("token".into());
    let session = discover(&server.base_url(), &auth, &cfg)
        .await
        .expect("session");
    assert!(!session.submission);
    let (_s, _c, _a, with) = setup().await;
    assert!(with.submission);
}

/// RFC 8621 §7.5: the fake, like a real server, refuses a submission whose
/// envelope From isn't the identity's address, so tests can rely on it.
#[tokio::test]
async fn a_submission_from_another_address_is_forbidden() {
    let (server, cfg, auth, session) = setup().await;
    server.put_identity(admin());
    let out = Outgoing {
        raw: b"From: admin@example.org\r\nTo: bob@example.net\r\nSubject: x\r\n\r\nHi\r\n".to_vec(),
        identity_id: "id-1".into(),
        mail_from: "admin@example.org".into(),
        rcpt_to: vec!["bob@example.net".into()],
        drafts_mailbox_id: "mb-drafts".into(),
        sent_mailbox_id: Some("mb-sent".into()),
    };
    let err = send_message(&session, &auth, &cfg, &out)
        .await
        .expect_err("mismatched pair");
    assert_eq!(err, JmapError::Method("forbiddenFrom".into()));
    assert!(server.submissions().is_empty());
    let ok = Outgoing {
        identity_id: "id-admin".into(),
        ..out
    };
    send_message(&session, &auth, &cfg, &ok)
        .await
        .expect("matching pair");
    assert_eq!(server.submissions()[0].identity_id, "id-admin");
}

/// An identity `n` whose `htmlSignature` is about `bytes` long: a logo as
/// an inline `data:` image, as a webmail signature editor writes one
/// (#2455), with the person's name first so each is told apart.
fn signed(n: usize, text: &str, bytes: usize) -> serde_json::Value {
    let html = format!(
        "<p>Person {n}</p><img src=\"data:image/png;base64,{}\">",
        "iVBORw0KGgo".repeat(bytes / 11)
    );
    json!({"id": format!("id-{n:02}"), "name": format!("Person {n}"),
        "email": format!("p{n}@example.org"), "replyTo": null, "bcc": null,
        "textSignature": text, "htmlSignature": html, "mayDelete": true})
}

/// The `htmlSignature` of identity JSON `i`, as the client keeps it.
fn kept_html(i: &serde_json::Value) -> String {
    i["htmlSignature"]
        .as_str()
        .expect("html")
        .chars()
        .take(MAX_SIGNATURE_CHARS)
        .collect()
}

/// The ids an `Identity/get` asked for, sorted; empty for all.
fn asked_ids(call: &serde_json::Value) -> Vec<String> {
    let mut ids: Vec<String> = call["ids"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    ids.sort();
    ids
}

/// #2455, criteria 1 and 2: 20 identities with 256 KiB HTML signatures,
/// over 5 MiB with every property, were `TooLarge` on every sync. The list
/// is read without `htmlSignature`, then the HTML signature of the ten
/// with no text signature in one call of its own; the ten with a text
/// signature get none and aren't asked for.
#[tokio::test]
async fn identities_whose_signatures_pass_the_call_cap_still_sync() {
    let (server, cfg, auth, session) = setup().await;
    server.remove_identity("id-1");
    let all: Vec<serde_json::Value> = (0..20)
        .map(|n| signed(n, if n % 2 == 0 { "" } else { "-- \nText" }, 256 * 1024))
        .collect();
    for i in &all {
        server.put_identity(i.clone());
    }
    let full = serde_json::to_vec(&all).expect("json").len();
    assert!(
        full > MAX_CALL_RESPONSE_BYTES + MAX_CALL_RESPONSE_BYTES / 4,
        "{full}"
    );

    let list = get_identity_list(&session, &auth, &cfg)
        .await
        .expect("identities");
    assert_eq!(list.list.len(), 20);
    assert_eq!(list.state, server.identity_state());
    for i in &all {
        let got = list
            .list
            .iter()
            .find(|g| g.id == i["id"])
            .expect("identity");
        let want = if i["textSignature"] == "" {
            kept_html(i)
        } else {
            String::new()
        };
        assert!(got.html_signature == want, "{}", got.id);
        assert_eq!(got.text_signature, i["textSignature"]);
    }
    let calls = server.method_calls("Identity/get");
    assert_eq!(calls.len(), 2, "{calls:?}");
    let first = calls[0]["properties"].as_array().expect("properties");
    assert!(!first.iter().any(|p| p == "htmlSignature"), "{first:?}");
    assert!(first.iter().any(|p| p == "textSignature"), "{first:?}");
    assert_eq!(calls[1]["properties"], json!(["id", "htmlSignature"]));
    let even: Vec<String> = (0..20).step_by(2).map(|n| format!("id-{n:02}")).collect();
    assert_eq!(asked_ids(&calls[1]), even);
}

/// #2455, criterion 6: HTML signatures over the cap together are asked
/// for again one identity at a time; one over the cap on its own leaves
/// that identity without one, with no error, and isn't asked again in a
/// loop: the next sync makes the same calls.
#[tokio::test]
async fn a_signature_over_the_cap_alone_is_left_out_and_the_rest_kept() {
    let (server, cfg, auth, session) = setup().await;
    server.remove_identity("id-1");
    let big = MAX_CALL_RESPONSE_BYTES * 5 / 8;
    let all = [
        signed(0, "", big),
        signed(1, "", big),
        signed(2, "", MAX_CALL_RESPONSE_BYTES + 1024),
        signed(3, "", 1024),
    ];
    for i in &all {
        server.put_identity(i.clone());
    }
    for round in 0..2 {
        let list = get_identity_list(&session, &auth, &cfg)
            .await
            .expect("identities");
        assert_eq!(list.list.len(), 4, "{round}");
        for (n, i) in all.iter().enumerate() {
            let got = list
                .list
                .iter()
                .find(|g| g.id == i["id"])
                .expect("identity");
            let want = if n == 2 { String::new() } else { kept_html(i) };
            assert!(got.html_signature == want, "{round} {n}");
        }
        // The list, the four together, then each alone.
        let calls = server.method_calls("Identity/get");
        assert_eq!(calls.len(), 6 * (round + 1), "{round}");
        let ours = &calls[6 * round..];
        assert_eq!(asked_ids(&ours[1]).len(), 4);
        for (n, call) in ours[2..].iter().enumerate() {
            assert_eq!(asked_ids(call), [format!("id-{n:02}")]);
        }
    }
}

/// #2455, criterion 7: three changed identities are read with one
/// `Identity/get` for their ids and at most one for their HTML signatures.
#[tokio::test]
async fn changed_identities_get_their_signatures_in_one_more_call() {
    let (server, cfg, auth, session) = setup().await;
    let since = server.identity_state();
    let changed: Vec<serde_json::Value> = (0..3).map(|n| signed(n, "", 2048)).collect();
    for i in &changed {
        server.put_identity(i.clone());
    }
    let before = server.method_calls("Identity/get").len();
    let update = identity_changes(&session, &auth, &cfg, &since)
        .await
        .expect("changes");
    let IdentityUpdate::Changes { changed: got, .. } = update else {
        panic!("changes, not a full list: {update:?}");
    };
    assert_eq!(got.len(), 3);
    for i in &changed {
        let g = got.iter().find(|g| g.id == i["id"]).expect("identity");
        assert!(g.html_signature == kept_html(i), "{}", g.id);
    }
    assert_eq!(server.method_calls("Identity/get").len() - before, 2);
}

/// #2455 self-review: a method error on the `htmlSignature` call fails
/// the read, so its state isn't kept and no empty signature is stored over
/// a good one; the next sync asks again.
#[tokio::test]
async fn a_refused_signature_call_fails_the_read() {
    let (server, cfg, auth, session) = setup().await;
    server.remove_identity("id-1");
    for n in 0..3 {
        server.put_identity(signed(n, if n == 1 { "Text 1" } else { "" }, 1024));
    }
    server.fail_html_signature_get("serverFail");
    let got = get_identity_list(&session, &auth, &cfg).await;
    assert!(matches!(got, Err(JmapError::Method(_))), "{got:?}");

    server.accept_api();
    let got = get_identity_list(&session, &auth, &cfg)
        .await
        .expect("list");
    let zero = got.list.iter().find(|i| i.id == "id-00").expect("id-00");
    assert_eq!(zero.html_signature, kept_html(&signed(0, "", 1024)));
}

/// #2455 self-review: the identities read for a send skip the HTML
/// signatures, which a send never uses: one `Identity/get`.
#[tokio::test]
async fn the_identities_for_a_send_need_one_call() {
    let (server, cfg, auth, session) = setup().await;
    server.put_identity(signed(0, "", 1024));
    let got = get_identities(&session, &auth, &cfg)
        .await
        .expect("identities");
    assert!(got.iter().all(|i| i.html_signature.is_empty()));
    assert_eq!(server.method_calls("Identity/get").len(), 1);
}
