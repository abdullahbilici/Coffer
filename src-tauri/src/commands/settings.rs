use std::sync::Arc;

use tauri::State;
use zeroize::Zeroizing;

use crate::{
    clipboard,
    db::settings::{self, Settings},
    error::AppResult,
    mcp,
    session::{self, SessionInfo},
    state::AppState,
    time::now_millis,
    usage,
};

#[tauri::command]
pub fn get_settings(state: State<AppState>) -> AppResult<Settings> {
    state.session().require_entered()?;
    settings::load(&state.db())
}

/// Stores the new length and starts the open window over with it.
#[tauri::command]
pub fn set_unlock_window(state: State<AppState>, secs: Option<u64>) -> AppResult<SessionInfo> {
    let conn = state.db();
    state.session().require_unlocked()?;
    settings::set_unlock_window(&conn, secs)?;
    let length = settings::load(&conn)?.unlock_window();
    let info = state.session().restart_window(length)?;
    session::schedule_expiry(Arc::clone(&state.session), length);
    Ok(info)
}

#[tauri::command]
pub fn set_clipboard_clear(state: State<AppState>, secs: Option<u64>) -> AppResult<()> {
    let conn = state.db();
    state.session().require_unlocked()?;
    settings::set_clipboard_clear(&conn, secs)
}

#[tauri::command]
pub fn set_clipboard_concealed(state: State<AppState>, on: bool) -> AppResult<()> {
    let conn = state.db();
    state.session().require_unlocked()?;
    settings::set_clipboard_concealed(&conn, on)
}

/// Copies a secret the frontend already shows; kept out of clipboard history and cleared
/// later as the settings say.
#[tauri::command]
pub fn copy_secret(state: State<AppState>, text: Zeroizing<String>) -> AppResult<()> {
    state.session().require_entered()?;
    let settings = settings::load(&state.db())?;
    clipboard::copy_secret(
        &text,
        settings.clipboard_concealed,
        settings.clipboard_clear(),
    );
    Ok(())
}

#[tauri::command]
pub fn set_mcp_access(state: State<AppState>, on: bool) -> AppResult<()> {
    let conn = state.db();
    state.session().require_unlocked()?;
    settings::set_mcp_access(&conn, on)
}

#[tauri::command]
pub fn set_mcp_edit(state: State<AppState>, on: bool) -> AppResult<()> {
    store_mcp_edit(state.inner(), on)
}

fn store_mcp_edit(state: &AppState, on: bool) -> AppResult<()> {
    let conn = state.db();
    state.session().require_unlocked()?;
    settings::set_mcp_edit(&conn, on)
}

/// What a debug build calls itself in the sidebar: `DEV`, or `DEV INSECURE` when it runs with the
/// fixed dev key. `None` in release builds.
#[tauri::command]
pub fn dev_badge() -> Option<&'static str> {
    #[cfg(debug_assertions)]
    return Some(if crate::dev::insecure() {
        "DEV INSECURE"
    } else {
        "DEV"
    });
    #[cfg(not(debug_assertions))]
    None
}

/// How `coffer --mcp` was used in the last `days` days (all kept, without `days`): calls, errors
/// and last use per tool, every tool listed.
#[tauri::command]
pub fn mcp_usage(state: State<AppState>, days: Option<u32>) -> AppResult<usage::Report> {
    state.session().require_entered()?;
    let since = days.map_or(0, |d| now_millis() - i64::from(d) * 24 * 60 * 60 * 1000);
    let conn = usage::open(&mcp::usage_path()?)?;
    usage::report(&conn, since, &mcp::tool_names())
}

#[tauri::command]
pub fn clear_mcp_usage(state: State<AppState>) -> AppResult<()> {
    state.session().require_unlocked()?;
    usage::clear(&usage::open(&mcp::usage_path()?)?)
}

/// The command that registers this binary with Claude Code.
#[tauri::command]
pub fn mcp_command(state: State<AppState>) -> AppResult<String> {
    state.session().require_entered()?;
    Ok(mcp::register_command(&std::env::current_exe()?))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use zeroize::Zeroizing;

    use super::*;
    use crate::db::open_in_memory;

    #[test]
    fn the_create_switch_is_stored_only_while_unlocked() {
        let state = AppState::new(open_in_memory());
        assert!(store_mcp_edit(&state, true).is_err());
        assert!(!settings::load(&state.db()).unwrap().mcp_edit);

        state
            .session()
            .open_window(Zeroizing::new(vec![0; 32]), Some(Duration::from_secs(60)));
        store_mcp_edit(&state, true).unwrap();
        let stored: String = state
            .db()
            .query_row(
                "SELECT value FROM settings WHERE key = 'mcp_edit'",
                [],
                |row| row.get("value"),
            )
            .unwrap();
        assert_eq!(stored, "1");
        assert!(settings::load(&state.db()).unwrap().mcp_edit);
        store_mcp_edit(&state, false).unwrap();
        assert!(!settings::load(&state.db()).unwrap().mcp_edit);
    }
}
