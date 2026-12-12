//! Read tools of `coffer --mcp`: overview, search, get, todos, payments. They run on a read-only
//! connection and never see a secret value.

use serde_json::{Value, json};

use super::{
    Spec,
    fail::{Fail, ToolResult},
    target::{Target, container, holder, resolve},
    view::{Note, Vault},
};
use crate::db::payments::Payment;

/// Whole notes `search` returns by default and at most.
const SEARCH_WHOLE: usize = 5;
const SEARCH_WHOLE_MAX: usize = 20;
/// One-line matches after the whole notes.
const SEARCH_MORE: usize = 25;
/// Whole bodies in search are cut after about this many characters.
const SEARCH_CUT: usize = 4_000;

pub fn catalog() -> Vec<Spec> {
    let target = json!({ "type": "string", "description": "A project or folder: project:3, folder:7 or a path like Skyline/Servers." });
    let project =
        json!({ "type": "string", "description": "A project (name, project:3) or \"none\"." });
    vec![
        Spec {
            name: "overview",
            description: "Map of the vault: projects → folders → notes with ids, tags and secret counts, plus open todos and payments per project. No note text. Use it at the start of work to find the project that belongs to the repo you're in, or to see where something should go before you create it. To find content, use search instead. On a large vault, scope it with `in`. With empty: true it lists every empty secret the owner still has to fill, with where it is, its field, its handle and its link.\nExample: overview {\"in\": \"Skyline\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "in": target,
                    "depth": { "type": "integer", "description": "Folder levels to show; default all." },
                    "empty": { "type": "boolean", "description": "List the empty secrets instead." },
                },
            }),
        },
        Spec {
            name: "search",
            description: "Find anything by words: notes (title, path, tags, text), projects, folders, todos and payments. The best notes come back WHOLE, in get's format, so one call usually answers the question; further matches follow as one-line entries to open with get. Every word must match somewhere in an entry; title and path matches rank first, then the most recently updated. Also finds a pasted handle ([s41]) or coffer:// link.\nExample: search {\"query\": \"nimbus ssh\", \"in\": \"Skyline\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "in": target,
                    "limit": { "type": "integer", "description": "Whole notes to return: default 5, at most 20." },
                },
                "required": ["query"],
            }),
        },
        Spec {
            name: "get",
            description: "Read things in full: a note (text, tags, secrets, linked todos), a folder (subfolders and notes; with full: true every note's text), a project (overview, tree, open todos, payments), a todo or a payment. Use it when you know the id or path, e.g. from overview or search. Targets: note:12, folder:7, project:3, todo:4, payment:2, a coffer:// link, or a path like Skyline/Servers/Nimbus server.\nExample: get {\"targets\": [\"note:12\", \"Skyline/Servers\"]}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "targets": { "type": "array", "items": { "type": "string" } },
                    "full": { "type": "boolean", "description": "Folders and projects: every note's text too." },
                },
                "required": ["targets"],
            }),
        },
        Spec {
            name: "todos",
            description: "Todos sorted by due date, overdue first, with their project, due date and linked note. project \"none\" means todos without a project.\nExample: todos {\"project\": \"Skyline\", \"when\": \"overdue\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "project": project,
                    "when": { "type": "string", "enum": ["open", "overdue", "today", "upcoming", "done", "all"], "description": "Default open." },
                },
            }),
        },
        Spec {
            name: "payments",
            description: "Payments with amount, cycle, next due date and price history, and spend totals per currency (per month and per year, never converted). project \"none\" means personal payments.\nExample: payments {\"project\": \"Skyline\"}",
            parameters: json!({
                "type": "object",
                "properties": {
                    "project": project,
                    "cancelled": { "type": "boolean", "description": "Include cancelled and finished payments." },
                },
            }),
        },
    ]
}

pub fn run(v: &Vault, name: &str, args: &Value) -> ToolResult {
    match name {
        "overview" => overview(v, args),
        "search" => search(v, args),
        "get" => get(v, args),
        "todos" => todos(v, args),
        "payments" => payments(v, args),
        _ => Err(Fail::unknown_tool(format!("Unknown tool {name}."))),
    }
}

pub fn text<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub fn required<'a>(args: &'a Value, key: &str) -> ToolResult<&'a str> {
    text(args, key).ok_or_else(|| Fail::invalid(format!("{key} is required.")))
}

