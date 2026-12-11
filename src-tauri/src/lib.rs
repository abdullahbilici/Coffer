mod assistant;
mod auth;
mod backup;
mod capture;
mod clipboard;
mod commands;
mod crypto;
mod db;
#[cfg(debug_assertions)]
mod dev;
mod error;
mod external;
mod links;
mod lock_events;
mod masked;
mod mcp;
mod merge;
mod secrets;
#[cfg(debug_assertions)]
mod seed;
mod session;
mod state;
mod time;
mod usage;

use tauri::Manager;
use tauri_plugin_deep_link::DeepLinkExt;

use commands::{
    assistant as assistant_cmd, backup as backup_cmd, capture as capture_cmd, changes, folders,
    items, links as links_cmd, masked as masked_cmd, payments, pins, projects,
    session as session_cmd, settings, todos, vault,
};
pub use mcp::serve as serve_mcp;
use state::AppState;

/// Dev builds keep their own vault file (see `dev::db_file`), so testing (and `npm run reseed`)
/// never touches the real one. Both share the Keychain key.
#[cfg(debug_assertions)]
fn db_file() -> String {
    dev::db_file()
}
#[cfg(not(debug_assertions))]
fn db_file() -> String {
    "coffer.db".to_string()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(capture::plugin())
        .plugin(tauri_plugin_deep_link::init())
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&dir)?;
            let conn = db::open(&dir.join(db_file()))?;
            let shortcut = db::settings::capture_shortcut(&conn)?;
            let assistant = db::settings::assistant_enabled(&conn)?;
            app.manage(AppState::new(conn));
            // Quick capture is the assistant's: with it off, no panel and no shortcut.
            if assistant {
                capture::create(app.handle())?;
                // A shortcut another app took since it was set just doesn't open the panel
                // until another one is picked in Settings.
                let _ = capture::register(app.handle(), shortcut.as_deref());
            }
            // A dev window must never pass for the real app.
            #[cfg(debug_assertions)]
            if let Some(window) = app.get_webview_window(capture::MAIN_LABEL) {
                window.set_title("Coffer Dev")?;
            }
            lock_events::observe(app.handle());
            let handle = app.handle().clone();
            app.deep_link().on_open_url(move |event| {
                for url in event.urls() {
                    links::receive(&handle, url.as_str());
                }
            });
            // A link that launched Coffer.
            if let Ok(Some(urls)) = app.deep_link().get_current() {
                for url in urls {
                    links::receive(app.handle(), url.as_str());
                }
            }
            backup::spawn_worker(app.handle().clone());
            external::watch(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            session_cmd::session_info,
            session_cmd::unlock,
            session_cmd::lock,
            settings::get_settings,
            settings::set_unlock_window,
            settings::set_clipboard_clear,
            settings::set_clipboard_concealed,
            settings::copy_secret,
            settings::set_mcp_access,
            settings::set_mcp_edit,
            settings::mcp_usage,
            settings::clear_mcp_usage,
            settings::dev_badge,
            settings::mcp_command,
            capture_cmd::set_capture_shortcut,
            capture_cmd::hide_capture,
            capture_cmd::focus_capture,
            capture_cmd::fit_capture,
            capture_cmd::open_in_coffer,
            assistant_cmd::save_assistant_settings,
            assistant_cmd::set_assistant_enabled,
            assistant_cmd::assistant_models,
            assistant_cmd::warm_up_assistant,
            assistant_cmd::list_conversations,
            assistant_cmd::get_conversation,
            assistant_cmd::rename_conversation,
            assistant_cmd::delete_conversation,
            assistant_cmd::send_message,
            assistant_cmd::cancel_reply,
            assistant_cmd::reveal_handle,
            assistant_cmd::apply_draft,
            assistant_cmd::discard_draft,
            backup_cmd::vault_is_empty,
            backup_cmd::default_backup_dir,
            backup_cmd::suggest_passphrase,
            backup_cmd::set_backup_passphrase,
            backup_cmd::back_up_now,
            backup_cmd::set_backup_dir,
            backup_cmd::set_backup_auto,
            backup_cmd::restore_backup,
            backup_cmd::merge_candidates,
            backup_cmd::preview_merge,
            backup_cmd::apply_merge,
            masked_cmd::export_masked,
            masked_cmd::preview_masked_import,
            masked_cmd::apply_masked_import,
            vault::get_tree,
            vault::check_vault,
            changes::list_changes,
            changes::undo_change,
            changes::reveal_change_secret,
            changes::forget_change,
            changes::empty_trash,
            changes::clear_changes,
            links_cmd::take_link,
            projects::get_project,
            projects::create_project,
            projects::rename_project,
            projects::update_project_readme,
            projects::reveal_project_readme,
            projects::delete_project,
            folders::create_folder,
            folders::rename_folder,
            folders::move_folder,
            folders::delete_folder,
            items::get_item,
            items::reveal_item,
            items::save_item,
            items::move_item,
            items::duplicate_item,
            items::delete_item,
            items::search_item_bodies,
            todos::save_todo,
            todos::reveal_todo,
            todos::set_todo_done,
            todos::delete_todo,
            payments::save_payment,
            payments::delete_payment,
            pins::set_pinned,
            pins::reorder_pins,
        ])
        // The hidden capture panel would otherwise keep Coffer running once the main window
        // closes; Coffer has no background mode.
        .on_window_event(|window, event| {
            // Back from another app (an MCP client, say): pick up what it wrote.
            if window.label() == capture::MAIN_LABEL
                && matches!(event, tauri::WindowEvent::Focused(true))
            {
                external::check(window.app_handle());
            }
            if window.label() == capture::MAIN_LABEL
                && matches!(event, tauri::WindowEvent::Destroyed)
            {
                window.app_handle().exit(0);
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                assistant_cmd::unload_model(&app.state::<AppState>());
            }
        });
}
