//! Templates and canned replies for the apps (#253). Global to the app. A
//! template's `rich` is the same `RichDoc` a draft carries, so inserting one
//! into compose and saving the draft keeps its formatting as it is.

use crate::actions::now;
use crate::compose::RichDoc;
use mailcrane_core::templates::{self, TemplateError};
use mailcrane_store::{Store, TemplateId};

/// Why a template call failed. Nothing was changed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum TemplateFailure {
    /// The name is empty or only spaces.
    #[error("the name is empty")]
    NameEmpty,
    /// The name is over 200 characters.
    #[error("the name is too long")]
    NameTooLong,
    /// The subject is over 998 bytes.
    #[error("the subject is too long")]
    SubjectTooLong,
    /// The plain body is over 64 KiB, or the formatted one over 256 KiB.
    #[error("the body is too large")]
    BodyTooLarge,
    /// A NUL anywhere, or a control character in the name.
    #[error("the template holds characters it can't")]
    BadContent,
    /// No template has that id.
    #[error("not found")]
    NotFound,
    /// The local database failed.
    #[error("storage failure")]
    Storage,
}

impl From<TemplateError> for TemplateFailure {
    fn from(e: TemplateError) -> Self {
        match e {
            TemplateError::NameEmpty => Self::NameEmpty,
            TemplateError::NameTooLong => Self::NameTooLong,
            TemplateError::SubjectTooLong => Self::SubjectTooLong,
            TemplateError::BodyTooLarge => Self::BodyTooLarge,
            TemplateError::BadContent => Self::BadContent,
            TemplateError::NotFound => Self::NotFound,
            TemplateError::Store(_) => Self::Storage,
        }
    }
}

/// One template.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Template {
    pub id: i64,
    pub name: String,
    /// Empty when the template sets no subject.
    pub subject: String,
    /// The plain body: what is inserted when `rich` is `None`.
    pub body_text: String,
    /// The formatted body, `None` when plain.
    pub rich: Option<RichDoc>,
    /// Unix seconds; kept so `restore_template` can put it back as it was.
    pub created_at: i64,
    /// Unix seconds.
    pub updated_at: i64,
}

/// What the user wrote for a template.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TemplateInput {
    pub name: String,
    pub subject: String,
    /// Keep it the plain version of `rich` (`rich_to_plain`).
    pub body_text: String,
    pub rich: Option<RichDoc>,
}

fn open(db_path: &str) -> Result<Store, TemplateFailure> {
    Store::open(db_path).map_err(|_| TemplateFailure::Storage)
}

impl From<templates::Template> for Template {
    fn from(t: templates::Template) -> Self {
        Self {
            id: t.id.0,
            name: t.name,
            subject: t.subject,
            body_text: t.body_text,
            rich: t.rich.map(Into::into),
            created_at: t.created_at,
            updated_at: t.updated_at,
        }
    }
}

impl From<TemplateInput> for templates::TemplateInput {
    fn from(t: TemplateInput) -> Self {
        Self {
            name: t.name,
            subject: t.subject,
            body_text: t.body_text,
            rich: t.rich.map(Into::into),
        }
    }
}

/// Every template, by name ignoring case, then oldest first among equal names.
#[uniffi::export]
pub fn list_templates(db_path: String) -> Result<Vec<Template>, TemplateFailure> {
    let store = open(&db_path)?;
    Ok(templates::list(&store)?
        .into_iter()
        .map(Into::into)
        .collect())
}

/// One template.
#[uniffi::export]
pub fn get_template(db_path: String, id: i64) -> Result<Template, TemplateFailure> {
    let store = open(&db_path)?;
    Ok(templates::get(&store, TemplateId(id))?.into())
}

/// Stores a new template and returns it. Two templates may share a name.
#[uniffi::export]
pub fn create_template(db_path: String, input: TemplateInput) -> Result<Template, TemplateFailure> {
    let store = open(&db_path)?;
    let id = templates::create(&store, &input.into(), now())?;
    Ok(templates::get(&store, id)?.into())
}

/// Replaces a template's name, subject and body, and returns it.
#[uniffi::export]
pub fn update_template(
    db_path: String,
    id: i64,
    input: TemplateInput,
) -> Result<Template, TemplateFailure> {
    let store = open(&db_path)?;
    templates::update(&store, TemplateId(id), &input.into(), now())?;
    Ok(templates::get(&store, TemplateId(id))?.into())
}

/// Deletes a template and returns it as it was: pass it to
/// `restore_template` for Undo.
#[uniffi::export]
pub fn delete_template(db_path: String, id: i64) -> Result<Template, TemplateFailure> {
    let store = open(&db_path)?;
    Ok(templates::delete(&store, TemplateId(id))?.into())
}

