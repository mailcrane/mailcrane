//! Templates and canned replies (M4-17, #253): checking a template before
//! it's saved, its rich text to and from the stored JSON, and inserting one
//! into a draft. The store keeps what this module hands it
//! (`mailcrane_store::NewTemplate`).
//!
//! Rich text is stored as the editor's own document ([`RichDoc`]) in JSON,
//! never as HTML: HTML is only ever made from it by [`richtext::to_html`],
//! which escapes the text and keeps only safe links. Reading the JSON back is
//! defensive, since a restored backup (M4-18) can hold anything: unknown
//! parts are dropped and everything is capped.

use mailcrane_mime::richtext::{self, Block, RichDoc, Span};
use mailcrane_store::{AccountId, NewTemplate};
use serde_json::{json, Map, Value};

use super::signature::SEPARATOR;

/// The longest template name, in characters.
pub const MAX_NAME_CHARS: usize = 200;
/// The longest template subject, in characters (an RFC 5322 line).
pub const MAX_SUBJECT_CHARS: usize = 998;
/// The largest template text, and the largest stored rich-text JSON, in
/// bytes.
pub const MAX_BODY_BYTES: usize = 64 * 1024;
/// The most blocks, and the most spans or list items in one block, read back
/// from stored rich text. More are dropped.
const MAX_PARTS: usize = 2_000;

/// Why a template can't be saved. Nothing is cut short without a word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TemplateError {
    #[error("the template has no name")]
    EmptyName,
    #[error("the template name is too long")]
    NameTooLong,
    #[error("the template subject is too long")]
    SubjectTooLong,
    #[error("the template has no text")]
    EmptyBody,
    #[error("the template text is too long")]
    BodyTooLong,
}

/// A template as the user wrote it, before it's checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateInput {
    pub name: String,
    pub subject: Option<String>,
    pub body_text: String,
    pub rich: Option<RichDoc>,
    /// `None`: offered for every account.
    pub account_id: Option<AccountId>,
}

/// Checks `input` and turns it into what the store saves: the name and
/// subject trimmed (an empty subject is none), the rich text as JSON. Too
/// long, or empty, is refused.
pub fn check(input: &TemplateInput) -> Result<NewTemplate, TemplateError> {
    let name = input.name.trim();
    if name.is_empty() {
        return Err(TemplateError::EmptyName);
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(TemplateError::NameTooLong);
    }
    let subject = input
        .subject
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if subject.is_some_and(|s| s.chars().count() > MAX_SUBJECT_CHARS) {
        return Err(TemplateError::SubjectTooLong);
    }
    if input.body_text.trim().is_empty() {
        return Err(TemplateError::EmptyBody);
    }
    if input.body_text.len() > MAX_BODY_BYTES {
        return Err(TemplateError::BodyTooLong);
    }
    let body_rich = input.rich.as_ref().map(rich_to_json);
    if body_rich.as_ref().is_some_and(|j| j.len() > MAX_BODY_BYTES) {
        return Err(TemplateError::BodyTooLong);
    }
    Ok(NewTemplate {
        name: name.to_owned(),
        subject: subject.map(str::to_owned),
        body_text: input.body_text.clone(),
        body_rich,
        account_id: input.account_id,
    })
}

/// The stored form of a rich-text document.
pub fn rich_to_json(doc: &RichDoc) -> String {
    let spans =
        |spans: &[Span]| -> Value { Value::Array(spans.iter().map(span_to_json).collect()) };
    let blocks: Vec<Value> = doc
        .blocks
        .iter()
        .map(|block| match block {
            Block::Paragraph(s) => json!({ "p": spans(s) }),
            Block::BulletList(items) => {
                json!({ "ul": items.iter().map(|i| spans(i)).collect::<Vec<_>>() })
            }
            Block::NumberedList(items) => {
                json!({ "ol": items.iter().map(|i| spans(i)).collect::<Vec<_>>() })
            }
        })
        .collect();
    json!({ "blocks": blocks }).to_string()
}

