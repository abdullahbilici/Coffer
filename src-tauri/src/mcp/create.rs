//! Create-only writes for `coffer --mcp`: new projects, folders and notes, each put in the
//! Inbox for the owner to accept or move. Nothing here edits, moves or deletes what exists,
//! and no secret value is taken in: where a secret goes, a note holds an empty one (`` `!!` ``)
//! that the owner fills in Coffer. All it writes is plain text, so it needs no key.

use rusqlite::Connection;
use serde_json::{Value, json};

use crate::{
    assistant::{draft::names_secret, tools::Spec},
    commands::required_name,
    db::{
        Change, folders, inbox,
        items::{self, Body, ItemRecord},
        pins::{PinKind, PinRef},
        projects,
    },
    error::{AppError, AppResult},
    links, secrets,
    time::now_millis,
};

/// An empty secret, for the owner to fill in.
const EMPTY_SECRET: &str = "`!!`";
const MAX_TEXT_LEN: usize = 100_000;

const NO_SECRETS: &str = "Secret values can't be written here. Leave `!!` where a secret goes \
(for example \"Password: `!!`\"); the owner fills it in Coffer.";

pub fn catalog() -> Vec<Spec> {
    let project = json!({
        "type": "string",
        "description": "Name or id of an existing project (create_project makes a new one).",
    });
    vec![
        Spec {
            name: "create_project",
            description: "Create a new project, with an optional markdown overview. It goes to \
the owner's Inbox. Never put a secret value in it: leave `!!` where a secret goes.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "overview": { "type": "string", "description": "Markdown." },
                },
                "required": ["name"],
            }),
        },
        Spec {
            name: "create_folder",
            description: "Create a new folder in a project, at its root or inside a folder. It \
goes to the owner's Inbox.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "project": project,
                    "name": { "type": "string" },
                    "parent_folder_id": { "type": "integer" },
                },
                "required": ["project", "name"],
            }),
        },
        Spec {
            name: "create_note",
            description: "Create a new note. Its body is markdown; fields are lines like \
\"URL: `https://…`\". Never write a secret value: leave an empty secret `!!` (\"Password: \
`!!`\") for the owner to fill in. It goes to the owner's Inbox. Existing notes are never \
changed.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "project": project,
                    "folder_id": { "type": "integer" },
                    "title": { "type": "string" },
                    "body": { "type": "string" },
                    "tags": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Like env/prod.",
                    },
                },
                "required": ["project", "title"],
            }),
        },
    ]
}

pub fn is_create_tool(name: &str) -> bool {
    catalog().iter().any(|spec| spec.name == name)
}

/// Runs a create tool in one change. Errors come back as "Error: …" text, like read tools'.
pub fn run(conn: &Connection, name: &str, args: &Value) -> String {
    let result = Change::begin(conn).map_err(AppError::from).and_then(|tx| {
        let text = create(&tx, name, args)?;
        tx.commit()?;
        Ok(text)
    });
    result.unwrap_or_else(|e| format!("Error: {e}"))
}

fn create(conn: &Connection, name: &str, args: &Value) -> AppResult<String> {
    let now = now_millis();
    match name {
        "create_project" => {
            let name = required_name(text(args, "name"), "Project name")?;
            let overview = plain_text(text(args, "overview"))?;
            let id = projects::insert(conn, &name, &overview, now)?;
            inbox::add(conn, entry(PinKind::Project, id), now)?;
            Ok(format!(
                "Created project {id} \"{name}\" in the Inbox: {}",
                links::project(id)
            ))
        }
        "create_folder" => {
            let project = find_project(conn, &args["project"])?;
            let parent = optional_id(args, "parent_folder_id")?;
            in_project(conn, parent, project)?;
            let name = required_name(text(args, "name"), "Folder name")?;
            let id = folders::insert(conn, project, parent, &name, now)?;
            inbox::add(conn, entry(PinKind::Folder, id), now)?;
            Ok(format!("Created folder {id} \"{name}\" in the Inbox"))
        }
        "create_note" => {
            let project = find_project(conn, &args["project"])?;
            let folder = optional_id(args, "folder_id")?;
            in_project(conn, folder, project)?;
            let title = required_name(text(args, "title"), "Title")?;
            let body = Body::Plain(plain_text(text(args, "body"))?);
            let tags: Vec<String> = args["tags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|t| t.as_str().map(str::to_string))
                .collect();
            let record = ItemRecord {
                project_id: project,
                folder_id: folder,
                title: &title,
                body: &body,
                tags: &items::normalize_tags(&tags),
            };
            let id = items::insert(conn, &record, now)?;
            inbox::add(conn, entry(PinKind::Item, id), now)?;
            Ok(format!(
                "Created note {id} \"{title}\" in the Inbox: {}",
                links::note(id)
            ))
        }
        _ => Err(AppError::Invalid(format!("Unknown tool {name}"))),
    }
}

fn entry(kind: PinKind, id: i64) -> PinRef {
    PinRef { kind, id }
}

fn text<'a>(args: &'a Value, key: &str) -> &'a str {
    args[key].as_str().unwrap_or_default()
}

