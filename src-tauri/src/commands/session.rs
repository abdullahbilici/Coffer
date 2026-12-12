use std::sync::Arc;

use tauri::{AppHandle, Emitter, State};

use super::sealing;
use crate::{
    auth,
    backup::{self, Trigger},
    crypto::{self, VaultKey},
    db::settings,
    error::{AppError, AppResult},
    lock_events::SESSION_CHANGED,
    session::{self, SessionInfo},
    state::AppState,
    time::now_millis,
};

#[tauri::command]
pub fn session_info(state: State<AppState>) -> SessionInfo {
    state.session().info()
}

#[tauri::command]
pub async fn unlock(app: AppHandle, state: State<'_, AppState>) -> AppResult<SessionInfo> {
    let key = authenticated_key("unlock your Coffer").await?;

    #[cfg(debug_assertions)]
    crate::seed::run_if_requested(&state.db(), &key)?;

    let info = open_window(&state, key)?;
    let _ = app.emit(SESSION_CHANGED, &info);
    Ok(info)
}

#[tauri::command]
pub fn lock(app: AppHandle, state: State<AppState>) -> SessionInfo {
    // Failures are recorded in the settings and shown in the Backup section.
    let _ = backup::run(&app, Trigger::Flush);
    let info = state.session().close_window();
    let _ = app.emit(SESSION_CHANGED, &info);
    info
}

/// Touch ID (or the account password), then the vault key from the Keychain. Every prompt for
/// device owner auth goes through here, so `COFFER_DEV_INSECURE` covers them all. `reason`
/// completes "Coffer is trying to …".
pub async fn authenticated_key(reason: &'static str) -> AppResult<VaultKey> {
    #[cfg(debug_assertions)]
    if crate::dev::insecure() {
        return Ok(crate::dev::insecure_key());
    }
    tauri::async_runtime::spawn_blocking(move || auth::authenticate(reason))
        .await
        .map_err(|e| AppError::Auth(e.to_string()))??;
    crypto::load_or_create_key()
}

/// Opens (or restarts) the unlock window with the configured length. Texts still storing their
/// secrets the old way are converted first; a failure leaves them for the next unlock.
fn open_window(state: &AppState, key: VaultKey) -> AppResult<SessionInfo> {
    let (length, upgraded) = {
        let conn = state.db();
        remove_legacy_api_key(&conn);
        let upgraded = match sealing::upgrade(&conn, &key, now_millis()) {
            Ok(count) => count > 0,
            Err(e) => {
                eprintln!("Converting stored secrets failed: {e}");
                false
            }
        };
        (settings::load(&conn)?.unlock_window(), upgraded)
    };
    let info = state.session().open_window(key, length);
    if upgraded {
        state.session().mark_changed();
    }
    session::schedule_expiry(Arc::clone(&state.session), length);
    Ok(info)
}

/// Opens the unlock window from a command that asked for auth itself, and tells the frontend,
/// which didn't call `unlock`.
pub(super) fn open_window_after_auth(
    app: &AppHandle,
    state: &AppState,
    key: VaultKey,
) -> AppResult<()> {
    let info = open_window(state, key)?;
    let _ = app.emit(SESSION_CHANGED, info);
    Ok(())
}

/// The Keychain item of the removed assistant's API key, if one was stored. Tried once: a
/// failure leaves an unused item behind, never a blocked unlock.
fn remove_legacy_api_key(conn: &rusqlite::Connection) {
    #[cfg(debug_assertions)]
    const ACCOUNT: &str = "assistant-api-key-dev";
    #[cfg(not(debug_assertions))]
    const ACCOUNT: &str = "assistant-api-key";
    if settings::take_legacy_api_key(conn).unwrap_or(false)
        && let Err(e) = crypto::delete_secret(ACCOUNT, "assistant API key")
    {
        eprintln!("Removing the old API key failed: {e}");
    }
}
