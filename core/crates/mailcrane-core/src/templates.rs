//! Templates and canned replies (#253): named text blocks the user keeps and
//! inserts while writing. Global to the app, not per account.
//!
//! The rich body is kept in the JSON drafts use (`drafts::rich_to_json`), so
//! a template is exactly as rich as a draft. What is stored is always what
//! this module wrote: the input is checked here, and a stored rich body that
//! can't be read comes back as plain text (`body_text` is always kept), never
//! an error. A link `safe_link` refuses (a `javascript:` one, say) is
//! dropped before the template is stored, so no reader of a stored template
//! ever gets it; the span's text stays.
//! Nothing here sends, queues or stores a message, and nothing is logged.

use mailcrane_mime::richtext::{safe_link, Block, RichDoc, Span};
use mailcrane_store::{Store, StoreError, StoredTemplate, TemplateFields, TemplateId};

use crate::drafts::{rich_from_json, rich_to_json};

/// The longest name, in characters, after trimming.
pub const MAX_NAME_CHARS: usize = 200;
/// The longest subject, in bytes: a header line's limit (RFC 5322 §2.1.1).
pub const MAX_SUBJECT_BYTES: usize = 998;
/// The largest plain body, in bytes.
pub const MAX_BODY_TEXT_BYTES: usize = 64 * 1024;
/// The largest rich body, in bytes of its stored JSON.
pub const MAX_BODY_RICH_BYTES: usize = 256 * 1024;

/// Why a template call failed. Nothing was stored.
#[derive(Debug, thiserror::Error)]
pub enum TemplateError {
    /// The name is empty once trimmed.
    #[error("the name is empty")]
    NameEmpty,
    /// The name is over [`MAX_NAME_CHARS`] characters.
    #[error("the name is too long")]
    NameTooLong,
    /// The subject is over [`MAX_SUBJECT_BYTES`] bytes.
    #[error("the subject is too long")]
    SubjectTooLong,
    /// The plain body is over [`MAX_BODY_TEXT_BYTES`] or the rich one over
    /// [`MAX_BODY_RICH_BYTES`].
    #[error("the body is too large")]
    BodyTooLarge,
    /// A NUL anywhere, or a control character in the name.
    #[error("the template holds characters it can't")]
    BadContent,
    /// No template has that id.
    #[error("no such template")]
    NotFound,
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// What the user wrote for a template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateInput {
    pub name: String,
    pub subject: String,
    /// The plain body, always kept: what is inserted when the rich one can't be.
    pub body_text: String,
    /// The formatted body, `None` when plain.
    pub rich: Option<RichDoc>,
}

/// One template, as the app shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    pub id: TemplateId,
    pub name: String,
    pub subject: String,
    pub body_text: String,
    /// `None` when plain, or when the stored rich body can't be read.
    pub rich: Option<RichDoc>,
    /// Unix seconds.
    pub created_at: i64,
    /// Unix seconds.
    pub updated_at: i64,
}

fn spans_have_nul(spans: &[Span]) -> bool {
    spans
        .iter()
        .any(|s| s.text.contains('\0') || s.link.as_deref().is_some_and(|l| l.contains('\0')))
}

fn rich_has_nul(doc: &RichDoc) -> bool {
    doc.blocks.iter().any(|b| match b {
        Block::Paragraph(spans) => spans_have_nul(spans),
        Block::BulletList(items) | Block::NumberedList(items) => {
            items.iter().any(|i| spans_have_nul(i))
        }
    })
}

/// `spans` with every link `safe_link` refuses taken off.
fn safe_spans(spans: &[Span]) -> Vec<Span> {
    spans
        .iter()
        .map(|s| Span {
            link: s.link.as_deref().and_then(safe_link).map(str::to_owned),
            ..s.clone()
        })
        .collect()
}

/// `doc` with every link `safe_link` refuses taken off.
fn safe_links(doc: &RichDoc) -> RichDoc {
    RichDoc {
        blocks: doc
            .blocks
            .iter()
            .map(|b| match b {
                Block::Paragraph(spans) => Block::Paragraph(safe_spans(spans)),
                Block::BulletList(items) => {
                    Block::BulletList(items.iter().map(|i| safe_spans(i)).collect())
                }
                Block::NumberedList(items) => {
                    Block::NumberedList(items.iter().map(|i| safe_spans(i)).collect())
                }
            })
            .collect(),
    }
}

