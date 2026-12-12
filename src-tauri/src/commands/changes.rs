//! The Changes and Trash places: what `coffer --mcp` wrote, shown as before → after with one
//! click to undo it, and what it deleted, to restore or let go for good. Nothing here decrypts:
//! texts show their secrets as handles.

use std::collections::{HashMap, HashSet};

use rusqlite::Connection;
use serde::Serialize;
use serde_json::Value;
use tauri::State;

use super::sealing;
use crate::{
    db::changes::{self, Kind, Logged, Row},
    error::{AppError, AppResult},
    secrets,
    state::AppState,
    time::now_millis,
};

/// The client name undo from the app is recorded under.
const APP: &str = "Coffer";
/// How many changes the Changes place lists.
const LIST_LIMIT: usize = 500;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeCounts {
    /// Every change kept, newest first; the frontend compares them to the last one it showed.
    ids: Vec<i64>,
    /// Deletes still in effect.
    trash: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeView {
    #[serde(flatten)]
    logged: Logged,
    /// A delete still in effect: what it removed is in the Trash.
    in_trash: bool,
    /// Something it touched changed since, so undoing it overwrites that.
    drifted: bool,
    entries: Vec<EntryView>,
    /// Secrets it moved from one text to another.
    secret_moves: Vec<SecretMove>,
}

/// `[s41]` moved from one text to another.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretMove {
    handle: String,
    /// It moved while still empty.
    empty: bool,
    from: TextRef,
    to: TextRef,
}

/// A note, project overview or todo, by its id and title.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextRef {
    kind: &'static str,
    id: i64,
    title: String,
}

