//! The Inbox: projects, folders and notes `coffer --mcp` created, until the owner accepts them
//! or moves them. Rows reference the pin kinds' tables and go with them (triggers).

use rusqlite::{Connection, params};

use super::pins::{PinKind, PinRef};
use crate::error::AppResult;

fn kind_name(kind: PinKind) -> &'static str {
    match kind {
        PinKind::Project => "project",
        PinKind::Folder => "folder",
        PinKind::Item => "item",
    }
}

/// Everything in the Inbox, oldest first.
pub fn list(conn: &Connection) -> AppResult<Vec<PinRef>> {
    let mut stmt = conn.prepare("SELECT kind, id FROM inbox ORDER BY created_at, rowid")?;
    let rows = stmt.query_map([], |row| {
        let kind = match row.get::<_, String>("kind")?.as_str() {
            "project" => PinKind::Project,
            "folder" => PinKind::Folder,
            _ => PinKind::Item,
        };
        Ok(PinRef {
            kind,
            id: row.get("id")?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub fn add(conn: &Connection, entry: PinRef, now: i64) -> AppResult<()> {
    conn.execute(
        "INSERT OR IGNORE INTO inbox (kind, id, created_at) VALUES (?1, ?2, ?3)",
        params![kind_name(entry.kind), entry.id, now],
    )?;
    Ok(())
}

/// Takes an entry out of the Inbox; nothing happens if it isn't in it.
pub fn remove(conn: &Connection, entry: PinRef) -> AppResult<()> {
    conn.execute(
        "DELETE FROM inbox WHERE kind = ?1 AND id = ?2",
        params![kind_name(entry.kind), entry.id],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{folders, open_in_memory, projects};

    #[test]
    fn entries_go_with_what_they_point_at() {
        let conn = open_in_memory();
        let project = projects::insert(&conn, "Acme", "", 1).unwrap();
        let folder = folders::insert(&conn, project, None, "Infra", 1).unwrap();
        let project_ref = PinRef {
            kind: PinKind::Project,
            id: project,
        };
        let folder_ref = PinRef {
            kind: PinKind::Folder,
            id: folder,
        };
        add(&conn, project_ref, 1).unwrap();
        add(&conn, folder_ref, 2).unwrap();
        assert_eq!(list(&conn).unwrap(), vec![project_ref, folder_ref]);
        remove(&conn, project_ref).unwrap();
        assert_eq!(list(&conn).unwrap(), vec![folder_ref]);
        projects::delete(&conn, project).unwrap();
        assert!(list(&conn).unwrap().is_empty());
    }
}
