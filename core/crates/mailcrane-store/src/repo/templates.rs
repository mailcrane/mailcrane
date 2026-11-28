//! Templates and canned replies (M4-17, #253). See
//! `migrations/0026_templates.sql`. The store saves what it's given; the
//! core checks names and bodies first (mailcrane-core's `compose::templates`).

use crate::{AccountId, Store, StoreError};
use rusqlite::{params, OptionalExtension, Row};

/// Row id of a template.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TemplateId(pub i64);

/// A saved template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    pub id: TemplateId,
    pub fields: NewTemplate,
    /// Unix seconds.
    pub created_at: i64,
    /// Unix seconds.
    pub updated_at: i64,
}

/// What a template holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewTemplate {
    pub name: String,
    /// Fills in an empty subject when the template is inserted.
    pub subject: Option<String>,
    pub body_text: String,
    /// The rich-text version, if it was saved from a rich-text draft: the
    /// editor's document as JSON, never HTML. The core parses it defensively,
    /// since a restored backup can hold anything.
    pub body_rich: Option<String>,
    /// `None`: offered for every account.
    pub account_id: Option<AccountId>,
}

const COLUMNS: &str = "id, name, subject, body_text, body_rich, account_id, created_at, updated_at";

fn from_row(r: &Row<'_>) -> rusqlite::Result<Template> {
    Ok(Template {
        id: TemplateId(r.get(0)?),
        fields: NewTemplate {
            name: r.get(1)?,
            subject: r.get(2)?,
            body_text: r.get(3)?,
            body_rich: r.get(4)?,
            account_id: r.get::<_, Option<i64>>(5)?.map(AccountId),
        },
        created_at: r.get(6)?,
        updated_at: r.get(7)?,
    })
}

impl Store {
    /// Saves a new template at `now` (unix seconds).
    pub fn insert_template(&self, t: &NewTemplate, now: i64) -> Result<TemplateId, StoreError> {
        let tx = self.write_tx()?;
        tx.execute(
            "INSERT INTO templates \
             (name, subject, body_text, body_rich, account_id, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
            params![
                t.name,
                t.subject,
                t.body_text,
                t.body_rich,
                t.account_id.map(|a| a.0),
                now
            ],
        )?;
        let id = TemplateId(tx.last_insert_rowid());
        tx.commit()?;
        Ok(id)
    }

    /// Replaces a template's fields. `false` if it's gone.
    pub fn update_template(
        &self,
        id: TemplateId,
        t: &NewTemplate,
        now: i64,
    ) -> Result<bool, StoreError> {
        let tx = self.write_tx()?;
        let changed = tx.execute(
            "UPDATE templates SET name = ?2, subject = ?3, body_text = ?4, body_rich = ?5, \
             account_id = ?6, updated_at = ?7 WHERE id = ?1",
            params![
                id.0,
                t.name,
                t.subject,
                t.body_text,
                t.body_rich,
                t.account_id.map(|a| a.0),
                now
            ],
        )?;
        tx.commit()?;
        Ok(changed > 0)
    }

    /// Deletes a template. `false` if it was already gone.
    pub fn delete_template(&self, id: TemplateId) -> Result<bool, StoreError> {
        let tx = self.write_tx()?;
        let changed = tx.execute("DELETE FROM templates WHERE id = ?1", params![id.0])?;
        tx.commit()?;
        Ok(changed > 0)
    }

    /// One template, or `None`.
    pub fn get_template(&self, id: TemplateId) -> Result<Option<Template>, StoreError> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM templates WHERE id = ?1"),
                params![id.0],
                from_row,
            )
            .optional()?)
    }

    /// The templates offered for `account`: its own and those for every
    /// account. `None`: every template, for Settings. By name, ignoring case.
    pub fn list_templates(&self, account: Option<AccountId>) -> Result<Vec<Template>, StoreError> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM templates \
             WHERE ?1 IS NULL OR account_id IS NULL OR account_id = ?1 \
             ORDER BY name COLLATE NOCASE, id"
        ))?;
        let rows = stmt.query_map(params![account.map(|a| a.0)], from_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NewAccount, Security};

    fn account(store: &Store, email: &str) -> AccountId {
        store
            .insert_account(&NewAccount {
                display_name: email.into(),
                email: email.into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: email.into(),
            })
            .expect("account")
    }

    fn template(name: &str, account_id: Option<AccountId>) -> NewTemplate {
        NewTemplate {
            name: name.into(),
            subject: None,
            body_text: format!("Text of {name}"),
            body_rich: None,
            account_id,
        }
    }

    #[test]
    fn saved_templates_list_by_name_and_round_trip() {
        let store = Store::open_in_memory().expect("store");
        let mut thanks = template("thanks", None);
        thanks.subject = Some("Thank you".into());
        thanks.body_rich = Some(r#"{"blocks":[]}"#.into());
        let b = store
            .insert_template(&template("Busy", None), 10)
            .expect("b");
        let t = store.insert_template(&thanks, 11).expect("t");
        let listed = store.list_templates(None).expect("list");
        assert_eq!(
            listed
                .iter()
                .map(|t| t.fields.name.as_str())
                .collect::<Vec<_>>(),
            ["Busy", "thanks"],
            "by name, ignoring case"
        );
        let got = store.get_template(t).expect("get").expect("there");
        assert_eq!(got.fields, thanks);
        assert_eq!((got.created_at, got.updated_at), (11, 11));
        assert!(store
            .get_template(TemplateId(b.0 + 100))
            .expect("get")
            .is_none());
    }

    #[test]
    fn an_account_sees_its_own_templates_and_the_shared_ones() {
        let store = Store::open_in_memory().expect("store");
        let a = account(&store, "a@example.org");
        let b = account(&store, "b@example.org");
        store
            .insert_template(&template("Shared", None), 1)
            .expect("shared");
        store
            .insert_template(&template("A only", Some(a)), 1)
            .expect("a");
        store
            .insert_template(&template("B only", Some(b)), 1)
            .expect("b");
        let names = |account| {
            store
                .list_templates(account)
                .expect("list")
                .into_iter()
                .map(|t| t.fields.name)
                .collect::<Vec<_>>()
        };
        assert_eq!(names(Some(a)), ["A only", "Shared"]);
        assert_eq!(names(Some(b)), ["B only", "Shared"]);
        assert_eq!(names(None), ["A only", "B only", "Shared"]);
    }

    #[test]
    fn edits_and_deletes_keep_and_report() {
        let store = Store::open_in_memory().expect("store");
        let id = store
            .insert_template(&template("Old", None), 5)
            .expect("insert");
        let renamed = template("New", None);
        assert!(store.update_template(id, &renamed, 9).expect("update"));
        let got = store.get_template(id).expect("get").expect("there");
        assert_eq!(got.fields.name, "New");
        assert_eq!((got.created_at, got.updated_at), (5, 9));
        assert!(store.delete_template(id).expect("delete"));
        assert!(!store.delete_template(id).expect("again"), "already gone");
        assert!(!store.update_template(id, &renamed, 10).expect("gone"));
    }

    #[test]
    fn an_accounts_templates_go_with_it() {
        let store = Store::open_in_memory().expect("store");
        let a = account(&store, "a@example.org");
        store
            .insert_template(&template("A only", Some(a)), 1)
            .expect("a");
        store
            .insert_template(&template("Shared", None), 1)
            .expect("shared");
        store.delete_account(a).expect("delete account");
        let left: Vec<_> = store
            .list_templates(None)
            .expect("list")
            .into_iter()
            .map(|t| t.fields.name)
            .collect();
        assert_eq!(left, ["Shared"]);
    }
}