/// One state of an entry: its name, where it is and its text.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapView {
    title: String,
    /// The project, then each folder down to where it is (a folder's own place excludes it).
    place: Vec<PlaceStep>,
    /// The readable text with secrets as handles (`[s41]`); `None` for no text or secure.
    text: Option<String>,
    secure: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceStep {
    /// `project` or `folder`.
    kind: &'static str,
    id: i64,
    name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryView {
    kind: &'static str,
    id: i64,
    title: String,
    /// `created`, `changed` or `removed`.
    state: &'static str,
    before: Option<SnapView>,
    after: Option<SnapView>,
    /// Fields that changed besides the place and text, old → new.
    fields: Vec<FieldView>,
    /// The text's line diff, when it changed.
    lines: Vec<LineView>,
}

#[derive(Serialize)]
pub struct FieldView {
    label: &'static str,
    before: Option<String>,
    after: Option<String>,
}

#[derive(Serialize)]
pub struct LineView {
    /// `same`, `add`, `del` or `gap` (unchanged lines left out).
    pub op: &'static str,
    pub text: String,
}

pub fn counts(conn: &Connection) -> AppResult<ChangeCounts> {
    let list = changes::list(conn, LIST_LIMIT)?;
    Ok(ChangeCounts {
        trash: list.iter().filter(|c| in_trash(c)).count(),
        ids: list.into_iter().map(|c| c.id).collect(),
    })
}

fn in_trash(change: &Logged) -> bool {
    change.tool == "delete" && change.undone_by.is_none()
}

#[tauri::command]
pub fn list_changes(state: State<AppState>) -> AppResult<Vec<ChangeView>> {
    state.session().require_entered()?;
    let conn = state.db();
    let names = Names::load(&conn)?;
    changes::list(&conn, LIST_LIMIT)?
        .into_iter()
        .map(|logged| {
            let rows = changes::rows(&conn, logged.id)?;
            let drifted =
                logged.undone_by.is_none() && !changes::drifted(&conn, logged.id)?.is_empty();
            let mut names = names.clone();
            names.learn(&rows);
            names.learn_empties(&conn, &rows)?;
            let entries = rows
                .iter()
                .filter(|r| r.kind != Kind::Secret)
                .map(|r| entry(r, &names))
                .collect();
            let secret_moves = rows
                .iter()
                .filter(|r| r.kind == Kind::Secret)
                .filter_map(|r| {
                    let owner = |s: &Value| {
                        Some((
                            s["owner_kind"].as_str()?.to_string(),
                            s["owner_id"].as_i64()?,
                        ))
                    };
                    let from = owner(r.before.as_ref()?)?;
                    let to = owner(r.after.as_ref()?)?;
                    (from != to).then(|| SecretMove {
                        handle: format!("s{}", r.id),
                        empty: r.after.as_ref().is_some_and(|a| a["nonce"].is_null()),
                        from: names.text_ref(&from.0, from.1),
                        to: names.text_ref(&to.0, to.1),
                    })
                })
                .collect();
            Ok(ChangeView {
                in_trash: in_trash(&logged),
                drifted,
                entries,
                secret_moves,
                logged,
            })
        })
        .collect()
}

/// Undoes a change; with `force`, over what changed since. Returns the undo's own id.
#[tauri::command]
pub fn undo_change(state: State<AppState>, id: i64, force: bool) -> AppResult<i64> {
    let conn = state.db();
    state.session().require_unlocked()?;
    changes::undo(&conn, id, force, APP, now_millis())
}

/// The value behind a handle a change shows (`s41`, or `n12.0` in an old text), for a masked
/// chip the user unhides: from the vault, or from the change log for a secret since deleted.
#[tauri::command]
pub fn reveal_change_secret(
    state: State<AppState>,
    change: i64,
    handle: String,
) -> AppResult<String> {
    let conn = state.db();
    let key = state.session().active_key()?;
    let handle = handle.trim_matches(['[', ']']);
    let value = if let Some(id) = handle.strip_prefix('s').and_then(|n| n.parse::<i64>().ok()) {
        let sealed = match crate::db::secrets::owner_of(&conn, id)? {
            Some(_) => crate::db::secrets::get(&conn, id)?
                .1
                .ok_or(AppError::NotFound)?,
            None => changes::logged_secret(&conn, id)?.ok_or(AppError::NotFound)?,
        };
        sealing::open_with(&key, &sealed)?
    } else {
        let (kind, rest) = match handle.chars().next() {
            Some('n') => (Kind::Item, &handle[1..]),
            Some('p') => (Kind::Project, &handle[1..]),
            Some('t') => (Kind::Todo, &handle[1..]),
            _ => {
                return Err(AppError::Invalid(format!(
                    "Invalid secret handle: {handle}"
                )));
            }
        };
        if kind == Kind::Item && !rest.contains('.') {
            // A secure note's whole text: the vault's, or the log's once deleted.
            let id: i64 = rest
                .parse()
                .map_err(|_| AppError::Invalid(format!("Invalid secret handle: {handle}")))?;
            let sealed = match crate::db::items::encrypted(&conn, id) {
                Ok(crate::db::items::Encrypted::Secure(sealed)) => sealed,
                _ => changes::logged_list(&conn, change, kind, id)?.ok_or(AppError::NotFound)?,
            };
            return Ok(sealing::open_with(&key, &sealed)?.to_string());
        }
        let (id, index) = rest
            .split_once('.')
            .and_then(|(id, i)| Some((id.parse::<i64>().ok()?, i.parse::<usize>().ok()?)))
            .ok_or_else(|| AppError::Invalid(format!("Invalid secret handle: {handle}")))?;
        let sealed = changes::logged_list(&conn, change, kind, id)?.ok_or(AppError::NotFound)?;
        let values = sealing::open_spans(&key, &crate::db::secrets::Spans::Legacy(sealed))?;
        zeroize::Zeroizing::new(values.get(index).cloned().ok_or(AppError::NotFound)?)
    };
    Ok(value.to_string())
}

/// Lets a change go: no undo for it, and what it deleted leaves the Trash for good.
#[tauri::command]
pub fn forget_change(state: State<AppState>, id: i64) -> AppResult<()> {
    let conn = state.db();
    state.session().require_unlocked()?;
    changes::forget(&conn, id)
}

#[tauri::command]
pub fn empty_trash(state: State<AppState>) -> AppResult<()> {
    let conn = state.db();
    state.session().require_unlocked()?;
    for change in changes::list(&conn, usize::MAX >> 1)? {
        if in_trash(&change) {
            changes::forget(&conn, change.id)?;
        }
    }
    Ok(())
}

/// Forgets every change: nothing can be undone past this point and the Trash empties.
#[tauri::command]
pub fn clear_changes(state: State<AppState>) -> AppResult<()> {
    let conn = state.db();
    state.session().require_unlocked()?;
    changes::clear(&conn)
}

/// Project and folder names by id, for showing where things are: the vault's, then the ones a
/// change's own rows hold (a deleted folder still has a name there).
#[derive(Clone, Default)]
struct Names {
    projects: HashMap<i64, String>,
    folders: HashMap<i64, (String, Option<i64>)>,
    items: HashMap<i64, String>,
    todos: HashMap<i64, String>,
    /// Secret records that are empty (as the change left them, or now).
    empty: HashSet<i64>,
}

impl Names {
    fn load(conn: &Connection) -> AppResult<Self> {
        let mut names = Self::default();
        for p in crate::db::projects::list(conn)? {
            names.projects.insert(p.id, p.name);
        }
        for f in crate::db::folders::list(conn)? {
            names.folders.insert(f.id, (f.name, f.parent_id));
        }
        for i in crate::db::items::list(conn)? {
            names.items.insert(i.id, i.title);
        }
        for t in crate::db::todos::list(conn)? {
            names.todos.insert(t.id, t.title);
        }
        Ok(names)
    }

    /// Which secrets the change's texts name are empty: as its own secret rows hold them, or
    /// as the vault holds them now.
    fn learn_empties(&mut self, conn: &Connection, rows: &[Row]) -> AppResult<()> {
        let mut known = HashSet::new();
        for row in rows.iter().filter(|r| r.kind == Kind::Secret) {
            known.insert(row.id);
            if let Some(snap) = row.after.as_ref().or(row.before.as_ref())
                && snap["nonce"].is_null()
            {
                self.empty.insert(row.id);
            }
        }
        for row in rows.iter().filter(|r| r.kind != Kind::Secret) {
            for snap in [&row.before, &row.after].into_iter().flatten() {
                let text = ["body", "readme", "description"]
                    .iter()
                    .find_map(|k| snap[*k].as_str())
                    .unwrap_or_default();
                for id in crate::db::secrets::marker_ids(text) {
                    if known.insert(id)
                        && matches!(crate::db::secrets::get(conn, id), Ok((_, None)))
                    {
                        self.empty.insert(id);
                    }
                }
            }
        }
        Ok(())
    }

    fn learn(&mut self, rows: &[Row]) {
        for row in rows {
            let Some(snap) = row.after.as_ref().or(row.before.as_ref()) else {
                continue;
            };
            match row.kind {
                Kind::Project => {
                    self.projects
                        .entry(row.id)
                        .or_insert_with(|| text(snap, "name"));
                }
                Kind::Item => {
                    self.items
                        .entry(row.id)
                        .or_insert_with(|| text(snap, "title"));
                }
                Kind::Todo => {
                    self.todos
                        .entry(row.id)
                        .or_insert_with(|| text(snap, "title"));
                }
                Kind::Folder => {
                    self.folders
                        .entry(row.id)
                        .or_insert_with(|| (text(snap, "name"), snap["parent_id"].as_i64()));
                }
                _ => {}
            }
        }
    }

    fn text_ref(&self, kind: &str, id: i64) -> TextRef {
        let (kind, title) = match kind {
            "item" => ("item", self.items.get(&id)),
            "project" => ("project", self.projects.get(&id)),
            _ => ("todo", self.todos.get(&id)),
        };
        TextRef {
            kind,
            id,
            title: title.cloned().unwrap_or_else(|| format!("#{id}")),
        }
    }

    /// The project and folders down to `folder`, as links.
    fn steps(&self, project: Option<i64>, mut folder: Option<i64>) -> Vec<PlaceStep> {
        let mut steps = Vec::new();
        while let Some(id) = folder {
            let Some((name, parent)) = self.folders.get(&id) else {
                break;
            };
            steps.push(PlaceStep {
                kind: "folder",
                id,
                name: name.clone(),
            });
            folder = *parent;
        }
        if let Some(id) = project {
            steps.push(PlaceStep {
                kind: "project",
                id,
                name: self
                    .projects
                    .get(&id)
                    .cloned()
                    .unwrap_or_else(|| format!("#{id}")),
            });
        }
        steps.reverse();
        steps
    }

    fn place(&self, project: Option<i64>, mut folder: Option<i64>) -> String {
        let mut parts = Vec::new();
        while let Some((name, parent)) = folder.and_then(|f| self.folders.get(&f)) {
            parts.push(name.clone());
            folder = *parent;
        }
        parts.push(match project {
            Some(id) => self
                .projects
                .get(&id)
                .cloned()
                .unwrap_or_else(|| format!("project {id}")),
            None => "No project".to_string(),
        });
        parts.reverse();
        parts.join(" / ")
    }
}

fn text(snap: &Value, key: &str) -> String {
    snap[key].as_str().unwrap_or_default().to_string()
}

/// A snapshot's readable text with its secrets as handles and empty ones as `` `!!` ``.
fn shown(kind: Kind, id: i64, snap: &Value, empty: &HashSet<i64>) -> Option<String> {
    let (column, sealed, letter) = match kind {
        Kind::Item if snap["secure"].as_i64() == Some(1) => return None,
        Kind::Item => ("body", "ciphertext", 'n'),
        Kind::Project => ("readme", "readme_ciphertext", 'p'),
        Kind::Todo => ("description", "ciphertext", 't'),
        _ => return None,
    };
    let template = snap[column].as_str().unwrap_or_default();
    let legacy = !snap[sealed].is_null();
    Some(secrets::replace_markers(template, |n| {
        if legacy {
            format!("[{letter}{id}.{n}]")
        } else if empty.contains(&(n as i64)) {
            "`!!`".to_string()
        } else {
            format!("[s{n}]")
        }
    }))
}

fn entry(row: &Row, names: &Names) -> EntryView {
    let snap = row
        .after
        .as_ref()
        .or(row.before.as_ref())
        .cloned()
        .unwrap_or(Value::Null);
    let state = match (&row.before, &row.after) {
        (None, _) => "created",
        (_, None) => "removed",
        _ => "changed",
    };
    let (kind, title_key) = match row.kind {
        Kind::Project => ("project", "name"),
        Kind::Folder => ("folder", "name"),
        Kind::Item => ("item", "title"),
        Kind::Todo => ("todo", "title"),
        Kind::Payment => ("payment", "name"),
        Kind::Secret => ("secret", "id"),
    };
    let mut fields = Vec::new();
    let mut lines = Vec::new();
    if state != "removed" {
        let field = |snap: Option<&Value>, f: &dyn Fn(&Value) -> Option<String>| snap.and_then(f);
        let mut compare = |label: &'static str, f: &dyn Fn(&Value) -> Option<String>| {
            let before = field(row.before.as_ref(), f);
            let after = field(row.after.as_ref(), f);
            if before != after {
                fields.push(FieldView {
                    label,
                    before,
                    after,
                });
            }
        };
        let name = |key: &'static str| move |s: &Value| s[key].as_str().map(str::to_string);
        match row.kind {
            Kind::Project => compare("Name", &name("name")),
            Kind::Folder => compare("Name", &name("name")),
            Kind::Item => {
                compare("Title", &name("title"));
                compare("Tags", &|s: &Value| {
                    let tags: Vec<&str> = s["tags"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect();
                    Some(tags.join(", "))
                });
            }
            Kind::Todo => {
                compare("Title", &name("title"));
                compare("Project", &|s: &Value| {
                    Some(names.place(s["project_id"].as_i64(), None))
                });
                compare("Due", &name("due_date"));
                compare("Done", &|s: &Value| {
                    Some(
                        if s["done"].as_i64() == Some(1) {
                            "Yes"
                        } else {
                            "No"
                        }
                        .to_string(),
                    )
                });
                compare("Linked note", &|s: &Value| {
                    s["item_id"].as_i64().map(|i| format!("#{i}"))
                });
            }
            Kind::Payment => {
                compare("Name", &name("name"));
                compare("Project", &|s: &Value| {
                    Some(names.place(s["project_id"].as_i64(), None))
                });
                compare("Amount", &|s: &Value| {
                    let last = s["prices"].as_array()?.last()?.clone();
                    let amount = last[1].as_i64()?;
                    Some(format!(
                        "{}.{:02} {} from {}",
                        amount / 100,
                        amount % 100,
                        s["currency"].as_str().unwrap_or_default(),
                        last[0].as_str().unwrap_or_default()
                    ))
                });
                compare("Cycle", &name("cycle"));
                compare("Start", &name("start_date"));
                compare("Cancel", &name("cancel_date"));
            }
            Kind::Secret => {}
        }
        let before = row
            .before
            .as_ref()
            .and_then(|s| shown(row.kind, row.id, s, &names.empty));
        let after = row
            .after
            .as_ref()
            .and_then(|s| shown(row.kind, row.id, s, &names.empty));
        if before != after {
            lines = diff(
                before.as_deref().unwrap_or(""),
                after.as_deref().unwrap_or(""),
            );
        }
        let secure = |s: Option<&Value>| s.is_some_and(|s| s["secure"].as_i64() == Some(1));
        if row.kind == Kind::Item
            && secure(row.after.as_ref())
            && row.before.as_ref().map(|b| &b["ciphertext"])
                != row.after.as_ref().map(|a| &a["ciphertext"])
        {
            fields.push(FieldView {
                label: "Text",
                before: None,
                after: Some("Secure text".to_string()),
            });
        }
    }
    let view = |s: &Value| SnapView {
        title: match &s[title_key] {
            Value::String(t) => t.clone(),
            other => other.to_string(),
        },
        place: match row.kind {
            Kind::Project => Vec::new(),
            Kind::Folder => names.steps(s["project_id"].as_i64(), s["parent_id"].as_i64()),
            _ => names.steps(s["project_id"].as_i64(), s["folder_id"].as_i64()),
        },
        text: shown(row.kind, row.id, s, &names.empty),
        secure: s["secure"].as_i64() == Some(1),
    };
    EntryView {
        kind,
        id: row.id,
        before: row.before.as_ref().map(view),
        after: row.after.as_ref().map(view),
        title: match &snap[title_key] {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        },
        state,
        fields,
        lines,
    }
}

/// A line diff of two texts, with unchanged runs longer than four lines folded into a gap.
pub(crate) fn diff(before: &str, after: &str) -> Vec<LineView> {
    let a: Vec<&str> = before.lines().collect();
    let b: Vec<&str> = after.lines().collect();
    // Longest common subsequence, by the usual table.
    let mut table = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            table[i][j] = if a[i] == b[j] {
                table[i + 1][j + 1] + 1
            } else {
                table[i + 1][j].max(table[i][j + 1])
            };
        }
    }
    let mut ops = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            ops.push(("same", a[i]));
            i += 1;
            j += 1;
        } else if i < a.len() && (j == b.len() || table[i + 1][j] >= table[i][j + 1]) {
            ops.push(("del", a[i]));
            i += 1;
        } else {
            ops.push(("add", b[j]));
            j += 1;
        }
    }
    // Keep two unchanged lines around each change.
    let near = |k: usize| {
        let from = k.saturating_sub(2);
        let to = (k + 3).min(ops.len());
        ops[from..to].iter().any(|(op, _)| *op != "same")
    };
    let mut out: Vec<LineView> = Vec::new();
    for (k, (op, text)) in ops.iter().enumerate() {
        if *op == "same" && !near(k) {
            if out.last().is_none_or(|l| l.op != "gap") {
                out.push(LineView {
                    op: "gap",
                    text: String::new(),
                });
            }
            continue;
        }
        out.push(LineView {
            op,
            text: text.to_string(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diffs_fold_unchanged_runs() {
        let before = "a\nb\nc\nd\ne\nf\ng\nh";
        let after = "a\nb\nc\nd\nE\nf\ng\nh\ni";
        let ops: Vec<String> = diff(before, after)
            .iter()
            .map(|l| format!("{} {}", l.op, l.text))
            .collect();
        assert_eq!(
            ops,
            [
                "gap ", "same c", "same d", "del e", "add E", "same f", "same g", "same h", "add i"
            ]
        );
    }

    #[test]
    fn snapshots_show_secrets_as_handles() {
        let new = serde_json::json!({ "body": "p `!41!`", "ciphertext": null, "secure": 0 });
        let none = HashSet::new();
        assert_eq!(shown(Kind::Item, 3, &new, &none).unwrap(), "p [s41]");
        assert_eq!(
            shown(Kind::Item, 3, &new, &HashSet::from([41])).unwrap(),
            "p `!!`"
        );
        let old = serde_json::json!({ "readme": "p `!0!`", "readme_ciphertext": { "hex": "00" } });
        assert_eq!(shown(Kind::Project, 2, &old, &none).unwrap(), "p [p2.0]");
        let secure = serde_json::json!({ "secure": 1 });
        assert_eq!(shown(Kind::Item, 3, &secure, &none), None);
    }
}
