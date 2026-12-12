//! The change log of `coffer --mcp`: every write it makes, with each row it touched as it was
//! before and after (`mcp_changes`, `mcp_change_rows`). A row is a JSON snapshot of the stored
//! columns, sealed bytes as hex, so taking or restoring one never needs the key. Undo writes
//! every row back to its `before`, as a change of its own; deletes are changes whose rows end
//! empty, which is what the Trash lists.

use std::collections::{BTreeMap, HashSet};

use rusqlite::{Connection, OptionalExtension, params, types::ValueRef};
use serde_json::{Map, Value, json};

use super::Change;
use crate::error::{AppError, AppResult};

/// How long changes (and what the Trash holds) are kept.
pub const KEEP_MILLIS: i64 = 30 * 24 * 60 * 60 * 1000;

/// A table whose rows a change can touch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Project,
    Folder,
    Item,
    Todo,
    Payment,
    Secret,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Folder => "folder",
            Self::Item => "item",
            Self::Todo => "todo",
            Self::Payment => "payment",
            Self::Secret => "secret",
        }
    }

    fn parse(name: &str) -> AppResult<Self> {
        Ok(match name {
            "project" => Self::Project,
            "folder" => Self::Folder,
            "item" => Self::Item,
            "todo" => Self::Todo,
            "payment" => Self::Payment,
            "secret" => Self::Secret,
            _ => return Err(AppError::Invalid(format!("Unknown row kind {name}"))),
        })
    }

    fn table(self) -> &'static str {
        match self {
            Self::Project => "projects",
            Self::Folder => "folders",
            Self::Item => "items",
            Self::Todo => "todos",
            Self::Payment => "payments",
            Self::Secret => "secrets",
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> AppResult<Vec<u8>> {
    let bad = || AppError::Invalid("Damaged change log".to_string());
    if !text.len().is_multiple_of(2) {
        return Err(bad());
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).map_err(|_| bad()))
        .collect()
}

/// A row as stored, or `None` when there is no such row.
pub fn snapshot(conn: &Connection, kind: Kind, id: i64) -> AppResult<Option<Value>> {
    let mut stmt = conn.prepare(&format!("SELECT * FROM {} WHERE id = ?1", kind.table()))?;
    let names: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
    let row = stmt
        .query_row([id], |row| {
            let mut map = Map::new();
            for (i, name) in names.iter().enumerate() {
                let value = match row.get_ref(i)? {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(n) => json!(n),
                    ValueRef::Real(f) => json!(f),
                    ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
                    ValueRef::Blob(b) => json!({ "hex": hex(b) }),
                };
                map.insert(name.clone(), value);
            }
            Ok(map)
        })
        .optional()?;
    let Some(mut map) = row else { return Ok(None) };
    match kind {
        Kind::Item => {
            let mut stmt =
                conn.prepare("SELECT tag FROM item_tags WHERE item_id = ?1 ORDER BY tag")?;
            let tags: Vec<String> = stmt
                .query_map([id], |row| row.get(0))?
                .collect::<Result<_, _>>()?;
            map.insert("tags".to_string(), json!(tags));
        }
        Kind::Payment => {
            let mut stmt = conn.prepare(
                "SELECT effective_date, amount FROM payment_prices WHERE payment_id = ?1
                 ORDER BY effective_date",
            )?;
            let prices: Vec<Value> = stmt
                .query_map([id], |row| {
                    Ok(json!([row.get::<_, String>(0)?, row.get::<_, i64>(1)?]))
                })?
                .collect::<Result<_, _>>()?;
            map.insert("prices".to_string(), json!(prices));
        }
        _ => {}
    }
    Ok(Some(Value::Object(map)))
}