/// Undo of `delete_template`: puts the template back with its id and times.
/// Doing it twice changes nothing.
#[uniffi::export]
pub fn restore_template(db_path: String, template: Template) -> Result<(), TemplateFailure> {
    let store = open(&db_path)?;
    let t = templates::Template {
        id: TemplateId(template.id),
        name: template.name,
        subject: template.subject,
        body_text: template.body_text,
        rich: template.rich.map(Into::into),
        created_at: template.created_at,
        updated_at: template.updated_at,
    };
    Ok(templates::restore(&store, &t)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compose::{ComposeDraft, RichBlock, RichSpan};
    use crate::drafts::{get_draft, save_draft};
    use mailcrane_store::{NewAccount, Security};

    fn setup() -> (tempfile::TempDir, String, i64) {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("t.db").to_string_lossy().into_owned();
        let account = Store::open(&path)
            .expect("store")
            .insert_account(&NewAccount {
                display_name: "Ann".into(),
                email: "ann@example.org".into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: "ann".into(),
            })
            .expect("account")
            .0;
        (dir, path, account)
    }

    fn span(text: &str, bold: bool, italic: bool, link: Option<&str>) -> RichSpan {
        RichSpan {
            text: text.into(),
            bold,
            italic,
            link: link.map(Into::into),
        }
    }

    /// Bold, italic, a link, bullets and a numbered list.
    fn rich() -> RichDoc {
        RichDoc {
            blocks: vec![
                RichBlock::Paragraph {
                    spans: vec![
                        span("Hello ", true, false, None),
                        span("there", false, true, None),
                        span(" link", false, false, Some("https://example.org/")),
                    ],
                },
                RichBlock::BulletList {
                    items: vec![
                        vec![span("a", false, false, None)],
                        vec![span("b", true, true, None)],
                    ],
                },
                RichBlock::NumberedList {
                    items: vec![vec![span("one", false, false, None)]],
                },
            ],
        }
    }

    fn input(name: &str) -> TemplateInput {
        TemplateInput {
            name: name.into(),
            subject: "Re: hours".into(),
            body_text: "Hello there link".into(),
            rich: Some(rich()),
        }
    }

    #[test]
    fn a_created_template_reads_back_with_every_style() {
        let (_dir, path, _) = setup();
        let made = create_template(path.clone(), input("Hours 🕘")).expect("created");
        let read = get_template(path.clone(), made.id).expect("read");
        assert_eq!(read, made);
        assert_eq!(
            (read.name.as_str(), read.subject.as_str(), read.rich),
            ("Hours 🕘", "Re: hours", Some(rich()))
        );
        assert_eq!(list_templates(path).expect("list"), vec![made]);
    }

    #[test]
    fn an_update_keeps_created_at() {
        let (_dir, path, _) = setup();
        let made = create_template(path.clone(), input("A")).expect("created");
        let changed = update_template(
            path.clone(),
            made.id,
            TemplateInput {
                rich: None,
                ..input("B")
            },
        )
        .expect("updated");
        assert_eq!(
            (
                changed.id,
                changed.name.as_str(),
                changed.rich,
                changed.created_at
            ),
            (made.id, "B", None, made.created_at)
        );
        assert!(changed.updated_at >= made.updated_at);
    }

    #[test]
    fn delete_then_restore_gives_back_the_same_list() {
        let (_dir, path, _) = setup();
        create_template(path.clone(), input("A")).expect("a");
        let b = create_template(path.clone(), input("B")).expect("b");
        let before = list_templates(path.clone()).expect("list");
        let gone = delete_template(path.clone(), b.id).expect("deleted");
        assert_eq!(gone, b);
        assert_eq!(list_templates(path.clone()).expect("list").len(), 1);
        restore_template(path.clone(), gone.clone()).expect("restored");
        restore_template(path.clone(), gone).expect("twice is fine");
        assert_eq!(list_templates(path).expect("list"), before);
    }

    #[test]
    fn failures_map_one_to_one() {
        let (_dir, path, _) = setup();
        let cases = [
            (input("  "), TemplateFailure::NameEmpty),
            (input(&"n".repeat(201)), TemplateFailure::NameTooLong),
            (
                TemplateInput {
                    subject: "s".repeat(999),
                    ..input("S")
                },
                TemplateFailure::SubjectTooLong,
            ),
            (
                TemplateInput {
                    body_text: "b".repeat(64 * 1024 + 1),
                    ..input("S")
                },
                TemplateFailure::BodyTooLarge,
            ),
            (input("a\0"), TemplateFailure::BadContent),
        ];
        for (t, want) in cases {
            assert_eq!(create_template(path.clone(), t), Err(want));
        }
        assert_eq!(
            delete_template(path.clone(), 9),
            Err(TemplateFailure::NotFound)
        );
        assert_eq!(
            get_template(path.clone(), 9),
            Err(TemplateFailure::NotFound)
        );
        assert_eq!(
            update_template(path.clone(), 9, input("x")),
            Err(TemplateFailure::NotFound)
        );
        assert!(list_templates(path).expect("list").is_empty());
    }

    #[test]
    fn a_template_put_in_a_draft_saves_and_reads_back_as_it_is() {
        let (_dir, path, account) = setup();
        let t = create_template(path.clone(), input("Hours")).expect("created");
        let draft = ComposeDraft {
            security: Default::default(),
            keep_photo_details: false,
            priority: Default::default(),
            request_read_receipt: false,
            account_id: account,
            to: vec!["bob@example.net".into()],
            cc: vec![],
            bcc: vec![],
            subject: t.subject.clone(),
            body_text: t.body_text.clone(),
            in_reply_to: None,
            references: vec![],
            attachments: Vec::new(),
            forward_attachments_of: None,
            forward_excluded: Vec::new(),
            rich: t.rich.clone(),
            identity: None,
        };
        let id = save_draft(path.clone(), None, draft).expect("saved");
        let back = get_draft(path, id).expect("read");
        assert_eq!(back.rich, t.rich);
        assert_eq!(back.body_text, t.body_text);
    }
}
