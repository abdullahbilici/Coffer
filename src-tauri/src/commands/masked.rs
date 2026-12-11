//! Masked export and import (see `masked`): the copy is a folder, written and read by
//! `masked::files`; the plan and the changes live in `masked`.

use std::path::Path;

use tauri::State;

use crate::{
    backup,
    error::AppResult,
    masked::{self, Preview, files},
    state::AppState,
};

/// Writes the vault, every secret a placeholder, into a new folder inside `dir`; returns it.
/// Needs the unlock window for the key that signs placeholders; decrypts nothing.
#[tauri::command]
pub fn export_masked(state: State<AppState>, dir: String) -> AppResult<String> {
    let copy = {
        let conn = state.db();
        let key = state.session().active_key()?;
        masked::export(&conn, &key)?
    };
    let root = files::write(Path::new(&dir), &copy)?;
    Ok(root.to_string_lossy().into_owned())
}

/// What importing the copy in `dir` would change. Changes nothing.
#[tauri::command]
pub fn preview_masked_import(state: State<AppState>, dir: String) -> AppResult<Preview> {
    let copy = files::read(Path::new(&dir))?;
    let conn = state.db();
    let key = state.session().active_key()?;
    masked::preview(&conn, &key, &copy)
}

/// Writes a snapshot of the vault, then applies the previewed import in one change.
#[tauri::command]
pub fn apply_masked_import(state: State<AppState>, dir: String, token: String) -> AppResult<()> {
    let copy = files::read(Path::new(&dir))?;
    let conn = state.db();
    let key = {
        let mut session = state.session();
        session.require_unlocked()?;
        session.active_key()?
    };
    backup::snapshot(&conn, &key, "before import")?;
    masked::apply(&conn, &key, &copy, &token)
}
