use std::collections::HashMap;

use rusqlite::{Connection, params};
use serde::Serialize;

pub use super::SecureBody;
use super::{
    Change, expect_changed,
    secrets::{self as stored, Owner, Spans},
};
use crate::{error::AppResult, secrets};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemSummary {
    pub id: i64,
    pub project_id: i64,
    pub folder_id: Option<i64>,
    pub title: String,
    /// The whole body is encrypted.
    pub secure: bool,
    /// A plain body with `` `!...!` `` spans encrypted separately (see `secrets`).
    pub has_secrets: bool,
    pub tags: Vec<String>,
    pub updated_at: i64,
    pub created_at: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    #[serde(flatten)]
    pub summary: ItemSummary,
    /// `None` for secure items. For items with inline secrets this is the positional template
    /// (`` `!0!` ``, `` `!1!` ``, …); the full text goes through `reveal_item`.
    pub body: Option<String>,
}

pub enum Body {
    Plain(String),
    Secure(SecureBody),
    /// Readable positional template plus its sealed secrets.
    Inline {
        template: String,
        secrets: Spans,
    },
}

/// What `reveal_item` needs to rebuild the plaintext.
pub enum Encrypted {
    Secure(SecureBody),
    Inline { template: String, spans: Spans },
}

pub struct ItemRecord<'a> {
    pub project_id: i64,
    pub folder_id: Option<i64>,
    pub title: &'a str,
    pub body: &'a Body,
    pub tags: &'a [String],
}

/// Read by name in `to_summary`, so adding or reordering columns can't shift values.
fn summary_columns() -> String {
    format!(
        "id, project_id, folder_id, title, secure, updated_at, created_at,
         secure = 0 AND (ciphertext IS NOT NULL OR {}) AS has_secrets",
        stored::exists_sql("item", "items.id")
    )
}

fn to_summary(row: &rusqlite::Row) -> rusqlite::Result<ItemSummary> {
    Ok(ItemSummary {
        id: row.get("id")?,
        project_id: row.get("project_id")?,
        folder_id: row.get("folder_id")?,
        title: row.get("title")?,
        secure: row.get("secure")?,
        has_secrets: row.get("has_secrets")?,
        tags: Vec::new(),
        updated_at: row.get("updated_at")?,
        created_at: row.get("created_at")?,
    })
}

pub fn list(conn: &Connection) -> AppResult<Vec<ItemSummary>> {
    let mut tags = all_tags(conn)?;
    let mut stmt = conn.prepare(&format!(
        "SELECT {} FROM items ORDER BY title COLLATE NOCASE",
        summary_columns()
    ))?;
    let rows = stmt.query_map([], to_summary)?;
    rows.map(|row| {
        let mut item = row?;
        item.tags = tags.remove(&item.id).unwrap_or_default();
        Ok(item)
    })
    .collect()
}

pub fn get(conn: &Connection, id: i64) -> AppResult<Item> {
    let (mut summary, body) = conn.query_row(
        &format!(
            "SELECT {}, body FROM items WHERE id = ?1",
            summary_columns()
        ),
        [id],
        |row| Ok((to_summary(row)?, row.get::<_, Option<String>>("body")?)),
    )?;
    summary.tags = tags_of(conn, id)?;
    let body = match body {
        Some(_) if summary.secure => None,
        body => body.map(|body| stored::positional_text(&body)),
    };
    Ok(Item { summary, body })
}

pub fn summary(conn: &Connection, id: i64) -> AppResult<ItemSummary> {
    Ok(get(conn, id)?.summary)
}

/// A note's sealed content: a secure body, or a template with its secrets. `NotFound` for a
/// note without secrets.
pub fn encrypted(conn: &Connection, id: i64) -> AppResult<Encrypted> {
    let secure: bool = conn.query_row("SELECT secure FROM items WHERE id = ?1", [id], |row| {
        row.get("secure")
    })?;
    if secure {
        return Ok(Encrypted::Secure(conn.query_row(
            "SELECT nonce, ciphertext FROM items WHERE id = ?1",
            [id],
            |row| {
                Ok(SecureBody {
                    nonce: row.get("nonce")?,
                    ciphertext: row.get("ciphertext")?,
                })
            },
        )?));
    }
    match stored::load(conn, Owner::Item(id))? {
        (template, Some(spans)) => Ok(Encrypted::Inline { template, spans }),
        (_, None) => Err(crate::error::AppError::NotFound),
    }
}

/// Writes a note's body: the secure columns, or its text and secret records.
pub(super) fn store_body(conn: &Connection, id: i64, body: &Body, now: i64) -> AppResult<()> {
    let owner = Owner::Item(id);
    let (secure, nonce, ciphertext) = match body {
        Body::Secure(s) => (true, Some(&s.nonce), Some(&s.ciphertext)),
        _ => (false, None, None),
    };
    conn.execute(
        "UPDATE items SET secure = ?2, body = ?3, nonce = ?4, ciphertext = ?5 WHERE id = ?1",
        params![id, secure, (!secure).then_some(""), nonce, ciphertext],
    )?;
    match body {
        Body::Secure(_) => stored::write(conn, owner, "", None, now).map(|_| ()),
        Body::Plain(text) => stored::store(conn, owner, text, None, now),
        Body::Inline { template, secrets } => {
            stored::store(conn, owner, template, Some(secrets), now)
        }
    }
}

