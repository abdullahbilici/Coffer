use serde::Serialize;
use tauri::State;

use crate::{
    db::{
        folders::{self, Folder},
        inbox,
        items::{self, Body, ItemSummary},
        payments::{self, Payment},
        pins::{self, PinRef},
        projects::{self, ProjectSummary},
        todos::{self, Todo},
        vault,
    },
    error::AppResult,
    secrets,
    state::AppState,
};

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum EmptyPlace {
    Item,
    Project,
    Todo,
}

/// An empty secret (`` `!!` ``) still to be filled: the `index`-th one of that note's body, that
/// project's overview or that todo's description.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmptySecret {
    place: EmptyPlace,
    id: i64,
    index: usize,
    /// The field's label, e.g. "Password"; empty if its line has none.
    label: String,
}

/// Everything the sidebar and agenda need, loaded in one call. Contains no item bodies; todo
/// descriptions come as templates, like overviews.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tree {
    projects: Vec<ProjectSummary>,
    folders: Vec<Folder>,
    items: Vec<ItemSummary>,
    /// Pinned projects, folders and items in the user's order.
    pins: Vec<PinRef>,
    /// What `coffer --mcp` created and the owner hasn't accepted or moved yet.
    inbox: Vec<PinRef>,
    /// Every empty secret in readable text (secure notes can't be read without the key).
    empty_secrets: Vec<EmptySecret>,
    todos: Vec<Todo>,
    payments: Vec<Payment>,
}

fn empty_secrets(conn: &rusqlite::Connection) -> AppResult<Vec<EmptySecret>> {
    let rows = vault::dump(conn)?;
    let readable = rows
        .items
        .iter()
        .filter_map(|i| match &i.body {
            Body::Plain(text) | Body::Inline { template: text, .. } => {
                Some((EmptyPlace::Item, i.id, text.as_str()))
            }
            Body::Secure(_) => None,
        })
        .chain(
            rows.projects
                .iter()
                .map(|p| (EmptyPlace::Project, p.id, p.readme.as_str())),
        )
        .chain(
            rows.todos
                .iter()
                .map(|t| (EmptyPlace::Todo, t.id, t.description.as_str())),
        );
    let mut empties = Vec::new();
    for (place, id, text) in readable {
        for (index, label) in secrets::empty_fields(text).into_iter().enumerate() {
            empties.push(EmptySecret {
                place,
                id,
                index,
                label,
            });
        }
    }
    Ok(empties)
}

/// Looks for changes another process made (`external`); the windows reload if there were.
#[tauri::command]
pub fn check_vault(app: tauri::AppHandle) -> bool {
    crate::external::check(&app)
}

/// Takes entries out of the Inbox: the owner keeps them where they are.
#[tauri::command]
pub fn accept_inbox(state: State<AppState>, entries: Vec<PinRef>) -> AppResult<()> {
    let conn = state.db();
    state.session().require_unlocked()?;
    for entry in entries {
        inbox::remove(&conn, entry)?;
    }
    Ok(())
}

#[tauri::command]
pub fn get_tree(state: State<AppState>) -> AppResult<Tree> {
    state.session().require_entered()?;
    let conn = state.db();
    Ok(Tree {
        projects: projects::list(&conn)?,
        folders: folders::list(&conn)?,
        items: items::list(&conn)?,
        pins: pins::list(&conn)?,
        inbox: inbox::list(&conn)?,
        empty_secrets: empty_secrets(&conn)?,
        todos: todos::list(&conn)?,
        payments: payments::list(&conn)?,
    })
}
