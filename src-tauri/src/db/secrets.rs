//! Inline secrets as stored: one sealed record per secret (`secrets`), named from its text's
//! template by id (`` `!41!` ``). Everything outside this module sees *positional* templates
//! (`` `!0!` ``, `` `!1!` ``, … in reading order) next to the text's [`Spans`], so parsing,
//! revealing and masking work the same for every text.
//!
//! A text written before migration 9 still holds one sealed JSON list of its values in its old
//! columns ([`Spans::Legacy`]) and positional markers; the next unlock converts it
//! (`commands::sealing::upgrade`). Nothing here decrypts: moving or copying a record only moves
//! sealed bytes, so `coffer --mcp` can do it without the key.

use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, params};

use super::SecureBody;
use crate::{
    error::{AppError, AppResult},
    secrets,
};

/// The text a secret belongs to: a note's body, a project's overview or a todo's description.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Owner {
    Item(i64),
    Project(i64),
    Todo(i64),
}

impl Owner {
    pub fn kind(self) -> &'static str {
        match self {
            Self::Item(_) => "item",
            Self::Project(_) => "project",
            Self::Todo(_) => "todo",
        }
    }

    pub fn id(self) -> i64 {
        match self {
            Self::Item(id) | Self::Project(id) | Self::Todo(id) => id,
        }
    }

    fn from_parts(kind: &str, id: i64) -> AppResult<Self> {
        match kind {
            "item" => Ok(Self::Item(id)),
            "project" => Ok(Self::Project(id)),
            "todo" => Ok(Self::Todo(id)),
            _ => Err(corrupted()),
        }
    }

    /// (table, text column, nonce column, ciphertext column, extra filter)
    fn columns(
        self,
    ) -> (
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        &'static str,
    ) {
        match self {
            Self::Item(_) => ("items", "body", "nonce", "ciphertext", " AND secure = 0"),
            Self::Project(_) => (
                "projects",
                "readme",
                "readme_nonce",
                "readme_ciphertext",
                "",
            ),
            Self::Todo(_) => ("todos", "description", "nonce", "ciphertext", ""),
        }
    }
}

/// One secret: sealed, or empty (`None`) until the owner fills it. `id` is `None` for one not
/// stored yet (or a copy to store anew).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub id: Option<i64>,
    pub sealed: Option<SecureBody>,
}

/// The secrets of a text, in the order of its markers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Spans {
    /// Written before migration 9: one sealed JSON list.
    Legacy(SecureBody),
    Records(Vec<Record>),
}

impl Spans {
    /// The same secrets as records to store anew (a merge adds them next to the vault's own).
    pub fn fresh(&self) -> Self {
        match self {
            Self::Legacy(sealed) => Self::Legacy(sealed.clone()),
            Self::Records(records) => Self::Records(
                records
                    .iter()
                    .map(|r| Record {
                        id: None,
                        sealed: r.sealed.clone(),
                    })
                    .collect(),
            ),
        }
    }

    /// The same records with the given ids: `filled` for the filled ones and `empty` for the
    /// empty ones, each in order, when the counts agree (a restore keeps handles); otherwise
    /// that kind stays without ids.
    pub fn with_ids(self, filled: &[i64], empty: &[i64]) -> Self {
        let Self::Records(records) = self else {
            return self;
        };
        let count = |empty: bool| {
            records
                .iter()
                .filter(|r| r.sealed.is_none() == empty)
                .count()
        };
        let (filled_ok, empty_ok) = (count(false) == filled.len(), count(true) == empty.len());
        let (mut filled, mut empty) = (filled.iter(), empty.iter());
        Self::Records(
            records
                .into_iter()
                .map(|r| {
                    let id = match r.sealed {
                        Some(_) if filled_ok => filled.next().copied(),
                        None if empty_ok => empty.next().copied(),
                        _ => r.id,
                    };
                    Record { id, ..r }
                })
                .collect(),
        )
    }

    /// The record ids in marker order; empty for a legacy text.
    pub fn ids(&self) -> Vec<Option<i64>> {
        match self {
            Self::Legacy(_) => Vec::new(),
            Self::Records(records) => records.iter().map(|r| r.id).collect(),
        }
    }
}