/// The fields to store for `input`, or why it can't be.
fn checked(input: &TemplateInput) -> Result<TemplateFields, TemplateError> {
    let name = input.name.trim();
    if name.is_empty() {
        return Err(TemplateError::NameEmpty);
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(TemplateError::NameTooLong);
    }
    if name.chars().any(char::is_control) {
        return Err(TemplateError::BadContent);
    }
    // A subject is one header line: line breaks go (RFC 5322 §2.2).
    let subject: String = input
        .subject
        .chars()
        .filter(|c| *c != '\r' && *c != '\n')
        .collect();
    if subject.len() > MAX_SUBJECT_BYTES {
        return Err(TemplateError::SubjectTooLong);
    }
    if input.body_text.len() > MAX_BODY_TEXT_BYTES {
        return Err(TemplateError::BodyTooLarge);
    }
    if subject.contains('\0')
        || input.body_text.contains('\0')
        || input.rich.as_ref().is_some_and(rich_has_nul)
    {
        return Err(TemplateError::BadContent);
    }
    let body_rich = match &input.rich {
        Some(doc) => {
            let json = rich_to_json(&safe_links(doc));
            if json.len() > MAX_BODY_RICH_BYTES {
                return Err(TemplateError::BodyTooLarge);
            }
            Some(json)
        }
        None => None,
    };
    Ok(TemplateFields {
        name: name.to_owned(),
        subject,
        body_text: input.body_text.clone(),
        body_rich,
    })
}

fn template(t: StoredTemplate) -> Template {
    Template {
        id: t.id,
        rich: t.fields.body_rich.as_deref().and_then(rich_from_json),
        name: t.fields.name,
        subject: t.fields.subject,
        body_text: t.fields.body_text,
        created_at: t.created_at,
        updated_at: t.updated_at,
    }
}

/// Every template, by name ignoring ASCII case (`COLLATE NOCASE`: "émile"
/// sorts after "zebra"), then oldest first among equal names.
pub fn list(store: &Store) -> Result<Vec<Template>, TemplateError> {
    Ok(store.list_templates()?.into_iter().map(template).collect())
}

/// One template.
pub fn get(store: &Store, id: TemplateId) -> Result<Template, TemplateError> {
    store
        .get_template(id)?
        .map(template)
        .ok_or(TemplateError::NotFound)
}

/// Stores a new template. Two may share a name.
pub fn create(store: &Store, input: &TemplateInput, now: i64) -> Result<TemplateId, TemplateError> {
    Ok(store.create_template(&checked(input)?, now)?)
}

/// Replaces a template's name, subject and body.
pub fn update(
    store: &Store,
    id: TemplateId,
    input: &TemplateInput,
    now: i64,
) -> Result<(), TemplateError> {
    if store.update_template(id, &checked(input)?, now)? {
        Ok(())
    } else {
        Err(TemplateError::NotFound)
    }
}

/// Deletes a template and returns it as it was, for Undo ([`restore`]).
pub fn delete(store: &Store, id: TemplateId) -> Result<Template, TemplateError> {
    store
        .delete_template(id)?
        .map(template)
        .ok_or(TemplateError::NotFound)
}

/// Puts a deleted template back under its id, with its timestamps (Undo).
/// Checked like a new one. If it is already there (Undo tapped twice),
/// nothing changes.
pub fn restore(store: &Store, t: &Template) -> Result<(), TemplateError> {
    let fields = checked(&TemplateInput {
        name: t.name.clone(),
        subject: t.subject.clone(),
        body_text: t.body_text.clone(),
        rich: t.rich.clone(),
    })?;
    store.restore_template(&StoredTemplate {
        id: t.id,
        fields,
        created_at: t.created_at,
        updated_at: t.updated_at,
    })?;
    Ok(())
}

#[cfg(test)]
#[path = "templates_tests.rs"]
mod tests;
