//! Changes another process makes to the vault file, e.g. `coffer --mcp` editing notes. SQLite's
//! `data_version` moves whenever another connection commits, so the app checks it when its main
//! window gains focus and every couple of seconds while that window can be seen, and tells
//! every window to reload when it moved.

use std::{
    sync::atomic::{AtomicI64, Ordering},
    thread,
    time::Duration,
};

use rusqlite::Connection;
use tauri::{AppHandle, Emitter, Manager};

use crate::{
    capture::MAIN_LABEL, commands::sealing, db, error::AppResult, state::AppState, time::now_millis,
};

/// Tells every window to reload the tree. Mirrored by `useVault`.
pub const VAULT_CHANGED: &str = "vault-changed";

const POLL: Duration = Duration::from_secs(2);

/// Nothing seen yet.
const UNSEEN: i64 = i64::MIN;

/// The `data_version` the app last saw on its own connection.
static SEEN: AtomicI64 = AtomicI64::new(UNSEEN);

/// Whether another connection committed since the last call, which remembers what it saw. The
/// first call only remembers.
fn moved(conn: &Connection, seen: &AtomicI64) -> AppResult<bool> {
    let version = db::data_version(conn)?;
    let before = seen.swap(version, Ordering::SeqCst);
    Ok(before != UNSEEN && before != version)
}

/// Checks for outside changes and, if there were any, has every window reload. They count as
/// changes for the next backup, and while the vault is unlocked, a text an undo brought back in
/// the old secret storage is converted at once.
pub fn check(app: &AppHandle) -> bool {
    let state = app.state::<AppState>();
    let moved = moved(&state.db(), &SEEN).unwrap_or(false);
    if moved {
        state.session().mark_changed();
        let key = state.session().active_key();
        if let Ok(key) = key {
            let _ = sealing::upgrade(&state.db(), &key, now_millis());
        }
        let _ = app.emit(VAULT_CHANGED, ());
    }
    moved
}

/// Remembers where the vault is now, then checks every `POLL` while the main window shows.
pub fn watch(app: AppHandle) {
    check(&app);
    thread::spawn(move || {
        loop {
            thread::sleep(POLL);
            let shown = app.get_webview_window(MAIN_LABEL).is_some_and(|w| {
                w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(false)
            });
            if shown {
                check(&app);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_commit_on_another_connection_moves_it_and_our_own_do_not() {
        let path = std::env::temp_dir().join(format!("coffer-external-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let app = db::open(&path).unwrap();
        let other = db::open(&path).unwrap();
        let seen = AtomicI64::new(UNSEEN);

        assert!(
            !moved(&app, &seen).unwrap(),
            "the first look only remembers"
        );
        db::projects::insert(&app, "Ours", "", 1).unwrap();
        assert!(
            !moved(&app, &seen).unwrap(),
            "our own writes aren't outside changes"
        );
        db::projects::insert(&other, "Theirs", "", 1).unwrap();
        assert!(moved(&app, &seen).unwrap());
        assert!(!moved(&app, &seen).unwrap(), "seen once");
        drop((app, other));
        let _ = std::fs::remove_file(&path);
    }
}
