//! Merging projects from a backup into the vault: only ever adding. A project whose name
//! matches one in the vault (case aside) merges into it, folders matched by path; any other is
//! created. Notes are always added, a clashing title numbered ("Stripe 2"), never overwritten.
//! Todos and payments of a merged project come along; pins and settings don't.
//!
//! The backup's rows arrive re-sealed with the vault key (`backup::open_rows`). A preview runs
//! the same merge in a change that is rolled back, so it lists exactly what Apply would create.

use std::collections::{HashMap, HashSet};

use rusqlite::Connection;
use serde::Serialize;

use crate::{
    db::{
        Change, folders,
        items::{self, ItemRecord},
        payments::{self, PaymentRecord},
        projects,
        todos::{self, TodoRecord},
        vault::{self, FolderRow, ProjectRow, VaultRows},
    },
    error::AppResult,
    time::now_millis,
};

/// A project in the backup, for choosing what to merge.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    /// Its id in the backup.
    pub id: i64,
    pub name: String,
    pub notes: usize,
    /// A project of that name is in the vault: the merge adds to it.
    pub exists: bool,
}

pub fn candidates(conn: &Connection, rows: &VaultRows) -> AppResult<Vec<Candidate>> {
    let names: HashSet<String> = projects::list(conn)?
        .into_iter()
        .map(|p| p.name.to_lowercase())
        .collect();
    let mut list: Vec<Candidate> = rows
        .projects
        .iter()
        .map(|p| Candidate {
            id: p.id,
            name: p.name.clone(),
            notes: rows.items.iter().filter(|i| i.project_id == p.id).count(),
            exists: names.contains(&p.name.to_lowercase()),
        })
        .collect();
    list.sort_by_key(|c| c.name.to_lowercase());
    Ok(list)
}

/// What merging `chosen` would create, one line each (`New note Acme / Infra / Stripe`).
pub fn preview(conn: &Connection, rows: VaultRows, chosen: &[i64]) -> AppResult<Vec<String>> {
    let tx = Change::begin(conn)?;
    // Dropped without commit: rolled back.
    merge(&tx, rows, chosen)
}

/// Merges `chosen` (backup project ids) in one change.
pub fn apply(conn: &Connection, rows: VaultRows, chosen: &[i64]) -> AppResult<Vec<String>> {
    let tx = Change::begin(conn)?;
    let created = merge(&tx, rows, chosen)?;
    tx.commit()?;
    Ok(created)
}

