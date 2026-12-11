//! A masked copy on disk: one folder per project (its `README.md` the overview), one folder per
//! folder, one `.md` file per note, and `_Coffer/` with the manifest and the todos and payments
//! for context. A note's front matter holds its id, tags and whether it is secure, and its
//! title when the file name can't (a `/` in it, or a clash):
//!
//! ```text
//! ---
//! id: 12
//! link: coffer://note/12
//! tags: env/prod, billing
//! ---
//! Key: `!{{s:n12.0:3f9a1c2e}}!`
//! ```

use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

use super::{FolderDir, Manifest, Masked, NoteFile, ProjectDir};
use crate::{
    error::{AppError, AppResult},
    links, time,
};

const META_DIR: &str = "_Coffer";
const MANIFEST: &str = "export.json";
const README: &str = "README.md";
const FENCE: &str = "---\n";

/// A name as a file or folder name: no `/`, `:` or leading dot.
pub fn file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '/' | ':' | '\\' => '-',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let cleaned = cleaned.trim().trim_start_matches('.').trim();
    if cleaned.is_empty() {
        "Untitled".to_string()
    } else {
        cleaned.to_string()
    }
}

/// `name`, or `name 2`, `name 3`… so it differs from everything in `used` (case aside, as on
/// macOS disks).
fn unique(name: &str, extension: &str, used: &mut HashSet<String>) -> String {
    let mut candidate = format!("{name}{extension}");
    let mut n = 2;
    while !used.insert(candidate.to_lowercase()) {
        candidate = format!("{name} {n}{extension}");
        n += 1;
    }
    candidate
}

/// Writes the copy into a new folder inside `parent` and returns it.
pub fn write(parent: &Path, copy: &Masked) -> AppResult<PathBuf> {
    let today = time::local_today("yyyy-MM-dd");
    let mut root = parent.join(format!("Coffer masked {today}"));
    let mut n = 2;
    while root.exists() {
        root = parent.join(format!("Coffer masked {today} {n}"));
        n += 1;
    }
    let meta = root.join(META_DIR);
    fs::create_dir_all(&meta)?;
    let manifest = serde_json::to_vec_pretty(&copy.manifest).expect("a manifest always serializes");
    fs::write(meta.join(MANIFEST), manifest)?;
    fs::write(meta.join("todos.md"), &copy.todos)?;
    fs::write(meta.join("payments.md"), &copy.payments)?;
    let mut used = HashSet::from([META_DIR.to_lowercase()]);
    for project in &copy.projects {
        let dir = root.join(unique(&file_name(&project.name), "", &mut used));
        fs::create_dir(&dir)?;
        let id = project
            .id
            .map(|id| format!("id: {id}\nlink: {}\n", links::project(id)))
            .unwrap_or_default();
        fs::write(dir.join(README), front_matter(&id, &project.overview))?;
        let mut taken = HashSet::from([README.to_lowercase()]);
        write_contents(&dir, &project.folders, &project.notes, &mut taken)?;
    }
    Ok(root)
}

fn write_contents(
    dir: &Path,
    folders: &[FolderDir],
    notes: &[NoteFile],
    used: &mut HashSet<String>,
) -> AppResult<()> {
    for folder in folders {
        let path = dir.join(unique(&file_name(&folder.name), "", used));
        fs::create_dir(&path)?;
        write_contents(&path, &folder.folders, &folder.notes, &mut HashSet::new())?;
    }
    for note in notes {
        let stem = file_name(&note.title);
        let name = unique(&stem, ".md", used);
        let mut lines = note
            .id
            .map(|id| format!("id: {id}\nlink: {}\n", links::note(id)))
            .unwrap_or_default();
        if name != format!("{stem}.md") || stem != note.title {
            lines.push_str(&format!("title: {}\n", note.title));
        }
        if !note.tags.is_empty() {
            lines.push_str(&format!("tags: {}\n", note.tags.join(", ")));
        }
        if note.secure {
            lines.push_str("secure: true\n");
        }
        fs::write(dir.join(name), front_matter(&lines, &note.body))?;
    }
    Ok(())
}

fn front_matter(lines: &str, body: &str) -> String {
    if lines.is_empty() {
        body.to_string()
    } else {
        format!("{FENCE}{lines}{FENCE}{body}")
    }
}