fn span_to_json(span: &Span) -> Value {
    let mut out = Map::new();
    out.insert("t".into(), Value::String(span.text.clone()));
    if span.bold {
        out.insert("b".into(), Value::Bool(true));
    }
    if span.italic {
        out.insert("i".into(), Value::Bool(true));
    }
    if let Some(link) = &span.link {
        out.insert("l".into(), Value::String(link.clone()));
    }
    Value::Object(out)
}

/// A rich-text document read back from its stored JSON, or `None` if it
/// isn't one. Defensive, since it may come from a restored backup: JSON over
/// [`MAX_BODY_BYTES`] is refused; unknown blocks, fields and wrongly typed
/// values are dropped; at most [`MAX_PARTS`] blocks, and spans or items per
/// block, are kept. Links are checked again when HTML is made.
pub fn rich_from_json(json: &str) -> Option<RichDoc> {
    if json.len() > MAX_BODY_BYTES {
        return None;
    }
    let value: Value = serde_json::from_str(json).ok()?;
    let blocks = value.get("blocks")?.as_array()?;
    let mut doc = RichDoc::default();
    for block in blocks.iter().take(MAX_PARTS) {
        let Some(object) = block.as_object() else {
            continue;
        };
        if let Some(spans) = object.get("p").and_then(spans_from_json) {
            doc.blocks.push(Block::Paragraph(spans));
        } else if let Some(items) = object.get("ul").and_then(items_from_json) {
            doc.blocks.push(Block::BulletList(items));
        } else if let Some(items) = object.get("ol").and_then(items_from_json) {
            doc.blocks.push(Block::NumberedList(items));
        }
    }
    Some(doc)
}

fn items_from_json(value: &Value) -> Option<Vec<Vec<Span>>> {
    Some(
        value
            .as_array()?
            .iter()
            .take(MAX_PARTS)
            .filter_map(spans_from_json)
            .collect(),
    )
}

fn spans_from_json(value: &Value) -> Option<Vec<Span>> {
    Some(
        value
            .as_array()?
            .iter()
            .take(MAX_PARTS)
            .filter_map(|span| {
                let object = span.as_object()?;
                Some(Span {
                    text: object.get("t")?.as_str()?.to_owned(),
                    bold: object.get("b").and_then(Value::as_bool).unwrap_or(false),
                    italic: object.get("i").and_then(Value::as_bool).unwrap_or(false),
                    link: object.get("l").and_then(Value::as_str).map(str::to_owned),
                })
            })
            .collect(),
    )
}

/// The HTML for a template's rich text, made by [`richtext::to_html`]:
/// escaped, with only safe links. `None` if there's no rich text, or it
/// doesn't read back.
pub fn rich_html(body_rich: Option<&str>) -> Option<String> {
    body_rich
        .and_then(rich_from_json)
        .map(|doc| richtext::to_html(&doc))
}

/// Inserts `text` into `body` at `cursor` (a byte offset; one inside a
/// character, or past the end, is moved back to a character boundary), but
/// never inside the signature or the quoted text: a cursor below the start
/// of either goes in just above it. `quote_header` is the line a reply's
/// quote or a forward starts with, if there is one. Returns the new body and
/// the cursor just after the inserted text.
pub fn insert_into(
    body: &str,
    cursor: usize,
    text: &str,
    quote_header: Option<&str>,
) -> (String, usize) {
    let mut at = cursor.min(body.len());
    while !body.is_char_boundary(at) {
        at -= 1;
    }
    let signature = body.find(&format!("\n{SEPARATOR}\n"));
    let quote = quote_header
        .filter(|h| !h.trim().is_empty())
        .and_then(|h| body.find(&format!("\n{h}\n")));
    if let Some(limit) = [signature, quote].into_iter().flatten().min() {
        // Above the blank line that sets the block off, when there is one.
        let limit = if body[..limit].ends_with('\n') {
            limit - 1
        } else {
            limit
        };
        at = at.min(limit);
    }
    let mut out = String::with_capacity(body.len() + text.len());
    out.push_str(&body[..at]);
    out.push_str(text);
    out.push_str(&body[at..]);
    (out, at + text.len())
}

