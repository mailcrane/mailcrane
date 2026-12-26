//! Every compose field to the stored draft and back (#975), so a saved draft, Undo send and an
//! outbox Edit bring back the message as it was: attachments byte for byte, the formatting, a
//! forward's original and the priority. The formatting is kept as JSON this module writes and
//! reads; anything it can't read comes back as plain text (the plain version is always kept).

use mailcrane_mime::richtext::{Block, RichDoc, Span};
use mailcrane_mime::OutgoingAttachment;
use mailcrane_store::{AccountId, DraftAttachment, DraftFields, DraftSecurity};
use serde_json::{json, Value};

use crate::compose::{ComposeDraft, ComposeIdentity};

/// The stored fields of `draft`, every one.
pub fn fields_of_compose(draft: ComposeDraft) -> DraftFields {
    let attachments = draft
        .attachments
        .iter()
        .map(|a| DraftAttachment {
            filename: a.filename.clone(),
            mime_type: a.mime_type.clone(),
            bytes: a.bytes.clone(),
        })
        .collect();
    DraftFields {
        attachments,
        forward_of: draft.forward_attachments_of,
        // In order and once each, so the same removals are the same draft (no new version to upload).
        forward_excluded: {
            let mut excluded = draft.forward_excluded.clone();
            excluded.sort_unstable();
            excluded.dedup();
            excluded
        },
        ..text_fields_of_compose(&draft)
    }
}

/// The stored fields of `draft` but its files and a forward's original (no copies of the
/// bytes): for the outbox, whose built message holds them (#989 review), the forwarded files
/// the user kept included and the ones they removed left out (#1349).
pub(crate) fn text_fields_of_compose(draft: &ComposeDraft) -> DraftFields {
    DraftFields {
        to: draft.to.clone(),
        cc: draft.cc.clone(),
        bcc: draft.bcc.clone(),
        subject: draft.subject.clone(),
        body: draft.body_text.clone(),
        in_reply_to: draft.in_reply_to.clone(),
        references: draft.references.clone(),
        priority: crate::convert_priority(draft.priority),
        request_read_receipt: draft.request_read_receipt,
        keep_photo_details: draft.keep_photo_details,
        rich_json: draft.rich.as_ref().map(rich_to_json),
        forward_of: None,
        forward_excluded: Vec::new(),
        attachments: Vec::new(),
        security: security_of_compose(draft.security),
        identity_id: draft.identity.as_ref().map(|i| i.identity_id.clone()),
        identity_email: draft.identity.as_ref().map(|i| i.email.clone()),
    }
}

/// The OpenPGP choices kept with a draft (#527). `allow_unencrypted` isn't kept: it's the
/// user's answer for one send, asked again on the next.
pub(crate) fn security_of_compose(s: Option<crate::compose::ComposeSecurity>) -> DraftSecurity {
    let Some(s) = s else {
        return DraftSecurity::default();
    };
    DraftSecurity {
        chosen: true,
        sign: s.sign,
        encrypt: s.encrypt,
        scheme: s.scheme,
    }
}

/// The compose draft for stored `fields` of `account`.
pub fn compose_of_fields(account: AccountId, fields: DraftFields) -> ComposeDraft {
    ComposeDraft {
        security: fields
            .security
            .chosen
            .then_some(crate::compose::ComposeSecurity {
                sign: fields.security.sign,
                encrypt: fields.security.encrypt,
                allow_unencrypted: false,
                scheme: fields.security.scheme,
            }),
        account_id: account,
        identity: identity_of_fields(&fields),
        priority: crate::mime_priority(fields.priority),
        request_read_receipt: fields.request_read_receipt,
        keep_photo_details: fields.keep_photo_details,
        rich: fields.rich_json.as_deref().and_then(rich_from_json),
        forward_attachments_of: fields.forward_of,
        forward_excluded: fields.forward_excluded,
        attachments: fields
            .attachments
            .into_iter()
            .map(|a| OutgoingAttachment {
                filename: a.filename,
                mime_type: a.mime_type,
                bytes: a.bytes,
            })
            .collect(),
        to: fields.to,
        cc: fields.cc,
        bcc: fields.bcc,
        subject: fields.subject,
        body_text: fields.body,
        in_reply_to: fields.in_reply_to,
        references: fields.references,
    }
}

/// The identity stored `fields` are sent as (#1661), when both halves are kept.
pub(crate) fn identity_of_fields(fields: &DraftFields) -> Option<ComposeIdentity> {
    match (&fields.identity_id, &fields.identity_email) {
        (Some(identity_id), Some(email)) => Some(ComposeIdentity {
            identity_id: identity_id.clone(),
            email: email.clone(),
        }),
        _ => None,
    }
}