pub fn insert(conn: &Connection, record: &ItemRecord, now: i64) -> AppResult<i64> {
    let tx = Change::begin(conn)?;
    tx.execute(
        "INSERT INTO items (project_id, folder_id, title, secure, body, created_at, updated_at)
         VALUES (?1, ?2, ?3, 0, '', ?4, ?4)",
        params![record.project_id, record.folder_id, record.title, now],
    )?;
    let id = tx.last_insert_rowid();
    store_body(&tx, id, record.body, now)?;
    replace_tags(&tx, id, record.tags)?;
    tx.commit()?;
    Ok(id)
}

pub fn update(conn: &Connection, id: i64, record: &ItemRecord, now: i64) -> AppResult<()> {
    let tx = Change::begin(conn)?;
    let changed = tx.execute(
        "UPDATE items SET project_id = ?2, folder_id = ?3, title = ?4, updated_at = ?5
         WHERE id = ?1",
        params![id, record.project_id, record.folder_id, record.title, now],
    )?;
    expect_changed(changed)?;
    store_body(&tx, id, record.body, now)?;
    replace_tags(&tx, id, record.tags)?;
    tx.commit()?;
    Ok(())
}

/// Copies an item, its encrypted columns, secret records (under new ids) and tags. Sharing a
/// nonce is safe because the plaintext is identical; any later edit re-encrypts afresh.
pub fn duplicate(conn: &Connection, id: i64, now: i64) -> AppResult<i64> {
    let tx = Change::begin(conn)?;
    let changed = tx.execute(
        "INSERT INTO items (project_id, folder_id, title, secure, body, nonce, ciphertext, created_at, updated_at)
         SELECT project_id, folder_id, title || ' copy', secure, body, nonce, ciphertext, ?2, ?2
         FROM items WHERE id = ?1",
        params![id, now],
    )?;
    expect_changed(changed)?;
    let copy = tx.last_insert_rowid();
    let secure: bool = tx.query_row("SELECT secure FROM items WHERE id = ?1", [id], |row| {
        row.get(0)
    })?;
    if !secure {
        stored::copy_all(&tx, Owner::Item(id), Owner::Item(copy), now)?;
    }
    tx.execute(
        "INSERT INTO item_tags (item_id, tag) SELECT ?2, tag FROM item_tags WHERE item_id = ?1",
        params![id, copy],
    )?;
    tx.commit()?;
    Ok(copy)
}

/// Moves an item to another folder or project root without touching its content.
pub fn move_to(
    conn: &Connection,
    id: i64,
    project_id: i64,
    folder_id: Option<i64>,
    now: i64,
) -> AppResult<()> {
    let changed = conn.execute(
        "UPDATE items SET project_id = ?2, folder_id = ?3, updated_at = ?4 WHERE id = ?1",
        params![id, project_id, folder_id, now],
    )?;
    expect_changed(changed)
}

/// Replaces an item's tags without touching its body.
pub fn set_tags(conn: &Connection, id: i64, tags: &[String], now: i64) -> AppResult<()> {
    let changed = conn.execute(
        "UPDATE items SET updated_at = ?2 WHERE id = ?1",
        params![id, now],
    )?;
    expect_changed(changed)?;
    replace_tags(conn, id, tags)
}

/// Renames an item without touching its body.
pub fn rename(conn: &Connection, id: i64, title: &str, now: i64) -> AppResult<()> {
    let changed = conn.execute(
        "UPDATE items SET title = ?2, updated_at = ?3 WHERE id = ?1",
        params![id, title, now],
    )?;
    expect_changed(changed)
}

pub fn delete(conn: &Connection, id: i64) -> AppResult<()> {
    expect_changed(conn.execute("DELETE FROM items WHERE id = ?1", [id])?)
}

