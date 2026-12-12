use rusqlite::{Connection, params};
use serde::Serialize;

use super::{
    expect_changed,
    secrets::{self as stored, Owner, Spans},
};
use crate::error::AppResult;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSummary {
    pub id: i64,
    pub name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: i64,
    pub name: String,
    /// Markdown overview. With inline secrets this is the positional `` `!0!` ``-marker template;
    /// the full text goes through `reveal_project_readme`.
    pub readme: String,
    pub has_secrets: bool,
    pub updated_at: i64,
}

pub fn list(conn: &Connection) -> AppResult<Vec<ProjectSummary>> {
    let mut stmt = conn.prepare("SELECT id, name FROM projects ORDER BY name COLLATE NOCASE")?;
    let rows = stmt.query_map([], |row| {
        Ok(ProjectSummary {
            id: row.get("id")?,
            name: row.get("name")?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub fn get(conn: &Connection, id: i64) -> AppResult<Project> {
    let (mut project, legacy) = conn.query_row(
        &format!(
            "SELECT id, name, readme, updated_at, readme_ciphertext IS NOT NULL AS sealed_list,
             (readme_ciphertext IS NOT NULL OR {}) AS has_secrets
             FROM projects WHERE id = ?1",
            stored::exists_sql("project", "projects.id")
        ),
        [id],
        |row| {
            Ok((
                Project {
                    id: row.get("id")?,
                    name: row.get("name")?,
                    readme: row.get("readme")?,
                    has_secrets: row.get("has_secrets")?,
                    updated_at: row.get("updated_at")?,
                },
                row.get::<_, bool>("sealed_list")?,
            ))
        },
    )?;
    project.readme = stored::positional_text(conn, std::mem::take(&mut project.readme), legacy)?;
    Ok(project)
}

pub fn insert(conn: &Connection, name: &str, readme: &str, now: i64) -> AppResult<i64> {
    conn.execute(
        "INSERT INTO projects (name, readme, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)",
        params![name, readme, now],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn rename(conn: &Connection, id: i64, name: &str, now: i64) -> AppResult<()> {
    let changed = conn.execute(
        "UPDATE projects SET name = ?2, updated_at = ?3 WHERE id = ?1",
        params![id, name, now],
    )?;
    expect_changed(changed)
}

/// Stores the overview; `secrets` is `Some` when `readme` is a positional template with secret
/// markers.
pub fn update_readme(
    conn: &Connection,
    id: i64,
    readme: &str,
    secrets: Option<&Spans>,
    now: i64,
) -> AppResult<()> {
    let tx = super::Change::begin(conn)?;
    let changed = tx.execute(
        "UPDATE projects SET updated_at = ?2 WHERE id = ?1",
        params![id, now],
    )?;
    expect_changed(changed)?;
    stored::store(&tx, Owner::Project(id), readme, secrets, now)?;
    tx.commit()?;
    Ok(())
}

/// The overview's positional template and its sealed secrets. `NotFound` when it has none.
pub fn readme_secrets(conn: &Connection, id: i64) -> AppResult<(String, Spans)> {
    match stored::load(conn, Owner::Project(id))? {
        (template, Some(spans)) => Ok((template, spans)),
        (_, None) => Err(crate::error::AppError::NotFound),
    }
}

/// Deletes the project with all of its folders and items.
pub fn delete(conn: &Connection, id: i64) -> AppResult<()> {
    expect_changed(conn.execute("DELETE FROM projects WHERE id = ?1", [id])?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::open_in_memory;

    #[test]
    fn readme_secrets_round_trip_through_storage() {
        let conn = open_in_memory();
        let id = insert(&conn, "Acme", "", 0).unwrap();
        let sealed = Spans::Legacy(crate::db::SecureBody {
            nonce: vec![1; 12],
            ciphertext: vec![2; 32],
        });

        update_readme(&conn, id, "pass: `!0!`", Some(&sealed), 1).unwrap();
        assert!(get(&conn, id).unwrap().has_secrets);
        let (template, stored) = readme_secrets(&conn, id).unwrap();
        assert_eq!(template, "pass: `!0!`");
        assert_eq!(stored, sealed);

        update_readme(&conn, id, "no secrets", None, 2).unwrap();
        assert!(!get(&conn, id).unwrap().has_secrets);
    }
}