fn optional_id(args: &Value, key: &str) -> AppResult<Option<i64>> {
    match &args[key] {
        Value::Null => Ok(None),
        Value::Number(n) => n.as_i64().map(Some).ok_or_else(|| bad_id(key)),
        Value::String(s) => s.trim().parse().map(Some).map_err(|_| bad_id(key)),
        _ => Err(bad_id(key)),
    }
}

fn bad_id(key: &str) -> AppError {
    AppError::Invalid(format!("{key} must be an id"))
}

/// An existing project by id or by name (case aside).
fn find_project(conn: &Connection, asked: &Value) -> AppResult<i64> {
    let list = projects::list(conn)?;
    let asked = match asked {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.trim().to_string(),
        _ => String::new(),
    };
    let by_id = asked
        .parse::<i64>()
        .ok()
        .filter(|id| list.iter().any(|p| p.id == *id));
    by_id
        .or_else(|| {
            list.iter()
                .find(|p| p.name.to_lowercase() == asked.to_lowercase())
                .map(|p| p.id)
        })
        .ok_or_else(|| {
            AppError::Invalid(format!(
                "No project \"{asked}\". Create it first with create_project."
            ))
        })
}

fn in_project(conn: &Connection, folder: Option<i64>, project: i64) -> AppResult<()> {
    match folder {
        Some(folder) if folders::project_of(conn, folder)? != project => Err(AppError::Invalid(
            "That folder belongs to another project".to_string(),
        )),
        _ => Ok(()),
    }
}