fn sql_value(value: &Value) -> AppResult<rusqlite::types::Value> {
    use rusqlite::types::Value as Sql;
    Ok(match value {
        Value::Null => Sql::Null,
        Value::Bool(b) => Sql::Integer(i64::from(*b)),
        Value::Number(n) => match n.as_i64() {
            Some(i) => Sql::Integer(i),
            None => Sql::Real(n.as_f64().unwrap_or_default()),
        },
        Value::String(s) => Sql::Text(s.clone()),
        Value::Object(o) => match o.get("hex").and_then(Value::as_str) {
            Some(h) => Sql::Blob(unhex(h)?),
            None => return Err(AppError::Invalid("Damaged change log".to_string())),
        },
        Value::Array(_) => return Err(AppError::Invalid("Damaged change log".to_string())),
    })
}

/// Puts a row back as `snapshot` holds it, or deletes it for `None`. Foreign keys are checked
/// when the transaction commits, so a whole subtree can come back in any order.
pub fn restore(conn: &Connection, kind: Kind, id: i64, snapshot: Option<&Value>) -> AppResult<()> {
    let table = kind.table();
    let Some(Value::Object(map)) = snapshot else {
        conn.execute(&format!("DELETE FROM {table} WHERE id = ?1"), [id])?;
        return Ok(());
    };
    let columns: Vec<(&String, &Value)> = map
        .iter()
        .filter(|(name, _)| !matches!(name.as_str(), "tags" | "prices"))
        .collect();
    let names: Vec<&str> = columns.iter().map(|(n, _)| n.as_str()).collect();
    let marks: Vec<String> = (1..=names.len()).map(|i| format!("?{i}")).collect();
    let updates: Vec<String> = names
        .iter()
        .filter(|n| **n != "id")
        .map(|n| format!("{n} = excluded.{n}"))
        .collect();
    let values: Vec<rusqlite::types::Value> = columns
        .iter()
        .map(|(_, v)| sql_value(v))
        .collect::<AppResult<_>>()?;
    conn.execute(
        &format!(
            "INSERT INTO {table} ({}) VALUES ({}) ON CONFLICT (id) DO UPDATE SET {}",
            names.join(", "),
            marks.join(", "),
            updates.join(", ")
        ),
        rusqlite::params_from_iter(values),
    )?;
    if let Some(Value::Array(tags)) = map.get("tags") {
        conn.execute("DELETE FROM item_tags WHERE item_id = ?1", [id])?;
        for tag in tags.iter().filter_map(Value::as_str) {
            conn.execute(
                "INSERT INTO item_tags (item_id, tag) VALUES (?1, ?2)",
                params![id, tag],
            )?;
        }
    }
    if let Some(Value::Array(prices)) = map.get("prices") {
        conn.execute("DELETE FROM payment_prices WHERE payment_id = ?1", [id])?;
        for price in prices {
            let (Some(from), Some(amount)) = (price[0].as_str(), price[1].as_i64()) else {
                return Err(AppError::Invalid("Damaged change log".to_string()));
            };
            conn.execute(
                "INSERT INTO payment_prices (payment_id, effective_date, amount)
                 VALUES (?1, ?2, ?3)",
                params![id, from, amount],
            )?;
        }
    }
    Ok(())
}

/// One write being recorded: rows are noted before they change ([`Recorder::touch`]) and
/// snapshotted again when it is saved.
pub struct Recorder {
    rows: Vec<(Kind, i64, Option<Value>)>,
    seen: HashSet<(Kind, i64)>,
}

impl Recorder {
    pub fn new() -> Self {
        Self {
            rows: Vec::new(),
            seen: HashSet::new(),
        }
    }

    /// Notes a row as it is now, before it changes, is created or goes. Later calls for the
    /// same row keep the first state.
    pub fn touch(&mut self, conn: &Connection, kind: Kind, id: i64) -> AppResult<()> {
        if self.seen.insert((kind, id)) {
            self.rows.push((kind, id, snapshot(conn, kind, id)?));
        }
        Ok(())
    }

    /// Notes a row this write created: before, there was none.
    pub fn created(&mut self, kind: Kind, id: i64) {
        if self.seen.insert((kind, id)) {
            self.rows.push((kind, id, None));
        }
    }