fn corrupted() -> AppError {
    AppError::Crypto("Corrupted secrets".to_string())
}

/// SQL that is true when `owner_kind`'s row `id_expr` has a filled stored secret.
pub fn exists_sql(kind: &str, id_expr: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM secrets WHERE owner_kind = '{kind}' AND owner_id = {id_expr}
         AND nonce IS NOT NULL)"
    )
}

/// The record ids a stored template names, in reading order.
pub fn marker_ids(stored: &str) -> Vec<i64> {
    let mut ids = Vec::new();
    secrets::replace_markers(stored, |id| {
        ids.push(id as i64);
        String::new()
    });
    ids
}

/// A stored template as a positional one, plus the record id behind each marker.
pub fn positional(stored: &str) -> (String, Vec<i64>) {
    let mut ids = Vec::new();
    let template = secrets::replace_markers(stored, |id| {
        let index = ids.len();
        ids.push(id as i64);
        format!("`!{index}!`")
    });
    (template, ids)
}

/// A positional template with each marker replaced by its record's id.
pub fn to_stored(positional: &str, ids: &[i64]) -> AppResult<String> {
    let mut bad = false;
    let text = secrets::replace_markers(positional, |index| match ids.get(index) {
        Some(id) => format!("`!{id}!`"),
        None => {
            bad = true;
            String::new()
        }
    });
    if bad { Err(corrupted()) } else { Ok(text) }
}

/// How many markers a template holds.
pub fn marker_count(template: &str) -> usize {
    marker_ids(template).len()
}

/// A stored text in full: every secret a marker into its records, empty ones included.
fn read_full(conn: &Connection, stored: &str) -> AppResult<(String, Vec<Record>)> {
    let (template, ids) = positional(stored);
    let records = ids
        .iter()
        .map(|&id| {
            Ok(Record {
                id: Some(id),
                sealed: get(conn, id)?.1,
            })
        })
        .collect::<AppResult<_>>()?;
    Ok((template, records))
}

/// A full text as the app reads it: empty secrets written as `` `!!` ``, markers numbered over
/// the filled ones only.
fn as_positional(template: &str, records: Vec<Record>) -> (String, Option<Spans>) {
    let mut filled = Vec::new();
    let text = secrets::replace_markers(template, |k| match records.get(k) {
        Some(Record {
            sealed: Some(sealed),
            id,
        }) => {
            filled.push(Record {
                id: *id,
                sealed: Some(sealed.clone()),
            });
            format!("`!{}!`", filled.len() - 1)
        }
        _ => "`!!`".to_string(),
    });
    let spans = (!filled.is_empty()).then_some(Spans::Records(filled));
    (text, spans)
}

/// A text as stored (its column value and old sealed list, if any) as a positional template and
/// its spans: empty secrets read `` `!!` ``.
pub fn read(
    conn: &Connection,
    stored: String,
    legacy: Option<SecureBody>,
) -> AppResult<(String, Option<Spans>)> {
    if let Some(legacy) = legacy {
        return Ok((stored, Some(Spans::Legacy(legacy))));
    }
    let (template, records) = read_full(conn, &stored)?;
    if records.is_empty() {
        return Ok((stored, None));
    }
    Ok(as_positional(&template, records))
}

/// Only a positional template's text, for readers that don't need the values (the editors'
/// templates, empty secrets): ids are dropped. A `legacy` text already is positional.
pub fn positional_text(conn: &Connection, stored: String, legacy: bool) -> AppResult<String> {
    if legacy {
        return Ok(stored);
    }
    Ok(read(conn, stored, None)?.0)
}