/// Reads a copy back from its folder (the one `write` made, edited).
pub fn read(root: &Path) -> AppResult<Masked> {
    let manifest = fs::read(root.join(META_DIR).join(MANIFEST))
        .map_err(|_| AppError::Invalid("Choose the folder of a masked copy".to_string()))?;
    let manifest: Manifest = serde_json::from_slice(&manifest)
        .map_err(|_| AppError::Invalid("The copy's manifest is damaged".to_string()))?;
    let mut projects = Vec::new();
    for (name, path) in entries(root)? {
        if name == META_DIR {
            continue;
        }
        if !path.is_dir() {
            return Err(AppError::Invalid(format!(
                "{name} isn't in a project folder"
            )));
        }
        let mut id = None;
        let mut overview = String::new();
        let readme = entries(&path)?
            .into_iter()
            .find(|(n, p)| n.eq_ignore_ascii_case(README) && p.is_file());
        if let Some((_, readme)) = &readme {
            let (fields, body) = parse(readme)?;
            for (key, value) in fields {
                match key.as_str() {
                    "id" => id = Some(number(readme, &value)?),
                    "link" => {}
                    _ => return Err(unknown_field(readme, &key)),
                }
            }
            overview = body;
        }
        let (folders, notes) = read_contents(&path, readme.as_ref().map(|(n, _)| n.as_str()))?;
        projects.push(ProjectDir {
            id,
            name,
            overview,
            folders,
            notes,
        });
    }
    Ok(Masked {
        manifest,
        projects,
        todos: String::new(),
        payments: String::new(),
    })
}

/// Visible entries of a folder, by name.
fn entries(dir: &Path) -> AppResult<Vec<(String, PathBuf)>> {
    let mut list = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with('.') {
            list.push((name, entry.path()));
        }
    }
    list.sort();
    Ok(list)
}

fn read_contents(dir: &Path, skip: Option<&str>) -> AppResult<(Vec<FolderDir>, Vec<NoteFile>)> {
    let mut folders = Vec::new();
    let mut notes = Vec::new();
    for (name, path) in entries(dir)? {
        if Some(name.as_str()) == skip {
            continue;
        }
        if path.is_dir() {
            let (children, inside) = read_contents(&path, None)?;
            folders.push(FolderDir {
                name,
                folders: children,
                notes: inside,
            });
            continue;
        }
        let Some(stem) = name.strip_suffix(".md") else {
            return Err(AppError::Invalid(format!(
                "{} isn't a note: notes are .md files",
                path.display()
            )));
        };
        let (fields, body) = parse(&path)?;
        let mut note = NoteFile {
            id: None,
            title: stem.to_string(),
            tags: Vec::new(),
            secure: false,
            body,
        };
        for (key, value) in fields {
            match key.as_str() {
                "id" => note.id = Some(number(&path, &value)?),
                "title" => note.title = value,
                "link" => {}
                "tags" => {
                    note.tags = value
                        .split(',')
                        .map(|t| t.trim().to_string())
                        .filter(|t| !t.is_empty())
                        .collect()
                }
                "secure" => note.secure = value == "true",
                _ => return Err(unknown_field(&path, &key)),
            }
        }
        notes.push(note);
    }
    Ok((folders, notes))
}

/// The front matter's `key: value` lines and the body after it.
fn parse(path: &Path) -> AppResult<(Vec<(String, String)>, String)> {
    let text = fs::read_to_string(path)?;
    let Some(rest) = text.strip_prefix(FENCE) else {
        return Ok((Vec::new(), text));
    };
    let (head, body) = match rest.find("\n---\n") {
        Some(end) => (&rest[..end], &rest[end + 1 + FENCE.len()..]),
        None => match rest.strip_suffix("\n---") {
            Some(head) => (head, ""),
            None => {
                return Err(AppError::Invalid(format!(
                    "{}: the front matter has no closing ---",
                    path.display()
                )));
            }
        },
    };
    let mut fields = Vec::new();
    for line in head.lines().filter(|l| !l.trim().is_empty()) {
        let (key, value) = line
            .split_once(':')
            .ok_or_else(|| AppError::Invalid(format!("{}: can't read “{line}”", path.display())))?;
        fields.push((key.trim().to_string(), value.trim().to_string()));
    }
    Ok((fields, body.to_string()))
}

fn number(path: &Path, value: &str) -> AppResult<i64> {
    value
        .parse()
        .map_err(|_| AppError::Invalid(format!("{}: “{value}” isn't an id", path.display())))
}

fn unknown_field(path: &Path, key: &str) -> AppError {
    AppError::Invalid(format!("{}: unknown field “{key}”", path.display()))
}
