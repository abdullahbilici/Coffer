//! The `changes` tool: what `coffer --mcp` wrote, newest first, and what is in the Trash.

use rusqlite::Connection;
use serde_json::{Value, json};

use super::{
    fail::ToolResult,
    read::{flag, text},
    target::{Target, resolve},
    view::Vault,
};
use crate::{
    assistant::tools::Spec,
    db::changes::{self, Kind},
    time::local_time,
};

pub fn spec() -> Spec {
    Spec {
        name: "changes",
        description: "Changes made through Coffer's MCP server by any Claude session, newest first, with their change ids, and what is in the Trash. Use it to check what was done, find a change to undo, or restore something deleted (undo its delete).\nExample: changes {\"target\": \"note:12\"}",
        parameters: json!({
            "type": "object",
            "properties": {
                "target": { "type": "string", "description": "Only changes that touched this." },
                "trash": { "type": "boolean", "description": "Only deletes still in the Trash." },
                "limit": { "type": "integer", "description": "Default 20." },
            },
        }),
    }
}

fn row_of(target: Target) -> (Kind, i64) {
    match target {
        Target::Project(id) => (Kind::Project, id),
        Target::Folder(id) => (Kind::Folder, id),
        Target::Note(id) => (Kind::Item, id),
        Target::Todo(id) => (Kind::Todo, id),
        Target::Payment(id) => (Kind::Payment, id),
    }
}

pub fn run(conn: &Connection, v: &Vault, args: &Value) -> ToolResult {
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(20)
        .clamp(1, 200) as usize;
    let trash = flag(args, "trash");
    // A deleted thing can't be resolved by path any more: give its id (`note:30`).
    let target = match text(args, "target") {
        Some(raw) => Some(match resolve(v, raw) {
            Ok(target) => row_of(target),
            Err(fail) => {
                let id = raw
                    .split_once(':')
                    .and_then(|(_, n)| n.trim().parse::<i64>().ok());
                let kind = match raw.split(':').next().unwrap_or("") {
                    "note" => Kind::Item,
                    "folder" => Kind::Folder,
                    "project" => Kind::Project,
                    "todo" => Kind::Todo,
                    "payment" => Kind::Payment,
                    _ => return Err(fail),
                };
                (kind, id.ok_or(fail)?)
            }
        }),
        None => None,
    };
    let mut lines = Vec::new();
    for change in changes::list(conn, 500)? {
        if trash && (change.tool != "delete" || change.undone_by.is_some()) {
            continue;
        }
        if let Some((kind, id)) = target {
            let rows = changes::rows(conn, change.id)?;
            if !rows.iter().any(|r| r.kind == kind && r.id == id) {
                continue;
            }
        }
        let mut line = format!(
            "c{} · {} · {}",
            change.id,
            local_time(change.at, "yyyy-MM-dd HH:mm"),
            change.summary
        );
        if let Some(by) = change.undone_by {
            line.push_str(&format!(" · undone by c{by}"));
        } else if change.tool == "delete" {
            line.push_str(" · in Trash");
        }
        if !change.client.is_empty() {
            line.push_str(&format!(" · {}", change.client));
        }
        lines.push(line);
        if lines.len() == limit {
            break;
        }
    }
    if lines.is_empty() {
        return Ok(if trash {
            "The Trash is empty.".to_string()
        } else {
            "No changes yet.".to_string()
        });
    }
    Ok(lines.join("\n"))
}