/// Stores `owner`'s records for a template and returns what its row holds: the stored template
/// and the old sealed list (only for a legacy text). Records with an id keep it (moved here if
/// another text held it); the rest get new ids; the owner's other records go. An id given twice
/// is stored twice: the second becomes a copy. Every literal `` `!!` `` becomes an empty record,
/// reusing the owner's empty ones the template doesn't name, in order.
pub fn write(
    conn: &Connection,
    owner: Owner,
    template: &str,
    spans: Option<&Spans>,
    now: i64,
) -> AppResult<(String, Option<SecureBody>)> {
    if let Some(Spans::Legacy(sealed)) = spans {
        conn.execute(
            "DELETE FROM secrets WHERE owner_kind = ?1 AND owner_id = ?2",
            params![owner.kind(), owner.id()],
        )?;
        return Ok((template.to_string(), Some(sealed.clone())));
    }
    let mut records: Vec<Record> = match spans {
        Some(Spans::Records(records)) => records.clone(),
        _ => Vec::new(),
    };
    if marker_count(template) != records.len() {
        return Err(corrupted());
    }
    // Empty records this text holds now and the template doesn't name: `!!` take them first.
    let named: HashSet<i64> = records.iter().filter_map(|r| r.id).collect();
    let mut spare: Vec<i64> = stored_ids(conn, owner)?
        .into_iter()
        .filter(|id| {
            !named.contains(id) && get(conn, *id).is_ok_and(|(o, s)| o == owner && s.is_none())
        })
        .collect();
    spare.reverse();
    let template = secrets::replace_empty_spans(template, |_| {
        records.push(Record {
            id: spare.pop(),
            sealed: None,
        });
        format!("`!{}!`", records.len() - 1)
    });
    if records.is_empty() {
        conn.execute(
            "DELETE FROM secrets WHERE owner_kind = ?1 AND owner_id = ?2",
            params![owner.kind(), owner.id()],
        )?;
        return Ok((template, None));
    }
    let mut ids = Vec::with_capacity(records.len());
    let mut seen = HashSet::new();
    for record in &records {
        let (nonce, ciphertext) = match &record.sealed {
            Some(sealed) => (Some(&sealed.nonce), Some(&sealed.ciphertext)),
            None => (None, None),
        };
        let id = match record.id {
            Some(id) if seen.insert(id) => {
                conn.execute(
                    "INSERT INTO secrets (id, owner_kind, owner_id, nonce, ciphertext, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT (id) DO UPDATE SET owner_kind = excluded.owner_kind,
                     owner_id = excluded.owner_id, nonce = excluded.nonce,
                     ciphertext = excluded.ciphertext",
                    params![id, owner.kind(), owner.id(), nonce, ciphertext, now],
                )?;
                id
            }
            _ => {
                conn.execute(
                    "INSERT INTO secrets (owner_kind, owner_id, nonce, ciphertext, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![owner.kind(), owner.id(), nonce, ciphertext, now],
                )?;
                let id = conn.last_insert_rowid();
                seen.insert(id);
                id
            }
        };
        ids.push(id);
    }
    let kept = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
    conn.execute(
        &format!(
            "DELETE FROM secrets WHERE owner_kind = ?1 AND owner_id = ?2 AND id NOT IN ({kept})"
        ),
        params![owner.kind(), owner.id()],
    )?;
    Ok((to_stored(&template, &ids)?, None))
}

