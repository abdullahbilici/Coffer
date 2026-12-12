//! The `show` tool: opens Coffer's main window at a note, folder, project or secret, so the
//! owner can look at it or fill it. `coffer://` links aren't clickable in most chats, so the
//! server asks macOS to open the link itself.

use rusqlite::Connection;
use serde_json::{Value, json};

use super::Spec;
use super::{
    fail::{Fail, ToolResult},
    read::required,
    target::{Target, resolve},
    view::Vault,
};
use crate::{db::secrets, links};

pub fn spec() -> Spec {
    Spec {
        name: "show",
        description: "Open Coffer at something so the owner sees it: a note, folder, project or secret. For an empty secret, its field opens ready to fill. Use it when you want the owner to look at or fill something: coffer:// links aren't clickable in most chats. Takes any target: note:12, folder:7, project:3, a handle like [s42] or [s42: empty], a coffer:// link or a path; a todo or payment opens its project.\nExample: show {\"target\": \"[s42: empty]\"}",
        parameters: json!({
            "type": "object",
            "properties": {
                "target": { "type": "string", "description": "What to open." },
            },
            "required": ["target"],
        }),
    }
}

/// The stored secret a target names (`s41`, `[s41]`, `[s42: empty]`, `coffer://secret/s41`).
fn secret_id(text: &str) -> Option<i64> {
    let text = text.trim();
    let inner = text
        .strip_prefix("coffer://secret/")
        .or_else(|| text.strip_prefix('[').and_then(|t| t.strip_suffix(']')))
        .unwrap_or(text);
    let inner = inner.strip_suffix(": empty").unwrap_or(inner);
    inner.strip_prefix('s')?.parse().ok()
}

/// The link that opens `target` and what it is, for the answer.
fn link(conn: &Connection, v: &Vault, text: &str) -> ToolResult<(String, String)> {
    if let Some(id) = secret_id(text) {
        let Some(owner) = secrets::owner_of(conn, id)? else {
            return Err(Fail::not_found(format!(
                "There is no secret [s{id}]. Use the handles get shows."
            )));
        };
        let empty = secrets::get(conn, id)?.1.is_none();
        let place = match owner {
            secrets::Owner::Item(n) => v.note(n).map_or(format!("note:{n}"), |note| {
                format!("note:{n} {}", v.note_path(note))
            }),
            secrets::Owner::Project(p) => v.project(p).map_or(format!("project:{p}"), |p| {
                format!("project:{} {} overview", p.id, p.name)
            }),
            secrets::Owner::Todo(t) => v.todo(t).map_or(format!("todo:{t}"), |t| {
                format!("todo:{} {}", t.row.id, t.row.title)
            }),
        };
        let what = if empty {
            format!("[s{id}] in {place}, its field open to fill")
        } else {
            format!("[s{id}] in {place}")
        };
        return Ok((links::secret(&format!("s{id}")), what));
    }
    let project_of = |project: Option<i64>, what: &str| match project.and_then(|p| v.project(p)) {
        Some(p) => Ok((
            links::project(p.id),
            format!("project:{} {} (for {what})", p.id, p.name),
        )),
        None => Err(Fail::invalid(format!(
            "{what} has no project to open; Coffer shows it under Todos or Payments."
        ))),
    };
    match resolve(v, text)? {
        Target::Note(id) => {
            let note = v.note(id).ok_or_else(|| Fail::not_found("No such note."))?;
            Ok((links::note(id), format!("note:{id} {}", v.note_path(note))))
        }
        Target::Folder(id) => {
            let folder = v
                .folder(id)
                .ok_or_else(|| Fail::not_found("No such folder."))?;
            Ok((
                links::folder(id),
                format!("folder:{id} {}/", v.folder_path(folder)),
            ))
        }
        Target::Project(id) => {
            let project = v
                .project(id)
                .ok_or_else(|| Fail::not_found("No such project."))?;
            Ok((links::project(id), format!("project:{id} {}", project.name)))
        }
        Target::Todo(id) => {
            let todo = v.todo(id).ok_or_else(|| Fail::not_found("No such todo."))?;
            project_of(todo.row.project_id, &format!("todo:{id}"))
        }
        Target::Payment(id) => {
            let payment = v
                .payment(id)
                .ok_or_else(|| Fail::not_found("No such payment."))?;
            project_of(payment.project_id, &format!("payment:{id}"))
        }
    }
}

/// Opens Coffer at the target with `open`, once it is known to exist.
pub fn run(
    conn: &Connection,
    v: &Vault,
    args: &Value,
    open: &dyn Fn(&str) -> std::io::Result<()>,
) -> ToolResult {
    let (url, what) = link(conn, v, required(args, "target")?)?;
    open(&url).map_err(|e| Fail::invalid(format!("Coffer couldn't be opened: {e}")))?;
    Ok(format!("Opened Coffer at {what}."))
}

/// Asks macOS to open a `coffer://` link: the app comes forward at it.
pub fn open_link(url: &str) -> std::io::Result<()> {
    let status = std::process::Command::new("/usr/bin/open")
        .arg(url)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!("open ended with {status}")))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::mcp::read::tests::vault;

    fn show(target: &str) -> (ToolResult, Vec<String>) {
        let conn = vault();
        let v = Vault::load(&conn, "2026-12-12").unwrap();
        let opened = RefCell::new(Vec::new());
        let out = run(&conn, &v, &json!({ "target": target }), &|url| {
            opened.borrow_mut().push(url.to_string());
            Ok(())
        });
        (out, opened.into_inner())
    }

    #[test]
    fn opens_every_kind_of_target_by_its_link() {
        for (target, url, said) in [
            (
                "note:1",
                "coffer://note/1",
                "Opened Coffer at note:1 Skyline/Servers/Nimbus server.",
            ),
            (
                "Skyline/Servers",
                "coffer://folder/1",
                "Opened Coffer at folder:1 Skyline/Servers/.",
            ),
            (
                "Skyline",
                "coffer://project/1",
                "Opened Coffer at project:1 Skyline.",
            ),
            (
                "[s2]",
                "coffer://secret/s2",
                "Opened Coffer at [s2] in note:1 Skyline/Servers/Nimbus server.",
            ),
            (
                "[s4: empty]",
                "coffer://secret/s4",
                "Opened Coffer at [s4] in note:1 Skyline/Servers/Nimbus server, its field open to fill.",
            ),
            (
                "coffer://secret/s1",
                "coffer://secret/s1",
                "Opened Coffer at [s1] in project:1 Skyline overview.",
            ),
            (
                "todo:1",
                "coffer://project/1",
                "Opened Coffer at project:1 Skyline (for todo:1).",
            ),
        ] {
            let (out, opened) = show(target);
            assert_eq!(out.unwrap(), said, "{target}");
            assert_eq!(opened, [url], "{target}");
        }
    }

    #[test]
    fn nothing_opens_for_an_unknown_target() {
        for target in ["note:99", "[s99]", "Skyline/Nope", "Nope", ""] {
            let (out, opened) = show(target);
            assert!(out.is_err(), "{target}");
            assert!(opened.is_empty(), "{target}");
        }
    }
}
