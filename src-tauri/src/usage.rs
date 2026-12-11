//! Usage statistics of `coffer --mcp`: one row per tool call (when, which tool, how it ended,
//! how long it took, how much it returned), so the owner can see which tools Claude uses and
//! which it never does. Kept in a small file of its own next to the vault: writing the vault on
//! every read would wake the app's reload and contend with its writes. Arguments are never
//! stored; a query may name a secret.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::error::AppResult;

/// Calls older than this are dropped.
const KEEP_MILLIS: i64 = 180 * 24 * 60 * 60 * 1000;

/// `coffer-mcp-usage.db` next to `coffer.db` (each dev vault has its own).
pub fn path_for(vault: &Path) -> PathBuf {
    let stem = vault
        .file_stem()
        .map_or_else(|| "coffer".into(), |s| s.to_string_lossy().into_owned());
    vault.with_file_name(format!("{stem}-mcp-usage.db"))
}

pub fn open(path: &Path) -> AppResult<Connection> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(std::time::Duration::from_secs(2))?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS calls (
             at        INTEGER NOT NULL,
             session   TEXT    NOT NULL,
             client    TEXT    NOT NULL,
             tool      TEXT    NOT NULL,
             error     TEXT,
             ms        INTEGER NOT NULL,
             out_chars INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS calls_at ON calls (at);",
    )?;
    Ok(conn)
}

pub struct Call<'a> {
    pub at: i64,
    pub session: &'a str,
    pub client: &'a str,
    pub tool: &'a str,
    /// The failure's kind (`not_found`, `edit_off`…); `None` for a call that worked.
    pub error: Option<&'a str>,
    pub ms: i64,
    pub out_chars: usize,
}

pub fn record(conn: &Connection, call: &Call) -> AppResult<()> {
    conn.execute(
        "INSERT INTO calls (at, session, client, tool, error, ms, out_chars)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            call.at,
            call.session,
            call.client,
            call.tool,
            call.error,
            call.ms,
            call.out_chars as i64
        ],
    )?;
    conn.execute("DELETE FROM calls WHERE at < ?1", [call.at - KEEP_MILLIS])?;
    Ok(())
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ToolUsage {
    pub tool: String,
    pub calls: i64,
    pub errors: i64,
    /// Unix millis; `None` when never called in the period.
    pub last_at: Option<i64>,
    pub avg_chars: i64,
    /// (kind, count), most frequent first.
    pub error_kinds: Vec<(String, i64)>,
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    /// One row per tool `tools` named, in that order, then any other tool that was called.
    pub tools: Vec<ToolUsage>,
    pub calls: i64,
    pub sessions: i64,
    /// (client, sessions), most sessions first.
    pub clients: Vec<(String, i64)>,
}

/// Usage since `since` (unix millis; 0 for everything kept), with every tool in `tools` listed
/// even if it was never called.
pub fn report(conn: &Connection, since: i64, tools: &[&str]) -> AppResult<Report> {
    let mut stmt = conn.prepare(
        "SELECT tool, COUNT(*) AS calls, COUNT(error) AS errors, MAX(at) AS last_at,
         CAST(AVG(out_chars) AS INTEGER) AS avg_chars FROM calls WHERE at >= ?1 GROUP BY tool",
    )?;
    let mut rows: Vec<ToolUsage> = stmt
        .query_map([since], |row| {
            Ok(ToolUsage {
                tool: row.get("tool")?,
                calls: row.get("calls")?,
                errors: row.get("errors")?,
                last_at: row.get("last_at")?,
                avg_chars: row.get("avg_chars")?,
                error_kinds: Vec::new(),
            })
        })?
        .collect::<Result<_, _>>()?;
    let mut kinds = conn.prepare(
        "SELECT error, COUNT(*) AS n FROM calls WHERE at >= ?1 AND tool = ?2 AND error IS NOT NULL
         GROUP BY error ORDER BY n DESC, error",
    )?;
    for usage in &mut rows {
        usage.error_kinds = kinds
            .query_map(params![since, usage.tool], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<Result<_, _>>()?;
    }
    let mut ordered = Vec::new();
    for tool in tools {
        match rows.iter().position(|r| r.tool == *tool) {
            Some(at) => ordered.push(rows.remove(at)),
            None => ordered.push(ToolUsage {
                tool: tool.to_string(),
                calls: 0,
                errors: 0,
                last_at: None,
                avg_chars: 0,
                error_kinds: Vec::new(),
            }),
        }
    }
    ordered.extend(rows);
    let (calls, sessions) = conn.query_row(
        "SELECT COUNT(*), COUNT(DISTINCT session) FROM calls WHERE at >= ?1",
        [since],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let clients = conn
        .prepare(
            "SELECT CASE client WHEN '' THEN 'Unknown' ELSE client END AS name,
             COUNT(DISTINCT session) AS n FROM calls WHERE at >= ?1 GROUP BY name
             ORDER BY n DESC, name",
        )?
        .query_map([since], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    Ok(Report {
        tools: ordered,
        calls,
        sessions,
        clients,
    })
}

pub fn clear(conn: &Connection) -> AppResult<()> {
    conn.execute("DELETE FROM calls", [])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call<'a>(at: i64, session: &'a str, tool: &'a str, error: Option<&'a str>) -> Call<'a> {
        Call {
            at,
            session,
            client: "claude-code 2.1",
            tool,
            error,
            ms: 3,
            out_chars: 100,
        }
    }

    #[test]
    fn counts_calls_errors_and_tools_never_used() {
        let conn = open(Path::new(":memory:")).unwrap();
        record(&conn, &call(10, "a", "search", None)).unwrap();
        record(&conn, &call(20, "a", "search", Some("not_found"))).unwrap();
        record(&conn, &call(30, "b", "get", None)).unwrap();
        let report = report(&conn, 0, &["overview", "search", "get"]).unwrap();
        assert_eq!(report.calls, 3);
        assert_eq!(report.sessions, 2);
        assert_eq!(report.clients, [("claude-code 2.1".to_string(), 2)]);
        let names: Vec<&str> = report.tools.iter().map(|t| t.tool.as_str()).collect();
        assert_eq!(names, ["overview", "search", "get"]);
        assert_eq!(report.tools[0].calls, 0);
        assert_eq!(report.tools[1].errors, 1);
        assert_eq!(report.tools[1].last_at, Some(20));
        assert_eq!(report.tools[1].error_kinds, [("not_found".to_string(), 1)]);
        assert_eq!(super::report(&conn, 25, &[]).unwrap().calls, 1);

        // Old calls go as new ones come in.
        record(&conn, &call(KEEP_MILLIS + 40, "c", "get", None)).unwrap();
        assert_eq!(super::report(&conn, 0, &[]).unwrap().calls, 1);
        clear(&conn).unwrap();
        assert_eq!(super::report(&conn, 0, &[]).unwrap().calls, 0);
    }

    #[test]
    fn lives_next_to_its_vault() {
        assert_eq!(
            path_for(Path::new("/x/coffer-dev.db")),
            Path::new("/x/coffer-dev-mcp-usage.db")
        );
    }
}
