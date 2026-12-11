//! `coffer://` links: `note/12`, `project/3`, `folder/7` and `secret/s41` or `secret/n12.0` (a
//! secret's handle, see `assistant::handles`) open the main window there. The latest link waits until the main
//! window takes it (`take`), so one that launched Coffer, or came while it was locked, isn't
//! lost.

use std::sync::Mutex;

use tauri::{AppHandle, Emitter, Manager};

use crate::capture::MAIN_LABEL;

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
        _ => false,
    }
}

/// `text` with each secret handle (`[n12.0]`) followed by the link that opens it.
pub fn annotate(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('[') {
        let after = &rest[start + 1..];
        let Some(end) = after.find(']') else { break };
        let handle = &after[..end];
        out.push_str(&rest[..start + 1 + end + 1]);
        if valid(&secret(handle)) {
            out.push_str(&format!(" ({})", secret(handle)));
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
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
/// finds it by: its text and position (`secret/n12.0`). Anything else is returned as it is.
pub fn locate(conn: &rusqlite::Connection, url: String) -> crate::error::AppResult<String> {
    let id = url
        .strip_prefix(SCHEME)
        .and_then(|rest| rest.strip_prefix("secret/s"))
        .and_then(|id| id.parse::<i64>().ok());
    let Some(id) = id else { return Ok(url) };
    use crate::db::secrets::{self, Owner};
    Ok(match secrets::locate(conn, id)? {
        Some((Owner::Item(note), at)) => secret(&format!("n{note}.{at}")),
        Some((Owner::Project(project), at)) => secret(&format!("p{project}.{at}")),
        Some((Owner::Todo(todo), at)) => secret(&format!("t{todo}.{at}")),
        None => url,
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

    #[test]
    fn handles_get_their_links() {
        assert_eq!(
            annotate("Password: [n12.0], key [p3.1], not [x] or [n4"),
            "Password: [n12.0] (coffer://secret/n12.0), key [p3.1] (coffer://secret/p3.1), \
             not [x] or [n4"
        );
    }
}
