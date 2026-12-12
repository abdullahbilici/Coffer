//! `coffer://` links: `note/12`, `project/3`, `folder/7` and `secret/s41` or `secret/n12.0` (a
//! secret's handle, see `handles`) open the main window there. The latest link waits until the main
//! window takes it (`take`), so one that launched Coffer, or came while it was locked, isn't
//! lost.

use std::sync::Mutex;

use tauri::{AppHandle, Emitter, Manager};

use crate::MAIN_LABEL;

const SCHEME: &str = "coffer://";
/// Tells the main window a link is waiting. Mirrored by `App`.
const OPEN_LINK: &str = "open-link";

static PENDING: Mutex<Option<String>> = Mutex::new(None);

pub fn note(id: i64) -> String {
    format!("{SCHEME}note/{id}")
}

pub fn project(id: i64) -> String {
    format!("{SCHEME}project/{id}")
}

pub fn folder(id: i64) -> String {
    format!("{SCHEME}folder/{id}")
}

/// `handle` without brackets, e.g. `n12.0`.
pub fn secret(handle: &str) -> String {
    format!("{SCHEME}secret/{handle}")
}

/// Whether Coffer opens `url`: a known kind and a target of the right shape.
pub fn valid(url: &str) -> bool {
    let Some((kind, target)) = url
        .strip_prefix(SCHEME)
        .and_then(|rest| rest.split_once('/'))
    else {
        return false;
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    match kind {
        "note" | "project" | "folder" => digits(target),
        "secret" => {
            if let Some(id) = target.strip_prefix('s') {
                return digits(id);
            }
            let Some(rest) = target.strip_prefix(['n', 'p', 't']) else {
                return false;
            };
            match rest.split_once('.') {
                Some((id, index)) => digits(id) && digits(index),
                None => target.starts_with('n') && digits(rest),
            }
        }
        // An empty secret's field, opened to fill (`empty/n12.0`, the note's first `!!`).
        "empty" => match target
            .strip_prefix(['n', 'p', 't'])
            .and_then(|r| r.split_once('.'))
        {
            Some((id, index)) => digits(id) && digits(index),
            None => false,
        },
        _ => false,
    }
}

/// Keeps a link Coffer was asked to open and brings the main window forward to take it.
pub fn receive(app: &AppHandle, url: &str) {
    if !valid(url) {
        return;
    }
    *PENDING.lock().expect("link lock poisoned") = Some(url.to_string());
    if let Some(window) = app.get_webview_window(MAIN_LABEL) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
    let _ = app.emit_to(MAIN_LABEL, OPEN_LINK, ());
}

/// `url` with a stored secret's handle (`secret/s41`) turned into the handle the main window
/// finds it by: its text and position among its filled secrets (`secret/n12.0`), or for an
/// empty one among its empty ones (`empty/n12.0`). Anything else is returned as it is.
pub fn locate(conn: &rusqlite::Connection, url: String) -> crate::error::AppResult<String> {
    let id = url
        .strip_prefix(SCHEME)
        .and_then(|rest| rest.strip_prefix("secret/s"))
        .and_then(|id| id.parse::<i64>().ok());
    let Some(id) = id else { return Ok(url) };
    use crate::db::secrets::{self, Owner};
    let Some((owner, empty, at)) = secrets::locate(conn, id)? else {
        return Ok(url);
    };
    let handle = match owner {
        Owner::Item(note) => format!("n{note}.{at}"),
        Owner::Project(project) => format!("p{project}.{at}"),
        Owner::Todo(todo) => format!("t{todo}.{at}"),
    };
    Ok(if empty {
        format!("{SCHEME}empty/{handle}")
    } else {
        secret(&handle)
    })
}

/// The waiting link, once.
pub fn take() -> Option<String> {
    PENDING.lock().expect("link lock poisoned").take()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_only_links_of_the_right_shape() {
        for ok in [
            "coffer://note/12",
            "coffer://project/3",
            "coffer://folder/7",
            "coffer://secret/n12.0",
            "coffer://secret/n12",
            "coffer://secret/p3.1",
            "coffer://secret/t4.0",
            "coffer://secret/s41",
            "coffer://empty/n12.0",
        ] {
            assert!(valid(ok), "{ok}");
        }
        for bad in [
            "coffer://note/",
            "coffer://note/12a",
            "coffer://secret/p3",
            "coffer://secret/x1.0",
            "coffer://todo/1",
            "https://note/12",
            "coffer://note",
        ] {
            assert!(!valid(bad), "{bad}");
        }
        assert_eq!(secret("n12.0"), "coffer://secret/n12.0");
    }
}