    /// Whether a row is noted already.
    pub fn knows(&self, kind: Kind, id: i64) -> bool {
        self.seen.contains(&(kind, id))
    }

    /// Notes an item, project or todo with its secret records.
    pub fn touch_text(&mut self, conn: &Connection, kind: Kind, id: i64) -> AppResult<()> {
        self.touch(conn, kind, id)?;
        let owner = match kind {
            Kind::Item => "item",
            Kind::Project => "project",
            Kind::Todo => "todo",
            _ => return Ok(()),
        };
        for secret in ids(
            conn,
            "SELECT id FROM secrets WHERE owner_kind = ?1 AND owner_id = ?2",
            params![owner, id],
        )? {
            self.touch(conn, Kind::Secret, secret)?;
        }
        Ok(())
    }

    /// Notes everything deleting this item takes or changes: its secrets and the todos linked
    /// to it.
    pub fn touch_item_tree(&mut self, conn: &Connection, id: i64) -> AppResult<()> {
        self.touch_text(conn, Kind::Item, id)?;
        for todo in ids(conn, "SELECT id FROM todos WHERE item_id = ?1", [id])? {
            self.touch(conn, Kind::Todo, todo)?;
        }
        Ok(())
    }

    /// Notes a folder and everything inside it.
    pub fn touch_folder_tree(&mut self, conn: &Connection, id: i64) -> AppResult<()> {
        self.touch(conn, Kind::Folder, id)?;
        for child in ids(conn, "SELECT id FROM folders WHERE parent_id = ?1", [id])? {
            self.touch_folder_tree(conn, child)?;
        }
        for item in ids(conn, "SELECT id FROM items WHERE folder_id = ?1", [id])? {
            self.touch_item_tree(conn, item)?;
        }
        Ok(())
    }

    /// Notes a project and everything in it, its todos and payments included.
    pub fn touch_project_tree(&mut self, conn: &Connection, id: i64) -> AppResult<()> {
        self.touch_text(conn, Kind::Project, id)?;
        for folder in ids(conn, "SELECT id FROM folders WHERE project_id = ?1", [id])? {
            self.touch_folder_tree(conn, folder)?;
        }
        for item in ids(conn, "SELECT id FROM items WHERE project_id = ?1", [id])? {
            self.touch_item_tree(conn, item)?;
        }
        for todo in ids(conn, "SELECT id FROM todos WHERE project_id = ?1", [id])? {
            self.touch_text(conn, Kind::Todo, todo)?;
        }
        for payment in ids(conn, "SELECT id FROM payments WHERE project_id = ?1", [id])? {
            self.touch(conn, Kind::Payment, payment)?;
        }
        Ok(())
    }

    /// Records the change with every touched row as it is now; rows that didn't change are
    /// left out. Returns the change id, or `None` when nothing changed.
    pub fn save(self, conn: &Connection, meta: &Meta, now: i64) -> AppResult<Option<i64>> {
        let mut rows = Vec::new();
        for (kind, id, before) in self.rows {
            let after = snapshot(conn, kind, id)?;
            if after != before {
                rows.push((kind, id, before, after));
            }
        }
        if rows.is_empty() {
            return Ok(None);
        }
        conn.execute(
            "INSERT INTO mcp_changes (at, client, tool, summary, undo_of)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![now, meta.client, meta.tool, meta.summary, meta.undo_of],
        )?;
        let change = conn.last_insert_rowid();
        for (seq, (kind, id, before, after)) in rows.into_iter().enumerate() {
            conn.execute(
                "INSERT INTO mcp_change_rows (change_id, seq, kind, row_id, before, after)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    change,
                    seq as i64,
                    kind.name(),
                    id,
                    before.map(|v| v.to_string()),
                    after.map(|v| v.to_string())
                ],
            )?;
        }
        if let Some(undone) = meta.undo_of {
            conn.execute(
                "UPDATE mcp_changes SET undone_by = ?2 WHERE id = ?1",
                params![undone, change],
            )?;
            // Undoing an undo puts the change it undid back in effect.
            conn.execute(
                "UPDATE mcp_changes SET undone_by = NULL
                 WHERE id = (SELECT undo_of FROM mcp_changes WHERE id = ?1)",
                [undone],
            )?;
        }
        conn.execute("DELETE FROM mcp_changes WHERE at < ?1", [now - KEEP_MILLIS])?;
        Ok(Some(change))
    }
}