fn merge(conn: &Connection, mut rows: VaultRows, chosen: &[i64]) -> AppResult<Vec<String>> {
    // The backup's secrets join the vault as new records, never as the vault's own.
    rows.forget_secret_ids();
    let now = now_millis();
    let chosen: HashSet<i64> = chosen.iter().copied().collect();
    let current = vault::dump(conn)?;
    let mut lines = Vec::new();
    let VaultRows {
        projects: backup_projects,
        folders: backup_folders,
        items: backup_items,
        todos: backup_todos,
        payments: backup_payments,
    } = rows;
    let mut project_ids: HashMap<i64, i64> = HashMap::new();
    let mut names: HashMap<i64, String> = HashMap::new();
    let mut list: Vec<ProjectRow> = backup_projects
        .into_iter()
        .filter(|p| chosen.contains(&p.id))
        .collect();
    list.sort_by_key(|p| p.name.to_lowercase());
    for project in list {
        let existing = current
            .projects
            .iter()
            .find(|p| p.name.to_lowercase() == project.name.to_lowercase());
        let id = match existing {
            Some(existing) => {
                // An empty overview takes the backup's; one with text is kept.
                if existing.readme.trim().is_empty() && !project.readme.trim().is_empty() {
                    let secrets = project.readme_secrets.as_ref();
                    projects::update_readme(conn, existing.id, &project.readme, secrets, now)?;
                    lines.push(format!("Overview of {}", existing.name));
                }
                names.insert(existing.id, existing.name.clone());
                existing.id
            }
            None => {
                let id = projects::insert(conn, &project.name, "", now)?;
                let secrets = project.readme_secrets.as_ref();
                projects::update_readme(conn, id, &project.readme, secrets, now)?;
                lines.push(format!("New project {}", project.name));
                names.insert(id, project.name.clone());
                id
            }
        };
        project_ids.insert(project.id, id);
    }

    // Folders, parents first, matched by name under the same (merged) parent.
    let mut folder_ids: HashMap<i64, i64> = HashMap::new();
    let mut paths: HashMap<i64, String> = HashMap::new();
    let mut taken: Vec<(i64, Option<i64>, String, i64)> = current
        .folders
        .iter()
        .map(|f| (f.project_id, f.parent_id, f.name.to_lowercase(), f.id))
        .collect();
    let mut pending: Vec<FolderRow> = backup_folders
        .into_iter()
        .filter(|f| project_ids.contains_key(&f.project_id))
        .collect();
    while !pending.is_empty() {
        let before = pending.len();
        let mut later = Vec::new();
        for folder in pending {
            let parent = match folder.parent_id {
                None => None,
                Some(p) => match folder_ids.get(&p) {
                    Some(id) => Some(*id),
                    None => {
                        later.push(folder);
                        continue;
                    }
                },
            };
            let project = project_ids[&folder.project_id];
            let at = match parent {
                Some(p) => paths[&p].clone(),
                None => names[&project].clone(),
            };
            let lower = folder.name.to_lowercase();
            let found = taken
                .iter()
                .find(|(pr, pa, name, _)| *pr == project && *pa == parent && *name == lower)
                .map(|t| t.3);
            let id = match found {
                Some(id) => id,
                None => {
                    let id = folders::insert(conn, project, parent, &folder.name, now)?;
                    taken.push((project, parent, lower, id));
                    lines.push(format!("New folder {at} / {}", folder.name));
                    id
                }
            };
            paths.insert(id, format!("{at} / {}", folder.name));
            folder_ids.insert(folder.id, id);
        }
        // A folder whose parent isn't in the backup would wait forever.
        if later.len() == before {
            break;
        }
        pending = later;
    }

    // Notes, always added; a title already in that place gets a number.
    let mut titles: HashSet<(i64, Option<i64>, String)> = current
        .items
        .iter()
        .map(|i| (i.project_id, i.folder_id, i.title.to_lowercase()))
        .collect();
    let mut item_ids: HashMap<i64, i64> = HashMap::new();
    for item in backup_items {
        let Some(&project) = project_ids.get(&item.project_id) else {
            continue;
        };
        let folder = item.folder_id.and_then(|f| folder_ids.get(&f).copied());
        let mut title = item.title.clone();
        let mut n = 2;
        while !titles.insert((project, folder, title.to_lowercase())) {
            title = format!("{} {n}", item.title);
            n += 1;
        }
        let record = ItemRecord {
            project_id: project,
            folder_id: folder,
            title: &title,
            body: &item.body,
            tags: &item.tags,
        };
        let id = items::insert(conn, &record, now)?;
        item_ids.insert(item.id, id);
        let at = match folder {
            Some(f) => paths[&f].clone(),
            None => names[&project].clone(),
        };
        lines.push(format!("New note {at} / {title}"));
    }

    for todo in backup_todos {
        let Some(&project) = todo.project_id.and_then(|p| project_ids.get(&p)) else {
            continue;
        };
        let record = TodoRecord {
            project_id: Some(project),
            item_id: todo.item_id.and_then(|i| item_ids.get(&i).copied()),
            title: &todo.title,
            description: &todo.description,
            secrets: todo.secrets.as_ref(),
            due_date: todo.due_date.as_deref(),
        };
        let id = todos::insert(conn, &record, now)?;
        if todo.done {
            todos::set_done(conn, id, true, now)?;
        }
        lines.push(format!("New todo {} / {}", names[&project], todo.title));
    }

    for payment in backup_payments {
        let Some(&project) = payment.project_id.and_then(|p| project_ids.get(&p)) else {
            continue;
        };
        let record = PaymentRecord {
            project_id: Some(project),
            name: &payment.name,
            currency: &payment.currency,
            cycle: &payment.cycle,
            start_date: &payment.start_date,
            cancel_date: payment.cancel_date.as_deref(),
        };
        let mut prices = payment.prices.iter();
        let first = prices.next().map_or(0, |(_, amount)| *amount);
        let id = payments::insert(conn, &record, first, now)?;
        for (from, amount) in prices {
            payments::update(conn, id, &record, Some((from.as_str(), *amount)), now)?;
        }
        lines.push(format!(
            "New payment {} / {}",
            names[&project], payment.name
        ));
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use zeroize::Zeroizing;

    use super::*;
    use crate::{
        backup,
        commands::sealing::{open_inline_with, open_with, seal_inline_with, seal_with},
        crypto::VaultKey,
        db::{items::Body, open_in_memory},
    };

    fn key(byte: u8) -> VaultKey {
        Zeroizing::new(vec![byte; 32])
    }

    fn note(conn: &Connection, project: i64, folder: Option<i64>, title: &str, body: Body) -> i64 {
        let record = ItemRecord {
            project_id: project,
            folder_id: folder,
            title,
            body: &body,
            tags: &["env/prod".to_string()],
        };
        items::insert(conn, &record, 1).unwrap()
    }

    /// A dev-like vault under `key`: Skyline / Servers / Hetzner (inline secret), Skyline / Vault
    /// (secure), a todo and a payment of Skyline, and an unrelated Other project.
    fn backup_rows(source_key: &VaultKey, vault_key: &VaultKey) -> VaultRows {
        let conn = open_in_memory();
        let skyline = projects::insert(&conn, "Skyline", "", 1).unwrap();
        let servers = folders::insert(&conn, skyline, None, "Servers", 1).unwrap();
        let (template, secrets) = seal_inline_with(source_key, "root: `!rescue-1122!`")
            .unwrap()
            .unwrap();
        let hetzner = note(
            &conn,
            skyline,
            Some(servers),
            "Hetzner",
            Body::Inline { template, secrets },
        );
        let secure = Body::Secure(seal_with(source_key, "whole secret").unwrap());
        note(&conn, skyline, None, "Vault", secure);
        let todo = TodoRecord {
            project_id: Some(skyline),
            item_id: Some(hetzner),
            title: "Rotate root",
            description: "",
            secrets: None,
            due_date: None,
        };
        todos::insert(&conn, &todo, 1).unwrap();
        let payment = PaymentRecord {
            project_id: Some(skyline),
            name: "Hetzner",
            currency: "EUR",
            cycle: "monthly",
            start_date: "2026-01-05",
            cancel_date: None,
        };
        let id = payments::insert(&conn, &payment, 1000, 1).unwrap();
        payments::update(&conn, id, &payment, Some(("2026-06-05", 1500)), 1).unwrap();
        let other = projects::insert(&conn, "Other", "", 1).unwrap();
        note(&conn, other, None, "Elsewhere", Body::Plain("x".into()));
        let json = backup::export(&conn, source_key).unwrap();
        backup::open_rows(&json, vault_key).unwrap()
    }

    fn text(conn: &Connection, key: &VaultKey, id: i64) -> String {
        let rows = vault::dump(conn).unwrap();
        let item = rows.items.iter().find(|i| i.id == id).unwrap();
        match &item.body {
            Body::Plain(text) => text.clone(),
            Body::Inline { template, secrets } => open_inline_with(key, template, secrets)
                .unwrap()
                .to_string(),
            Body::Secure(sealed) => open_with(key, sealed).unwrap().to_string(),
        }
    }

    fn skyline(rows: &VaultRows) -> i64 {
        rows.projects
            .iter()
            .find(|p| p.name == "Skyline")
            .unwrap()
            .id
    }

    #[test]
    fn merges_into_an_empty_vault_with_secrets_under_the_vault_key() {
        let (dev, real) = (key(7), key(9));
        let conn = open_in_memory();
        let rows = backup_rows(&dev, &real);
        let chosen = [skyline(&rows)];
        let names: Vec<String> = candidates(&conn, &rows)
            .unwrap()
            .iter()
            .map(|c| format!("{} {} {}", c.name, c.notes, c.exists))
            .collect();
        assert_eq!(names, ["Other 1 false", "Skyline 2 false"]);

        let preview = preview(&conn, backup_rows(&dev, &real), &chosen).unwrap();
        assert!(
            vault::dump(&conn).unwrap().projects.is_empty(),
            "preview wrote"
        );
        let lines = apply(&conn, rows, &chosen).unwrap();
        assert_eq!(lines, preview);
        assert!(
            lines.contains(&"New note Skyline / Servers / Hetzner".to_string()),
            "{lines:?}"
        );

        let dump = vault::dump(&conn).unwrap();
        assert_eq!(dump.projects.len(), 1, "Other wasn't chosen");
        let hetzner = dump.items.iter().find(|i| i.title == "Hetzner").unwrap();
        assert_eq!(text(&conn, &real, hetzner.id), "root: `!rescue-1122!`");
        let vault = dump.items.iter().find(|i| i.title == "Vault").unwrap();
        assert_eq!(text(&conn, &real, vault.id), "whole secret");
        assert_eq!(dump.todos[0].item_id, Some(hetzner.id));
        assert_eq!(dump.payments[0].prices.len(), 2);
    }

    #[test]
    fn merges_into_a_same_named_project_and_deletes_nothing() {
        let (dev, real) = (key(7), key(9));
        let conn = open_in_memory();
        let mine = projects::insert(&conn, "skyline", "Mine", 1).unwrap();
        let servers = folders::insert(&conn, mine, None, "servers", 1).unwrap();
        let kept = note(
            &conn,
            mine,
            Some(servers),
            "Hetzner",
            Body::Plain("my own".into()),
        );
        let rows = backup_rows(&dev, &real);
        assert!(
            candidates(&conn, &rows)
                .unwrap()
                .iter()
                .any(|c| c.name == "Skyline" && c.exists)
        );
        let chosen = [skyline(&rows)];
        let lines = apply(&conn, rows, &chosen).unwrap();
        assert!(
            !lines
                .iter()
                .any(|l| l.starts_with("New project") || l.starts_with("New folder"))
        );
        assert!(
            lines.contains(&"New note skyline / Servers / Hetzner 2".to_string()),
            "{lines:?}"
        );

        let dump = vault::dump(&conn).unwrap();
        assert_eq!((dump.projects.len(), dump.folders.len()), (1, 1));
        assert_eq!(dump.projects[0].readme, "Mine");
        assert_eq!(text(&conn, &real, kept), "my own");
        let added = dump.items.iter().find(|i| i.title == "Hetzner 2").unwrap();
        assert_eq!(added.folder_id, Some(servers));
        assert_eq!(text(&conn, &real, added.id), "root: `!rescue-1122!`");
        assert_eq!(dump.items.len(), 3);
    }
}
