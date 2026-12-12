//! Write tools of `coffer --mcp`: create, add_todo, add_payment, update, edit_text, move, delete
//! and undo. Each runs in one transaction with its change-log entry, so the owner can see and
//! undo it in Coffer; deletes go to the Trash (a change whose rows end empty). Nothing here holds
//! the key: secrets move as sealed bytes and new ones start empty (`` `!!` ``, a record with a
//! handle and no value).

use std::collections::HashSet;

use rusqlite::Connection;
use serde_json::{Value, json};

use super::{
    Spec,
    fail::{Fail, ToolResult},
    read::{flag, list, required, text},
    target::{Target, container, resolve, segments, walk},
    text::{self as texts, compose},
    view::Vault,
};
use crate::{
    commands::{required_name, valid_date},
    db::{
        Change,
        changes::{self, Kind, Meta, Recorder},
        folders,
        items::{self, Body, ItemRecord},
        payments::{self, PaymentRecord},
        projects,
        secrets::Owner,
        todos::{self, TodoRecord},
    },
    error::AppError,
    links,
    time::now_millis,
};

pub fn catalog() -> Vec<Spec> {
    let target = json!({ "type": "string", "description": "note:12, folder:7, project:3, todo:4, payment:2, a coffer:// link or a path like Skyline/Servers/Nimbus server." });
    let targets = json!({ "type": "array", "items": { "type": "string" }, "description": "Targets: note:12, folder:7, project:3, todo:4, payment:2, links or paths." });
    let date = |what: &str| json!({ "type": ["string", "null"], "description": format!("{what} as YYYY-MM-DD.") });
    vec![
        Spec {
            name: "create",
            description: "Create notes, folders and projects: one note, or a whole tree in one call. `at` is where the entries go (a project or folder); without it, entries must be projects. With make_path: true, whatever is missing on the `at` path is created, project included. Text is markdown; write fields as lines like Host: `10.0.0.5`. Put an existing secret in by its handle ([s41]): it moves here from where it was (to merge or split notes), and the result shows the lines it changed there. Put `!!` where a new secret belongs (Password: `!!`): it becomes an empty secret with its own handle ([s42: empty]), listed in the result, for the owner to fill in Coffer. Names are unique within a folder, so search first and update what exists instead of adding a duplicate.\nExample: create {\"at\": \"Skyline/Servers\", \"make_path\": true, \"entries\": [{\"note\": \"Nimbus server\", \"text\": \"Host: `203.0.113.5`\\nUser: `root`\\nPassword: `!!`\", \"tags\": [\"env/prod\"]}, {\"folder\": \"Old\", \"entries\": [{\"note\": \"Legacy box\"}]}]}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "at": { "type": "string", "description": "A project or folder: project:3, folder:7 or a path. Leave out to create projects." },
                    "make_path": { "type": "boolean" },
                    "entries": {
                        "type": "array",
                        "description": "Each one of {\"note\": title, \"text\"?, \"tags\"?}, {\"folder\": name, \"entries\"?} or, without at, {\"project\": name, \"overview\"?, \"entries\"?}.",
                        "items": { "type": "object" },
                    },
                },
                "required": ["entries"],
            }),
        },
        Spec {
            name: "add_todo",
            description: "Add a todo, general or in a project, with an optional due date, a markdown description (`!!` for a secret) and a linked note.\nExample: add_todo {\"title\": \"Renew SSL on Nimbus\", \"project\": \"Skyline\", \"due\": \"2027-01-15\", \"note\": \"note:12\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "project": { "type": "string", "description": "A project; leave out for a general todo." },
                    "due": date("Due date"),
                    "text": { "type": "string", "description": "Description, markdown." },
                    "note": { "type": "string", "description": "A note to link." },
                },
                "required": ["title"],
            }),
        },
        Spec {
            name: "add_payment",
            description: "Add a payment: amount is a decimal in its currency (24.9), cycle monthly, yearly or once, start the first due date. Without a project it is personal.\nExample: add_payment {\"name\": \"Nimbus VPS\", \"project\": \"Skyline\", \"amount\": 24.9, \"currency\": \"EUR\", \"cycle\": \"monthly\", \"start\": \"2026-03-01\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "amount": { "type": "number" },
                    "currency": { "type": "string", "description": "ISO code like EUR, USD, TRY." },
                    "cycle": { "type": "string", "enum": ["monthly", "yearly", "once"] },
                    "start": date("First due date"),
                    "project": { "type": "string" },
                },
                "required": ["name", "amount", "currency", "cycle", "start"],
            }),
        },
        Spec {
            name: "update",
            description: "Change an existing thing. Only the fields you pass change:\n- name: rename a project, folder, note (its title), todo or payment.\n- text: replace the WHOLE text of a note, a project's overview or a todo's description. For a few lines, edit_text is safer and cheaper.\n- tags (replaces all), add_tags, remove_tags: notes.\n- done, due (YYYY-MM-DD or null), note (linked note or null): todos.\n- amount with amount_from (a new price from that date, default today), currency, cycle, start, cancel (YYYY-MM-DD or null): payments.\nSecrets are handles like [s41]: keep or reorder them, or write a handle from another note, overview or todo to move that secret here. Text that leaves out a handle it held is refused, naming the secrets it would delete, unless you pass drop_secrets: true (deleting is undoable); the same handle twice keeps a copy. `!!` adds an empty secret with a new handle; [s42: empty] keeps an existing one. You can't write a value. A secure note's text is one secret: it takes name and tags, and moves or deletes whole. Returns the result as get shows it, plus the lines each moved secret changed where it was (a line left holding only its label goes).\nExample: update {\"target\": \"todo:4\", \"done\": true}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "target": target,
                    "name": { "type": "string" },
                    "text": { "type": "string" },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "add_tags": { "type": "array", "items": { "type": "string" } },
                    "remove_tags": { "type": "array", "items": { "type": "string" } },
                    "done": { "type": "boolean" },
                    "due": date("Due date"),
                    "note": { "type": ["string", "null"] },
                    "amount": { "type": "number" },
                    "amount_from": date("First due date of the new amount"),
                    "currency": { "type": "string" },
                    "cycle": { "type": "string", "enum": ["monthly", "yearly", "once"] },
                    "start": date("First due date"),
                    "cancel": date("Cancel date (nothing is due from then)"),
                    "drop_secrets": { "type": "boolean", "description": "Let text delete secrets it no longer names." },
                },
                "required": ["target"],
            }),
        },
        Spec {
            name: "edit_text",
            description: "Replace exact text in a note, a project's overview or a todo's description, like find and replace. Each old must occur exactly once (add neighbouring text to make it unique, or set all: true); an empty old appends new at the end. Edits apply in order, all or none. Copy old from get's output, handles included; handles follow update's rules (a handle from elsewhere moves that secret here; removing one needs drop_secrets: true). Use it for small changes; for a rewrite, update text.\nExample: edit_text {\"target\": \"Skyline/Servers/Nimbus server\", \"edits\": [{\"old\": \"Host: `203.0.113.5`\", \"new\": \"Host: `203.0.113.6`\"}]}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "target": target,
                    "edits": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "old": { "type": "string" },
                                "new": { "type": "string" },
                                "all": { "type": "boolean" },
                            },
                            "required": ["old", "new"],
                        },
                    },
                    "drop_secrets": { "type": "boolean", "description": "Let the edits delete secrets." },
                },
                "required": ["target", "edits"],
            }),
        },
        Spec {
            name: "move",
            description: "Move notes and folders (with everything inside) into a project or folder, or todos and payments to another project (\"none\" for none). Secrets travel with their note.\nExample: move {\"targets\": [\"note:12\", \"note:13\"], \"to\": \"Skyline/Archive\"}",
            parameters: json!({
                "type": "object",
                "properties": { "targets": targets, "to": { "type": "string" } },
                "required": ["targets", "to"],
            }),
        },
        Spec {
            name: "delete",
            description: "Move projects, folders (with everything inside), notes, todos or payments to Coffer's Trash. Nothing is lost for 30 days: undo the returned change, or the owner restores it from the Trash.\nExample: delete {\"targets\": [\"note:30\"]}",
            parameters: json!({
                "type": "object",
                "properties": { "targets": targets },
                "required": ["targets"],
            }),
        },
        Spec {
            name: "undo",
            description: "Undo a change made through this server, by its id (every write returns one; changes lists them): what it created goes, what it changed or deleted comes back exactly as it was, secrets included. If something it touched changed since, nothing happens and the answer names what changed: undo the later change first, or pass force: true to overwrite it. An undo is itself a change you can undo.\nExample: undo {\"change\": \"c42\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "change": { "type": "string", "description": "A change id like c42." },
                    "force": { "type": "boolean" },
                },
                "required": ["change"],
            }),
        },
    ]
}

/// Names destructive enough to flag in the tool list.
pub fn destructive(name: &str) -> bool {
    name == "delete"
}

pub fn is_write_tool(name: &str) -> bool {
    catalog().iter().any(|spec| spec.name == name)
}

/// What a write leaves to show: things in full, one line each, or plain text.
enum Show {
    Block(Target),
    Lines(Vec<Target>),
    Text(String),
}

struct Done {
    summary: String,
    show: Show,
    /// Extra lines (secrets moved away, notes on what happened).
    notes: Vec<String>,
}

struct Cx<'a> {
    conn: &'a Connection,
    v: &'a Vault,
    rec: Recorder,
    now: i64,
    /// The call allows a text to lose secrets it holds (`drop_secrets`).
    drop_secrets: bool,
}