/// The text of every note that isn't secure: plain bodies, or positional templates whose
/// secrets are `` `!n!` `` markers. Nothing here is decrypted.
pub fn templates(conn: &Connection) -> AppResult<Vec<(i64, String)>> {
    let mut stmt = conn.prepare("SELECT id, body FROM items WHERE secure = 0 AND body != ''")?;
    let rows = stmt.query_map([], |row| {
        let body: String = row.get("body")?;
        Ok((row.get("id")?, stored::positional_text(&body)))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Ids of readable notes whose text contains `query`, case-insensitively. Secure bodies and the
/// secrets inside templates are never searched.
pub fn search_bodies(conn: &Connection, query: &str) -> AppResult<Vec<i64>> {
    let query = query.to_lowercase();
    let mut stmt = conn.prepare("SELECT id, body FROM items WHERE secure = 0 AND body != ''")?;
    let mut rows = stmt.query([])?;
    let mut ids = Vec::new();
    while let Some(row) = rows.next()? {
        let body: String = row.get("body")?;
        if secrets::strip_markers(&body)
            .to_lowercase()
            .contains(&query)
        {
            ids.push(row.get("id")?);
        }
    }
    Ok(ids)
}

fn replace_tags(conn: &Connection, id: i64, tags: &[String]) -> AppResult<()> {
    conn.execute("DELETE FROM item_tags WHERE item_id = ?1", [id])?;
    let mut stmt = conn.prepare("INSERT INTO item_tags (item_id, tag) VALUES (?1, ?2)")?;
    for tag in tags {
        stmt.execute(params![id, tag])?;
    }
    Ok(())
}

fn tags_of(conn: &Connection, id: i64) -> AppResult<Vec<String>> {
    let mut stmt =
        conn.prepare("SELECT tag FROM item_tags WHERE item_id = ?1 ORDER BY tag COLLATE NOCASE")?;
    let rows = stmt.query_map([id], |row| row.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub(super) fn all_tags(conn: &Connection) -> AppResult<HashMap<i64, Vec<String>>> {
    let mut stmt =
        conn.prepare("SELECT item_id, tag FROM item_tags ORDER BY tag COLLATE NOCASE")?;
    let mut rows = stmt.query([])?;
    let mut tags: HashMap<i64, Vec<String>> = HashMap::new();
    while let Some(row) = rows.next()? {
        tags.entry(row.get("item_id")?)
            .or_default()
            .push(row.get("tag")?);
    }
    Ok(tags)
}

/// Trims each `/`-separated segment, drops empty segments and duplicates.
/// `" infra / / ssh "` becomes `"infra/ssh"`.
pub fn normalize_tags(raw: &[String]) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    for tag in raw {
        let normalized = tag
            .split('/')
            .map(str::trim)
            .filter(|segment| !segment.is_empty())
            .collect::<Vec<_>>()
            .join("/");
        if !normalized.is_empty() && !tags.contains(&normalized) {
            tags.push(normalized);
        }
    }
    tags
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{folders, open_in_memory, projects};

    #[test]
    fn normalizes_tags() {
        let raw = [" infra / / ssh ", "infra/ssh", "", "/", "aws"].map(String::from);
        assert_eq!(normalize_tags(&raw), vec!["infra/ssh", "aws"]);
    }

    #[test]
    fn duplicates_items_and_cascades_folder_deletes() {
        let conn = open_in_memory();
        let project = projects::insert(&conn, "Acme", "", 0).unwrap();
        let parent = folders::insert(&conn, project, None, "Infra", 0).unwrap();
        let child = folders::insert(&conn, project, Some(parent), "AWS", 0).unwrap();
        let body = Body::Plain("hello".into());
        let tags = ["aws".to_string()];
        let record = ItemRecord {
            project_id: project,
            folder_id: Some(child),
            title: "Console",
            body: &body,
            tags: &tags,
        };
        insert(&conn, &record, 0).unwrap();

        let copy = duplicate(&conn, list(&conn).unwrap()[0].id, 1).unwrap();
        let copied = get(&conn, copy).unwrap();
        assert_eq!(copied.summary.title, "Console copy");
        assert_eq!(copied.summary.tags, vec!["aws"]);
        assert_eq!(copied.body.as_deref(), Some("hello"));

        // Moving the parent to another project carries the nested folder and item along.
        let other = projects::insert(&conn, "Other", "", 0).unwrap();
        folders::move_to(&conn, parent, other, None).unwrap();
        assert_eq!(
            folders::subtree(&conn, parent).unwrap(),
            vec![parent, child]
        );
        assert_eq!(folders::project_of(&conn, child).unwrap(), other);
        assert!(list(&conn).unwrap().iter().all(|i| i.project_id == other));

        folders::delete(&conn, parent).unwrap();

        assert!(list(&conn).unwrap().is_empty());
        assert!(all_tags(&conn).unwrap().is_empty());
    }

    #[test]
    fn searches_readable_bodies_only() {
        let conn = open_in_memory();
        let project = projects::insert(&conn, "Acme", "", 0).unwrap();
        let bodies = [
            Body::Plain("Host: DB.example.com".into()),
            Body::Inline {
                template: "pass: `!0!`".into(),
                secrets: Spans::Legacy(SecureBody {
                    nonce: vec![0],
                    ciphertext: vec![0],
                }),
            },
            Body::Secure(SecureBody {
                nonce: vec![0],
                ciphertext: vec![0],
            }),
        ];
        let ids: Vec<i64> = bodies
            .iter()
            .map(|body| {
                let record = ItemRecord {
                    project_id: project,
                    folder_id: None,
                    title: "Note",
                    body,
                    tags: &[],
                };
                insert(&conn, &record, 0).unwrap()
            })
            .collect();

        assert_eq!(search_bodies(&conn, "db.EXAMPLE").unwrap(), [ids[0]]);
        assert_eq!(search_bodies(&conn, "pass").unwrap(), [ids[1]]);
        assert!(search_bodies(&conn, "0").unwrap().is_empty());
    }
}
