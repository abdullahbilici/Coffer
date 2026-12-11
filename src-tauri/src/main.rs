// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--mcp") {
        std::process::exit(coffer_lib::serve_mcp());
    }
    #[cfg(debug_assertions)]
    if std::env::args().nth(1).as_deref() == Some("--dev-export-backup") {
        let args: Vec<String> = std::env::args().skip(2).collect();
        std::process::exit(coffer_lib::dev_export_backup(&args));
    }
    coffer_lib::run()
}