impl Default for Recorder {
    fn default() -> Self {
        Self::new()
    }
}

fn ids(conn: &Connection, sql: &str, params: impl rusqlite::Params) -> AppResult<Vec<i64>> {
    let mut stmt = conn.prepare(sql)?;
    Ok(stmt
        .query_map(params, |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

/// What a change is, for the log.
pub struct Meta {
    pub client: String,
    pub tool: String,
    pub summary: String,
    pub undo_of: Option<i64>,
}

/// A logged change.
#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Logged {
    pub id: i64,
    pub at: i64,
    pub client: String,
    pub tool: String,
    pub summary: String,
    pub undo_of: Option<i64>,
    pub undone_by: Option<i64>,
}

/// A row a change touched.
#[derive(Clone, Debug)]
pub struct Row {
    pub kind: Kind,
    pub id: i64,
    pub before: Option<Value>,
    pub after: Option<Value>,
}

fn logged(row: &rusqlite::Row) -> rusqlite::Result<Logged> {
    Ok(Logged {
        id: row.get("id")?,
        at: row.get("at")?,
        client: row.get("client")?,
        tool: row.get("tool")?,
        summary: row.get("summary")?,
        undo_of: row.get("undo_of")?,
        undone_by: row.get("undone_by")?,
    })
}

/// Changes newest first.
pub fn list(conn: &Connection, limit: usize) -> AppResult<Vec<Logged>> {
    let mut stmt = conn.prepare(
        "SELECT id, at, client, tool, summary, undo_of, undone_by FROM mcp_changes
         ORDER BY id DESC LIMIT ?1",
    )?;
    Ok(stmt
        .query_map([limit as i64], logged)?
        .collect::<Result<_, _>>()?)
}

pub fn get(conn: &Connection, id: i64) -> AppResult<Logged> {
    Ok(conn.query_row(
        "SELECT id, at, client, tool, summary, undo_of, undone_by FROM mcp_changes
         WHERE id = ?1",
        [id],
        logged,
    )?)
}

/// The sealed bytes a snapshot holds in `nonce` and `ciphertext`-like columns, if set.
fn sealed_in(snap: &Value, nonce: &str, ciphertext: &str) -> Option<super::SecureBody> {
    Some(super::SecureBody {
        nonce: unhex(snap[nonce]["hex"].as_str()?).ok()?,
        ciphertext: unhex(snap[ciphertext]["hex"].as_str()?).ok()?,
    })
}

/// A secret record's sealed value as the log last saw it: for a record that is gone (its note
/// deleted, say) but still shown in a change.
pub fn logged_secret(conn: &Connection, id: i64) -> AppResult<Option<super::SecureBody>> {
    let mut stmt = conn.prepare(
        "SELECT before, after FROM mcp_change_rows WHERE kind = 'secret' AND row_id = ?1
         ORDER BY change_id DESC",
    )?;
    let found: Vec<(Option<String>, Option<String>)> = stmt
        .query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (before, after) in found {
        for text in [after, before].into_iter().flatten() {
            let snap: Value = serde_json::from_str(&text)
                .map_err(|_| AppError::Invalid("Damaged change log".into()))?;
            if let Some(sealed) = sealed_in(&snap, "nonce", "ciphertext") {
                return Ok(Some(sealed));
            }
        }
    }
    Ok(None)
}

/// The sealed list an old (positional) text held in `change`, for its `[n12.0]` handles.
pub fn logged_list(
    conn: &Connection,
    change: i64,
    kind: Kind,
    id: i64,
) -> AppResult<Option<super::SecureBody>> {
    let (nonce, ciphertext) = match kind {
        Kind::Project => ("readme_nonce", "readme_ciphertext"),
        _ => ("nonce", "ciphertext"),
    };
    for row in rows(conn, change)? {
        if row.kind == kind && row.id == id {
            for snap in [&row.before, &row.after].into_iter().flatten() {
                if let Some(sealed) = sealed_in(snap, nonce, ciphertext) {
                    return Ok(Some(sealed));
                }
            }
        }
    }
    Ok(None)
}

pub fn rows(conn: &Connection, change: i64) -> AppResult<Vec<Row>> {
    let mut stmt = conn.prepare(
        "SELECT kind, row_id, before, after FROM mcp_change_rows WHERE change_id = ?1
         ORDER BY seq",
    )?;
    let raw: Vec<(String, i64, Option<String>, Option<String>)> = stmt
        .query_map([change], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<Result<_, _>>()?;
    let parse = |text: Option<String>| -> AppResult<Option<Value>> {
        text.map(|t| {
            serde_json::from_str(&t).map_err(|_| AppError::Invalid("Damaged change log".into()))
        })
        .transpose()
    };
    raw.into_iter()
        .map(|(kind, id, before, after)| {
            Ok(Row {
                kind: Kind::parse(&kind)?,
                id,
                before: parse(before)?,
                after: parse(after)?,
            })
        })
        .collect()
}

/// The rows of `change` that changed since, each with what it holds now.
pub fn drifted(conn: &Connection, change: i64) -> AppResult<Vec<(Row, Option<Value>)>> {
    let mut out = Vec::new();
    for row in rows(conn, change)? {
        let now = snapshot(conn, row.kind, row.id)?;
        if now != row.after {
            out.push((row, now));
        }
    }
    Ok(out)
}

/// Undoes `change`: every row it touched goes back to how it was before, recorded as a new
/// change. With `force`, rows changed since are overwritten; without, nothing happens and
/// `Conflict` names them.
pub fn undo(conn: &Connection, change: i64, force: bool, client: &str, now: i64) -> AppResult<i64> {
    let logged = get(conn, change)?;
    if let Some(by) = logged.undone_by {
        return Err(AppError::Invalid(format!(
            "c{change} was already undone by c{by}. Undo c{by} to bring it back."
        )));
    }
    let drift = drifted(conn, change)?;
    if !drift.is_empty() && !force {
        return Err(AppError::Invalid(conflict_message(conn, change, &drift)?));
    }
    let tx = Change::begin(conn)?;
    tx.pragma_update(None, "defer_foreign_keys", true)?;
    let rows = rows(&tx, change)?;
    let mut recorder = Recorder::new();
    for row in &rows {
        recorder.touch(&tx, row.kind, row.id)?;
    }
    // Children before parents when deleting, parents first when restoring: deferred keys make
    // the order matter only for cascades, which must not take restored rows along.
    let mut order: Vec<&Row> = rows.iter().collect();
    order.sort_by_key(|r| (r.before.is_some(), std::cmp::Reverse(r.kind)));
    for row in order {
        restore(&tx, row.kind, row.id, row.before.as_ref())?;
    }
    let meta = Meta {
        client: client.to_string(),
        tool: "undo".to_string(),
        summary: format!("Undid c{change}: {}", logged.summary),
        undo_of: Some(change),
    };
    let id = recorder
        .save(&tx, &meta, now)?
        .ok_or_else(|| AppError::Invalid(format!("c{change} changed nothing to undo.")))?;
    tx.commit()?;
    Ok(id)
}

fn conflict_message(
    conn: &Connection,
    change: i64,
    drift: &[(Row, Option<Value>)],
) -> AppResult<String> {
    let mut later: BTreeMap<i64, String> = BTreeMap::new();
    for (row, _) in drift {
        let found: Option<(i64, String)> = conn
            .query_row(
                "SELECT c.id, c.summary FROM mcp_change_rows r JOIN mcp_changes c
                 ON c.id = r.change_id WHERE r.kind = ?1 AND r.row_id = ?2 AND c.id > ?3
                 AND c.undone_by IS NULL ORDER BY c.id DESC LIMIT 1",
                params![row.kind.name(), row.id, change],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((id, summary)) = found {
            later.insert(id, summary);
        }
    }
    let what: Vec<String> = drift
        .iter()
        .map(|(row, _)| format!("{} {}", row.kind.name(), row.id))
        .collect();
    let mut message = format!(
        "Nothing undone: {} changed after c{change}",
        what.join(", ")
    );
    if later.is_empty() {
        message.push_str(" (in Coffer).");
    } else {
        let list: Vec<String> = later
            .iter()
            .rev()
            .map(|(id, s)| format!("c{id} ({s})"))
            .collect();
        message.push_str(&format!(" by {}.", list.join(", ")));
        message.push_str(" Undo those first,");
    }
    message.push_str(" or pass force: true to overwrite.");
    Ok(message)
}

/// Forgets every change: no undo past this point, and the Trash is emptied.
pub fn clear(conn: &Connection) -> AppResult<()> {
    conn.execute("DELETE FROM mcp_changes", [])?;
    Ok(())
}

/// Forgets one change, so a deleted thing it holds leaves the Trash for good.
pub fn forget(conn: &Connection, change: i64) -> AppResult<()> {
    conn.execute("DELETE FROM mcp_changes WHERE id = ?1", [change])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{
        SecureBody, folders,
        items::{self, Body, ItemRecord},
        open_in_memory,
        payments::{self, PaymentRecord},
        projects,
        secrets::{self, Owner, Record, Spans},
        vault,
    };

    fn meta(tool: &str) -> Meta {
        Meta {
            client: "test".to_string(),
            tool: tool.to_string(),
            summary: tool.to_string(),
            undo_of: None,
        }
    }

    fn sample() -> Connection {
        let conn = open_in_memory();
        let p = projects::insert(&conn, "Acme", "", 1).unwrap();
        let f = folders::insert(&conn, p, None, "Infra", 1).unwrap();
        let body = Body::Inline {
            template: "pass `!0!`".into(),
            secrets: Spans::Records(vec![Record {
                id: None,
                sealed: Some(SecureBody {
                    nonce: vec![1; 12],
                    ciphertext: vec![2; 20],
                }),
            }]),
        };
        let tags = ["env/prod".to_string()];
        items::insert(
            &conn,
            &ItemRecord {
                project_id: p,
                folder_id: Some(f),
                title: "Panel",
                body: &body,
                tags: &tags,
            },
            1,
        )
        .unwrap();
        let payment = PaymentRecord {
            project_id: Some(p),
            name: "Host",
            currency: "EUR",
            cycle: "monthly",
            start_date: "2026-01-01",
            cancel_date: None,
        };
        let id = payments::insert(&conn, &payment, 100, 1).unwrap();
        payments::update(&conn, id, &payment, Some(("2026-06-01", 200)), 1).unwrap();
        conn
    }

    fn state(conn: &Connection) -> String {
        let rows = vault::dump(conn).unwrap();
        let mut out = String::new();
        for p in &rows.projects {
            out.push_str(&format!("p{} {} {:?};", p.id, p.name, p.readme));
        }
        for f in &rows.folders {
            out.push_str(&format!("f{} {};", f.id, f.name));
        }
        for i in &rows.items {
            let body = match &i.body {
                Body::Inline { template, secrets } => format!("{template} {secrets:?}"),
                Body::Plain(t) => t.clone(),
                Body::Secure(s) => format!("{s:?}"),
            };
            out.push_str(&format!("i{} {} {:?} {body};", i.id, i.title, i.tags));
        }
        for p in &rows.payments {
            out.push_str(&format!("$${} {:?};", p.id, p.prices));
        }
        out
    }

    #[test]
    fn deleting_a_project_and_undoing_it_restores_every_byte() {
        let conn = sample();
        let before = state(&conn);
        let tx = Change::begin(&conn).unwrap();
        let mut recorder = Recorder::new();
        recorder.touch_project_tree(&tx, 1).unwrap();
        projects::delete(&tx, 1).unwrap();
        let change = recorder.save(&tx, &meta("delete"), 10).unwrap().unwrap();
        tx.commit().unwrap();
        assert!(projects::list(&conn).unwrap().is_empty());
        let secrets_left: i64 = conn
            .query_row("SELECT COUNT(*) FROM secrets", [], |r| r.get(0))
            .unwrap();
        assert_eq!(secrets_left, 0);
        // The deleted note's secret is still in the log, sealed.
        let logged = logged_secret(&conn, 1).unwrap().unwrap();
        assert_eq!(logged.ciphertext, vec![2; 20]);
        assert_eq!(logged_secret(&conn, 99).unwrap(), None);

        let undo_id = undo(&conn, change, false, "test", 11).unwrap();
        assert_eq!(state(&conn), before);
        assert_eq!(get(&conn, change).unwrap().undone_by, Some(undo_id));
        assert!(secrets::load(&conn, Owner::Item(1)).unwrap().1.is_some());

        // Undoing the undo deletes it again, and the delete counts once more.
        undo(&conn, undo_id, false, "test", 12).unwrap();
        assert!(projects::list(&conn).unwrap().is_empty());
        assert_eq!(get(&conn, change).unwrap().undone_by, None);
    }

    #[test]
    fn undo_refuses_rows_changed_since_unless_forced() {
        let conn = sample();
        let tx = Change::begin(&conn).unwrap();
        let mut recorder = Recorder::new();
        recorder.touch(&tx, Kind::Item, 1).unwrap();
        items::rename(&tx, 1, "Panel 2", 5).unwrap();
        let change = recorder.save(&tx, &meta("update"), 5).unwrap().unwrap();
        tx.commit().unwrap();

        // The owner renames it again in Coffer.
        items::rename(&conn, 1, "Panel 3", 6).unwrap();
        let err = undo(&conn, change, false, "test", 7)
            .unwrap_err()
            .to_string();
        assert!(err.contains("item 1 changed after c1 (in Coffer)"), "{err}");
        assert_eq!(items::get(&conn, 1).unwrap().summary.title, "Panel 3");
        undo(&conn, change, true, "test", 8).unwrap();
        assert_eq!(items::get(&conn, 1).unwrap().summary.title, "Panel");
    }

    #[test]
    fn nothing_changed_records_nothing_and_old_changes_expire() {
        let conn = sample();
        let mut recorder = Recorder::new();
        recorder.touch(&conn, Kind::Item, 1).unwrap();
        assert_eq!(recorder.save(&conn, &meta("noop"), 1).unwrap(), None);

        let mut recorder = Recorder::new();
        recorder.touch(&conn, Kind::Item, 1).unwrap();
        items::rename(&conn, 1, "X", 2).unwrap();
        recorder.save(&conn, &meta("old"), 2).unwrap().unwrap();
        let mut recorder = Recorder::new();
        recorder.touch(&conn, Kind::Item, 1).unwrap();
        items::rename(&conn, 1, "Y", 3).unwrap();
        recorder
            .save(&conn, &meta("new"), 3 + KEEP_MILLIS)
            .unwrap()
            .unwrap();
        let left: Vec<String> = list(&conn, 10)
            .unwrap()
            .into_iter()
            .map(|c| c.tool)
            .collect();
        assert_eq!(left, ["new"]);
    }
}
