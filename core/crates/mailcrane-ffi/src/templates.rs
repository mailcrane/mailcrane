//! Templates and canned replies for the apps (M4-17, #253). The core checks
//! each template and keeps its rich text as the editor's document, never HTML
//! (`mailcrane_core::compose::templates`).

use crate::compose::{RichBlock, RichDoc, RichSpan};
use mailcrane_core::compose::templates::{self as core, TemplateError, TemplateInput};
use mailcrane_store::{AccountId, Store, TemplateId};

/// A saved template.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TemplateInfo {
    pub id: i64,
    pub name: String,
    /// Fills in an empty subject when the template is inserted.
    pub subject: Option<String>,
    pub body_text: String,
    /// The rich text, read back defensively; `None` for a plain template, or
    /// one whose stored rich text doesn't read back (its plain text is used).
    pub rich: Option<RichDoc>,
    /// `None`: offered for every account.
    pub account_id: Option<i64>,
    /// Unix seconds.
    pub updated_at: i64,
}

/// A template to save, as the user wrote it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TemplateDraft {
    pub name: String,
    pub subject: Option<String>,
    pub body_text: String,
    pub rich: Option<RichDoc>,
    /// `None`: offered for every account.
    pub account_id: Option<i64>,
}

/// Why a template call failed. Too long is refused, never cut short.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum TemplateFailure {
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
    /// The template was deleted meanwhile.
    #[error("the template is gone")]
    NotFound,
    #[error("the database failed")]
    Storage,
}

impl From<TemplateError> for TemplateFailure {
    fn from(e: TemplateError) -> Self {
        match e {
            TemplateError::EmptyName => Self::EmptyName,
            TemplateError::NameTooLong => Self::NameTooLong,
            TemplateError::SubjectTooLong => Self::SubjectTooLong,
            TemplateError::EmptyBody => Self::EmptyBody,
            TemplateError::BodyTooLong => Self::BodyTooLong,
        }
    }
}

/// Where a template went in, and the subject to use.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TemplateInsertion {
    pub body: String,
    /// The cursor just after the inserted text, as a byte offset into `body`.
    pub cursor: u32,
    /// The new subject, when the template fills an empty one; else `None`.
    pub subject: Option<String>,
}

fn open(db_path: &str) -> Result<Store, TemplateFailure> {
    Store::open(db_path).map_err(|_| TemplateFailure::Storage)
}

fn input(draft: TemplateDraft) -> TemplateInput {
    TemplateInput {
        name: draft.name,
        subject: draft.subject,
        body_text: draft.body_text,
        rich: draft.rich.map(Into::into),
        account_id: draft.account_id.map(AccountId),
    }
}

fn info(t: mailcrane_store::Template) -> TemplateInfo {
    TemplateInfo {
        id: t.id.0,
        rich: t
            .fields
            .body_rich
            .as_deref()
            .and_then(core::rich_from_json)
            .map(ffi_doc),
        name: t.fields.name,
        subject: t.fields.subject,
        body_text: t.fields.body_text,
        account_id: t.fields.account_id.map(|a| a.0),
        updated_at: t.updated_at,
    }
}

fn ffi_spans(spans: Vec<mailcrane_mime::richtext::Span>) -> Vec<RichSpan> {
    spans
        .into_iter()
        .map(|s| RichSpan {
            text: s.text,
            bold: s.bold,
            italic: s.italic,
            link: s.link,
        })
        .collect()
}

fn ffi_doc(doc: mailcrane_mime::richtext::RichDoc) -> RichDoc {
    use mailcrane_mime::richtext::Block;
    RichDoc {
        blocks: doc
            .blocks
            .into_iter()
            .map(|b| match b {
                Block::Paragraph(spans) => RichBlock::Paragraph {
                    spans: ffi_spans(spans),
                },
                Block::BulletList(items) => RichBlock::BulletList {
                    items: items.into_iter().map(ffi_spans).collect(),
                },
                Block::NumberedList(items) => RichBlock::NumberedList {
                    items: items.into_iter().map(ffi_spans).collect(),
                },
            })
            .collect(),
    }
}

/// The templates offered for `account_id`: its own and those for every
/// account. `None`: every template, for Settings. By name.
#[uniffi::export]
pub fn list_templates(
    db_path: String,
    account_id: Option<i64>,
) -> Result<Vec<TemplateInfo>, TemplateFailure> {
    let store = open(&db_path)?;
    let templates = store
        .list_templates(account_id.map(AccountId))
        .map_err(|_| TemplateFailure::Storage)?;
    Ok(templates.into_iter().map(info).collect())
}