pub fn flag(args: &Value, key: &str) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// A list argument; a single string counts as a list of one.
pub fn list(args: &Value, key: &str) -> Vec<String> {
    match args.get(key) {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| match v {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .collect(),
        Some(Value::String(s)) => vec![s.clone()],
        _ => Vec::new(),
    }
}

fn number(args: &Value, key: &str) -> ToolResult<Option<usize>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .map(|n| Some(n as usize))
            .ok_or_else(|| Fail::invalid(format!("{key} must be a whole number."))),
    }
}

/// A project filter: `None` all, `Some(None)` without a project, `Some(Some(id))` one project.
fn project_filter(v: &Vault, args: &Value) -> ToolResult<Option<Option<i64>>> {
    let Some(asked) = text(args, "project") else {
        return Ok(None);
    };
    if ["none", "personal", "general"].contains(&asked.to_lowercase().as_str())
        && resolve(v, asked).is_err()
    {
        return Ok(Some(None));
    }
    match resolve(v, asked)? {
        Target::Project(id) => Ok(Some(Some(id))),
        other => Err(Fail::invalid(format!("{other} is not a project."))),
    }
}

fn overview(v: &Vault, args: &Value) -> ToolResult {
    if flag(args, "empty") {
        let list = v.empty_secrets();
        if list.is_empty() {
            return Ok("No empty secrets.".to_string());
        }
        let noun = if list.len() == 1 { "secret" } else { "secrets" };
        return Ok(format!(
            "{} empty {noun} for the owner to fill in Coffer:\n- {}",
            list.len(),
            list.join("\n- ")
        ));
    }
    let depth = number(args, "depth")?.filter(|d| *d > 0);
    if let Some(scope) = text(args, "in") {
        let (project, folder) = container(v, scope)?;
        let header = match folder {
            Some(f) => format!("folder:{f} {}/", v.place(project, folder)),
            None => project_line(v, project),
        };
        let tree = v.tree(project, folder, 1, depth);
        return Ok(format!("{header}\n{}", tree.trim_end())
            .trim_end()
            .to_string());
    }
    let open = v.todos.iter().filter(|t| !t.row.done).count();
    let mut out = format!(
        "{} projects · {} notes · {open} open todos · {} payments",
        v.projects.len(),
        v.notes.len(),
        v.payments.len()
    );
    if v.projects.is_empty() {
        out.push_str("\nThe vault is empty. Create a project with create.");
    }
    for p in &v.projects {
        out.push_str(&format!("\n{}", project_line(v, p.id)));
        let tree = v.tree(p.id, None, 1, depth);
        if !tree.is_empty() {
            out.push_str(&format!("\n{}", tree.trim_end()));
        }
    }
    let general = v.open_todos(None).len();
    let personal = v.payments.iter().filter(|p| p.project_id.is_none()).count();
    if general + personal > 0 {
        out.push_str(&format!(
            "\nwithout a project: {general} open todos · {personal} payments"
        ));
    }
    Ok(out)
}

/// `project:3 Skyline · 12 notes · todos 2 open (1 overdue) · payments 1`.
fn project_line(v: &Vault, id: i64) -> String {
    let Some(p) = v.project(id) else {
        return format!("project:{id}");
    };
    let notes = v.notes.iter().filter(|n| n.project_id == id).count();
    let mut line = format!("project:{id} {} · {notes} notes", p.name);
    let open = v.open_todos(Some(id));
    if !open.is_empty() {
        let overdue = open
            .iter()
            .filter(|t| {
                t.row
                    .due_date
                    .as_deref()
                    .is_some_and(|d| d < v.today.as_str())
            })
            .count();
        line.push_str(&format!(" · todos {} open", open.len()));
        if overdue > 0 {
            line.push_str(&format!(" ({overdue} overdue)"));
        }
    }
    let payments = v
        .payments
        .iter()
        .filter(|p| p.project_id == Some(id))
        .count();
    if payments > 0 {
        line.push_str(&format!(" · payments {payments}"));
    }
    let counts = p.overview.handles.len();
    if counts > 0 || !p.overview.empties().is_empty() {
        line.push_str(" · overview has secrets");
    }
    line
}

/// How well an entry matches: `None` unless every word is somewhere in it.
fn score(words: &[String], fields: &[(&str, u32)]) -> Option<u32> {
    let mut total = 0;
    for word in words {
        let best = fields
            .iter()
            .filter(|(text, _)| text.to_lowercase().contains(word.as_str()))
            .map(|(_, weight)| *weight)
            .max()?;
        total += best;
    }
    Some(total)
}