/// Runs a write tool in one transaction with its change-log entry.
pub fn run(conn: &Connection, client: &str, today: &str, name: &str, args: &Value) -> ToolResult {
    let now = now_millis();
    if name == "undo" {
        return undo(conn, client, today, args, now);
    }
    let tx = Change::begin(conn)?;
    let v = Vault::load(&tx, today)?;
    let mut cx = Cx {
        conn: &tx,
        v: &v,
        rec: Recorder::new(),
        now,
        drop_secrets: flag(args, "drop_secrets"),
    };
    let done = match name {
        "create" => create(&mut cx, args)?,
        "add_todo" => add_todo(&mut cx, args)?,
        "add_payment" => add_payment(&mut cx, args)?,
        "update" => update(&mut cx, args)?,
        "edit_text" => edit_text(&mut cx, args)?,
        "move" => move_(&mut cx, args)?,
        "delete" => delete(&mut cx, args)?,
        _ => return Err(Fail::unknown_tool(format!("Unknown tool {name}."))),
    };
    let meta = Meta {
        client: client.to_string(),
        tool: name.to_string(),
        summary: done.summary.clone(),
        undo_of: None,
    };
    let change = cx.rec.save(&tx, &meta, now)?;
    tx.commit()?;
    let Some(change) = change else {
        return Ok("Nothing changed: it already was that way.".to_string());
    };
    let after = Vault::load(conn, today)?;
    let mut out = format!("change c{change} · {}", done.summary);
    for note in &done.notes {
        out.push_str(&format!("\n{note}"));
    }
    match done.show {
        Show::Block(target) => {
            out.push_str(&format!(
                "\n\n{}",
                super::read::block(&after, target, false)?
            ));
        }
        Show::Lines(targets) => {
            for t in targets {
                out.push_str(&format!("\n- {}", line(&after, t)));
            }
        }
        Show::Text(text) => out.push_str(&format!("\n\n{text}")),
    }
    Ok(out)
}

/// `note:12 Skyline/Servers/Nimbus server · coffer://note/12 · empty: Password`.
fn line(v: &Vault, target: Target) -> String {
    match target {
        Target::Note(id) => match v.note(id) {
            Some(n) => {
                let mut line = format!("note:{id} {} · {}", v.note_path(n), links::note(id));
                if let Some(text) = &n.text {
                    let empties = text.empties();
                    if !empties.is_empty() {
                        line.push_str(&format!(
                            " · empty: {}",
                            super::view::empty_labels(&empties)
                        ));
                    }
                }
                line
            }
            None => format!("note:{id} (gone)"),
        },
        Target::Folder(id) => match v.folder(id) {
            Some(f) => format!("folder:{id} {}/ · {}", v.folder_path(f), links::folder(id)),
            None => format!("folder:{id} (gone)"),
        },
        Target::Project(id) => match v.project(id) {
            Some(p) => format!("project:{id} {} · {}", p.name, links::project(id)),
            None => format!("project:{id} (gone)"),
        },
        Target::Todo(id) => v
            .todo(id)
            .map_or(format!("todo:{id} (gone)"), |t| v.todo_line(t)),
        Target::Payment(id) => v
            .payment(id)
            .map_or(format!("payment:{id} (gone)"), |p| v.payment_line(p)),
    }
}

/// `note:12 Skyline/Servers/Nimbus server` from the vault before the write.
fn label(v: &Vault, target: Target) -> String {
    match target {
        Target::Note(id) => v.note(id).map_or(target.to_string(), |n| {
            format!("{target} {}", v.note_path(n))
        }),
        Target::Folder(id) => v.folder(id).map_or(target.to_string(), |f| {
            format!("{target} {}/", v.folder_path(f))
        }),
        Target::Project(id) => v
            .project(id)
            .map_or(target.to_string(), |p| format!("{target} {}", p.name)),
        Target::Todo(id) => v
            .todo(id)
            .map_or(target.to_string(), |t| format!("{target} {}", t.row.title)),
        Target::Payment(id) => v
            .payment(id)
            .map_or(target.to_string(), |p| format!("{target} {}", p.name)),
    }
}

fn same(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// Names taken in this write so far: (project, folder, lowercase name).
type Taken = HashSet<(i64, Option<i64>, String)>;

/// Refuses a name a note or folder already has in that place.
fn unique_here(
    v: &Vault,
    taken: &Taken,
    project: i64,
    folder: Option<i64>,
    name: &str,
    except: Option<Target>,
) -> ToolResult<()> {
    let clash = v
        .subfolders(project, folder)
        .into_iter()
        .find(|f| same(&f.name, name) && except != Some(Target::Folder(f.id)))
        .map(|f| Target::Folder(f.id))
        .or_else(|| {
            v.notes_in(project, folder)
                .into_iter()
                .find(|n| same(&n.title, name) && except != Some(Target::Note(n.id)))
                .map(|n| Target::Note(n.id))
        });
    let place = v.place(project, folder);
    if let Some(clash) = clash {
        return Err(Fail::conflict(format!(
            "{place} already has \"{name}\" ({clash}). Names are unique within a folder: update \
{clash} instead, or pick another name."
        )));
    }
    if taken.contains(&(project, folder, name.trim().to_lowercase())) {
        return Err(Fail::conflict(format!(
            "\"{name}\" comes twice in {place}. Names are unique within a folder."
        )));
    }
    Ok(())
}

fn unique_project(v: &Vault, name: &str, except: Option<i64>) -> ToolResult<()> {
    match v
        .projects
        .iter()
        .find(|p| same(&p.name, name) && Some(p.id) != except)
    {
        Some(p) => Err(Fail::conflict(format!(
            "There is a project \"{}\" already (project:{}). Use it, or pick another name.",
            p.name, p.id
        ))),
        None => Ok(()),
    }
}

fn name(value: &str, what: &str) -> ToolResult<String> {
    if value.contains('/') && what != "Title" {
        return Err(Fail::invalid(format!(
            "{what} can't contain \"/\": paths use it."
        )));
    }
    Ok(required_name(value, what)?)
}

fn tags(args: &Value, key: &str) -> Vec<String> {
    items::normalize_tags(&list(args, key))
}

/// Stores `text` for `owner` (just created or existing), handles moving secrets.
/// Stores `text` for `owner` (just created or existing), handles moving secrets. A secret the
/// text held that it no longer names (and that didn't move to another text) is refused unless
/// the call passed `drop_secrets`: a rewrite must never lose one by accident.
fn write_text(cx: &mut Cx, owner: Owner, text: &str) -> ToolResult<Vec<String>> {
    let before = stored_ids(cx.conn, owner)?;
    let composed = compose(cx.conn, cx.v, owner, text)?;
    let lines = texts::store(cx.conn, cx.v, &mut cx.rec, owner, composed, cx.now)?;
    if cx.drop_secrets {
        return Ok(lines);
    }
    let after = stored_ids(cx.conn, owner)?;
    let mut dropped = Vec::new();
    for id in before.into_iter().filter(|id| !after.contains(id)) {
        if crate::db::secrets::owner_of(cx.conn, id)?.is_none() {
            dropped.push(id);
        }
    }
    if dropped.is_empty() {
        return Ok(lines);
    }
    let text = match owner {
        Owner::Item(id) => cx.v.note(id).and_then(|n| n.text.as_ref()),
        Owner::Project(id) => cx.v.project(id).map(|p| &p.overview),
        Owner::Todo(id) => cx.v.todo(id).map(|t| &t.description),
    };
    let named: Vec<String> = dropped
        .iter()
        .map(|id| {
            let handle = format!("[s{id}]");
            let empty = text.is_some_and(|t| {
                t.handles
                    .iter()
                    .zip(&t.empty)
                    .any(|(h, e)| *h == handle && *e)
            });
            let label = text
                .map(|t| t.shown())
                .and_then(|shown| {
                    let key = if empty {
                        format!("[s{id}: empty]")
                    } else {
                        handle.clone()
                    };
                    shown
                        .lines()
                        .find(|line| line.contains(&key))
                        .and_then(|line| line.split_once(':'))
                        .map(|(label, _)| {
                            label
                                .trim()
                                .trim_start_matches(['-', '*', '#', ' '])
                                .to_string()
                        })
                })
                .filter(|label| !label.is_empty() && !label.starts_with('['));
            match (label, empty) {
                (Some(label), true) => format!("{handle} ({label}, empty)"),
                (Some(label), false) => format!("{handle} ({label})"),
                (None, true) => format!("{handle} (empty)"),
                (None, false) => handle,
            }
        })
        .collect();
    Err(Fail::invalid(format!(
        "Nothing changed: this would delete {}. Keep their handles in the text (an empty one \
as [s42: empty]), move them to another note, or pass drop_secrets: true to delete them \
(undoable).",
        named.join(", ")
    )))
}

/// The ids of the secrets `owner`'s text names now; none for a text not stored yet.
fn stored_ids(conn: &Connection, owner: Owner) -> ToolResult<Vec<i64>> {
    match crate::db::secrets::load_full(conn, owner) {
        Ok((_, spans)) => Ok(spans
            .map(|s| s.ids().into_iter().flatten().collect())
            .unwrap_or_default()),
        Err(AppError::NotFound) => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

// create

fn create(cx: &mut Cx, args: &Value) -> ToolResult<Done> {
    let entries = args
        .get("entries")
        .and_then(Value::as_array)
        .filter(|e| !e.is_empty())
        .ok_or_else(|| {
            Fail::invalid("entries is required: a list like [{\"note\": \"Title\"}].")
        })?;
    let mut made = Vec::new();
    let mut notes = Vec::new();
    let mut taken = Taken::new();
    let mut projects_made = HashSet::new();
    let place = match text(args, "at") {
        None => {
            for entry in entries {
                project_entry(
                    cx,
                    entry,
                    &mut made,
                    &mut notes,
                    &mut taken,
                    &mut projects_made,
                )?;
            }
            "the vault".to_string()
        }
        Some(at) => {
            let (project, folder) = match container(cx.v, at) {
                Ok(found) => found,
                Err(fail) if fail.kind == "not_found" && flag(args, "make_path") => {
                    make_path(cx, at, &mut made, &mut taken)?
                }
                Err(fail) if fail.kind == "not_found" => {
                    return Err(Fail::not_found(format!(
                        "{} Pass make_path: true to create what's missing.",
                        fail.message
                    )));
                }
                Err(fail) => return Err(fail),
            };
            // Folders made for the path aren't in the vault as it was: name the path as given.
            let place = if made.is_empty() {
                cx.v.place(project, folder)
            } else {
                segments(at).join("/")
            };
            for entry in entries {
                entry_in(
                    cx, project, folder, entry, &mut made, &mut notes, &mut taken,
                )?;
            }
            place
        }
    };
    let count = |kind: fn(&Target) -> bool| made.iter().filter(|t| kind(t)).count();
    let counted = [
        (count(|t| matches!(t, Target::Project(_))), "project"),
        (count(|t| matches!(t, Target::Folder(_))), "folder"),
        (count(|t| matches!(t, Target::Note(_))), "note"),
    ]
    .iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, noun)| format!("{n} {noun}{}", if *n == 1 { "" } else { "s" }))
    .collect::<Vec<_>>()
    .join(", ");
    Ok(Done {
        summary: format!("created {counted} in {place}"),
        show: Show::Lines(made),
        notes,
    })
}

/// Creates whatever is missing on `at`: the project, then folders.
fn make_path(
    cx: &mut Cx,
    at: &str,
    made: &mut Vec<Target>,
    taken: &mut Taken,
) -> ToolResult<(i64, Option<i64>)> {
    let (project, mut folder, rest) = match walk(cx.v, at) {
        Ok(found) => (found.project, found.folder, found.rest),
        Err(fail) if fail.kind == "not_found" => {
            let parts = segments(at);
            let first = &parts[0];
            let id = new_project(cx, first, made)?;
            (id, None, parts[1..].to_vec())
        }
        Err(fail) => return Err(fail),
    };
    for segment in rest {
        let fresh = made.contains(&Target::Project(project))
            || folder.is_some_and(|f| made.contains(&Target::Folder(f)));
        if !fresh {
            unique_here(cx.v, taken, project, folder, &segment, None)?;
        }
        folder = Some(new_folder(cx, project, folder, &segment, made, taken)?);
    }
    Ok((project, folder))
}

fn new_project(cx: &mut Cx, raw: &str, made: &mut Vec<Target>) -> ToolResult<i64> {
    let title = name(raw, "Project name")?;
    unique_project(cx.v, &title, None)?;
    let id = projects::insert(cx.conn, &title, "", cx.now)?;
    cx.rec.created(Kind::Project, id);
    made.push(Target::Project(id));
    Ok(id)
}

fn new_folder(
    cx: &mut Cx,
    project: i64,
    parent: Option<i64>,
    raw: &str,
    made: &mut Vec<Target>,
    taken: &mut Taken,
) -> ToolResult<i64> {
    let title = name(raw, "Folder name")?;
    let id = folders::insert(cx.conn, project, parent, &title, cx.now)?;
    cx.rec.created(Kind::Folder, id);
    taken.insert((project, parent, title.to_lowercase()));
    made.push(Target::Folder(id));
    Ok(id)
}

fn project_entry(
    cx: &mut Cx,
    entry: &Value,
    made: &mut Vec<Target>,
    notes: &mut Vec<String>,
    taken: &mut Taken,
    seen: &mut HashSet<String>,
) -> ToolResult<()> {
    let Some(raw) = entry.get("project").and_then(Value::as_str) else {
        return Err(Fail::invalid(
            "Without at, every entry is a project: {\"project\": \"Name\", \"overview\"?, \"entries\"?}. To add notes or folders, give at.",
        ));
    };
    if !seen.insert(raw.trim().to_lowercase()) {
        return Err(Fail::conflict(format!("\"{raw}\" comes twice.")));
    }
    let id = new_project(cx, raw, made)?;
    if let Some(overview) = text(entry, "overview") {
        notes.extend(write_text(cx, Owner::Project(id), overview)?);
    }
    for child in entry
        .get("entries")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        entry_in(cx, id, None, child, made, notes, taken)?;
    }
    Ok(())
}