/// Checks and saves a new template; returns its id. The template text is
/// never logged.
#[uniffi::export]
pub fn save_template(db_path: String, draft: TemplateDraft) -> Result<i64, TemplateFailure> {
    let checked = core::check(&input(draft))?;
    let store = open(&db_path)?;
    let id = store
        .insert_template(&checked, crate::actions::now())
        .map_err(|_| TemplateFailure::Storage)?;
    Ok(id.0)
}

/// Checks and saves changes to template `id` (renaming included).
#[uniffi::export]
pub fn update_template(
    db_path: String,
    id: i64,
    draft: TemplateDraft,
) -> Result<(), TemplateFailure> {
    let checked = core::check(&input(draft))?;
    let store = open(&db_path)?;
    let found = store
        .update_template(TemplateId(id), &checked, crate::actions::now())
        .map_err(|_| TemplateFailure::Storage)?;
    if found {
        Ok(())
    } else {
        Err(TemplateFailure::NotFound)
    }
}

/// Deletes template `id`. Deleting one that's already gone is fine.
#[uniffi::export]
pub fn delete_template(db_path: String, id: i64) -> Result<(), TemplateFailure> {
    let store = open(&db_path)?;
    store
        .delete_template(TemplateId(id))
        .map(|_| ())
        .map_err(|_| TemplateFailure::Storage)
}

/// Inserts `text` into a plain-text draft `body` at `cursor` (a byte
/// offset), never inside the signature or the quoted text, and says what
/// the subject becomes: a template's subject fills an empty one only.
/// `quote_header` is the line a reply's quote or a forward starts with, if
/// any.
#[uniffi::export]
pub fn insert_template(
    body: String,
    cursor: u32,
    text: String,
    quote_header: Option<String>,
    current_subject: String,
    template_subject: Option<String>,
) -> TemplateInsertion {
    let cursor = usize::try_from(cursor).unwrap_or(usize::MAX);
    let (body, at) = core::insert_into(&body, cursor, &text, quote_header.as_deref());
    TemplateInsertion {
        cursor: u32::try_from(at).unwrap_or(u32::MAX),
        subject: core::subject_after(&current_subject, template_subject.as_deref()),
        body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(name: &str) -> TemplateDraft {
        TemplateDraft {
            name: name.into(),
            subject: Some("Thanks".into()),
            body_text: "Thank you!".into(),
            rich: Some(RichDoc {
                blocks: vec![RichBlock::Paragraph {
                    spans: vec![RichSpan {
                        text: "Thank you!".into(),
                        bold: true,
                        italic: false,
                        link: None,
                    }],
                }],
            }),
            account_id: None,
        }
    }

    #[test]
    fn save_list_edit_and_delete_round_trip() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("t.db").to_string_lossy().into_owned();
        let id = save_template(path.clone(), draft("Thanks")).expect("saved");
        let listed = list_templates(path.clone(), None).expect("list");
        assert_eq!(listed.len(), 1);
        let saved = listed.first().expect("one");
        assert_eq!(saved.name, "Thanks");
        assert_eq!(
            saved.rich,
            draft("x").rich,
            "the rich text comes back as saved"
        );
        let mut renamed = draft("Thank you");
        renamed.rich = None;
        update_template(path.clone(), id, renamed).expect("renamed");
        let listed = list_templates(path.clone(), None).expect("list");
        assert_eq!(listed.first().map(|t| t.name.as_str()), Some("Thank you"));
        assert_eq!(listed.first().and_then(|t| t.rich.clone()), None);
        delete_template(path.clone(), id).expect("deleted");
        assert!(list_templates(path.clone(), None).expect("list").is_empty());
        assert_eq!(
            update_template(path, id, draft("x")),
            Err(TemplateFailure::NotFound)
        );
    }

    #[test]
    fn a_bad_template_is_refused_and_nothing_saved() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("t.db").to_string_lossy().into_owned();
        let mut long = draft("x");
        long.name = "n".repeat(core::MAX_NAME_CHARS + 1);
        assert_eq!(
            save_template(path.clone(), long),
            Err(TemplateFailure::NameTooLong)
        );
        assert!(list_templates(path, None).expect("list").is_empty());
    }

    #[test]
    fn inserting_fills_only_an_empty_subject() {
        let got = insert_template(
            "Hi\n\n-- \nBea".into(),
            99,
            "Thanks!".into(),
            None,
            String::new(),
            Some("Re: lunch".into()),
        );
        assert_eq!(got.body, "HiThanks!\n\n-- \nBea");
        assert_eq!(got.cursor, 9);
        assert_eq!(got.subject, Some("Re: lunch".into()));
        let kept = insert_template(
            "x".into(),
            1,
            "y".into(),
            None,
            "Mine".into(),
            Some("T".into()),
        );
        assert_eq!(kept.subject, None);
    }
}