fn snippet(text: &str, words: &[String]) -> Option<String> {
    let line = text.lines().find(|line| {
        let lower = line.to_lowercase();
        words.iter().any(|w| lower.contains(w.as_str()))
    })?;
    let line = line.trim();
    Some(if line.chars().count() > 120 {
        format!("{}…", line.chars().take(120).collect::<String>())
    } else {
        line.to_string()
    })
}

fn search(v: &Vault, args: &Value) -> ToolResult {
    let query = required(args, "query")?;
    let limit = number(args, "limit")?
        .unwrap_or(SEARCH_WHOLE)
        .clamp(1, SEARCH_WHOLE_MAX);

    // A pasted handle or link names one place.
    let pasted = query.trim();
    let looks_like_handle = pasted.starts_with("coffer://")
        || (pasted.starts_with('[') && pasted.ends_with(']'))
        || pasted.starts_with("note:")
        || pasted.starts_with("{{s:");
    if looks_like_handle {
        let handle = pasted
            .strip_prefix("{{s:")
            .and_then(|rest| rest.split(':').next())
            .unwrap_or(pasted);
        let found = holder(v, handle)
            .map(Ok)
            .unwrap_or_else(|| resolve(v, handle));
        if let Ok(target) = found {
            return Ok(format!("{pasted} is in:\n\n{}", block(v, target, false)?));
        }
    }

    let scope = text(args, "in").map(|s| container(v, s)).transpose()?;
    let in_scope = |project: i64, folder: Option<i64>| match scope {
        None => true,
        Some((p, None)) => project == p,
        Some((p, Some(f))) => project == p && v.within(folder, f),
    };
    let words: Vec<String> = query
        .to_lowercase()
        .split_whitespace()
        .map(str::to_string)
        .collect();
    if words.is_empty() {
        return Err(Fail::invalid("query is empty."));
    }

    let mut notes: Vec<(u32, &Note, String)> = Vec::new();
    for n in v
        .notes
        .iter()
        .filter(|n| in_scope(n.project_id, n.folder_id))
    {
        let path = v.place(n.project_id, n.folder_id);
        let tags = n.tags.join(" ");
        let shown = n.text.as_ref().map(|t| t.shown()).unwrap_or_default();
        if let Some(s) = score(
            &words,
            &[(&n.title, 8), (&path, 4), (&tags, 3), (&shown, 1)],
        ) {
            notes.push((s, n, shown));
        }
    }
    notes.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.updated_at.cmp(&a.1.updated_at)));

    let mut more: Vec<String> = Vec::new();
    for p in &v.projects {
        if scope.is_none() && score(&words, &[(&p.name, 8), (&p.overview.shown(), 1)]).is_some() {
            more.push(project_line(v, p.id));
        }
    }
    for f in v
        .folders
        .iter()
        .filter(|f| in_scope(f.project_id, f.parent_id))
    {
        let path = v.folder_path(f);
        if score(&words, &[(&f.name, 8), (&path, 4)]).is_some() {
            more.push(format!("folder:{} {path}/", f.id));
        }
    }
    let mut todo_lines = Vec::new();
    for t in &v.todos {
        if scope.is_some_and(|(p, _)| t.row.project_id != Some(p)) {
            continue;
        }
        if score(&words, &[(&t.row.title, 8), (&t.description.shown(), 1)]).is_some() {
            todo_lines.push(v.todo_line(t));
        }
    }
    let mut payment_lines = Vec::new();
    for p in &v.payments {
        if scope.is_some_and(|(s, _)| p.project_id != Some(s)) {
            continue;
        }
        let project = p
            .project_id
            .and_then(|id| v.project(id))
            .map_or("", |p| p.name.as_str());
        if score(&words, &[(&p.name, 8), (project, 4)]).is_some() {
            payment_lines.push(v.payment_line(p));
        }
    }

    let total = notes.len() + more.len() + todo_lines.len() + payment_lines.len();
    if total == 0 {
        return Ok(format!(
            "Nothing matches \"{query}\". Every word must match; try fewer words, or overview."
        ));
    }
    let mut out = format!(
        "{} for \"{query}\"",
        counted(&[
            (notes.len(), "note"),
            (more.len(), "project or folder"),
            (todo_lines.len(), "todo"),
            (payment_lines.len(), "payment"),
        ])
    );
    let whole = notes.len().min(limit);
    for (_, n, _) in &notes[..whole] {
        out.push_str(&format!("\n\n{}", v.note_block(n, Some(SEARCH_CUT))));
    }
    for (_, n, shown) in &notes[whole..] {
        let mut line = v.note_line(n, true);
        if let Some(snippet) = snippet(shown, &words) {
            line.push_str(&format!(" · text: \"{snippet}\""));
        }
        more.push(line);
    }
    more.extend(todo_lines);
    more.extend(payment_lines);
    if !more.is_empty() {
        let left = more.len().saturating_sub(SEARCH_MORE);
        more.truncate(SEARCH_MORE);
        out.push_str(&format!("\n\nmore:\n- {}", more.join("\n- ")));
        if left > 0 {
            out.push_str(&format!(
                "\n({left} more; search more precisely or scope with in)"
            ));
        }
    }
    Ok(out)
}

