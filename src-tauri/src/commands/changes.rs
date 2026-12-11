//! The Changes and Trash places: what `coffer --mcp` wrote, shown as before → after with one
//! click to undo it, and what it deleted, to restore or let go for good. Nothing here decrypts:
//! texts show their secrets as handles.

use std::collections::HashMap;

use rusqlite::Connection;
use serde::Serialize;
use serde_json::Value;
use tauri::State;

use crate::{
    db::changes::{self, Kind, Logged, Row},
    error::AppResult,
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
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryView {
    kind: &'static str,
    id: i64,
    title: String,
    /// `created`, `changed` or `removed`.
    state: &'static str,
    fields: Vec<FieldView>,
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
            let entries = rows
                .iter()
                .filter(|r| r.kind != Kind::Secret)
                .map(|r| entry(r, &names))
                .collect();
            Ok(ChangeView {
                in_trash: in_trash(&logged),
                drifted,
                entries,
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
        Ok(names)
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
                Kind::Folder => {
                    self.folders
                        .entry(row.id)
                        .or_insert_with(|| (text(snap, "name"), snap["parent_id"].as_i64()));
                }
                _ => {}
            }
        }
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

/// A snapshot's readable text with its secrets as handles.
fn shown(kind: Kind, id: i64, snap: &Value) -> Option<String> {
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
        let place = |s: &Value| {
            let project = s["project_id"].as_i64();
            let folder = match row.kind {
                Kind::Folder => s["parent_id"].as_i64(),
                _ => s["folder_id"].as_i64(),
            };
            Some(names.place(project, folder))
        };
        match row.kind {
            Kind::Project => compare("Name", &name("name")),
            Kind::Folder => {
                compare("Name", &name("name"));
                compare("Location", &place);
            }
            Kind::Item => {
                compare("Title", &name("title"));
                compare("Location", &place);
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
        let before = row.before.as_ref().and_then(|s| shown(row.kind, row.id, s));
        let after = row.after.as_ref().and_then(|s| shown(row.kind, row.id, s));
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
    EntryView {
        kind,
        id: row.id,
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
        assert_eq!(shown(Kind::Item, 3, &new).unwrap(), "p [s41]");
        let old = serde_json::json!({ "readme": "p `!0!`", "readme_ciphertext": { "hex": "00" } });
        assert_eq!(shown(Kind::Project, 2, &old).unwrap(), "p [p2.0]");
        let secure = serde_json::json!({ "secure": 1 });
        assert_eq!(shown(Kind::Item, 3, &secure), None);
    }
}