/// The attachments inside a built message (an outbox row's `raw`, a server copy, or what an
/// encrypted one decrypted to), as a draft keeps them. One signed with S/MIME as a whole (a
/// signed-only message, or what a sign-then-encrypt one decrypts to under AES-GCM) gives the
/// files it signed, never its `smime.p7s` (#2433 review).
pub(crate) fn attachments_in(raw: &[u8]) -> Vec<DraftAttachment> {
    use mailcrane_mime::protected::{protection, Coverage, Protection};
    let signed = mailcrane_mime::mentions_smime(raw)
        .then(|| protection(raw).ok())
        .flatten()
        .and_then(|found| match found {
            Protection::SmimeSigned(s) if s.coverage == Coverage::Whole => Some(s.signed),
            _ => None,
        });
    mailcrane_mime::attachments_of(signed.as_deref().unwrap_or(raw))
        .unwrap_or_default()
        .into_iter()
        .map(|a| DraftAttachment {
            filename: a.filename.unwrap_or_default(),
            mime_type: a.mime_type,
            bytes: a.bytes,
        })
        .collect()
}

fn spans_json(spans: &[Span]) -> Value {
    Value::Array(
        spans
            .iter()
            .map(|s| json!({"text": s.text, "bold": s.bold, "italic": s.italic, "link": s.link}))
            .collect(),
    )
}

fn items_json(items: &[Vec<Span>]) -> Value {
    Value::Array(items.iter().map(|i| spans_json(i)).collect())
}

/// `doc` as the JSON kept in `drafts.rich_json` and `outbox.rich_json`.
pub(crate) fn rich_to_json(doc: &RichDoc) -> String {
    let blocks: Vec<Value> = doc
        .blocks
        .iter()
        .map(|b| match b {
            Block::Paragraph(spans) => json!({"paragraph": spans_json(spans)}),
            Block::BulletList(items) => json!({"bullets": items_json(items)}),
            Block::NumberedList(items) => json!({"numbered": items_json(items)}),
        })
        .collect();
    json!({ "blocks": blocks }).to_string()
}

fn spans_from(v: &Value) -> Option<Vec<Span>> {
    v.as_array()?
        .iter()
        .map(|s| {
            Some(Span {
                text: s.get("text")?.as_str()?.to_owned(),
                bold: s.get("bold")?.as_bool()?,
                italic: s.get("italic")?.as_bool()?,
                link: match s.get("link")? {
                    Value::Null => None,
                    l => Some(l.as_str()?.to_owned()),
                },
            })
        })
        .collect()
}

fn items_from(v: &Value) -> Option<Vec<Vec<Span>>> {
    v.as_array()?.iter().map(spans_from).collect()
}

/// The document in `json`, or `None` if it isn't one [`rich_to_json`] wrote.
pub(crate) fn rich_from_json(json: &str) -> Option<RichDoc> {
    let value: Value = serde_json::from_str(json).ok()?;
    let blocks = value
        .get("blocks")?
        .as_array()?
        .iter()
        .map(|b| {
            if let Some(spans) = b.get("paragraph") {
                Some(Block::Paragraph(spans_from(spans)?))
            } else if let Some(items) = b.get("bullets") {
                Some(Block::BulletList(items_from(items)?))
            } else {
                Some(Block::NumberedList(items_from(b.get("numbered")?)?))
            }
        })
        .collect::<Option<Vec<_>>>()?;
    Some(RichDoc { blocks })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rich_text_round_trips_and_garbage_is_plain() {
        let span = |text: &str, bold, link: Option<&str>| Span {
            text: text.into(),
            bold,
            italic: !bold,
            link: link.map(Into::into),
        };
        let doc = RichDoc {
            blocks: vec![
                Block::Paragraph(vec![span(
                    "a \"quoted\"\n line",
                    true,
                    Some("https://x.example"),
                )]),
                Block::BulletList(vec![vec![span("one", false, None)], vec![]]),
                Block::NumberedList(vec![vec![span("ü", true, None)]]),
                Block::Paragraph(vec![]),
            ],
        };
        assert_eq!(rich_from_json(&rich_to_json(&doc)), Some(doc));
        assert_eq!(
            rich_from_json(&rich_to_json(&RichDoc::default())),
            Some(RichDoc::default())
        );
        for bad in [
            "",
            "null",
            "{}",
            r#"{"blocks":[{"paragraph":[{"text":1}]}]}"#,
            r#"{"blocks":[{}]}"#,
        ] {
            assert_eq!(rich_from_json(bad), None, "{bad}");
        }
    }

    #[test]
    fn no_choice_and_a_chosen_off_stay_apart_through_the_stored_fields() {
        // #2492
        use crate::compose::ComposeSecurity;
        for scheme in [
            mailcrane_store::SecurityScheme::OpenPgp,
            mailcrane_store::SecurityScheme::Smime,
        ] {
            let off = ComposeSecurity {
                scheme,
                ..Default::default()
            };
            let signed = ComposeSecurity {
                sign: true,
                scheme,
                ..Default::default()
            };
            for security in [None, Some(off), Some(signed)] {
                let draft = ComposeDraft {
                    security,
                    ..compose_of_fields(AccountId(1), DraftFields::default())
                };
                let fields = text_fields_of_compose(&draft);
                assert_eq!(fields.security.chosen, security.is_some());
                let back = compose_of_fields(AccountId(1), fields);
                assert_eq!(back.security, security, "{scheme:?}");
            }
        }
    }

    #[test]
    fn a_draft_may_hold_what_a_message_may_carry() {
        assert_eq!(
            mailcrane_store::MAX_DRAFT_ATTACHMENT_BYTES,
            mailcrane_mime::MAX_ATTACHMENT_BYTES
        );
    }
}