/// `3 notes, 1 folder` from counts and nouns.
fn counted(parts: &[(usize, &str)]) -> String {
    parts
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, noun)| match (*n, *noun) {
            (1, noun) => format!("1 {noun}"),
            (n, "project or folder") => format!("{n} projects or folders"),
            (n, noun) => format!("{n} {noun}s"),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Anything in full, as `get` shows it.
pub fn block(v: &Vault, target: Target, full: bool) -> ToolResult {
    let gone = || Fail::not_found(format!("There is no {target}."));
    Ok(match target {
        Target::Note(id) => v.note_block(v.note(id).ok_or_else(gone)?, None),
        Target::Folder(id) => v.folder_block(v.folder(id).ok_or_else(gone)?, full),
        Target::Project(id) => v.project_block(v.project(id).ok_or_else(gone)?, full),
        Target::Todo(id) => v.todo_block(v.todo(id).ok_or_else(gone)?),
        Target::Payment(id) => v.payment_line(v.payment(id).ok_or_else(gone)?),
    })
}

fn get(v: &Vault, args: &Value) -> ToolResult {
    let targets = list(args, "targets");
    let targets = if targets.is_empty() {
        list(args, "target")
    } else {
        targets
    };
    if targets.is_empty() {
        return Err(Fail::invalid("targets is required, e.g. [\"note:12\"]."));
    }
    let full = flag(args, "full");
    let mut blocks = Vec::new();
    for t in &targets {
        // One missing target doesn't hide the others.
        match resolve(v, t).and_then(|target| block(v, target, full)) {
            Ok(text) => blocks.push(text),
            Err(e) if targets.len() > 1 => blocks.push(format!("{t}: {}", e.message)),
            Err(e) => return Err(e),
        }
    }
    Ok(blocks.join("\n\n"))
}

fn todos(v: &Vault, args: &Value) -> ToolResult {
    let filter = project_filter(v, args)?;
    let when = text(args, "when").unwrap_or("open").to_lowercase();
    let today = v.today.as_str();
    let keep = |t: &&super::view::Todo| {
        let due = t.row.due_date.as_deref();
        match when.as_str() {
            "all" => true,
            "done" => t.row.done,
            "overdue" => !t.row.done && due.is_some_and(|d| d < today),
            "today" => !t.row.done && due == Some(today),
            "upcoming" => !t.row.done && due.is_some_and(|d| d > today),
            "open" => !t.row.done,
            _ => false,
        }
    };
    if !["all", "done", "overdue", "today", "upcoming", "open"].contains(&when.as_str()) {
        return Err(Fail::invalid(
            "when must be open, overdue, today, upcoming, done or all.",
        ));
    }
    let mut list: Vec<_> = v
        .todos
        .iter()
        .filter(|t| filter.is_none_or(|p| t.row.project_id == p))
        .filter(keep)
        .collect();
    list.sort_by(|a, b| {
        (a.row.due_date.is_none(), &a.row.due_date, a.row.created_at).cmp(&(
            b.row.due_date.is_none(),
            &b.row.due_date,
            b.row.created_at,
        ))
    });
    let place = match filter {
        None => String::new(),
        Some(None) => " without a project".to_string(),
        Some(Some(id)) => format!(" in {}", v.project(id).map_or("", |p| p.name.as_str())),
    };
    if list.is_empty() {
        return Ok(format!("No {when} todos{place}."));
    }
    let lines: Vec<String> = list.iter().map(|t| v.todo_line(t)).collect();
    Ok(format!(
        "{} {when} todos{place}\n- {}",
        list.len(),
        lines.join("\n- ")
    ))
}

fn payments(v: &Vault, args: &Value) -> ToolResult {
    let filter = project_filter(v, args)?;
    let cancelled = flag(args, "cancelled");
    let today = v.today.as_str();
    let list: Vec<&Payment> = v
        .payments
        .iter()
        .filter(|p| filter.is_none_or(|id| p.project_id == id))
        .filter(|p| {
            cancelled
                || (p.cancel_date.as_deref().is_none_or(|c| c > today)
                    && (p.cycle != "once" || p.start_date.as_str() >= today))
        })
        .collect();
    if list.is_empty() {
        return Ok("No payments.".to_string());
    }
    let mut out: Vec<String> = list.iter().map(|p| v.payment_line(p)).collect();
    // Spend per project (personal last), then everything when there are several.
    let mut groups: Vec<Option<i64>> = Vec::new();
    for p in &list {
        if !groups.contains(&p.project_id) {
            groups.push(p.project_id);
        }
    }
    groups.sort_by_key(|id| {
        (
            id.is_none(),
            id.and_then(|id| v.project(id))
                .map(|p| p.name.to_lowercase()),
        )
    });
    for group in &groups {
        let label = group
            .and_then(|id| v.project(id))
            .map_or("personal".to_string(), |p| p.name.clone());
        out.push(v.spend_line(
            &label,
            list.iter().copied().filter(|p| p.project_id == *group),
        ));
    }
    if groups.len() > 1 {
        out.push(v.spend_line("all", list.iter().copied()));
    }
    Ok(out.join("\n"))
}

#[cfg(test)]
pub(crate) mod tests {
    use rusqlite::Connection;
    use zeroize::Zeroizing;

    use super::*;
    use crate::{
        commands::sealing::{seal_inline_with, seal_with},
        db::{
            folders,
            items::{self, Body, ItemRecord},
            open_in_memory,
            payments::{self, PaymentRecord},
            projects,
            todos::{self, TodoRecord},
        },
    };

    pub const SECRETS: [&str; 4] = ["hunter2", "AKIA-ROOT", "whole-secret", "4242"];

    /// Skyline (overview with a secret; Servers/Nimbus server with two secrets and an empty one,
    /// Servers/Old/Legacy box, a secure Deploy key), Demo (Notes), a todo and a payment.
    pub fn vault() -> Connection {
        let conn = open_in_memory();
        let key = Zeroizing::new(vec![3; 32]);
        let skyline = projects::insert(&conn, "Skyline", "", 0).unwrap();
        let (readme, spans) = seal_inline_with(&key, "Production Skyline. Admin: `!AKIA-ROOT!`")
            .unwrap()
            .unwrap();
        projects::update_readme(&conn, skyline, &readme, Some(&spans), 0).unwrap();
        let servers = folders::insert(&conn, skyline, None, "Servers", 0).unwrap();
        let old = folders::insert(&conn, skyline, Some(servers), "Old", 0).unwrap();
        let note = |project, folder, title: &str, body: &Body, tags: &[String]| {
            items::insert(
                &conn,
                &ItemRecord {
                    project_id: project,
                    folder_id: folder,
                    title,
                    body,
                    tags,
                },
                1_700_000_000_000,
            )
            .unwrap()
        };
        let (template, secrets) = seal_inline_with(
            &key,
            "Host: `203.0.113.5`\nUser: `root`\nPassword: `!hunter2!`\nKey: `!s3cret-key!`\nPanel password: `!!`",
        )
        .unwrap()
        .unwrap();
        let nimbus = note(
            skyline,
            Some(servers),
            "Nimbus server",
            &Body::Inline { template, secrets },
            &["env/prod".to_string(), "ssh".to_string()],
        );
        note(
            skyline,
            Some(old),
            "Legacy box",
            &Body::Plain("Retired in 2025.".into()),
            &[],
        );
        let secure = Body::Secure(seal_with(&key, "whole-secret").unwrap());
        note(skyline, None, "Deploy key", &secure, &[]);
        let demo = projects::insert(&conn, "Demo", "", 0).unwrap();
        note(
            demo,
            None,
            "Notes",
            &Body::Plain("ssh tips: use port 2222".into()),
            &[],
        );
        let (description, spans) = seal_inline_with(&key, "PIN `!4242!`").unwrap().unwrap();
        todos::insert(
            &conn,
            &TodoRecord {
                project_id: Some(skyline),
                item_id: Some(nimbus),
                title: "Renew SSL on Nimbus",
                description: &description,
                secrets: Some(&spans),
                due_date: Some("2026-12-01"),
            },
            0,
        )
        .unwrap();
        let payment = PaymentRecord {
            project_id: Some(skyline),
            name: "Nimbus VPS",
            currency: "EUR",
            cycle: "monthly",
            start_date: "2026-03-01",
            cancel_date: None,
        };
        payments::insert(&conn, &payment, 2490, 0).unwrap();
        conn
    }

    pub fn call(conn: &Connection, name: &str, args: Value) -> ToolResult {
        let v = Vault::load(conn, "2026-12-12").unwrap();
        let out = run(&v, name, &args);
        let text = match &out {
            Ok(text) => text.clone(),
            Err(fail) => fail.message.clone(),
        };
        for secret in SECRETS.iter().chain(&["s3cret-key"]) {
            assert!(!text.contains(secret), "leaked {secret}: {text}");
        }
        out
    }

    #[test]
    fn every_target_form_resolves() {
        let conn = vault();
        let v = Vault::load(&conn, "2026-12-12").unwrap();
        for (text, want) in [
            ("note:1", Target::Note(1)),
            ("Note: 1", Target::Note(1)),
            ("coffer://note/1", Target::Note(1)),
            ("coffer://folder/2", Target::Folder(2)),
            ("Skyline/Servers/Nimbus server", Target::Note(1)),
            (" skyline / servers / NIMBUS SERVER ", Target::Note(1)),
            ("Skyline/Servers/Old", Target::Folder(2)),
            ("Skyline", Target::Project(1)),
            ("todo:1", Target::Todo(1)),
            ("payment:1", Target::Payment(1)),
            ("[n3]", Target::Note(3)),
            ("coffer://secret/n3", Target::Note(3)),
        ] {
            assert_eq!(resolve(&v, text).unwrap(), want, "{text}");
        }
        let handle = &v.note(1).unwrap().text.as_ref().unwrap().handles[0];
        assert_eq!(resolve(&v, handle).unwrap(), Target::Note(1));
        assert_eq!(
            resolve(&v, &v.projects[1].overview.handles[0]).unwrap(),
            Target::Project(1)
        );

        let missing = resolve(&v, "Skyline/Servrs").unwrap_err();
        assert_eq!(missing.kind, "not_found");
        assert!(
            missing.message.contains("Servers/ (folder:1)"),
            "{}",
            missing.message
        );
        assert_eq!(resolve(&v, "Nope").unwrap_err().kind, "not_found");
        assert_eq!(resolve(&v, "note:99").unwrap_err().kind, "not_found");
    }

    #[test]
    fn an_ambiguous_path_names_the_candidates() {
        let conn = vault();
        let body = Body::Plain(String::new());
        let record = ItemRecord {
            project_id: 2,
            folder_id: None,
            title: "Notes",
            body: &body,
            tags: &[],
        };
        items::insert(&conn, &record, 0).unwrap();
        let v = Vault::load(&conn, "2026-12-12").unwrap();
        let fail = resolve(&v, "Demo/Notes").unwrap_err();
        assert_eq!(fail.kind, "ambiguous");
        assert!(fail.message.contains("note:4") && fail.message.contains("note:5"));
    }

    #[test]
    fn a_note_reads_as_it_is_written_back() {
        let conn = vault();
        let note = call(
            &conn,
            "get",
            json!({ "targets": ["Skyline/Servers/Nimbus server"] }),
        )
        .unwrap();
        let lines: Vec<&str> = note.lines().collect();
        assert_eq!(
            lines[0],
            "note:1 · Skyline/Servers/Nimbus server · coffer://note/1"
        );
        assert!(
            lines[1].starts_with("tags: env/prod, ssh · updated "),
            "{note}"
        );
        assert!(
            lines[1].ends_with("secrets: [s2] [s3] · empty: Panel password [s4]"),
            "{note}"
        );
        assert_eq!(
            lines[2],
            "secret links: coffer://secret/s2 coffer://secret/s3 coffer://secret/s4"
        );
        assert_eq!(
            lines[3],
            "todos: todo:1 Renew SSL on Nimbus (overdue since 2026-12-01)"
        );
        assert!(note.ends_with(
            "Host: `203.0.113.5`\nUser: `root`\nPassword: [s2]\nKey: [s3]\nPanel password: [s4: empty]"
        ));
        let secure = call(&conn, "get", json!({ "targets": ["note:3"] })).unwrap();
        assert!(secure.ends_with("secure: the whole text is secret [n3] coffer://secret/n3"));
    }

    #[test]
    fn search_returns_the_best_notes_whole() {
        let conn = vault();
        let found = call(&conn, "search", json!({ "query": "nimbus ssh" })).unwrap();
        assert!(found.starts_with("1 note for \"nimbus ssh\""), "{found}");
        assert!(found.contains("Password: [s2]"), "{found}");
        let ssh = call(&conn, "search", json!({ "query": "ssh", "limit": 1 })).unwrap();
        // Tagged and titled matches outrank text, and the rest follow as lines.
        let whole = ssh.find("note:1 · Skyline").unwrap();
        let line = ssh.find("- note:4 Demo/Notes").unwrap();
        assert!(whole < line, "{ssh}");
        assert!(ssh.contains("text: \"ssh tips: use port 2222\""), "{ssh}");
        let scoped = call(&conn, "search", json!({ "query": "ssh", "in": "Demo" })).unwrap();
        assert!(!scoped.contains("Nimbus"), "{scoped}");
        let none = call(&conn, "search", json!({ "query": "zebra" })).unwrap();
        assert!(none.starts_with("Nothing matches"));
        let pasted = call(&conn, "search", json!({ "query": "coffer://secret/s2" })).unwrap();
        assert!(
            pasted.contains("note:1 · Skyline/Servers/Nimbus server"),
            "{pasted}"
        );
    }

    #[test]
    fn overview_maps_the_vault_and_lists_empty_secrets() {
        let conn = vault();
        let map = call(&conn, "overview", json!({})).unwrap();
        assert!(
            map.starts_with("2 projects · 4 notes · 1 open todos · 1 payments"),
            "{map}"
        );
        assert!(
            map.contains("project:1 Skyline · 3 notes · todos 1 open (1 overdue) · payments 1")
        );
        assert!(map.contains("  folder:1 Servers/\n    folder:2 Old/\n      note:2 Legacy box"));
        assert!(map.contains("    note:1 Nimbus server · env/prod, ssh · 2 secrets, 1 empty"));
        assert!(map.contains("  note:3 Deploy key · secure"));
        let shallow = call(&conn, "overview", json!({ "in": "Skyline", "depth": 1 })).unwrap();
        assert!(
            shallow.contains("folder:1 Servers/\n    (2 notes inside)"),
            "{shallow}"
        );
        let empty = call(&conn, "overview", json!({ "empty": true })).unwrap();
        assert_eq!(
            empty,
            "1 empty secret for the owner to fill in Coffer:\n- note:1 Skyline/Servers/Nimbus server · Panel password · [s4] coffer://secret/s4"
        );
    }

    #[test]
    fn projects_todos_and_payments_read_in_full() {
        let conn = vault();
        let project = call(&conn, "get", json!({ "targets": ["Skyline"] })).unwrap();
        assert!(
            project.contains("overview:\nProduction Skyline. Admin: [s1]"),
            "{project}"
        );
        assert!(project.contains("spend Skyline: 24.90 EUR per month · 298.80 EUR per year"));
        let todos = call(
            &conn,
            "todos",
            json!({ "project": "Skyline", "when": "overdue" }),
        )
        .unwrap();
        assert!(
            todos.contains(
                "todo:1 Renew SSL on Nimbus · Skyline · overdue since 2026-12-01 · note:1"
            )
        );
        let todo = call(&conn, "get", json!({ "targets": ["todo:1"] })).unwrap();
        assert!(todo.ends_with("PIN [s5]"), "{todo}");
        let none = call(&conn, "todos", json!({ "project": "none" })).unwrap();
        assert_eq!(none, "No open todos without a project.");
        let payments = call(&conn, "payments", json!({})).unwrap();
        assert!(
            payments.starts_with(
                "payment:1 Nimbus VPS · Skyline · 24.90 EUR monthly since 2026-03-01 · next 2027-01-01"
            ),
            "{payments}"
        );
        let many = call(&conn, "get", json!({ "targets": ["note:1", "nope"] })).unwrap();
        assert!(
            many.ends_with(
                "nope: No project \"nope\". Projects: Demo (project:2), Skyline (project:1)."
            ),
            "{many}"
        );
    }
}