fn entry_in(
    cx: &mut Cx,
    project: i64,
    folder: Option<i64>,
    entry: &Value,
    made: &mut Vec<Target>,
    notes: &mut Vec<String>,
    taken: &mut Taken,
) -> ToolResult<()> {
    if let Some(raw) = entry.get("note").and_then(Value::as_str) {
        let title = name(raw, "Title")?;
        unique_here(cx.v, taken, project, folder, &title, None)?;
        let body = Body::Plain(String::new());
        let tags = tags(entry, "tags");
        let id = items::insert(
            cx.conn,
            &ItemRecord {
                project_id: project,
                folder_id: folder,
                title: &title,
                body: &body,
                tags: &tags,
            },
            cx.now,
        )?;
        cx.rec.created(Kind::Item, id);
        taken.insert((project, folder, title.to_lowercase()));
        made.push(Target::Note(id));
        if let Some(text) = entry.get("text").and_then(Value::as_str) {
            notes.extend(write_text(cx, Owner::Item(id), text)?);
        }
        return Ok(());
    }
    if let Some(raw) = entry.get("folder").and_then(Value::as_str) {
        unique_here(cx.v, taken, project, folder, raw, None)?;
        let id = new_folder(cx, project, folder, raw, made, taken)?;
        for child in entry
            .get("entries")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            entry_in(cx, project, Some(id), child, made, notes, taken)?;
        }
        return Ok(());
    }
    if entry.get("project").is_some() {
        return Err(Fail::invalid(
            "A project can't go inside a project or folder. Create projects without at.",
        ));
    }
    Err(Fail::invalid(format!(
        "Each entry is {{\"note\": title, \"text\"?, \"tags\"?}} or {{\"folder\": name, \"entries\"?}}; got {entry}."
    )))
}

// todos and payments

fn project_arg(v: &Vault, args: &Value, key: &str) -> ToolResult<Option<i64>> {
    match text(args, key) {
        None => Ok(None),
        Some(asked) if same(asked, "none") && resolve(v, asked).is_err() => Ok(None),
        Some(asked) => match resolve(v, asked)? {
            Target::Project(id) => Ok(Some(id)),
            other => Err(Fail::invalid(format!("{other} is not a project."))),
        },
    }
}

fn note_arg(v: &Vault, raw: &str) -> ToolResult<i64> {
    match resolve(v, raw)? {
        Target::Note(id) => Ok(id),
        other => Err(Fail::invalid(format!("{other} is not a note."))),
    }
}

fn date_arg(args: &Value, key: &str) -> ToolResult<Option<Option<String>>> {
    match args.get(key) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::String(s)) if s.trim().is_empty() => Ok(Some(None)),
        Some(Value::String(s)) => Ok(Some(Some(valid_date(s.trim())?.to_string()))),
        Some(_) => Err(Fail::invalid(format!("{key} must be YYYY-MM-DD or null."))),
    }
}

fn add_todo(cx: &mut Cx, args: &Value) -> ToolResult<Done> {
    let title = name(required(args, "title")?, "Title")?;
    let project = project_arg(cx.v, args, "project")?;
    let due = date_arg(args, "due")?.flatten();
    let note = text(args, "note").map(|n| note_arg(cx.v, n)).transpose()?;
    let id = todos::insert(
        cx.conn,
        &TodoRecord {
            project_id: project,
            item_id: note,
            title: &title,
            description: "",
            secrets: None,
            due_date: due.as_deref(),
        },
        cx.now,
    )?;
    cx.rec.created(Kind::Todo, id);
    let mut notes = Vec::new();
    if let Some(description) = args.get("text").and_then(Value::as_str) {
        notes = write_text(cx, Owner::Todo(id), description)?;
    }
    Ok(Done {
        summary: format!("added todo:{id} {title}"),
        show: Show::Block(Target::Todo(id)),
        notes,
    })
}

fn amount(args: &Value, key: &str) -> ToolResult<Option<i64>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let n = v
                .as_f64()
                .or_else(|| {
                    v.as_str()
                        .and_then(|s| s.trim().replace(',', ".").parse().ok())
                })
                .ok_or_else(|| Fail::invalid(format!("{key} must be a number like 24.9.")))?;
            if !(0.0..1e12).contains(&n) {
                return Err(Fail::invalid(format!("{key} must be zero or more.")));
            }
            Ok(Some((n * 100.0).round() as i64))
        }
    }
}

fn currency(raw: &str) -> ToolResult<String> {
    let code = raw.trim().to_uppercase();
    if code.len() == 3 && code.chars().all(|c| c.is_ascii_uppercase()) {
        Ok(code)
    } else {
        Err(Fail::invalid(
            "currency must be a 3-letter code like EUR, USD or TRY.",
        ))
    }
}

fn cycle(raw: &str) -> ToolResult<String> {
    let cycle = raw.trim().to_lowercase();
    if ["monthly", "yearly", "once"].contains(&cycle.as_str()) {
        Ok(cycle)
    } else {
        Err(Fail::invalid("cycle must be monthly, yearly or once."))
    }
}

