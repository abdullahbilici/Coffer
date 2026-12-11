//! What a tool call points at: `note:12`, `folder:7`, `project:3`, `todo:4`, `payment:2`, a
//! `coffer://` link, a secret handle, or a path like `Skyline/Servers/Nimbus server` (segments
//! trimmed, case aside).

use std::fmt;

use super::{
    fail::{Fail, ToolResult},
    view::Vault,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    Project(i64),
    Folder(i64),
    Note(i64),
    Todo(i64),
    Payment(i64),
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Project(id) => write!(f, "project:{id}"),
            Self::Folder(id) => write!(f, "folder:{id}"),
            Self::Note(id) => write!(f, "note:{id}"),
            Self::Todo(id) => write!(f, "todo:{id}"),
            Self::Payment(id) => write!(f, "payment:{id}"),
        }
    }
}

/// How far a path got: its project, the deepest folder found, and the segments left over.
pub struct Walk {
    pub project: i64,
    pub folder: Option<i64>,
    pub rest: Vec<String>,
}

pub fn segments(path: &str) -> Vec<String> {
    path.split('/')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn same(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

impl Target {
    /// Whether it exists in `v`.
    fn exists(self, v: &Vault) -> bool {
        match self {
            Self::Project(id) => v.project(id).is_some(),
            Self::Folder(id) => v.folder(id).is_some(),
            Self::Note(id) => v.note(id).is_some(),
            Self::Todo(id) => v.todo(id).is_some(),
            Self::Payment(id) => v.payment(id).is_some(),
        }
    }
}

/// An id form (`note:12`), a link (`coffer://folder/7`) or a handle (`[s41]`), if `text` is one.
fn by_id(v: &Vault, text: &str) -> ToolResult<Option<Target>> {
    let id = |s: &str| s.trim().parse::<i64>().ok();
    let found = if let Some(link) = text.strip_prefix("coffer://") {
        let (kind, rest) = link.split_once('/').unwrap_or((link, ""));
        match kind {
            "note" => id(rest).map(Target::Note),
            "folder" => id(rest).map(Target::Folder),
            "project" => id(rest).map(Target::Project),
            "secret" => holder(v, rest),
            _ => None,
        }
    } else if let Some((kind, rest)) = text.split_once(':').filter(|(k, _)| !k.contains('/')) {
        let Some(n) = id(rest) else { return Ok(None) };
        match kind.trim().to_lowercase().as_str() {
            "note" => Some(Target::Note(n)),
            "folder" => Some(Target::Folder(n)),
            "project" => Some(Target::Project(n)),
            "todo" => Some(Target::Todo(n)),
            "payment" => Some(Target::Payment(n)),
            _ => return Ok(None),
        }
    } else {
        let bare = text.trim_matches(['[', ']']);
        let handle = bare.len() > 1
            && bare.starts_with(['s', 'n', 'p', 't'])
            && bare[1..].starts_with(|c: char| c.is_ascii_digit())
            && bare[1..].chars().all(|c| c.is_ascii_digit() || c == '.');
        if handle { holder(v, bare) } else { None }
    };
    match found {
        Some(target) if target.exists(v) => Ok(Some(target)),
        Some(target) => Err(Fail::not_found(format!(
            "There is no {target}. Find it with search or overview."
        ))),
        None => Ok(None),
    }
}

/// The note, overview or todo whose text holds the secret `handle` (`s41`, `n12.0`, `n12`).
pub fn holder(v: &Vault, handle: &str) -> Option<Target> {
    let wanted = format!("[{}]", handle.trim_matches(['[', ']']));
    if let Some(n) = v.notes.iter().find(|n| match &n.text {
        Some(text) => text.handles.contains(&wanted),
        None => wanted == format!("[n{}]", n.id),
    }) {
        return Some(Target::Note(n.id));
    }
    if let Some(p) = v
        .projects
        .iter()
        .find(|p| p.overview.handles.contains(&wanted))
    {
        return Some(Target::Project(p.id));
    }
    v.todos
        .iter()
        .find(|t| t.description.handles.contains(&wanted))
        .map(|t| Target::Todo(t.row.id))
}

/// What's in a project root or folder, for "did you mean" answers.
fn listing(v: &Vault, project: i64, folder: Option<i64>) -> String {
    let mut names: Vec<String> = v
        .subfolders(project, folder)
        .iter()
        .map(|f| format!("{}/ (folder:{})", f.name, f.id))
        .collect();
    names.extend(
        v.notes_in(project, folder)
            .iter()
            .map(|n| format!("{} (note:{})", n.title, n.id)),
    );
    if names.is_empty() {
        return "it is empty".to_string();
    }
    let more = names.len().saturating_sub(15);
    names.truncate(15);
    let mut text = names.join(", ");
    if more > 0 {
        text.push_str(&format!(" and {more} more"));
    }
    text
}

/// Follows a path as far as existing folders go.
pub fn walk(v: &Vault, path: &str) -> ToolResult<Walk> {
    let segments = segments(path);
    let Some(first) = segments.first() else {
        return Err(Fail::invalid("The path is empty."));
    };
    let projects: Vec<_> = v.projects.iter().filter(|p| same(&p.name, first)).collect();
    let project = match projects.as_slice() {
        [one] => one.id,
        [] => {
            let names: Vec<String> = v
                .projects
                .iter()
                .map(|p| format!("{} (project:{})", p.name, p.id))
                .collect();
            return Err(Fail::not_found(format!(
                "No project \"{first}\". Projects: {}.",
                if names.is_empty() {
                    "none yet".to_string()
                } else {
                    names.join(", ")
                }
            )));
        }
        many => {
            let ids: Vec<String> = many.iter().map(|p| format!("project:{}", p.id)).collect();
            return Err(Fail::ambiguous(format!(
                "Several projects are called \"{first}\": {}. Use the id.",
                ids.join(", ")
            )));
        }
    };
    let mut folder = None;
    let mut used = 1;
    for segment in &segments[1..] {
        let found: Vec<_> = v
            .subfolders(project, folder)
            .into_iter()
            .filter(|f| same(&f.name, segment))
            .collect();
        match found.as_slice() {
            [one] => folder = Some(one.id),
            [] => break,
            many => {
                let ids: Vec<String> = many.iter().map(|f| format!("folder:{}", f.id)).collect();
                return Err(Fail::ambiguous(format!(
                    "Several folders are called \"{segment}\" in {}: {}. Use the id.",
                    v.place(project, folder),
                    ids.join(", ")
                )));
            }
        }
        used += 1;
    }
    Ok(Walk {
        project,
        folder,
        rest: segments[used..].to_vec(),
    })
}

/// Resolves any target.
pub fn resolve(v: &Vault, text: &str) -> ToolResult<Target> {
    let text = text.trim();
    if text.is_empty() {
        return Err(Fail::invalid("The target is empty."));
    }
    if let Some(target) = by_id(v, text)? {
        return Ok(target);
    }
    let walk = walk(v, text)?;
    match walk.rest.as_slice() {
        [] => Ok(match walk.folder {
            Some(folder) => Target::Folder(folder),
            None => Target::Project(walk.project),
        }),
        [title] => {
            let notes: Vec<_> = v
                .notes_in(walk.project, walk.folder)
                .into_iter()
                .filter(|n| same(&n.title, title))
                .collect();
            match notes.as_slice() {
                [one] => Ok(Target::Note(one.id)),
                [] => Err(not_there(v, &walk, title)),
                many => {
                    let ids: Vec<String> = many.iter().map(|n| format!("note:{}", n.id)).collect();
                    Err(Fail::ambiguous(format!(
                        "Several notes are called \"{title}\" in {}: {}. Use the id.",
                        v.place(walk.project, walk.folder),
                        ids.join(", ")
                    )))
                }
            }
        }
        [next, ..] => Err(not_there(v, &walk, next)),
    }
}

fn not_there(v: &Vault, walk: &Walk, name: &str) -> Fail {
    let place = v.place(walk.project, walk.folder);
    Fail::not_found(format!(
        "Nothing called \"{name}\" in {place}; {place} holds: {}.",
        listing(v, walk.project, walk.folder)
    ))
}

/// A project or folder, for where things go: (project, folder).
pub fn container(v: &Vault, text: &str) -> ToolResult<(i64, Option<i64>)> {
    match resolve(v, text)? {
        Target::Project(id) => Ok((id, None)),
        Target::Folder(id) => {
            let folder = v
                .folder(id)
                .ok_or_else(|| Fail::not_found("No such folder."))?;
            Ok((folder.project_id, Some(id)))
        }
        other => Err(Fail::invalid(format!(
            "{other} is not a project or folder. Give a project or folder."
        ))),
    }
}
