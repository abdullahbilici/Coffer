//! Masked export and import (see `masked`): the file is written and read here, the plan and
//! the changes live in `masked`.

use std::fs;

use tauri::State;

use crate::{
    backup,
    error::AppResult,
    masked::{self, Preview},
    state::AppState,
};

/// Writes the vault with every secret as a placeholder. Needs the unlock window for the key
/// that signs placeholders; decrypts nothing.
#[tauri::command]
pub fn export_masked(state: State<AppState>, path: String) -> AppResult<()> {
    let json = {
        let conn = state.db();
        let key = state.session().active_key()?;
        serde_json::to_vec_pretty(&masked::export(&conn, &key)?)
            .expect("a masked vault always serializes")
    };
    fs::write(path, json)?;
    Ok(())
}

/// What importing the file would change. Changes nothing.
#[tauri::command]
pub fn preview_masked_import(state: State<AppState>, path: String) -> AppResult<Preview> {
    let bytes = fs::read(path)?;
    let conn = state.db();
    let key = state.session().active_key()?;
    masked::preview(&conn, &key, &bytes)
}

/// Writes a snapshot of the vault, then applies the previewed import in one change.
#[tauri::command]
pub fn apply_masked_import(state: State<AppState>, path: String, token: String) -> AppResult<()> {
    let bytes = fs::read(path)?;
    let conn = state.db();
    let key = {
        let mut session = state.session();
        session.require_unlocked()?;
        session.active_key()?
    };
    backup::snapshot(&conn, &key, "before import")?;
    masked::apply(&conn, &key, &bytes, &token)
}
