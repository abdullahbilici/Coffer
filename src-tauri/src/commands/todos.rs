use serde::Deserialize;
use tauri::State;

use super::{
    required_name,
    sealing::{open_inline, previous_spans, reseal_inline},
    unchanged_since, valid_date,
};
use crate::{
    db::{
        secrets::Owner,
        todos::{self, Todo, TodoRecord},
    },
    error::AppResult,
    state::AppState,
    time::now_millis,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveTodoInput {
    /// `None` creates a new todo.
    id: Option<i64>,
    project_id: Option<i64>,
    item_id: Option<i64>,
    title: String,
    description: String,
    due_date: Option<String>,
    /// What the editor opened with; `None` skips the check.
    expected_updated_at: Option<i64>,
}

#[tauri::command]
pub fn reveal_todo(state: State<AppState>, id: i64) -> AppResult<String> {
    state.session().require_entered()?;
    let (template, spans) = todos::description_secrets(&state.db(), id)?;
    open_inline(&state, &template, &spans)
}

#[tauri::command]
pub fn save_todo(state: State<AppState>, input: SaveTodoInput) -> AppResult<Todo> {
    state.session().require_unlocked()?;
    let title = required_name(&input.title, "Title")?;
    let due_date = input.due_date.as_deref().map(valid_date).transpose()?;
    let conn = state.db();

    if let Some(id) = input.id {
        unchanged_since(&conn, "todos", id, input.expected_updated_at)?;
    }
    let previous = match input.id {
        Some(id) => previous_spans(&conn, Owner::Todo(id))?,
        None => None,
    };
    let sealed = reseal_inline(&state, &input.description, previous.as_ref())?;
    let (description, secrets) = match &sealed {
        Some((template, secrets)) => (template.as_str(), Some(secrets)),
        None => (input.description.as_str(), None),
    };
    let record = TodoRecord {
        project_id: input.project_id,
        item_id: input.item_id,
        title: &title,
        description,
        secrets,
        due_date,
    };
    let now = now_millis();
    let id = match input.id {
        Some(id) => {
            todos::update(&conn, id, &record, now)?;
            id
        }
        None => todos::insert(&conn, &record, now)?,
    };
    todos::get(&conn, id)
}

#[tauri::command]
pub fn set_todo_done(state: State<AppState>, id: i64, done: bool) -> AppResult<()> {
    state.session().require_unlocked()?;
    todos::set_done(&state.db(), id, done, now_millis())
}

#[tauri::command]
pub fn delete_todo(state: State<AppState>, id: i64) -> AppResult<()> {
    state.session().require_unlocked()?;
    todos::delete(&state.db(), id)
}