/// The ids of `owner`'s records in the order its stored text names them.
fn stored_ids(conn: &Connection, owner: Owner) -> AppResult<Vec<i64>> {
    let (table, text, _, _, filter) = owner.columns();
    let stored: Option<String> = conn
        .query_row(
            &format!("SELECT {text} FROM {table} WHERE id = ?1{filter}"),
            [owner.id()],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    Ok(stored.map(|s| marker_ids(&s)).unwrap_or_default())
}

/// `owner`'s stored text and old sealed list. `NotFound` for a secure note.
fn row(conn: &Connection, owner: Owner) -> AppResult<(String, Option<SecureBody>)> {
    let (table, text, nonce, ciphertext, filter) = owner.columns();
    Ok(conn.query_row(
        &format!(
            "SELECT {text} AS text, {nonce} AS nonce, {ciphertext} AS ciphertext FROM {table}
             WHERE id = ?1{filter}"
        ),
        [owner.id()],
        |row| {
            let stored: Option<String> = row.get("text")?;
            let nonce: Option<Vec<u8>> = row.get("nonce")?;
            let ciphertext: Option<Vec<u8>> = row.get("ciphertext")?;
            let legacy = nonce
                .zip(ciphertext)
                .map(|(nonce, ciphertext)| SecureBody { nonce, ciphertext });
            Ok((stored.unwrap_or_default(), legacy))
        },
    )?)
}

/// `owner`'s text as a positional template and its spans. `NotFound` for a secure note.
pub fn load(conn: &Connection, owner: Owner) -> AppResult<(String, Option<Spans>)> {
    let (stored, legacy) = row(conn, owner)?;
    read(conn, stored, legacy)
}

/// `owner`'s text in full: every secret, empty ones too, a marker into its spans. A legacy text
/// comes as it is (empty secrets still `` `!!` ``). `NotFound` for a secure note.
pub fn load_full(conn: &Connection, owner: Owner) -> AppResult<(String, Option<Spans>)> {
    let (stored, legacy) = row(conn, owner)?;
    if let Some(legacy) = legacy {
        return Ok((stored, Some(Spans::Legacy(legacy))));
    }
    let (template, records) = read_full(conn, &stored)?;
    let spans = (!records.is_empty()).then_some(Spans::Records(records));
    Ok((if spans.is_some() { template } else { stored }, spans))
}

/// The ids of `owner`'s empty secrets, in reading order.
pub fn empty_ids(conn: &Connection, owner: Owner) -> AppResult<Vec<i64>> {
    match load_full(conn, owner) {
        Ok((_, Some(Spans::Records(records)))) => Ok(records
            .iter()
            .filter(|r| r.sealed.is_none())
            .filter_map(|r| r.id)
            .collect()),
        Ok(_) | Err(AppError::NotFound) => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// Writes `owner`'s text and its records. Leaves `updated_at` to the caller.
pub fn store(
    conn: &Connection,
    owner: Owner,
    template: &str,
    spans: Option<&Spans>,
    now: i64,
) -> AppResult<()> {
    let (table, text, nonce, ciphertext, filter) = owner.columns();
    let (stored, legacy) = write(conn, owner, template, spans, now)?;
    let changed = conn.execute(
        &format!(
            "UPDATE {table} SET {text} = ?2, {nonce} = ?3, {ciphertext} = ?4 WHERE id = ?1{filter}"
        ),
        params![
            owner.id(),
            stored,
            legacy.as_ref().map(|s| &s.nonce),
            legacy.as_ref().map(|s| &s.ciphertext)
        ],
    )?;
    if changed == 0 {
        return Err(AppError::NotFound);
    }
    Ok(())
}

/// A record's owner and sealed value (`None` while empty).
pub fn get(conn: &Connection, id: i64) -> AppResult<(Owner, Option<SecureBody>)> {
    let row = conn
        .query_row(
            "SELECT owner_kind, owner_id, nonce, ciphertext FROM secrets WHERE id = ?1",
            [id],
            |row| {
                let nonce: Option<Vec<u8>> = row.get("nonce")?;
                let ciphertext: Option<Vec<u8>> = row.get("ciphertext")?;
                Ok((
                    row.get::<_, String>("owner_kind")?,
                    row.get::<_, i64>("owner_id")?,
                    nonce
                        .zip(ciphertext)
                        .map(|(nonce, ciphertext)| SecureBody { nonce, ciphertext }),
                ))
            },
        )
        .optional()?
        .ok_or_else(corrupted)?;
    Ok((Owner::from_parts(&row.0, row.1)?, row.2))
}

/// A record's owner, or `None` if there is no such record.
pub fn owner_of(conn: &Connection, id: i64) -> AppResult<Option<Owner>> {
    let row = conn
        .query_row(
            "SELECT owner_kind, owner_id FROM secrets WHERE id = ?1",
            [id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )
        .optional()?;
    row.map(|(kind, id)| Owner::from_parts(&kind, id))
        .transpose()
}

/// Where record `id` sits, as the app finds it: its text, whether it is empty, and its position
/// among that text's filled secrets (or among its empty ones).
pub fn locate(conn: &Connection, id: i64) -> AppResult<Option<(Owner, bool, usize)>> {
    let Some(owner) = owner_of(conn, id)? else {
        return Ok(None);
    };
    let Ok((_, Some(Spans::Records(records)))) = load_full(conn, owner) else {
        return Ok(None);
    };
    let Some(at) = records.iter().position(|r| r.id == Some(id)) else {
        return Ok(None);
    };
    let empty = records[at].sealed.is_none();
    let before = records[..at]
        .iter()
        .filter(|r| r.sealed.is_none() == empty)
        .count();
    Ok(Some((owner, empty, before)))
}

/// Every text still holding a sealed list, with its positional template.
pub fn legacy(conn: &Connection) -> AppResult<Vec<(Owner, String, SecureBody)>> {
    let mut out = Vec::new();
    let queries = [
        (
            "SELECT id, body AS text, nonce, ciphertext FROM items
             WHERE secure = 0 AND ciphertext IS NOT NULL",
            Owner::Item as fn(i64) -> Owner,
        ),
        (
            "SELECT id, readme AS text, readme_nonce AS nonce, readme_ciphertext AS ciphertext
             FROM projects WHERE readme_ciphertext IS NOT NULL",
            Owner::Project,
        ),
        (
            "SELECT id, description AS text, nonce, ciphertext FROM todos
             WHERE ciphertext IS NOT NULL",
            Owner::Todo,
        ),
    ];
    for (sql, owner) in queries {
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([], |row| {
            Ok((
                owner(row.get("id")?),
                row.get::<_, Option<String>>("text")?.unwrap_or_default(),
                SecureBody {
                    nonce: row.get("nonce")?,
                    ciphertext: row.get("ciphertext")?,
                },
            ))
        })?;
        for row in rows {
            out.push(row?);
        }
    }
    Ok(out)
}

/// Remembers that the legacy handle (`owner`, `index`) now names record `id`.
pub fn add_alias(conn: &Connection, owner: Owner, index: usize, id: i64) -> AppResult<()> {
    conn.execute(
        "INSERT OR REPLACE INTO secret_aliases (kind, owner_id, idx, secret_id)
         VALUES (?1, ?2, ?3, ?4)",
        params![owner.kind(), owner.id(), index as i64, id],
    )?;
    Ok(())
}

/// The record an old positional handle (`[n12.0]`) names, if the upgrade recorded one.
pub fn alias(conn: &Connection, owner: Owner, index: usize) -> AppResult<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT secret_id FROM secret_aliases WHERE kind = ?1 AND owner_id = ?2 AND idx = ?3",
            params![owner.kind(), owner.id(), index as i64],
            |row| row.get(0),
        )
        .optional()?)
}

/// The ids of every record `owner` holds.
pub fn ids_of(conn: &Connection, owner: Owner) -> AppResult<Vec<i64>> {
    let mut stmt =
        conn.prepare("SELECT id FROM secrets WHERE owner_kind = ?1 AND owner_id = ?2")?;
    Ok(stmt
        .query_map(params![owner.kind(), owner.id()], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

/// Gives `to` the text of `from` with copies of its records under new ids: a duplicated note
/// gets its own secrets.
pub fn copy_all(conn: &Connection, from: Owner, to: Owner, now: i64) -> AppResult<()> {
    let (template, spans) = load_full(conn, from)?;
    store(conn, to, &template, spans.map(|s| s.fresh()).as_ref(), now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{
        items::{self, Body, ItemRecord},
        open_in_memory, projects,
    };

    fn sealed(n: u8) -> SecureBody {
        SecureBody {
            nonce: vec![n; 12],
            ciphertext: vec![n; 20],
        }
    }

    fn note(conn: &Connection) -> i64 {
        let project = projects::insert(conn, "Acme", "", 0).unwrap();
        let body = Body::Plain(String::new());
        let record = ItemRecord {
            project_id: project,
            folder_id: None,
            title: "Panel",
            body: &body,
            tags: &[],
        };
        items::insert(conn, &record, 0).unwrap()
    }

    fn new(n: u8) -> Record {
        Record {
            id: None,
            sealed: Some(sealed(n)),
        }
    }

    #[test]
    fn positional_and_stored_templates_convert() {
        let (template, ids) = positional("a `!41!` b `!7!` `x` `!!`");
        assert_eq!(template, "a `!0!` b `!1!` `x` `!!`");
        assert_eq!(ids, [41, 7]);
        assert_eq!(
            to_stored(&template, &ids).unwrap(),
            "a `!41!` b `!7!` `x` `!!`"
        );
        assert!(to_stored(&template, &[1]).is_err());
    }

    #[test]
    fn records_round_trip_and_keep_their_ids() {
        let conn = open_in_memory();
        let id = note(&conn);
        let owner = Owner::Item(id);
        let spans = Spans::Records(vec![new(1), new(2)]);
        store(&conn, owner, "p: `!0!` k: `!1!`", Some(&spans), 1).unwrap();
        let (template, spans) = load(&conn, owner).unwrap();
        assert_eq!(template, "p: `!0!` k: `!1!`");
        let ids = spans.as_ref().unwrap().ids();
        assert!(ids.iter().all(Option::is_some));

        // Reordered and one dropped: ids stay with their values, the dropped record goes.
        let Some(Spans::Records(records)) = spans else {
            panic!()
        };
        let reordered = Spans::Records(vec![records[1].clone()]);
        store(&conn, owner, "k: `!0!`", Some(&reordered), 2).unwrap();
        let (_, spans) = load(&conn, owner).unwrap();
        assert_eq!(spans.unwrap().ids(), vec![ids[1]]);
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM secrets", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn a_record_moves_between_texts_and_a_repeat_is_a_copy() {
        let conn = open_in_memory();
        let a = Owner::Item(note(&conn));
        let project = projects::insert(&conn, "Other", "", 0).unwrap();
        let b = Owner::Project(project);
        store(&conn, a, "`!0!`", Some(&Spans::Records(vec![new(1)])), 1).unwrap();
        let id = load(&conn, a).unwrap().1.unwrap().ids()[0].unwrap();

        let moved = Record {
            id: Some(id),
            sealed: Some(sealed(1)),
        };
        let twice = Spans::Records(vec![moved.clone(), moved]);
        store(&conn, b, "`!0!` `!1!`", Some(&twice), 2).unwrap();
        store(&conn, a, "", None, 2).unwrap();

        assert_eq!(owner_of(&conn, id).unwrap(), Some(b));
        let ids = load(&conn, b).unwrap().1.unwrap().ids();
        assert_eq!(ids[0], Some(id));
        assert_ne!(ids[1], Some(id));
        assert_eq!(load(&conn, a).unwrap(), (String::new(), None));
    }

    #[test]
    fn deleting_the_text_deletes_its_records_and_ids_are_never_reused() {
        let conn = open_in_memory();
        let item = note(&conn);
        store(
            &conn,
            Owner::Item(item),
            "`!0!`",
            Some(&Spans::Records(vec![new(1)])),
            1,
        )
        .unwrap();
        let first = load(&conn, Owner::Item(item)).unwrap().1.unwrap().ids()[0];
        items::delete(&conn, item).unwrap();
        assert_eq!(owner_of(&conn, first.unwrap()).unwrap(), None);

        let other = note(&conn);
        store(
            &conn,
            Owner::Item(other),
            "`!0!`",
            Some(&Spans::Records(vec![new(2)])),
            2,
        )
        .unwrap();
        let second = load(&conn, Owner::Item(other)).unwrap().1.unwrap().ids()[0];
        assert!(second > first);
    }

    #[test]
    fn a_legacy_text_reads_as_legacy_and_is_listed() {
        let conn = open_in_memory();
        let item = note(&conn);
        store(
            &conn,
            Owner::Item(item),
            "`!0!`",
            Some(&Spans::Legacy(sealed(3))),
            1,
        )
        .unwrap();
        assert_eq!(
            load(&conn, Owner::Item(item)).unwrap(),
            ("`!0!`".to_string(), Some(Spans::Legacy(sealed(3))))
        );
        assert_eq!(legacy(&conn).unwrap().len(), 1);
        assert!(store(&conn, Owner::Item(item), "`!0!`", None, 1).is_err());
    }
}
