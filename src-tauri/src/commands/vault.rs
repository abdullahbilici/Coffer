use serde::Serialize;
use tauri::State;

use crate::{
    db::{
        folders::{self, Folder},
        inbox,
        items::{self, ItemSummary},
        payments::{self, Payment},
        pins::{self, PinRef},
        projects::{self, ProjectSummary},
        todos::{self, Todo},
    },
    error::AppResult,
    state::AppState,
};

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
    todos: Vec<Todo>,
    payments: Vec<Payment>,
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
        todos: todos::list(&conn)?,
        payments: payments::list(&conn)?,
    })
}
