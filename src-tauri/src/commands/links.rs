use serde::Serialize;
use tauri::State;

use crate::{
    db::secrets::{self, Owner},
    error::AppResult,
    handles::{self, Handle},
    links,
    state::AppState,
};

/// Where a stored secret (`[s41]`) is, for search: its note and its place among the note's
/// filled secrets, or among its empty ones.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretPlace {
    item_id: i64,
    empty: bool,
    index: usize,
}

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

/// Where secret `id` is, if it is in a note (one in an overview or todo isn't searched for).
#[tauri::command]
pub fn locate_secret(state: State<AppState>, id: i64) -> AppResult<Option<SecretPlace>> {
    state.session().require_entered()?;
    Ok(match secrets::locate(&state.db(), id)? {
        Some((Owner::Item(item_id), empty, index)) => Some(SecretPlace {
            item_id,
            empty,
            index,
        }),
        _ => None,
    })
}