/// Markdown with no secret value in it: no `` `!value!` `` span, and no line whose label names
/// a secret (Password, Token, API key…) with anything but an empty secret after it.
fn plain_text(text: &str) -> AppResult<String> {
    if text.len() > MAX_TEXT_LEN {
        return Err(AppError::Invalid("That text is too long".to_string()));
    }
    if !secrets::extract(text).1.is_empty() {
        return Err(AppError::Invalid(NO_SECRETS.to_string()));
    }
    for line in text.lines() {
        let Some((label, value)) = line.split_once(':') else {
            continue;
        };
        let label = label.trim_start_matches(['-', '*', '#', '|', ' ']);
        let value = value.trim();
        if names_secret(label) && !value.is_empty() && value != EMPTY_SECRET {
            return Err(AppError::Invalid(NO_SECRETS.to_string()));
        }
    }
    Ok(text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{open_in_memory, vault};

    fn vault_with_note() -> Connection {
        let conn = open_in_memory();
        let acme = projects::insert(&conn, "Acme", "Keep this", 1).unwrap();
        let body = Body::Plain("URL: `https://panel.example`".into());
        let record = ItemRecord {
            project_id: acme,
            folder_id: None,
            title: "Panel",
            body: &body,
            tags: &[],
        };
        items::insert(&conn, &record, 1).unwrap();
        conn
    }

    /// Titles, bodies and places of everything stored, to compare before and after.
    fn snapshot(conn: &Connection) -> Vec<String> {
        let rows = vault::dump(conn).unwrap();
        let mut out: Vec<String> = rows
            .projects
            .iter()
            .map(|p| format!("p{} {} {}", p.id, p.name, p.readme))
            .collect();
        out.extend(
            rows.folders
                .iter()
                .map(|f| format!("f{} {} {} {:?}", f.id, f.name, f.project_id, f.parent_id)),
        );
        out.extend(rows.items.iter().map(|i| {
            let body = match &i.body {
                Body::Plain(text) => text.clone(),
                _ => "sealed".to_string(),
            };
            format!(
                "n{} {} {} {:?} {body}",
                i.id, i.title, i.project_id, i.folder_id
            )
        }));
        out
    }

    #[test]
    fn only_creates_never_edits_moves_or_deletes() {
        for spec in catalog() {
            assert!(spec.name.starts_with("create_"), "{}", spec.name);
            let properties = spec.parameters["properties"].as_object().unwrap();
            assert!(!properties.contains_key("id"), "{} takes an id", spec.name);
        }
        let conn = vault_with_note();
        let before = snapshot(&conn);
        for (name, args) in [
            ("update_note", json!({ "id": 1, "title": "Hacked" })),
            ("delete_note", json!({ "id": 1 })),
            ("move_note", json!({ "id": 1, "project": "Acme" })),
        ] {
            assert!(run(&conn, name, &args).starts_with("Error: Unknown tool"));
        }
        // An id where none belongs changes nothing that exists: the note is a new one.
        let created = run(
            &conn,
            "create_note",
            &json!({ "id": 1, "project": "Acme", "title": "Panel", "body": "other" }),
        );
        assert!(created.starts_with("Created note 2"), "{created}");
        let after = snapshot(&conn);
        assert_eq!(&after[..before.len()], &before[..]);
        assert_eq!(after.len(), before.len() + 1);
    }

    #[test]
    fn no_secret_value_gets_in() {
        let conn = vault_with_note();
        for body in [
            "Key: `!sk_live_123!`",
            "Password: hunter2",
            "- **API key**: abc",
            "şifre: Kedi123",
        ] {
            let result = run(
                &conn,
                "create_note",
                &json!({ "project": "Acme", "title": "Stripe", "body": body }),
            );
            assert!(
                result.starts_with("Error: Secret values"),
                "{body}: {result}"
            );
        }
        let overview = run(
            &conn,
            "create_project",
            &json!({ "name": "Kuzey", "overview": "Token: `!t0k3n!`" }),
        );
        assert!(overview.starts_with("Error:"));
        assert_eq!(projects::list(&conn).unwrap().len(), 1);

        let ok = run(
            &conn,
            "create_note",
            &json!({
                "project": "acme",
                "title": "Stripe",
                "body": "URL: `https://dashboard.stripe.com`\nPassword: `!!`",
                "tags": ["billing"],
            }),
        );
        assert!(ok.contains("coffer://note/2"), "{ok}");
        let stored = items::get(&conn, 2).unwrap();
        assert_eq!(
            stored.body.as_deref(),
            Some("URL: `https://dashboard.stripe.com`\nPassword: `!!`")
        );
        assert_eq!(inbox::list(&conn).unwrap(), vec![entry(PinKind::Item, 2)]);
    }

    #[test]
    fn folders_and_projects_land_in_the_inbox() {
        let conn = vault_with_note();
        assert!(run(&conn, "create_project", &json!({ "name": "Kuzey" })).contains("project 2"));
        let folder = run(
            &conn,
            "create_folder",
            &json!({ "project": 2, "name": "Infra" }),
        );
        assert!(folder.starts_with("Created folder 1"), "{folder}");
        let wrong = run(
            &conn,
            "create_note",
            &json!({ "project": "Acme", "folder_id": 1, "title": "X" }),
        );
        assert!(wrong.contains("another project"), "{wrong}");
        assert!(
            run(
                &conn,
                "create_note",
                &json!({ "project": "Nope", "title": "X" })
            )
            .starts_with("Error: No project")
        );
        assert_eq!(
            inbox::list(&conn).unwrap(),
            vec![entry(PinKind::Project, 2), entry(PinKind::Folder, 1)]
        );
    }
}
