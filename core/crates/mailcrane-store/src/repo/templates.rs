//! Templates and canned replies (#253). See `migrations/0082_templates.sql`.
//! Values arrive checked by mailcrane-core (`templates`); the store keeps
//! them as they are.

use crate::{Store, StoreError};
use rusqlite::{params, OptionalExtension, Row};

/// A template's id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TemplateId(pub i64);

/// What a template holds, as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateFields {
    pub name: String,
    pub subject: String,
    pub body_text: String,
    /// The rich body as the drafts' `rich_json`, `None` when plain.
    pub body_rich: Option<String>,
}

/// One stored template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredTemplate {
    pub id: TemplateId,
    pub fields: TemplateFields,
    /// Unix seconds.
    pub created_at: i64,
    /// Unix seconds.
    pub updated_at: i64,
}

const COLUMNS: &str = "id, name, subject, body_text, body_rich, created_at, updated_at";

fn template(r: &Row<'_>) -> rusqlite::Result<StoredTemplate> {
    Ok(StoredTemplate {
        id: TemplateId(r.get(0)?),
        fields: TemplateFields {
            name: r.get(1)?,
            subject: r.get(2)?,
            body_text: r.get(3)?,
            body_rich: r.get(4)?,
        },
        created_at: r.get(5)?,
        updated_at: r.get(6)?,
    })
}

impl Store {
    /// Stores a new template. Returns its id.
    pub fn create_template(
        &self,
        fields: &TemplateFields,
        now: i64,
    ) -> Result<TemplateId, StoreError> {
        self.conn.execute(
            "INSERT INTO templates (name, subject, body_text, body_rich, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            params![
                fields.name,
                fields.subject,
                fields.body_text,
                fields.body_rich,
                now
            ],
        )?;
        Ok(TemplateId(self.conn.last_insert_rowid()))
    }

    /// Replaces a template's fields; `created_at` stays. Returns whether it existed.
    pub fn update_template(
        &self,
        id: TemplateId,
        fields: &TemplateFields,
        now: i64,
    ) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE templates SET name = ?2, subject = ?3, body_text = ?4, body_rich = ?5, \
             updated_at = ?6 WHERE id = ?1",
            params![
                id.0,
                fields.name,
                fields.subject,
                fields.body_text,
                fields.body_rich,
                now
            ],
        )?;
        Ok(n > 0)
    }

    /// Deletes a template and returns it as it was (for Undo), or `None` if
    /// there was none.
    pub fn delete_template(&self, id: TemplateId) -> Result<Option<StoredTemplate>, StoreError> {
        // A write transaction from the start: a deferred one would take a
        // read snapshot and fail at once on the upgrade if sync committed
        // in between (see `write_tx`).
        let tx = self.write_tx()?;
        let found = tx
            .query_row(
                &format!("SELECT {COLUMNS} FROM templates WHERE id = ?1"),
                params![id.0],
                template,
            )
            .optional()?;
        if found.is_some() {
            tx.execute("DELETE FROM templates WHERE id = ?1", params![id.0])?;
        }
        tx.commit()?;
        Ok(found)
    }

    /// Puts a deleted template back with its id and timestamps (Undo).
    /// Returns `false`, changing nothing, if a template with that id exists.
    pub fn restore_template(&self, template: &StoredTemplate) -> Result<bool, StoreError> {
        let f = &template.fields;
        let n = self.conn.execute(
            "INSERT OR IGNORE INTO templates \
             (id, name, subject, body_text, body_rich, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                template.id.0,
                f.name,
                f.subject,
                f.body_text,
                f.body_rich,
                template.created_at,
                template.updated_at
            ],
        )?;
        Ok(n > 0)
    }

    /// One template.
    pub fn get_template(&self, id: TemplateId) -> Result<Option<StoredTemplate>, StoreError> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM templates WHERE id = ?1"),
                params![id.0],
                template,
            )
            .optional()?)
    }

    /// Every template, by name ignoring ASCII case (`COLLATE NOCASE`), then oldest first among
    /// equal names. One query.
    pub fn list_templates(&self) -> Result<Vec<StoredTemplate>, StoreError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM templates ORDER BY name COLLATE NOCASE, id"
        ))?;
        let rows = stmt.query_map([], template)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}