/// The subject to use after inserting a template with `template_subject`:
/// it fills an empty subject, and never replaces one the user wrote. `None`:
/// keep the subject as it is.
pub fn subject_after(current: &str, template_subject: Option<&str>) -> Option<String> {
    if !current.trim().is_empty() {
        return None;
    }
    template_subject
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(name: &str, body: &str) -> TemplateInput {
        TemplateInput {
            name: name.into(),
            subject: None,
            body_text: body.into(),
            rich: None,
            account_id: None,
        }
    }

    #[test]
    fn a_template_is_trimmed_and_checked() {
        let mut t = input("  Thanks  ", "Thank you!");
        t.subject = Some("   ".into());
        let saved = check(&t).expect("valid");
        assert_eq!(saved.name, "Thanks");
        assert_eq!(saved.subject, None, "a blank subject is none");
        assert_eq!(check(&input(" ", "x")), Err(TemplateError::EmptyName));
        assert_eq!(check(&input("n", " \n ")), Err(TemplateError::EmptyBody));
    }

    #[test]
    fn too_long_is_refused_never_cut_short() {
        let name = "n".repeat(MAX_NAME_CHARS);
        assert!(
            check(&input(&name, "x")).is_ok(),
            "the limit itself is fine"
        );
        assert_eq!(
            check(&input(&format!("{name}n"), "x")),
            Err(TemplateError::NameTooLong)
        );
        // Characters, not bytes: 200 two-byte letters are fine.
        assert!(check(&input(&"é".repeat(MAX_NAME_CHARS), "x")).is_ok());
        let body = "b".repeat(MAX_BODY_BYTES + 1);
        assert_eq!(check(&input("n", &body)), Err(TemplateError::BodyTooLong));
        let mut t = input("n", "x");
        t.subject = Some("s".repeat(MAX_SUBJECT_CHARS + 1));
        assert_eq!(check(&t), Err(TemplateError::SubjectTooLong));
        let mut rich = input("n", "x");
        rich.rich = Some(RichDoc {
            blocks: vec![Block::Paragraph(vec![Span {
                text: "r".repeat(MAX_BODY_BYTES),
                ..Span::default()
            }])],
        });
        assert_eq!(
            check(&rich),
            Err(TemplateError::BodyTooLong),
            "the rich text counts too"
        );
    }

    #[test]
    fn rich_text_round_trips_through_json() {
        let doc = RichDoc {
            blocks: vec![
                Block::Paragraph(vec![
                    Span {
                        text: "Hello ".into(),
                        ..Span::default()
                    },
                    Span {
                        text: "there".into(),
                        bold: true,
                        italic: true,
                        link: Some("https://example.com/".into()),
                    },
                ]),
                Block::BulletList(vec![vec![Span {
                    text: "one".into(),
                    ..Span::default()
                }]]),
                Block::NumberedList(vec![vec![Span {
                    text: "two".into(),
                    ..Span::default()
                }]]),
            ],
        };
        assert_eq!(rich_from_json(&rich_to_json(&doc)), Some(doc));
    }

    /// #253 (lead's decision): stored rich text may come from a restored
    /// backup, so anything odd in it is dropped, not trusted.
    #[test]
    fn hostile_rich_json_is_read_defensively() {
        // Not JSON, not an object, no blocks, too big: nothing.
        assert_eq!(rich_from_json("<p>hi</p>"), None);
        assert_eq!(rich_from_json("[]"), None);
        assert_eq!(rich_from_json(r#"{"blocks": 3}"#), None);
        let huge = format!(
            r#"{{"blocks":[{{"p":[{{"t":"{}"}}]}}]}}"#,
            "x".repeat(MAX_BODY_BYTES)
        );
        assert_eq!(rich_from_json(&huge), None);
        // Unknown blocks and fields, wrong types: dropped; the rest is kept.
        let odd = r#"{"blocks":[
            {"script":[{"t":"alert(1)"}]},
            {"p":[{"t":"kept","b":"yes","i":1,"l":7,"onclick":"x"}, {"t":5}, "bare", {"b":true}]},
            {"ul":"not a list"},
            7,
            {"ol":[[{"t":"item"}], "not spans", [{"x":1}]]}
        ],"extra":true}"#;
        let doc = rich_from_json(odd).expect("still a document");
        assert_eq!(
            doc.blocks,
            vec![
                Block::Paragraph(vec![Span {
                    text: "kept".into(),
                    ..Span::default()
                }]),
                Block::NumberedList(vec![
                    vec![Span {
                        text: "item".into(),
                        ..Span::default()
                    }],
                    vec![]
                ]),
            ]
        );
        // Nesting deep enough to exhaust a naive parser: refused, no panic.
        let deep = format!("{}{}", "[".repeat(10_000), "]".repeat(10_000));
        assert_eq!(rich_from_json(&deep), None);
        // Too many blocks: capped.
        let many = format!(
            r#"{{"blocks":[{}]}}"#,
            vec![r#"{"p":[]}"#; MAX_PARTS + 50].join(",")
        );
        assert_eq!(
            rich_from_json(&many).map(|d| d.blocks.len()),
            Some(MAX_PARTS)
        );
    }

    #[test]
    fn html_is_only_made_from_the_document_and_escaped() {
        let json =
            r#"{"blocks":[{"p":[{"t":"<script>alert(1)</script>","l":"javascript:alert(1)"}]}]}"#;
        let html = rich_html(Some(json)).expect("html");
        assert!(!html.contains("<script"), "{html}");
        assert!(!html.contains("javascript:"), "{html}");
        assert_eq!(rich_html(None), None);
        assert_eq!(rich_html(Some("not json")), None);
    }

    #[test]
    fn text_goes_in_at_the_cursor_above_the_signature_and_quote() {
        let body = "Hi Ana,\n\n\n-- \nBea";
        // At the cursor.
        let (out, cursor) = insert_into(body, 7, " thanks", None);
        assert_eq!(out, "Hi Ana, thanks\n\n\n-- \nBea");
        assert_eq!(cursor, 14);
        // A cursor inside the signature goes above it.
        let (out, _) = insert_into(body, body.len(), "Thanks!", None);
        assert_eq!(out, "Hi Ana,\nThanks!\n\n-- \nBea");
        // A reply: above the signature and the quote, whichever comes first.
        let reply = "\n\n-- \nBea\n\nOn Monday, Ana wrote:\n> Lunch?";
        let (out, _) = insert_into(reply, reply.len(), "Yes!", Some("On Monday, Ana wrote:"));
        assert!(out.starts_with("Yes!\n\n-- \nBea"), "{out:?}");
        assert!(out.ends_with("> Lunch?"));
        // A cursor inside a character, or past the end, is moved back.
        let (out, _) = insert_into("é", 1, "x", None);
        assert_eq!(out, "xé");
        let (out, _) = insert_into("ab", 99, "x", None);
        assert_eq!(out, "abx");
    }

    #[test]
    fn a_template_subject_fills_only_an_empty_one() {
        assert_eq!(subject_after("", Some("Thanks")), Some("Thanks".into()));
        assert_eq!(subject_after("  ", Some(" Thanks ")), Some("Thanks".into()));
        assert_eq!(subject_after("Mine", Some("Thanks")), None);
        assert_eq!(subject_after("", None), None);
        assert_eq!(subject_after("", Some("  ")), None);
    }
}