fn add_payment(cx: &mut Cx, args: &Value) -> ToolResult<Done> {
    let title = name(required(args, "name")?, "Name")?;
    let amount = amount(args, "amount")?.ok_or_else(|| Fail::invalid("amount is required."))?;
    let currency = currency(required(args, "currency")?)?;
    let cycle = cycle(required(args, "cycle")?)?;
    let start = date_arg(args, "start")?
        .flatten()
        .ok_or_else(|| Fail::invalid("start is required, as YYYY-MM-DD."))?;
    let project = project_arg(cx.v, args, "project")?;
    let id = payments::insert(
        cx.conn,
        &PaymentRecord {
            project_id: project,
            name: &title,
            currency: &currency,
            cycle: &cycle,
            start_date: &start,
            cancel_date: None,
        },
        amount,
        cx.now,
    )?;
    cx.rec.created(Kind::Payment, id);
    Ok(Done {
        summary: format!("added payment:{id} {title}"),
        show: Show::Block(Target::Payment(id)),
        notes: Vec::new(),
    })
}

// update

const FIELDS: [&str; 14] = [
    "name",
    "text",
    "tags",
    "add_tags",
    "remove_tags",
    "done",
    "due",
    "note",
    "amount",
    "amount_from",
    "currency",
    "cycle",
    "start",
    "cancel",
];

fn allowed(target: Target, secure: bool) -> &'static [&'static str] {
    match target {
        Target::Project(_) => &["name", "text"],
        Target::Folder(_) => &["name"],
        Target::Note(_) if secure => &["name", "tags", "add_tags", "remove_tags"],
        Target::Note(_) => &["name", "text", "tags", "add_tags", "remove_tags"],
        Target::Todo(_) => &["name", "text", "done", "due", "note"],
        Target::Payment(_) => &[
            "name",
            "amount",
            "amount_from",
            "currency",
            "cycle",
            "start",
            "cancel",
        ],
    }
}

fn update(cx: &mut Cx, args: &Value) -> ToolResult<Done> {
    let target = resolve(cx.v, required(args, "target")?)?;
    let secure =
        matches!(target, Target::Note(id) if cx.v.note(id).is_some_and(|n| n.text.is_none()));
    let given: Vec<&str> = FIELDS
        .iter()
        .copied()
        .filter(|f| args.get(*f).is_some())
        .collect();
    let allowed = allowed(target, secure);
    if given.is_empty() {
        return Err(Fail::invalid(format!(
            "Nothing to change. {target} takes: {}.",
            allowed.join(", ")
        )));
    }
    if let Some(bad) = given.iter().find(|f| !allowed.contains(f)) {
        let why = if secure && *bad == "text" {
            " A secure note's text is one secret: it can't be read or written here."
        } else {
            ""
        };
        return Err(Fail::invalid(format!(
            "{target} doesn't take {bad}; it takes: {}.{why}",
            allowed.join(", ")
        )));
    }
    let before = label(cx.v, target);
    let mut notes = Vec::new();
    let now = cx.now;
    match target {
        Target::Project(id) => {
            if let Some(raw) = text(args, "name") {
                let title = name(raw, "Project name")?;
                unique_project(cx.v, &title, Some(id))?;
                cx.rec.touch(cx.conn, Kind::Project, id)?;
                projects::rename(cx.conn, id, &title, now)?;
            }
            if let Some(overview) = args.get("text").and_then(Value::as_str) {
                notes = write_text(cx, Owner::Project(id), overview)?;
            }
        }
        Target::Folder(id) => {
            let folder =
                cx.v.folder(id)
                    .ok_or_else(|| Fail::not_found("No such folder."))?;
            let title = name(required(args, "name")?, "Folder name")?;
            unique_here(
                cx.v,
                &Taken::new(),
                folder.project_id,
                folder.parent_id,
                &title,
                Some(target),
            )?;
            cx.rec.touch(cx.conn, Kind::Folder, id)?;
            folders::rename(cx.conn, id, &title)?;
        }
        Target::Note(id) => {
            let note =
                cx.v.note(id)
                    .ok_or_else(|| Fail::not_found("No such note."))?;
            if let Some(raw) = text(args, "name") {
                let title = name(raw, "Title")?;
                unique_here(
                    cx.v,
                    &Taken::new(),
                    note.project_id,
                    note.folder_id,
                    &title,
                    Some(target),
                )?;
                cx.rec.touch(cx.conn, Kind::Item, id)?;
                items::rename(cx.conn, id, &title, now)?;
            }
            if ["tags", "add_tags", "remove_tags"]
                .iter()
                .any(|k| args.get(*k).is_some())
            {
                let mut list = if args.get("tags").is_some() {
                    tags(args, "tags")
                } else {
                    note.tags.clone()
                };
                list.extend(tags(args, "add_tags"));
                let remove = tags(args, "remove_tags");
                list.retain(|t| !remove.iter().any(|r| same(r, t)));
                let list = items::normalize_tags(&list);
                cx.rec.touch(cx.conn, Kind::Item, id)?;
                items::set_tags(cx.conn, id, &list, now)?;
            }
            if let Some(body) = args.get("text").and_then(Value::as_str) {
                notes = write_text(cx, Owner::Item(id), body)?;
            }
        }
        Target::Todo(id) => {
            let todo =
                cx.v.todo(id)
                    .ok_or_else(|| Fail::not_found("No such todo."))?;
            let row = &todo.row;
            let title = match text(args, "name") {
                Some(raw) => name(raw, "Title")?,
                None => row.title.clone(),
            };
            let due = match date_arg(args, "due")? {
                Some(due) => due,
                None => row.due_date.clone(),
            };
            let note = match args.get("note") {
                None => row.item_id,
                Some(Value::Null) => None,
                Some(Value::String(s)) if s.trim().is_empty() || same(s, "none") => None,
                Some(Value::String(s)) => Some(note_arg(cx.v, s)?),
                Some(_) => return Err(Fail::invalid("note must be a note or null.")),
            };
            cx.rec.touch(cx.conn, Kind::Todo, id)?;
            todos::set_fields(
                cx.conn,
                id,
                &title,
                row.project_id,
                due.as_deref(),
                note,
                now,
            )?;
            if let Some(done) = args.get("done") {
                let done = done
                    .as_bool()
                    .ok_or_else(|| Fail::invalid("done must be true or false."))?;
                todos::set_done(cx.conn, id, done, now)?;
            }
            if let Some(description) = args.get("text").and_then(Value::as_str) {
                notes = write_text(cx, Owner::Todo(id), description)?;
            }
        }
        Target::Payment(id) => {
            let p =
                cx.v.payment(id)
                    .ok_or_else(|| Fail::not_found("No such payment."))?;
            let title = match text(args, "name") {
                Some(raw) => name(raw, "Name")?,
                None => p.name.clone(),
            };
            let currency = match text(args, "currency") {
                Some(raw) => currency(raw)?,
                None => p.currency.clone(),
            };
            let cycle = match text(args, "cycle") {
                Some(raw) => cycle(raw)?,
                None => p.cycle.clone(),
            };
            let start = date_arg(args, "start")?
                .map(|d| d.ok_or_else(|| Fail::invalid("start can't be empty.")))
                .transpose()?
                .unwrap_or_else(|| p.start_date.clone());
            let cancel = match date_arg(args, "cancel")? {
                Some(cancel) => cancel,
                None => p.cancel_date.clone(),
            };
            let price = match amount(args, "amount")? {
                Some(amount) => {
                    let from = date_arg(args, "amount_from")?
                        .flatten()
                        .unwrap_or_else(|| cx.v.today.clone());
                    Some((from.max(start.clone()), amount))
                }
                None if args.get("amount_from").is_some() => {
                    return Err(Fail::invalid("amount_from goes with amount."));
                }
                None => None,
            };
            cx.rec.touch(cx.conn, Kind::Payment, id)?;
            payments::update(
                cx.conn,
                id,
                &PaymentRecord {
                    project_id: p.project_id,
                    name: &title,
                    currency: &currency,
                    cycle: &cycle,
                    start_date: &start,
                    cancel_date: cancel.as_deref(),
                },
                price
                    .as_ref()
                    .map(|(from, amount)| (from.as_str(), *amount)),
                now,
            )?;
        }
    }
    Ok(Done {
        summary: update_summary(cx, target, &before, &given)?,
        show: Show::Block(target),
        notes,
    })
}

/// `renamed note:12 Skyline/Old name → Skyline/New name`, then any other fields:
/// `updated note:12 Skyline/Servers/Nimbus (text, tags)`.
fn update_summary(cx: &Cx, target: Target, before: &str, given: &[&str]) -> ToolResult<String> {
    let others: Vec<&str> = given.iter().copied().filter(|f| *f != "name").collect();
    if !given.contains(&"name") {
        return Ok(format!("updated {before} ({})", others.join(", ")));
    }
    let after = label(&Vault::load(cx.conn, &cx.v.today)?, target);
    let new = after.strip_prefix(&format!("{target} ")).unwrap_or(&after);
    let mut summary = format!("renamed {before} → {new}");
    if !others.is_empty() {
        summary.push_str(&format!(" ({})", others.join(", ")));
    }
    Ok(summary)
}

// edit_text

