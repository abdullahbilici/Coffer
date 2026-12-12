use tauri::State;

use crate::{
    error::AppResult,
    handles::{self, Handle},
    links,
    state::AppState,
};

/// The `coffer://` link waiting to be opened, once. Only for an entered app.
#[tauri::command]
pub fn take_link(state: State<AppState>) -> AppResult<Option<String>> {
    state.session().require_entered()?;
    links::take()
        .map(|url| links::locate(&state.db(), url))
        .transpose()
}

/// The value behind a handle pasted into search, for the user to see or copy.
#[tauri::command]
pub fn reveal_handle(state: State<AppState>, handle: String) -> AppResult<String> {
    let handle = Handle::parse(&handle)?;
    let conn = state.db();
    let key = state.session().active_key()?;
    Ok(handles::reveal(&conn, &key, handle)?.to_string())
}
