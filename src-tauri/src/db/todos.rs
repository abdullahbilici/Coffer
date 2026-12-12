use rusqlite::{Connection, params};
use serde::Serialize;

use super::{
    Change, expect_changed,
    secrets::{self as stored, Owner, Spans},
};
use crate::error::AppResult;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Todo {
    pub id: i64,
    /// `None` for a general todo.
    pub project_id: Option<i64>,
    /// An optional linked note.
    pub item_id: Option<i64>,
    pub title: String,
    /// Markdown. With inline secrets this is the positional `` `!0!` ``-marker template; the full text
    /// goes through `reveal_todo`.
    pub description: String,
    pub has_secrets: bool,
    /// `YYYY-MM-DD`.
    pub due_date: Option<String>,
    pub done: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

pub struct TodoRecord<'a> {
    pub project_id: Option<i64>,
    pub item_id: Option<i64>,
    pub title: &'a str,
    /// Plain text or a positional marker template.
    pub description: &'a str,
    pub secrets: Option<&'a Spans>,
    pub due_date: Option<&'a str>,
}

fn columns() -> String {
    format!(
        "id, project_id, item_id, title, description, due_date, done, created_at, updated_at,
         ciphertext IS NOT NULL AS sealed_list,
         (ciphertext IS NOT NULL OR {}) AS has_secrets",
        stored::exists_sql("todo", "todos.id")
    )
}

/// A todo row with its description as stored, and whether that is a sealed list.
fn to_todo(row: &rusqlite::Row) -> rusqlite::Result<(Todo, bool)> {
    Ok((
        Todo {
            id: row.get("id")?,
            project_id: row.get("project_id")?,
            item_id: row.get("item_id")?,
            title: row.get("title")?,
            description: row.get("description")?,
            has_secrets: row.get("has_secrets")?,
            due_date: row.get("due_date")?,
            done: row.get("done")?,
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
        },
        row.get("sealed_list")?,
    ))
}

/// The todo with its description as the app reads it (empty secrets as `` `!!` ``).
fn readable(conn: &Connection, (mut todo, legacy): (Todo, bool)) -> AppResult<Todo> {
    todo.description =
        stored::positional_text(conn, std::mem::take(&mut todo.description), legacy)?;
    Ok(todo)
}

/// Todos by due date (undated last), then by creation.
pub fn list(conn: &Connection) -> AppResult<Vec<Todo>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {} FROM todos ORDER BY due_date IS NULL, due_date, created_at",
        columns()
    ))?;
    let rows: Vec<(Todo, bool)> = stmt.query_map([], to_todo)?.collect::<Result<_, _>>()?;
    rows.into_iter().map(|row| readable(conn, row)).collect()
}

pub fn get(conn: &Connection, id: i64) -> AppResult<Todo> {
    let row = conn.query_row(
        &format!("SELECT {} FROM todos WHERE id = ?1", columns()),
        [id],
        to_todo,
    )?;
    readable(conn, row)
}

pub fn insert(conn: &Connection, record: &TodoRecord, now: i64) -> AppResult<i64> {
    let tx = Change::begin(conn)?;
    tx.execute(
        "INSERT INTO todos (project_id, item_id, title, due_date, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
        params![
            record.project_id,
            record.item_id,
            record.title,
            record.due_date,
            now
        ],
    )?;
    let id = tx.last_insert_rowid();
    stored::store(
        &tx,
        Owner::Todo(id),
        record.description,
        record.secrets,
        now,
    )?;
    tx.commit()?;
    Ok(id)
}

pub fn update(conn: &Connection, id: i64, record: &TodoRecord, now: i64) -> AppResult<()> {
    let tx = Change::begin(conn)?;
    let changed = tx.execute(
        "UPDATE todos SET project_id = ?2, item_id = ?3, title = ?4, due_date = ?5,
         updated_at = ?6 WHERE id = ?1",
        params![
            id,
            record.project_id,
            record.item_id,
            record.title,
            record.due_date,
            now
        ],
    )?;
    expect_changed(changed)?;
    stored::store(
        &tx,
        Owner::Todo(id),
        record.description,
        record.secrets,
        now,
    )?;
    tx.commit()?;
    Ok(())
}

/// Changes a todo's title, project, due date and linked note, leaving its description.
pub fn set_fields(
    conn: &Connection,
    id: i64,
    title: &str,
    project_id: Option<i64>,
    due_date: Option<&str>,
    item_id: Option<i64>,
    now: i64,
) -> AppResult<()> {
    let changed = conn.execute(
        "UPDATE todos SET title = ?2, project_id = ?3, due_date = ?4, item_id = ?5,
         updated_at = ?6 WHERE id = ?1",
        params![id, title, project_id, due_date, item_id, now],
    )?;
    expect_changed(changed)
}

pub fn set_done(conn: &Connection, id: i64, done: bool, now: i64) -> AppResult<()> {
    let changed = conn.execute(
        "UPDATE todos SET done = ?2, updated_at = ?3 WHERE id = ?1",
        params![id, done, now],
    )?;
    expect_changed(changed)
}

pub fn delete(conn: &Connection, id: i64) -> AppResult<()> {
    expect_changed(conn.execute("DELETE FROM todos WHERE id = ?1", [id])?)
}

/// The positional template and sealed secrets of a todo description that has any.
pub fn description_secrets(conn: &Connection, id: i64) -> AppResult<(String, Spans)> {
    match stored::load(conn, Owner::Todo(id))? {
        (template, Some(spans)) => Ok((template, spans)),
        (_, None) => Err(crate::error::AppError::NotFound),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{
        items::{self, Body, ItemRecord},
        open_in_memory, projects,
    };

    fn record<'a>(project_id: Option<i64>, title: &'a str, due: Option<&'a str>) -> TodoRecord<'a> {
        TodoRecord {
            project_id,
            item_id: None,
            title,
            description: "",
            secrets: None,
            due_date: due,
        }
    }

    #[test]
    fn lists_by_due_date_and_follows_project_and_note_deletes() {
        let conn = open_in_memory();
        let project = projects::insert(&conn, "Acme", "", 0).unwrap();
        let body = Body::Plain(String::new());
        let note = items::insert(
            &conn,
            &ItemRecord {
                project_id: project,
                folder_id: None,
                title: "Note",
                body: &body,
                tags: &[],
            },
            0,
        )
        .unwrap();

        insert(&conn, &record(None, "Undated", None), 0).unwrap();
        insert(&conn, &record(None, "Later", Some("2026-12-01")), 0).unwrap();
        let linked = TodoRecord {
            item_id: Some(note),
            ..record(Some(project), "Sooner", Some("2026-11-01"))
        };
        let id = insert(&conn, &linked, 0).unwrap();

        let titles: Vec<String> = list(&conn).unwrap().into_iter().map(|t| t.title).collect();
        assert_eq!(titles, ["Sooner", "Later", "Undated"]);

        set_done(&conn, id, true, 1).unwrap();
        items::delete(&conn, note).unwrap();
        let todo = get(&conn, id).unwrap();
        assert!(todo.done);
        assert_eq!(todo.item_id, None);

        projects::delete(&conn, project).unwrap();
        assert_eq!(list(&conn).unwrap().len(), 2);
    }
}