fn edit_text(cx: &mut Cx, args: &Value) -> ToolResult<Done> {
    let target = resolve(cx.v, required(args, "target")?)?;
    let (owner, current) = match target {
        Target::Note(id) => {
            let note =
                cx.v.note(id)
                    .ok_or_else(|| Fail::not_found("No such note."))?;
            let text = note.text.as_ref().ok_or_else(|| {
                Fail::invalid(format!(
                    "{target} is a secure note: its text is one secret and can't be edited here."
                ))
            })?;
            (Owner::Item(id), text.shown())
        }
        Target::Project(id) => (
            Owner::Project(id),
            cx.v.project(id)
                .map(|p| p.overview.shown())
                .unwrap_or_default(),
        ),
        Target::Todo(id) => (
            Owner::Todo(id),
            cx.v.todo(id)
                .map(|t| t.description.shown())
                .unwrap_or_default(),
        ),
        other => {
            return Err(Fail::invalid(format!(
                "{other} has no text. edit_text works on notes, project overviews and todos."
            )));
        }
    };
    let edits = args
        .get("edits")
        .and_then(Value::as_array)
        .filter(|e| !e.is_empty())
        .ok_or_else(|| Fail::invalid("edits is required: [{\"old\": …, \"new\": …}]."))?;
    let mut text = current.clone();
    for (n, edit) in edits.iter().enumerate() {
        let old = edit.get("old").and_then(Value::as_str).unwrap_or("");
        let new = edit
            .get("new")
            .and_then(Value::as_str)
            .ok_or_else(|| Fail::invalid(format!("Edit {} has no new.", n + 1)))?;
        if old.is_empty() {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(new);
            continue;
        }
        let count = text.matches(old).count();
        match count {
            0 => {
                return Err(Fail::not_found(format!(
                    "Edit {}: old isn't in {target}{}. Copy it exactly from get's output, handles \
and backticks included. Nothing was changed.",
                    n + 1,
                    closest_line(&text, old)
                )));
            }
            1 => text = text.replacen(old, new, 1),
            _ if flag(edit, "all") => text = text.replace(old, new),
            _ => {
                let lines: Vec<String> = text
                    .lines()
                    .enumerate()
                    .filter(|(_, l)| l.contains(old.lines().next().unwrap_or(old)))
                    .map(|(i, _)| (i + 1).to_string())
                    .collect();
                return Err(Fail::invalid(format!(
                    "Edit {}: old occurs {count} times in {target} (lines {}). Add neighbouring \
text to make it unique, or set all: true. Nothing was changed.",
                    n + 1,
                    lines.join(", ")
                )));
            }
        }
    }
    if text == current {
        return Ok(Done {
            summary: format!("edited {}", label(cx.v, target)),
            show: Show::Text("Nothing changed.".into()),
            notes: Vec::new(),
        });
    }
    let notes = write_text(cx, owner, &text)?;
    // As stored: a new `!!` shows with the handle it got.
    let after = Vault::load(cx.conn, &cx.v.today)?;
    let stored = match owner {
        Owner::Item(id) => after
            .note(id)
            .and_then(|n| n.text.as_ref())
            .map(|t| t.shown()),
        Owner::Project(id) => after.project(id).map(|p| p.overview.shown()),
        Owner::Todo(id) => after.todo(id).map(|t| t.description.shown()),
    };
    let changed = changed_lines(&current, stored.as_deref().unwrap_or(&text));
    Ok(Done {
        summary: format!("edited {}", label(cx.v, target)),
        show: Show::Text(changed),
        notes,
    })
}

/// ` (closest: line 3 "Host: `203.0.113.5`")` when one line shares the old text's first line.
fn closest_line(text: &str, old: &str) -> String {
    let first = old.lines().next().unwrap_or(old).trim();
    let key: String = match first.split_once(':') {
        Some((label, _)) => format!("{label}:"),
        None => first.chars().take(12).collect(),
    };
    if key.len() < 3 {
        return String::new();
    }
    text.lines()
        .enumerate()
        .find(|(_, l)| l.contains(&key))
        .map(|(i, l)| format!(" (closest: line {} \"{}\")", i + 1, l.trim()))
        .unwrap_or_default()
}

/// The changed region of `after` with two lines around it, numbered.
fn changed_lines(before: &str, after: &str) -> String {
    let a: Vec<&str> = before.lines().collect();
    let b: Vec<&str> = after.lines().collect();
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take_while(|(x, y)| x == y)
        .count()
        .min(a.len().min(b.len()) - head);
    let from = head.saturating_sub(2);
    let to = (b.len() - tail + 2).min(b.len());
    if from >= to {
        return "(the text is now empty)".to_string();
    }
    let width = to.to_string().len();
    b[from..to]
        .iter()
        .enumerate()
        .map(|(i, l)| format!("{:>width$} | {l}", from + i + 1))
        .collect::<Vec<_>>()
        .join("\n")
}

// move

fn move_(cx: &mut Cx, args: &Value) -> ToolResult<Done> {
    let targets = list(args, "targets");
    if targets.is_empty() {
        return Err(Fail::invalid("targets is required."));
    }
    let to = required(args, "to")?;
    let mut moved = Vec::new();
    let mut taken = Taken::new();
    let mut place = String::new();
    for raw in &targets {
        let target = resolve(cx.v, raw)?;
        match target {
            Target::Note(id) => {
                let note =
                    cx.v.note(id)
                        .ok_or_else(|| Fail::not_found("No such note."))?;
                let (project, folder) = container(cx.v, to)?;
                unique_here(cx.v, &taken, project, folder, &note.title, Some(target))?;
                taken.insert((project, folder, note.title.to_lowercase()));
                cx.rec.touch(cx.conn, Kind::Item, id)?;
                items::move_to(cx.conn, id, project, folder, cx.now)?;
                place = cx.v.place(project, folder);
            }
            Target::Folder(id) => {
                let f =
                    cx.v.folder(id)
                        .ok_or_else(|| Fail::not_found("No such folder."))?;
                let (project, parent) = container(cx.v, to)?;
                if project == f.project_id && cx.v.within(parent, id) {
                    return Err(Fail::invalid(format!(
                        "{target} can't move into itself or a folder inside it."
                    )));
                }
                unique_here(cx.v, &taken, project, parent, &f.name, Some(target))?;
                taken.insert((project, parent, f.name.to_lowercase()));
                cx.rec.touch_folder_tree(cx.conn, id)?;
                folders::move_to(cx.conn, id, project, parent)?;
                place = cx.v.place(project, parent);
            }
            Target::Todo(id) => {
                let todo =
                    cx.v.todo(id)
                        .ok_or_else(|| Fail::not_found("No such todo."))?;
                let project = project_arg(cx.v, &json!({ "project": to }), "project")?;
                let row = &todo.row;
                cx.rec.touch(cx.conn, Kind::Todo, id)?;
                todos::set_fields(
                    cx.conn,
                    id,
                    &row.title,
                    project,
                    row.due_date.as_deref(),
                    row.item_id,
                    cx.now,
                )?;
                place = project
                    .and_then(|p| cx.v.project(p))
                    .map_or("no project".into(), |p| p.name.clone());
            }
            Target::Payment(id) => {
                let p =
                    cx.v.payment(id)
                        .ok_or_else(|| Fail::not_found("No such payment."))?;
                let project = project_arg(cx.v, &json!({ "project": to }), "project")?;
                cx.rec.touch(cx.conn, Kind::Payment, id)?;
                payments::update(
                    cx.conn,
                    id,
                    &PaymentRecord {
                        project_id: project,
                        name: &p.name,
                        currency: &p.currency,
                        cycle: &p.cycle,
                        start_date: &p.start_date,
                        cancel_date: p.cancel_date.as_deref(),
                    },
                    None,
                    cx.now,
                )?;
                place = project
                    .and_then(|p| cx.v.project(p))
                    .map_or("no project".into(), |p| p.name.clone());
            }
            Target::Project(_) => {
                return Err(Fail::invalid(format!(
                    "{target} is a project and can't move. Rename it with update, or move its \
folders and notes."
                )));
            }
        }
        moved.push(target);
    }
    let what: Vec<String> = moved.iter().map(|t| label(cx.v, *t)).collect();
    Ok(Done {
        summary: format!("moved {} to {place}", what.join(", ")),
        show: Show::Lines(moved),
        notes: Vec::new(),
    })
}

// delete

fn delete(cx: &mut Cx, args: &Value) -> ToolResult<Done> {
    let targets = list(args, "targets");
    if targets.is_empty() {
        return Err(Fail::invalid("targets is required."));
    }
    let mut gone = Vec::new();
    let mut held = Vec::new();
    let resolved: Vec<Target> = targets
        .iter()
        .map(|t| resolve(cx.v, t))
        .collect::<ToolResult<_>>()?;
    for target in resolved {
        gone.push(label(cx.v, target));
        held.push(format!(
            "- {} · {}",
            label(cx.v, target),
            contents(cx.v, target)
        ));
        // Something inside a project or folder deleted in this same call went with it.
        let inside = |cx: &Cx, kind: Kind, id: i64| {
            cx.rec.knows(kind, id)
                && changes::snapshot(cx.conn, kind, id)
                    .ok()
                    .flatten()
                    .is_none()
        };
        match target {
            Target::Project(id) => {
                cx.rec.touch_project_tree(cx.conn, id)?;
                projects::delete(cx.conn, id)?;
            }
            Target::Folder(id) if !inside(cx, Kind::Folder, id) => {
                cx.rec.touch_folder_tree(cx.conn, id)?;
                folders::delete(cx.conn, id)?;
            }
            Target::Note(id) if !inside(cx, Kind::Item, id) => {
                cx.rec.touch_item_tree(cx.conn, id)?;
                items::delete(cx.conn, id)?;
            }
            Target::Todo(id) if !inside(cx, Kind::Todo, id) => {
                cx.rec.touch_text(cx.conn, Kind::Todo, id)?;
                todos::delete(cx.conn, id)?;
            }
            Target::Payment(id) if !inside(cx, Kind::Payment, id) => {
                cx.rec.touch(cx.conn, Kind::Payment, id)?;
                payments::delete(cx.conn, id)?;
            }
            _ => {}
        }
    }
    Ok(Done {
        summary: format!("deleted {}", gone.join(", ")),
        show: Show::Text(format!(
            "In Coffer's Trash for 30 days, with what it held:\n{}\nUndo this change to bring it \
back.",
            held.join("\n")
        )),
        notes: Vec::new(),
    })
}

