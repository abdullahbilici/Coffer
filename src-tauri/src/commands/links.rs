use crate::{error::AppResult, links, state::AppState};
use tauri::State;

/// The `coffer://` link waiting to be opened, once. Only for an entered app.
#[tauri::command]
pub fn take_link(state: State<AppState>) -> AppResult<Option<String>> {
    state.session().require_entered()?;
    links::take()
        .map(|url| links::locate(&state.db(), url))
        .transpose()
}