fn plural(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

/// What a deleted thing held, so a mistaken delete shows: a note's fields with their secrets,
/// a folder's or project's contents.
fn contents(v: &Vault, target: Target) -> String {
    let inside = |project: i64, folder: Option<i64>| {
        let notes: Vec<&super::view::Note> = v
            .notes
            .iter()
            .filter(|n| n.project_id == project && folder.is_none_or(|f| v.within(n.folder_id, f)))
            .collect();
        let folders = v
            .folders
            .iter()
            .filter(|f| {
                f.project_id == project
                    && folder.is_none_or(|top| f.id != top && v.within(Some(f.id), top))
            })
            .count();
        let secrets: usize = notes
            .iter()
            .map(|n| n.text.as_ref().map_or(1, |t| t.handles.len()))
            .sum();
        let titles: Vec<&str> = notes.iter().take(8).map(|n| n.title.as_str()).collect();
        let mut text = format!(
            "{}, {}, {} inside",
            plural(notes.len(), "note"),
            plural(folders, "folder"),
            plural(secrets, "secret")
        );
        if !titles.is_empty() {
            text.push_str(&format!(
                ": {}{}",
                titles.join(", "),
                if notes.len() > titles.len() {
                    ", …"
                } else {
                    ""
                }
            ));
        }
        text
    };
    match target {
        Target::Note(id) => match v.note(id) {
            None => String::new(),
            Some(n) => match &n.text {
                None => format!("secure text [n{id}]"),
                Some(text) => {
                    let shown = text.shown();
                    let fields: Vec<String> = shown
                        .lines()
                        .filter_map(|line| {
                            let (label, value) = line.split_once(':')?;
                            let label = label.trim().trim_start_matches(['-', '*', '#', ' ']);
                            if label.is_empty() || label.len() > 40 || label.contains('`') {
                                return None;
                            }
                            let handles: Vec<String> = text
                                .handles
                                .iter()
                                .zip(&text.empty)
                                .filter_map(|(h, &empty)| {
                                    let empty_form = format!("{}: empty]", h.trim_end_matches(']'));
                                    if empty && value.contains(&empty_form) {
                                        Some(format!("{h} (empty)"))
                                    } else if !empty && value.contains(h.as_str()) {
                                        Some(h.clone())
                                    } else {
                                        None
                                    }
                                })
                                .collect();
                            Some(match (handles.is_empty(), value.contains("`!!`")) {
                                (false, _) => format!("{label} {}", handles.join(" ")),
                                (true, true) => format!("{label} (empty)"),
                                (true, false) => label.to_string(),
                            })
                        })
                        .collect();
                    if !fields.is_empty() {
                        format!("held {}", fields.join(", "))
                    } else if shown.trim().is_empty() {
                        "empty".to_string()
                    } else {
                        format!("{} lines of text", shown.lines().count())
                    }
                }
            },
        },
        Target::Folder(id) => match v.folder(id) {
            Some(f) => inside(f.project_id, Some(id)),
            None => String::new(),
        },
        Target::Project(id) => {
            let todos = v
                .todos
                .iter()
                .filter(|t| t.row.project_id == Some(id))
                .count();
            let payments = v
                .payments
                .iter()
                .filter(|p| p.project_id == Some(id))
                .count();
            format!(
                "{}, {}, {}",
                inside(id, None),
                plural(todos, "todo"),
                plural(payments, "payment")
            )
        }
        Target::Todo(id) => v.todo(id).map_or(String::new(), |t| {
            let handles = &t.description.handles;
            if handles.is_empty() {
                "no secrets".to_string()
            } else {
                format!("secrets {}", handles.join(" "))
            }
        }),
        Target::Payment(id) => v.payment(id).map_or(String::new(), |p| v.payment_line(p)),
    }
}

// undo

pub fn change_id(raw: &str) -> ToolResult<i64> {
    raw.trim()
        .trim_start_matches(['c', 'C'])
        .parse()
        .map_err(|_| Fail::invalid("change must be a change id like c42."))
}

fn undo(conn: &Connection, client: &str, today: &str, args: &Value, now: i64) -> ToolResult {
    let id = change_id(required(args, "change")?)?;
    let logged = changes::get(conn, id).map_err(|e| match e {
        AppError::NotFound => Fail::not_found(format!(
            "There is no change c{id} (changes are kept 30 days). See changes."
        )),
        other => other.into(),
    })?;
    let undone =
        changes::undo(conn, id, flag(args, "force"), client, now).map_err(|e| match e {
            AppError::Invalid(message) if message.starts_with("Nothing undone") => {
                Fail::conflict(message)
            }
            other => other.into(),
        })?;
    let v = Vault::load(conn, today)?;
    let mut out = format!("change c{undone} · undid c{id}: {}", logged.summary);
    let mut shown = HashSet::new();
    for row in changes::rows(conn, undone)? {
        let target = match row.kind {
            Kind::Project => Target::Project(row.id),
            Kind::Folder => Target::Folder(row.id),
            Kind::Item => Target::Note(row.id),
            Kind::Todo => Target::Todo(row.id),
            Kind::Payment => Target::Payment(row.id),
            Kind::Secret => continue,
        };
        if shown.insert(target) {
            match (&row.after, &row.before) {
                (None, Some(before)) => {
                    let name = before["title"].as_str().or(before["name"].as_str());
                    out.push_str(&format!("\n- {target} {} (removed)", name.unwrap_or("")));
                }
                _ => out.push_str(&format!("\n- {}", line(&v, target))),
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        db::vault,
        mcp::{
            log,
            read::tests::{SECRETS, vault as sample},
        },
    };

    const TODAY: &str = "2026-12-12";

    fn write(conn: &Connection, name: &str, args: Value) -> ToolResult {
        let out = run(conn, "test", TODAY, name, &args);
        let text = match &out {
            Ok(text) => text.clone(),
            Err(fail) => fail.message.clone(),
        };
        for secret in SECRETS.iter().chain(&["s3cret-key"]) {
            assert!(!text.contains(secret), "leaked {secret}: {text}");
        }
        out
    }

    fn get(conn: &Connection, target: &str) -> String {
        let v = Vault::load(conn, TODAY).unwrap();
        super::super::read::block(&v, resolve(&v, target).unwrap(), false).unwrap()
    }

    /// Everything stored, sealed bytes included, for comparing before and after an undo.
    fn state(conn: &Connection) -> String {
        let rows = vault::dump(conn).unwrap();
        let mut out = String::new();
        for p in &rows.projects {
            out.push_str(&format!(
                "p{} {} {:?} {:?} {:?} {}\n",
                p.id, p.name, p.readme, p.readme_secrets, p.pin_order, p.updated_at
            ));
        }
        for f in &rows.folders {
            out.push_str(&format!(
                "f{} {} {} {:?} {}\n",
                f.id, f.project_id, f.name, f.parent_id, f.created_at
            ));
        }
        for i in &rows.items {
            let body = match &i.body {
                Body::Inline { template, secrets } => format!("{template:?} {secrets:?}"),
                Body::Plain(t) => format!("{t:?}"),
                Body::Secure(s) => format!("{s:?}"),
            };
            out.push_str(&format!(
                "i{} {} {:?} {} {:?} {body} {}\n",
                i.id, i.project_id, i.folder_id, i.title, i.tags, i.updated_at
            ));
        }
        for t in &rows.todos {
            out.push_str(&format!(
                "t{} {:?} {:?} {} {:?} {:?} {:?} {} {}\n",
                t.id,
                t.project_id,
                t.item_id,
                t.title,
                t.description,
                t.secrets,
                t.due_date,
                t.done,
                t.updated_at
            ));
        }
        for p in &rows.payments {
            out.push_str(&format!(
                "$${} {:?} {} {} {} {} {:?} {:?} {}\n",
                p.id,
                p.project_id,
                p.name,
                p.currency,
                p.cycle,
                p.start_date,
                p.cancel_date,
                p.prices,
                p.updated_at
            ));
        }
        let mut stmt = conn
            .prepare("SELECT id, owner_kind, owner_id, hex(nonce), hex(ciphertext) FROM secrets ORDER BY id")
            .unwrap();
        let secrets: Vec<String> = stmt
            .query_map([], |r| {
                Ok(format!(
                    "s{} {} {} {} {}",
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?
                ))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        out.push_str(&secrets.join("\n"));
        out
    }

    /// The change id a write returned.
    fn change(out: &str) -> String {
        out.split_whitespace().nth(1).unwrap().to_string()
    }

    /// Runs a write, checks it changed something, undoes it and checks every byte is back;
    /// then undoes the undo and checks the write's result is back too.
    fn round_trip(conn: &Connection, name: &str, args: Value) -> String {
        let before = state(conn);
        let out = write(conn, name, args).unwrap();
        let after = state(conn);
        assert_ne!(before, after, "{name} changed nothing: {out}");
        let undo = write(conn, "undo", json!({ "change": change(&out) })).unwrap();
        assert_eq!(state(conn), before, "undo of {name}: {undo}");
        let redo = write(conn, "undo", json!({ "change": change(&undo) })).unwrap();
        assert_eq!(state(conn), after, "redo of {name}: {redo}");
        out
    }

    #[test]
    fn create_builds_a_tree_and_undo_takes_it_away() {
        let conn = sample();
        let out = round_trip(
            &conn,
            "create",
            json!({
                "at": "Shop/Infra/Hosting",
                "make_path": true,
                "entries": [
                    { "note": "Hetzner", "text": "Host: `10.0.0.5`\nPassword: `!!`", "tags": ["env/prod"] },
                    { "folder": "DNS", "entries": [{ "note": "Cloudflare" }] },
                ],
            }),
        );
        assert!(
            out.contains("created 1 project, 3 folders, 2 notes in Shop/Infra/Hosting"),
            "{out}"
        );
        let path = write(
            &conn,
            "create",
            json!({ "at": "Skyline/New", "make_path": true, "entries": [{ "note": "X" }] }),
        )
        .unwrap();
        assert!(
            path.contains("created 1 folder, 1 note in Skyline/New"),
            "{path}"
        );
        let undo = write(&conn, "undo", json!({ "change": change(&path) })).unwrap();
        assert!(undo.contains(" X (removed)"), "{undo}");
        assert!(
            out.contains("Shop/Infra/Hosting/Hetzner · coffer://note/5 · empty: Password"),
            "{out}"
        );
        let projects = round_trip(
            &conn,
            "create",
            json!({ "entries": [{ "project": "Blog", "overview": "Static site", "entries": [{ "note": "Netlify" }] }] }),
        );
        assert!(
            projects.contains("created 1 project, 1 note in the vault"),
            "{projects}"
        );
    }

    #[test]
    fn create_refuses_duplicates_values_and_missing_paths() {
        let conn = sample();
        let before = state(&conn);
        let dup = write(
            &conn,
            "create",
            json!({ "at": "Skyline/Servers", "entries": [{ "note": "nimbus SERVER" }] }),
        );
        assert_eq!(dup.as_ref().unwrap_err().kind, "conflict");
        let folder_clash = write(
            &conn,
            "create",
            json!({ "at": "Skyline", "entries": [{ "note": "Servers" }] }),
        );
        assert_eq!(folder_clash.unwrap_err().kind, "conflict");
        let twice = write(
            &conn,
            "create",
            json!({ "at": "Skyline", "entries": [{ "note": "A" }, { "folder": "a" }] }),
        );
        assert_eq!(twice.unwrap_err().kind, "conflict");
        let value = write(
            &conn,
            "create",
            json!({ "at": "Skyline", "entries": [{ "note": "A", "text": "Token: `!sk_live_1!`" }] }),
        );
        assert_eq!(value.unwrap_err().kind, "value_refused");
        let plain = write(
            &conn,
            "create",
            json!({ "at": "Skyline", "entries": [{ "note": "A", "text": "Password: hunter22" }] }),
        );
        assert_eq!(plain.unwrap_err().kind, "value_refused");
        let missing = write(
            &conn,
            "create",
            json!({ "at": "Skyline/Nope", "entries": [{ "note": "A" }] }),
        );
        assert!(missing.unwrap_err().message.contains("make_path: true"));
        assert_eq!(state(&conn), before);
        // Words after a secret's label are fine.
        let words = write(
            &conn,
            "create",
            json!({ "at": "Skyline", "entries": [{ "note": "Policy", "text": "Password rotation: monthly" }] }),
        );
        assert!(words.is_ok(), "{words:?}");
    }

    #[test]
    fn update_and_edit_text_keep_reorder_and_drop_secrets() {
        let conn = sample();
        let edited = round_trip(
            &conn,
            "edit_text",
            json!({ "target": "Skyline/Servers/Nimbus server", "edits": [
                { "old": "Host: `203.0.113.5`", "new": "Host: `203.0.113.6`" },
                { "old": "", "new": "Port: `2222`" },
            ] }),
        );
        assert!(edited.contains("1 | Host: `203.0.113.6`"), "{edited}");
        assert!(edited.contains("6 | Port: `2222`"), "{edited}");
        let twice = write(
            &conn,
            "edit_text",
            json!({ "target": "note:1", "edits": [{ "old": "`", "new": "'" }] }),
        );
        assert!(twice.unwrap_err().message.contains("occurs"));
        let missing = write(
            &conn,
            "edit_text",
            json!({ "target": "note:1", "edits": [{ "old": "Host: 185", "new": "x" }] }),
        );
        assert!(missing.unwrap_err().message.contains("closest: line 1"));
        round_trip(
            &conn,
            "edit_text",
            json!({ "target": "Skyline", "edits": [{ "old": "Production", "new": "Live" }] }),
        );
        round_trip(
            &conn,
            "edit_text",
            json!({ "target": "todo:1", "edits": [{ "old": "PIN", "new": "Card PIN" }] }),
        );
        let out = round_trip(
            &conn,
            "update",
            json!({ "target": "note:1", "name": "Nimbus VPS", "add_tags": ["hosting"], "remove_tags": ["ssh"],
                    "text": "Key: [s3]\nPassword: [s2]\nPanel: `!!`" }),
        );
        assert!(out.contains("note:1 · Skyline/Servers/Nimbus VPS"), "{out}");
        assert!(out.contains("tags: env/prod, hosting"), "{out}");
        assert!(
            out.ends_with("Key: [s3]\nPassword: [s2]\nPanel: [s4: empty]"),
            "{out}"
        );

        // Leaving handles out is refused, naming them, and changes nothing.
        let before = state(&conn);
        let refused = write(
            &conn,
            "update",
            json!({ "target": "note:1", "text": "Password: [s2]" }),
        )
        .unwrap_err();
        assert_eq!(
            refused.message,
            "Nothing changed: this would delete [s3] (Key), [s4] (Panel, empty). Keep their \
handles in the text (an empty one as [s42: empty]), move them to another note, or pass \
drop_secrets: true to delete them (undoable)."
        );
        let edit = write(
            &conn,
            "edit_text",
            json!({ "target": "note:1", "edits": [{ "old": "Key: [s3]\n", "new": "" }] }),
        )
        .unwrap_err();
        assert!(edit.message.contains("[s3] (Key)"), "{}", edit.message);
        assert_eq!(state(&conn), before);
        let dropped = round_trip(
            &conn,
            "update",
            json!({ "target": "note:1", "text": "Password: [s2]", "drop_secrets": true }),
        );
        assert!(
            dropped.contains("secrets: [s2] ·") || dropped.contains("secrets: [s2]\n"),
            "{dropped}"
        );
    }

    #[test]
    fn secrets_move_between_texts_to_split_and_merge() {
        let conn = sample();
        // Split: the key moves to a new note and leaves its old line.
        let split = round_trip(
            &conn,
            "create",
            json!({ "at": "Skyline/Servers", "entries": [{ "note": "Nimbus SSH", "text": "SSH key: [s3]" }] }),
        );
        assert!(
            split.contains("moved [s3] here from note:1 Skyline/Servers/Nimbus server"),
            "{split}"
        );
        // Its line held nothing else, so it went too; the result says so.
        assert!(split.contains("there:\n  - Key: [s3]"), "{split}");
        assert!(
            get(&conn, "note:1").ends_with("Password: [s2]\nPanel password: [s4: empty]"),
            "{}",
            get(&conn, "note:1")
        );
        // A line with more than the label keeps it.
        let keep = write(
            &conn,
            "update",
            json!({ "target": "note:5", "text": "SSH key: [s3] (rotated 2026)" }),
        )
        .unwrap();
        let merged = write(
            &conn,
            "edit_text",
            json!({ "target": "note:4", "edits": [{ "old": "", "new": "[s3]" }] }),
        )
        .unwrap();
        assert!(
            merged
                .contains("there:\n  - SSH key: [s3] (rotated 2026)\n  + SSH key:  (rotated 2026)"),
            "{keep}\n{merged}"
        );
        write(&conn, "undo", json!({ "change": change(&merged) })).unwrap();
        assert!(get(&conn, "note:5").ends_with("SSH key: [s3] (rotated 2026)"));

        // Merge back, and from the overview too; then the empty note goes to the Trash.
        round_trip(
            &conn,
            "edit_text",
            json!({ "target": "note:1", "edits": [{ "old": "", "new": "Key: [s3] admin: [s1]" }] }),
        );
        // The same handle twice keeps a copy.
        let copy = round_trip(
            &conn,
            "update",
            json!({ "target": "todo:1", "text": "PIN [s5] again [s5]" }),
        );
        assert!(copy.contains("PIN [s5] again [s"), "{copy}");
        assert!(!copy.contains("again [s5]"), "{copy}");
        let gone = write(
            &conn,
            "update",
            json!({ "target": "note:1", "text": "[s99]" }),
        );
        assert_eq!(gone.unwrap_err().kind, "not_found");
        let whole = write(
            &conn,
            "update",
            json!({ "target": "note:1", "text": "[n3]" }),
        );
        assert_eq!(whole.unwrap_err().kind, "invalid");
    }

    #[test]
    fn move_and_delete_round_trip_and_the_trash_lists_deletes() {
        let conn = sample();
        round_trip(
            &conn,
            "move",
            json!({ "targets": ["note:2", "Skyline/Deploy key"], "to": "Demo" }),
        );
        round_trip(
            &conn,
            "move",
            json!({ "targets": ["folder:1"], "to": "Demo" }),
        );
        round_trip(
            &conn,
            "move",
            json!({ "targets": ["todo:1", "payment:1"], "to": "Demo" }),
        );
        let into_itself = write(
            &conn,
            "move",
            json!({ "targets": ["folder:1"], "to": "folder:2" }),
        );
        assert!(into_itself.unwrap_err().message.contains("into itself"));
        let project = write(
            &conn,
            "move",
            json!({ "targets": ["project:1"], "to": "Demo" }),
        );
        let sample_fresh = sample();
        let conn = sample_fresh;
        assert_eq!(project.unwrap_err().kind, "invalid");

        let note = round_trip(&conn, "delete", json!({ "targets": ["note:1"] }));
        assert!(
            note.contains("- note:1 Skyline/Servers/Nimbus server · held Host, User, Password [s2], Key [s3], Panel password [s4] (empty)"),
            "{note}"
        );
        round_trip(
            &conn,
            "delete",
            json!({ "targets": ["folder:1", "note:2"] }),
        );
        let out = round_trip(&conn, "delete", json!({ "targets": ["Skyline", "todo:1"] }));
        assert!(out.contains("In Coffer's Trash for 30 days"), "{out}");
        assert!(
            out.contains("- project:1 Skyline · 1 note, 0 folders, 1 secret inside: Deploy key"),
            "{out}"
        );
        assert!(
            out.contains("- todo:1 Renew SSL on Nimbus · secrets [s5]"),
            "{out}"
        );
        write(&conn, "delete", json!({ "targets": ["Demo"] })).unwrap();
        let v = Vault::load(&conn, TODAY).unwrap();
        let trash = log::run(&conn, &v, &json!({ "trash": true })).unwrap();
        assert!(
            trash.contains("deleted project:2 Demo · in Trash"),
            "{trash}"
        );
        // Each delete was undone and then redone, so all four are in the Trash.
        assert_eq!(trash.lines().count(), 4, "{trash}");
        let by_id = log::run(&conn, &v, &json!({ "target": "project:2" })).unwrap();
        assert!(by_id.starts_with("c"), "{by_id}");
    }

    #[test]
    fn todos_payments_and_projects_update() {
        let conn = sample();
        round_trip(
            &conn,
            "update",
            json!({ "target": "todo:1", "done": true, "due": null, "note": null, "name": "SSL" }),
        );
        round_trip(
            &conn,
            "update",
            json!({ "target": "payment:1", "amount": 29.9, "amount_from": "2027-01-01", "cancel": "2027-06-01" }),
        );
        round_trip(
            &conn,
            "update",
            json!({ "target": "Skyline", "name": "Skyline Prod" }),
        );
        round_trip(
            &conn,
            "update",
            json!({ "target": "folder:2", "name": "Archive" }),
        );
        let todo = round_trip(
            &conn,
            "add_todo",
            json!({ "title": "Rotate keys", "project": "project:1", "due": "2027-02-01", "note": "note:1", "text": "Old key: [s3]" }),
        );
        assert!(todo.contains("moved [s3] here from note:1"), "{todo}");
        let payment = round_trip(
            &conn,
            "add_payment",
            json!({ "name": "Domain", "amount": "12,5", "currency": "usd", "cycle": "yearly", "start": "2027-03-01" }),
        );
        assert!(
            payment.contains("payment:2 Domain · no project · 12.50 USD yearly since 2027-03-01"),
            "{payment}"
        );
        let clash = write(
            &conn,
            "update",
            json!({ "target": "project:1", "name": "demo" }),
        );
        assert_eq!(clash.unwrap_err().kind, "conflict");
        let wrong = write(
            &conn,
            "update",
            json!({ "target": "folder:1", "done": true }),
        );
        assert!(wrong.unwrap_err().message.contains("takes: name"));
        let secure = write(&conn, "update", json!({ "target": "note:3", "text": "x" }));
        assert!(secure.unwrap_err().message.contains("secure note"));
        round_trip(
            &conn,
            "update",
            json!({ "target": "note:3", "tags": ["keys"], "name": "Deploy keys" }),
        );
    }

    #[test]
    fn an_empty_secret_gets_a_handle_and_keeps_it_when_filled() {
        use crate::{
            commands::sealing::{previous_spans, reseal_inline_with},
            db::{items, secrets::Owner},
        };
        let conn = sample();
        let out = round_trip(
            &conn,
            "create",
            json!({ "at": "Skyline", "entries": [{ "note": "Mail", "text": "User: `ops`\nPassword: `!!`" }] }),
        );
        let handle = out
            .split("empty: Password [")
            .nth(1)
            .and_then(|rest| rest.split(']').next())
            .unwrap_or_else(|| panic!("{out}"))
            .to_string();
        assert!(get(&conn, "Skyline/Mail").ends_with(&format!("Password: [{handle}: empty]")));
        let listed =
            crate::mcp::read::tests::call(&conn, "overview", json!({ "empty": true })).unwrap();
        assert!(
            listed.contains(&format!(
                "Skyline/Mail · Password · [{handle}] coffer://secret/{handle}"
            )),
            "{listed}"
        );

        // Kept through an edit, and a new `!!` gets its own.
        let edited = write(
            &conn,
            "edit_text",
            json!({ "target": "Skyline/Mail", "edits": [{ "old": "", "new": "PIN: `!!`" }] }),
        )
        .unwrap();
        assert!(
            edited.contains(&format!("Password: [{handle}: empty]")),
            "{edited}"
        );
        assert!(edited.contains("PIN: [s"), "{edited}");

        // The owner fills it in Coffer: same handle, now a secret.
        let id = match resolve(&Vault::load(&conn, TODAY).unwrap(), "Skyline/Mail").unwrap() {
            Target::Note(id) => id,
            other => panic!("{other}"),
        };
        let key = zeroize::Zeroizing::new(vec![3; 32]);
        let previous = previous_spans(&conn, Owner::Item(id)).unwrap();
        let (template, secrets) = reseal_inline_with(
            &key,
            "User: `ops`\nPassword: `!s3cret-key!`\nPIN: `!!`",
            previous.as_ref(),
        )
        .unwrap()
        .unwrap();
        let note = items::get(&conn, id).unwrap().summary;
        items::update(
            &conn,
            id,
            &ItemRecord {
                project_id: note.project_id,
                folder_id: note.folder_id,
                title: &note.title,
                body: &Body::Inline { template, secrets },
                tags: &[],
            },
            99,
        )
        .unwrap();
        let filled = get(&conn, "Skyline/Mail");
        assert!(
            filled.contains(&format!("Password: [{handle}]\n")),
            "{filled}"
        );

        // Undoing the edit now would overwrite the fill: refused unless forced.
        let refused = write(&conn, "undo", json!({ "change": change(&edited) })).unwrap_err();
        assert_eq!(refused.kind, "conflict");
    }

    #[test]
    fn undo_stops_at_later_changes_unless_forced() {
        let conn = sample();
        let first = write(
            &conn,
            "update",
            json!({ "target": "note:1", "name": "One" }),
        )
        .unwrap();
        assert!(
            first.starts_with(
                "change c1 · renamed note:1 Skyline/Servers/Nimbus server → Skyline/Servers/One\n"
            ),
            "{first}"
        );
        write(
            &conn,
            "update",
            json!({ "target": "note:1", "name": "Two" }),
        )
        .unwrap();
        let refused = write(&conn, "undo", json!({ "change": change(&first) })).unwrap_err();
        assert_eq!(refused.kind, "conflict");
        assert!(
            refused
                .message
                .contains("by c2 (renamed note:1 Skyline/Servers/One → Skyline/Servers/Two)"),
            "{}",
            refused.message
        );
        write(
            &conn,
            "undo",
            json!({ "change": change(&first), "force": true }),
        )
        .unwrap();
        assert!(get(&conn, "note:1").contains("Skyline/Servers/Nimbus server"));
        let again = write(&conn, "undo", json!({ "change": change(&first) })).unwrap_err();
        assert!(again.message.contains("already undone"));
        assert_eq!(
            write(&conn, "undo", json!({ "change": "c99" }))
                .unwrap_err()
                .kind,
            "not_found"
        );
    }

    #[test]
    fn a_legacy_text_keeps_its_secrets_until_the_upgrade() {
        use crate::{
            commands::sealing::{seal_with, upgrade},
            db::secrets::{self, Owner, Spans},
        };
        let conn = sample();
        let key = zeroize::Zeroizing::new(vec![3; 32]);
        let list = seal_with(&key, "[\"old-a\",\"old-b\"]").unwrap();
        secrets::store(
            &conn,
            Owner::Project(2),
            "a `!0!` b `!1!`",
            Some(&Spans::Legacy(list)),
            1,
        )
        .unwrap();
        let shown = get(&conn, "Demo");
        assert!(shown.contains("a [p2.0] b [p2.1]"), "{shown}");
        round_trip(
            &conn,
            "update",
            json!({ "target": "Demo", "text": "b [p2.1] a [p2.0]" }),
        );
        let moved = write(
            &conn,
            "update",
            json!({ "target": "note:4", "text": "[p2.0]" }),
        );
        assert_eq!(moved.unwrap_err().kind, "not_upgraded");
        let mixed = write(
            &conn,
            "update",
            json!({ "target": "Demo", "text": "[p2.0] [s2]" }),
        );
        assert_eq!(mixed.unwrap_err().kind, "not_upgraded");

        upgrade(&conn, &key, 2).unwrap();
        // Old handles name the converted records now.
        let out = write(
            &conn,
            "update",
            json!({ "target": "note:4", "text": "was [p2.0]" }),
        )
        .unwrap();
        assert!(out.contains("moved [s"), "{out}");
    }
}
