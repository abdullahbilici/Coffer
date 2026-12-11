//! Masked export and import: the vault as a folder of markdown files whose secrets are
//! placeholders, so it can be reorganised elsewhere (by hand, or by a model the owner trusts
//! with the rest) and brought back. `files` reads and writes the folder; this module plans and
//! applies.
//!
//! Every secret becomes `{{s:<handle>:<mac>}}`: `n12.0` is secret 0 of note 12, `p3.0` one in
//! project 3's overview, `t4.0` one in todo 4's description and `n12` the whole body of secure
//! note 12. The MAC (HMAC-SHA256 with the vault key, 8 hex digits) makes placeholders
//! unforgeable, so a typo can't quietly move the wrong secret: an import takes only the ones
//! this vault issued and puts the vault's value back, wherever the placeholder moved. No value
//! ever leaves the vault.
//!
//! An import is planned first (the preview) and applied in one change. Notes are matched by
//! the id in their front matter, projects by their `README.md`'s, folders by name and place.
//! A note the export had whose file is gone is deleted; folders left empty that way go too.
//! Notes created after the export, and projects the folder leaves out, stay as they are. An
//! import that would lose a secret, or that holds a placeholder it can't resolve, is refused.
//! Todos and payments come along for context only.

pub mod files;

use std::collections::{HashMap, HashSet};

use hmac::{Hmac, KeyInit, Mac};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::{
    commands::{
        required_name,
        sealing::{open_spans, open_with, previous_spans, reseal_inline_with, seal_with},
    },
    crypto::VaultKey,
    db::{
        Change, folders,
        items::{self, Body, ItemRecord},
        projects,
        secrets::{Owner, Spans},
        vault::{self, FolderRow, ItemRow, ProjectRow, VaultRows},
    },
    error::{AppError, AppResult},
    secrets,
    time::now_millis,
};

const FORMAT: &str = "coffer-masked";
const VERSION: u32 = 2;
const OPEN: &str = "{{s:";
const CLOSE: &str = "}}";

/// What the export knew: checked by an import to tell what changed since.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub format: String,
    pub version: u32,
    pub exported_at: i64,
    /// Changes whenever the vault's masked content does.
    pub fingerprint: String,
    /// Every note the export wrote: one of these whose file is gone is deleted.
    pub notes: Vec<i64>,
}

/// A project folder: its `README.md` is the overview (and holds the id).
#[derive(Debug, Serialize)]
pub struct ProjectDir {
    pub id: Option<i64>,
    pub name: String,
    pub overview: String,
    pub folders: Vec<FolderDir>,
    pub notes: Vec<NoteFile>,
}

#[derive(Debug, Serialize)]
pub struct FolderDir {
    pub name: String,
    pub folders: Vec<FolderDir>,
    pub notes: Vec<NoteFile>,
}

#[derive(Debug, Serialize)]
pub struct NoteFile {
    pub id: Option<i64>,
    pub title: String,
    pub tags: Vec<String>,
    /// The whole body is one secret.
    pub secure: bool,
    pub body: String,
}

/// A masked copy, as written or as read back.
pub struct Masked {
    pub manifest: Manifest,
    pub projects: Vec<ProjectDir>,
    /// Markdown for context, never imported.
    pub todos: String,
    pub payments: String,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn mac(key: &VaultKey, handle: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(b"coffer-masked:");
    mac.update(handle.as_bytes());
    hex(&mac.finalize().into_bytes()[..4])
}

fn placeholder(key: &VaultKey, handle: &str) -> String {
    format!("{OPEN}{handle}:{}{CLOSE}", mac(key, handle))
}

/// A template with each `` `!n!` `` marker as the secret placeholder of `letter``id`.`n`.
fn mask_template(key: &VaultKey, letter: char, id: i64, template: &str) -> String {
    secrets::replace_markers(template, |i| {
        format!("`!{}!`", placeholder(key, &format!("{letter}{id}.{i}")))
    })
}

/// A note's body as the copy shows it, and whether it is secure.
fn masked_body(key: &VaultKey, item: &ItemRow) -> (bool, String) {
    match &item.body {
        Body::Plain(text) => (false, text.clone()),
        Body::Inline { template, .. } => (false, mask_template(key, 'n', item.id, template)),
        Body::Secure(_) => (true, placeholder(key, &format!("n{}", item.id))),
    }
}

fn masked_overview(key: &VaultKey, project: &ProjectRow) -> String {
    match project.readme_secrets {
        Some(_) => mask_template(key, 'p', project.id, &project.readme),
        None => project.readme.clone(),
    }
}

fn by_name<T>(list: &mut [&T], name: impl Fn(&T) -> &str) {
    list.sort_by_key(|row| name(row).to_lowercase());
}

/// The vault as a masked copy. Reads no secret: placeholders come from templates and ids.
pub fn export(conn: &Connection, key: &VaultKey) -> AppResult<Masked> {
    let rows = vault::dump(conn)?;
    let mut list: Vec<&ProjectRow> = rows.projects.iter().collect();
    by_name(&mut list, |p| &p.name);
    let tree = Tree::new(&rows);
    let projects: Vec<ProjectDir> = list
        .into_iter()
        .map(|p| ProjectDir {
            id: Some(p.id),
            name: p.name.clone(),
            overview: masked_overview(key, p),
            folders: tree.folders(key, p.id, None),
            notes: tree.notes(key, p.id, None),
        })
        .collect();
    let names: HashMap<i64, &str> = rows
        .projects
        .iter()
        .map(|p| (p.id, p.name.as_str()))
        .collect();
    let project = |id: Option<i64>| {
        id.and_then(|id| names.get(&id).copied())
            .unwrap_or("General")
    };
    let mut todos = String::from("# Todos\n");
    for t in &rows.todos {
        let description = match t.secrets {
            Some(_) => mask_template(key, 't', t.id, &t.description),
            None => t.description.clone(),
        };
        let done = if t.done { "x" } else { " " };
        let due = t
            .due_date
            .as_deref()
            .map_or(String::new(), |d| format!(", due {d}"));
        todos.push_str(&format!(
            "\n- [{done}] {} ({}{due})\n",
            t.title,
            project(t.project_id)
        ));
        for line in description.lines().filter(|l| !l.trim().is_empty()) {
            todos.push_str(&format!("  {line}\n"));
        }
    }
    let mut payments = String::from("# Payments\n\n");
    for p in &rows.payments {
        let price = p.prices.last().map_or(0, |(_, amount)| *amount);
        let ends = p
            .cancel_date
            .as_deref()
            .map_or(String::new(), |d| format!(", until {d}"));
        payments.push_str(&format!(
            "- {} ({}): {}.{:02} {} {}, from {}{ends}\n",
            p.name,
            project(p.project_id),
            price / 100,
            price % 100,
            p.currency,
            p.cycle,
            p.start_date,
        ));
    }
    let manifest = Manifest {
        format: FORMAT.to_string(),
        version: VERSION,
        exported_at: now_millis(),
        fingerprint: fingerprint(&projects, &todos),
        notes: rows.items.iter().map(|i| i.id).collect(),
    };
    Ok(Masked {
        manifest,
        projects,
        todos,
        payments,
    })
}

fn fingerprint(projects: &[ProjectDir], todos: &str) -> String {
    let content = serde_json::to_vec(&(projects, todos)).expect("a masked vault always serializes");
    hex(&Sha256::digest(&content)[..8])
}

/// The vault's folders and notes by where they sit.
struct Tree<'a> {
    folders: HashMap<(i64, Option<i64>), Vec<&'a FolderRow>>,
    items: HashMap<(i64, Option<i64>), Vec<&'a ItemRow>>,
}

impl<'a> Tree<'a> {
    fn new(rows: &'a VaultRows) -> Self {
        let mut folders: HashMap<_, Vec<_>> = HashMap::new();
        for f in &rows.folders {
            folders
                .entry((f.project_id, f.parent_id))
                .or_default()
                .push(f);
        }
        let mut items: HashMap<_, Vec<_>> = HashMap::new();
        for i in &rows.items {
            items
                .entry((i.project_id, i.folder_id))
                .or_default()
                .push(i);
        }
        Self { folders, items }
    }

    fn folders(&self, key: &VaultKey, project: i64, parent: Option<i64>) -> Vec<FolderDir> {
        let mut list = self
            .folders
            .get(&(project, parent))
            .cloned()
            .unwrap_or_default();
        by_name(&mut list, |f| &f.name);
        list.into_iter()
            .map(|f| FolderDir {
                name: f.name.clone(),
                folders: self.folders(key, project, Some(f.id)),
                notes: self.notes(key, project, Some(f.id)),
            })
            .collect()
    }

    fn notes(&self, key: &VaultKey, project: i64, folder: Option<i64>) -> Vec<NoteFile> {
        let mut list = self
            .items
            .get(&(project, folder))
            .cloned()
            .unwrap_or_default();
        by_name(&mut list, |i| &i.title);
        list.into_iter()
            .map(|i| {
                let (secure, body) = masked_body(key, i);
                NoteFile {
                    id: Some(i.id),
                    title: i.title.clone(),
                    tags: i.tags.clone(),
                    secure,
                    body,
                }
            })
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Project,
    Folder,
    Note,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    New,
    Move,
    Rename,
    Edit,
    Delete,
}

/// One project, folder or note the import changes.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub kind: Kind,
    pub actions: Vec<Action>,
    /// Where it ends up (or, deleted, where it was), e.g. `Acme / Infra / Stripe`.
    pub path: String,
    /// Where it was, when it moves or is renamed.
    pub from: Option<String>,
}

/// What an import would do, for the preview.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    /// Names this exact plan; applying checks it so nothing changes between preview and apply.
    pub token: String,
    pub changes: Vec<Entry>,
    /// What the copy leaves out that stays as it is: projects it has no folder for, notes
    /// made after the export, folders that still hold such notes.
    pub kept: Vec<String>,
    /// The vault changed since the export.
    pub vault_changed: bool,
}

/// A project or folder that exists, or the n-th one the import creates.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ref {
    Id(i64),
    New(usize),
}

enum Op {
    CreateProject {
        slot: usize,
        name: String,
        overview: String,
    },
    RenameProject(i64, String),
    SetOverview(i64, String),
    CreateFolder {
        slot: usize,
        project: Ref,
        parent: Option<Ref>,
        name: String,
    },
    SaveNote {
        id: Option<i64>,
        project: Ref,
        folder: Option<Ref>,
        title: String,
        tags: Vec<String>,
        /// The masked body and whether it is secure; `None` keeps the stored one.
        body: Option<(String, bool)>,
    },
    DeleteNote(i64),
    DeleteFolder(i64),
}

impl Op {
    fn is_delete(&self) -> bool {
        matches!(self, Op::DeleteNote(_) | Op::DeleteFolder(_))
    }
}

/// Secret values from the vault, decrypted once per source.
struct Values<'a> {
    key: &'a VaultKey,
    rows: &'a VaultRows,
    spans: HashMap<(char, i64), Zeroizing<Vec<String>>>,
}

impl Values<'_> {
    /// `handle` has passed `is_handle`.
    fn value(&mut self, handle: &str) -> AppResult<Zeroizing<String>> {
        let missing = || AppError::Invalid(format!("No secret {handle} in this vault"));
        let letter = handle.chars().next().ok_or_else(missing)?;
        let (id, index) = match handle[1..].split_once('.') {
            Some((id, index)) => (id, Some(index)),
            None => (&handle[1..], None),
        };
        let id: i64 = id.parse().map_err(|_| missing())?;
        let Some(index) = index else {
            // A secure note's whole body.
            let item = self.rows.items.iter().find(|i| i.id == id);
            return match item.map(|i| &i.body) {
                Some(Body::Secure(sealed)) if letter == 'n' => open_with(self.key, sealed),
                _ => Err(missing()),
            };
        };
        let index: usize = index.parse().map_err(|_| missing())?;
        if !self.spans.contains_key(&(letter, id)) {
            let sealed: Option<&Spans> = match letter {
                'n' => self
                    .rows
                    .items
                    .iter()
                    .find(|i| i.id == id)
                    .and_then(|i| match &i.body {
                        Body::Inline { secrets, .. } => Some(secrets),
                        _ => None,
                    }),
                'p' => self
                    .rows
                    .projects
                    .iter()
                    .find(|p| p.id == id)
                    .and_then(|p| p.readme_secrets.as_ref()),
                't' => self
                    .rows
                    .todos
                    .iter()
                    .find(|t| t.id == id)
                    .and_then(|t| t.secrets.as_ref()),
                _ => None,
            };
            let spans = open_spans(self.key, sealed.ok_or_else(missing)?)?;
            self.spans.insert((letter, id), spans);
        }
        let value = self.spans[&(letter, id)].get(index).ok_or_else(missing)?;
        Ok(Zeroizing::new(value.clone()))
    }
}

/// `n12`, `n12.0`, `p3.0` or `t4.0`.
fn is_handle(text: &str) -> bool {
    let Some(rest) = text.strip_prefix(['n', 'p', 't']) else {
        return false;
    };
    let (id, index) = rest.split_once('.').unwrap_or((rest, "0"));
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    digits(id) && digits(index) && (text.starts_with('n') || rest.contains('.'))
}

/// The handles of the placeholders in a masked text, unchecked.
fn handles_in(masked: &str, into: &mut HashSet<String>) {
    let mut rest = masked;
    while let Some(start) = rest.find(OPEN) {
        let after = &rest[start + OPEN.len()..];
        let Some(end) = after.find(CLOSE) else { break };
        if let Some((handle, _)) = after[..end].rsplit_once(':') {
            into.insert(handle.to_string());
        }
        rest = &after[end + CLOSE.len()..];
    }
}

/// A stored name that the copy shows as `shown`: equal, or written as a file name could hold it.
fn same_name(stored: &str, shown: &str) -> bool {
    stored == shown || files::file_name(stored) == shown
}

struct Planner<'a> {
    key: &'a VaultKey,
    rows: &'a VaultRows,
    exported: HashSet<i64>,
    values: Values<'a>,
    projects: HashMap<i64, &'a ProjectRow>,
    folders: HashMap<i64, &'a FolderRow>,
    items: HashMap<i64, &'a ItemRow>,
    ops: Vec<Op>,
    changes: Vec<Entry>,
    claimed: HashSet<(Kind, i64)>,
    slots: usize,
    /// Handles the vault holds once the import is applied.
    referenced: HashSet<String>,
}

impl<'a> Planner<'a> {
    fn new(key: &'a VaultKey, rows: &'a VaultRows, exported: &[i64]) -> Self {
        Self {
            key,
            rows,
            exported: exported.iter().copied().collect(),
            values: Values {
                key,
                rows,
                spans: HashMap::new(),
            },
            projects: rows.projects.iter().map(|p| (p.id, p)).collect(),
            folders: rows.folders.iter().map(|f| (f.id, f)).collect(),
            items: rows.items.iter().map(|i| (i.id, i)).collect(),
            ops: Vec::new(),
            changes: Vec::new(),
            claimed: HashSet::new(),
            slots: 0,
            referenced: HashSet::new(),
        }
    }

    fn slot(&mut self) -> usize {
        self.slots += 1;
        self.slots - 1
    }

    /// Each id may appear once in the copy.
    fn claim(&mut self, kind: Kind, id: i64) -> AppResult<()> {
        if self.claimed.insert((kind, id)) {
            Ok(())
        } else {
            Err(AppError::Invalid(format!(
                "{} {id} appears twice in the copy",
                kind_name(kind)
            )))
        }
    }

    fn unknown(kind: Kind, id: i64) -> AppError {
        AppError::Invalid(format!(
            "No {} {id} in this vault",
            kind_name(kind).to_lowercase()
        ))
    }

    /// Checks a placeholder's MAC and returns its handle.
    fn verify(&mut self, inner: &str) -> AppResult<String> {
        let changed = || {
            AppError::Invalid(format!(
                "A secret placeholder was changed: {OPEN}{inner}{CLOSE}"
            ))
        };
        let (handle, given) = inner.rsplit_once(':').ok_or_else(changed)?;
        if !is_handle(handle) || mac(self.key, handle) != given {
            return Err(changed());
        }
        self.referenced.insert(handle.to_string());
        Ok(handle.to_string())
    }

    /// The text with every placeholder replaced by its value from the vault. Outside a secure
    /// note a placeholder must be a whole `` `!…!` `` secret, so its value stays sealed.
    fn unmask(&mut self, text: &str, secure: bool) -> AppResult<Zeroizing<String>> {
        if secure {
            let mut out = Zeroizing::new(String::with_capacity(text.len()));
            let mut rest = text;
            while let Some(start) = rest.find(OPEN) {
                out.push_str(&rest[..start]);
                let after = &rest[start + OPEN.len()..];
                let end = after.find(CLOSE).ok_or_else(|| {
                    AppError::Invalid("A secret placeholder is cut short".to_string())
                })?;
                let handle = self.verify(&after[..end])?;
                out.push_str(&self.values.value(&handle)?);
                rest = &after[end + CLOSE.len()..];
            }
            out.push_str(rest);
            return Ok(out);
        }
        let whole =
            || AppError::Invalid("A secret placeholder must be a whole `!…!` secret".to_string());
        let (template, spans) = secrets::extract(text);
        if template.contains(OPEN) {
            return Err(whole());
        }
        let mut values = Zeroizing::new(Vec::with_capacity(spans.len()));
        for span in spans {
            match span.strip_prefix(OPEN).and_then(|s| s.strip_suffix(CLOSE)) {
                Some(inner) => {
                    let handle = self.verify(inner)?;
                    if !handle.contains('.') {
                        return Err(AppError::Invalid(format!(
                            "The secure note {handle} can only be the body of a secure note"
                        )));
                    }
                    values.push(self.values.value(&handle)?.to_string());
                }
                None if span.contains(OPEN) => return Err(whole()),
                None => values.push(span),
            }
        }
        Ok(Zeroizing::new(secrets::restore(&template, &values)))
    }

    fn project_path(&self, id: i64) -> String {
        self.projects
            .get(&id)
            .map_or_else(String::new, |p| p.name.clone())
    }

    fn folder_path(&self, id: i64) -> String {
        let Some(folder) = self.folders.get(&id) else {
            return String::new();
        };
        let parent = match folder.parent_id {
            Some(parent) => self.folder_path(parent),
            None => self.project_path(folder.project_id),
        };
        format!("{parent} / {}", folder.name)
    }

    fn note_path(&self, item: &ItemRow) -> String {
        let parent = match item.folder_id {
            Some(folder) => self.folder_path(folder),
            None => self.project_path(item.project_id),
        };
        format!("{parent} / {}", item.title)
    }

    fn change(&mut self, kind: Kind, actions: Vec<Action>, path: String, from: Option<String>) {
        if !actions.is_empty() {
            self.changes.push(Entry {
                kind,
                actions,
                path,
                from,
            });
        }
    }

    fn project(&mut self, dir: &ProjectDir) -> AppResult<()> {
        // A project folder without its README.md still matches the project of that name.
        let id = dir.id.or_else(|| {
            self.rows
                .projects
                .iter()
                .find(|p| {
                    same_name(&p.name, &dir.name) && !self.claimed.contains(&(Kind::Project, p.id))
                })
                .map(|p| p.id)
        });
        let (project, path) = match id {
            Some(id) => {
                let row = *self
                    .projects
                    .get(&id)
                    .ok_or_else(|| Self::unknown(Kind::Project, id))?;
                self.claim(Kind::Project, id)?;
                let mut actions = Vec::new();
                let name = if same_name(&row.name, &dir.name) {
                    row.name.clone()
                } else {
                    let name = required_name(&dir.name, "Project name")?;
                    self.ops.push(Op::RenameProject(id, name.clone()));
                    actions.push(Action::Rename);
                    name
                };
                self.unmask(&dir.overview, false)?;
                if dir.overview != masked_overview(self.key, row) {
                    self.ops.push(Op::SetOverview(id, dir.overview.clone()));
                    actions.push(Action::Edit);
                }
                let from = actions.contains(&Action::Rename).then(|| row.name.clone());
                self.change(Kind::Project, actions, name.clone(), from);
                (Ref::Id(id), name)
            }
            None => {
                let name = required_name(&dir.name, "Project name")?;
                self.unmask(&dir.overview, false)?;
                let slot = self.slot();
                self.ops.push(Op::CreateProject {
                    slot,
                    name: name.clone(),
                    overview: dir.overview.clone(),
                });
                self.change(Kind::Project, vec![Action::New], name.clone(), None);
                (Ref::New(slot), name)
            }
        };
        self.contents(&dir.folders, &dir.notes, project, None, &path)
    }

    fn contents(
        &mut self,
        folders: &[FolderDir],
        notes: &[NoteFile],
        project: Ref,
        parent: Option<Ref>,
        at: &str,
    ) -> AppResult<()> {
        for folder in folders {
            self.folder(folder, project, parent, at)?;
        }
        for note in notes {
            self.note(note, project, parent, at)?;
        }
        Ok(())
    }

    /// Folders have no id in the copy: a folder of the same name in the same place is that
    /// folder, any other is new (and one left behind empty goes, see `left_out`).
    fn folder(
        &mut self,
        dir: &FolderDir,
        project: Ref,
        parent: Option<Ref>,
        at: &str,
    ) -> AppResult<()> {
        let existing = match (project, parent) {
            (Ref::Id(project), Some(Ref::Id(_)) | None) => {
                let parent = match parent {
                    Some(Ref::Id(id)) => Some(id),
                    _ => None,
                };
                self.rows
                    .folders
                    .iter()
                    .find(|f| {
                        f.project_id == project
                            && f.parent_id == parent
                            && same_name(&f.name, &dir.name)
                            && !self.claimed.contains(&(Kind::Folder, f.id))
                    })
                    .map(|f| (f.id, f.name.clone()))
            }
            _ => None,
        };
        let (folder, path) = match existing {
            Some((id, name)) => {
                self.claim(Kind::Folder, id)?;
                (Ref::Id(id), format!("{at} / {name}"))
            }
            None => {
                let name = required_name(&dir.name, "Folder name")?;
                let path = format!("{at} / {name}");
                let slot = self.slot();
                self.ops.push(Op::CreateFolder {
                    slot,
                    project,
                    parent,
                    name,
                });
                self.change(Kind::Folder, vec![Action::New], path.clone(), None);
                (Ref::New(slot), path)
            }
        };
        self.contents(&dir.folders, &dir.notes, project, Some(folder), &path)
    }

    fn note(
        &mut self,
        file: &NoteFile,
        project: Ref,
        folder: Option<Ref>,
        at: &str,
    ) -> AppResult<()> {
        let tags = items::normalize_tags(&file.tags);
        self.unmask(&file.body, file.secure)?;
        let Some(id) = file.id else {
            let title = required_name(&file.title, "Note title")?;
            self.ops.push(Op::SaveNote {
                id: None,
                project,
                folder,
                title: title.clone(),
                tags,
                body: Some((file.body.clone(), file.secure)),
            });
            self.change(
                Kind::Note,
                vec![Action::New],
                format!("{at} / {title}"),
                None,
            );
            return Ok(());
        };
        let row = *self
            .items
            .get(&id)
            .ok_or_else(|| Self::unknown(Kind::Note, id))?;
        self.claim(Kind::Note, id)?;
        let title = if same_name(&row.title, &file.title) {
            row.title.clone()
        } else {
            required_name(&file.title, "Note title")?
        };
        let moved = folder != row.folder_id.map(Ref::Id) || project != Ref::Id(row.project_id);
        let (secure, body) = masked_body(self.key, row);
        let body_changed = file.body != body || file.secure != secure;
        let mut actions = Vec::new();
        if moved {
            actions.push(Action::Move);
        }
        if title != row.title {
            actions.push(Action::Rename);
        }
        if body_changed || tags != row.tags {
            actions.push(Action::Edit);
        }
        if actions.is_empty() {
            return Ok(());
        }
        self.ops.push(Op::SaveNote {
            id: Some(id),
            project,
            folder,
            title: title.clone(),
            tags,
            body: body_changed.then(|| (file.body.clone(), file.secure)),
        });
        let from = (moved || title != row.title).then(|| self.note_path(row));
        self.change(Kind::Note, actions, format!("{at} / {title}"), from);
        Ok(())
    }

    /// Notes the export had whose files are gone are deleted, and folders that leaves empty.
    /// Everything else the copy leaves out stays, its secrets with it.
    fn left_out(&mut self) -> Vec<String> {
        let rows = self.rows;
        let mut kept = Vec::new();
        let in_copy =
            |planner: &Self, project: i64| planner.claimed.contains(&(Kind::Project, project));
        for project in &rows.projects {
            if !in_copy(self, project.id) {
                kept.push(project.name.clone());
                handles_in(&masked_overview(self.key, project), &mut self.referenced);
            }
        }
        let mut gone: HashSet<i64> = HashSet::new();
        for item in &rows.items {
            if self.claimed.contains(&(Kind::Note, item.id)) {
                continue;
            }
            if in_copy(self, item.project_id) && self.exported.contains(&item.id) {
                gone.insert(item.id);
                self.ops.push(Op::DeleteNote(item.id));
                self.change(Kind::Note, vec![Action::Delete], self.note_path(item), None);
                continue;
            }
            handles_in(&masked_body(self.key, item).1, &mut self.referenced);
            if in_copy(self, item.project_id) {
                kept.push(self.note_path(item));
            }
        }
        // A folder the copy leaves out goes once nothing stays in it.
        let holds_kept =
            |planner: &Self, folder: i64| {
                let subtree = planner.subtree(folder);
                planner.rows.items.iter().any(|i| {
                    i.folder_id.is_some_and(|f| subtree.contains(&f))
                        && !gone.contains(&i.id)
                        && !planner.claimed.contains(&(Kind::Note, i.id))
                }) || planner.rows.folders.iter().any(|f| {
                    subtree.contains(&f.id) && planner.claimed.contains(&(Kind::Folder, f.id))
                })
            };
        for folder in &rows.folders {
            let parent_left = folder
                .parent_id
                .is_some_and(|p| !self.claimed.contains(&(Kind::Folder, p)));
            if self.claimed.contains(&(Kind::Folder, folder.id))
                || !in_copy(self, folder.project_id)
                || parent_left
            {
                continue;
            }
            if holds_kept(self, folder.id) {
                kept.push(self.folder_path(folder.id));
            } else {
                self.ops.push(Op::DeleteFolder(folder.id));
                self.change(
                    Kind::Folder,
                    vec![Action::Delete],
                    self.folder_path(folder.id),
                    None,
                );
            }
        }
        for todo in &rows.todos {
            if todo.secrets.is_some() {
                let description = mask_template(self.key, 't', todo.id, &todo.description);
                handles_in(&description, &mut self.referenced);
            }
        }
        kept
    }

    /// The folder and every folder nested below it.
    fn subtree(&self, id: i64) -> HashSet<i64> {
        let mut found = HashSet::from([id]);
        let mut grew = true;
        while grew {
            grew = false;
            for f in &self.rows.folders {
                if f.parent_id.is_some_and(|p| found.contains(&p)) && found.insert(f.id) {
                    grew = true;
                }
            }
        }
        found
    }

    /// Refuses an import after which no note, overview or todo holds one of today's secrets.
    fn refuse_lost_secrets(&self) -> AppResult<()> {
        let mut lost = Vec::new();
        for item in &self.rows.items {
            let mut held = HashSet::new();
            handles_in(&masked_body(self.key, item).1, &mut held);
            if held.iter().any(|h| !self.referenced.contains(h)) {
                lost.push(self.note_path(item));
            }
        }
        for project in &self.rows.projects {
            let mut held = HashSet::new();
            handles_in(&masked_overview(self.key, project), &mut held);
            if held.iter().any(|h| !self.referenced.contains(h)) {
                lost.push(format!("{} / README", project.name));
            }
        }
        if lost.is_empty() {
            return Ok(());
        }
        Err(AppError::Invalid(format!(
            "This would lose secrets of {}. Keep their placeholders somewhere in the copy.",
            lost.join(", ")
        )))
    }
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Project => "Project",
        Kind::Folder => "Folder",
        Kind::Note => "Note",
    }
}

struct Plan<'a> {
    planner: Planner<'a>,
    preview: Preview,
}

fn plan<'a>(
    conn: &Connection,
    key: &'a VaultKey,
    rows: &'a VaultRows,
    copy: &Masked,
) -> AppResult<Plan<'a>> {
    if copy.manifest.format != FORMAT || copy.manifest.version != VERSION {
        return Err(AppError::Invalid(
            "Not a masked copy of this version of Coffer".to_string(),
        ));
    }
    let mut planner = Planner::new(key, rows, &copy.manifest.notes);
    for project in &copy.projects {
        planner.project(project)?;
    }
    let kept = planner.left_out();
    planner.refuse_lost_secrets()?;
    let current = export(conn, key)?.manifest.fingerprint;
    let mut token = Sha256::new();
    token.update(serde_json::to_vec(&copy.projects).expect("a masked vault always serializes"));
    token.update(current.as_bytes());
    let preview = Preview {
        token: hex(&token.finalize()[..16]),
        changes: std::mem::take(&mut planner.changes),
        kept,
        vault_changed: current != copy.manifest.fingerprint,
    };
    Ok(Plan { planner, preview })
}

/// What importing `copy` would change. Checks every placeholder; changes nothing.
pub fn preview(conn: &Connection, key: &VaultKey, copy: &Masked) -> AppResult<Preview> {
    let rows = vault::dump(conn)?;
    Ok(plan(conn, key, &rows, copy)?.preview)
}

/// Applies the import previewed as `token`, in one change. Fails if the copy or the vault
/// changed since the preview.
pub fn apply(conn: &Connection, key: &VaultKey, copy: &Masked, token: &str) -> AppResult<()> {
    let rows = vault::dump(conn)?;
    let Plan {
        mut planner,
        preview,
    } = plan(conn, key, &rows, copy)?;
    if preview.token != token {
        return Err(AppError::Invalid(
            "The copy or the vault changed since the preview".to_string(),
        ));
    }
    let tx = Change::begin(conn)?;
    let now = now_millis();
    let mut slots = vec![0; planner.slots];
    let id = |r: Ref, slots: &[i64]| match r {
        Ref::Id(id) => id,
        Ref::New(slot) => slots[slot],
    };
    let ops = std::mem::take(&mut planner.ops);
    // Deletes last, so whatever the copy moves out of a folder that goes is safe first.
    let (deletes, changes): (Vec<Op>, Vec<Op>) = ops.into_iter().partition(Op::is_delete);
    for op in changes.into_iter().chain(deletes) {
        match op {
            Op::CreateProject {
                slot,
                name,
                overview,
            } => {
                let created = projects::insert(&tx, &name, "", now)?;
                set_overview(&tx, &mut planner, created, &overview, now)?;
                slots[slot] = created;
            }
            Op::RenameProject(project, name) => projects::rename(&tx, project, &name, now)?,
            Op::SetOverview(project, overview) => {
                set_overview(&tx, &mut planner, project, &overview, now)?
            }
            Op::CreateFolder {
                slot,
                project,
                parent,
                name,
            } => {
                let parent = parent.map(|p| id(p, &slots));
                slots[slot] = folders::insert(&tx, id(project, &slots), parent, &name, now)?;
            }
            Op::SaveNote {
                id: note,
                project,
                folder,
                title,
                tags,
                body,
            } => {
                let body = match body {
                    Some((masked, secure)) => {
                        let text = planner.unmask(&masked, secure)?;
                        let previous = match note {
                            Some(note) => previous_spans(&tx, Owner::Item(note))?,
                            None => None,
                        };
                        sealed_body(key, &text, secure, previous.as_ref())?
                    }
                    None => {
                        let note = note.expect("a kept body belongs to a stored note");
                        stored_body(&planner.items[&note].body)
                    }
                };
                let record = ItemRecord {
                    project_id: id(project, &slots),
                    folder_id: folder.map(|f| id(f, &slots)),
                    title: &title,
                    body: &body,
                    tags: &tags,
                };
                match note {
                    Some(note) => items::update(&tx, note, &record, now)?,
                    None => {
                        items::insert(&tx, &record, now)?;
                    }
                }
            }
            Op::DeleteNote(note) => items::delete(&tx, note)?,
            Op::DeleteFolder(folder) => folders::delete(&tx, folder)?,
        }
    }
    tx.commit()?;
    Ok(())
}

fn set_overview(
    conn: &Connection,
    planner: &mut Planner,
    project: i64,
    masked: &str,
    now: i64,
) -> AppResult<()> {
    let text = planner.unmask(masked, false)?;
    let previous = previous_spans(conn, Owner::Project(project))?;
    match reseal_inline_with(planner.key, &text, previous.as_ref())? {
        Some((template, sealed)) => {
            projects::update_readme(conn, project, &template, Some(&sealed), now)
        }
        None => projects::update_readme(conn, project, &text, None, now),
    }
}

fn sealed_body(
    key: &VaultKey,
    text: &str,
    secure: bool,
    previous: Option<&Spans>,
) -> AppResult<Body> {
    if secure {
        return Ok(Body::Secure(seal_with(key, text)?));
    }
    Ok(match reseal_inline_with(key, text, previous)? {
        Some((template, secrets)) => Body::Inline { template, secrets },
        None => Body::Plain(text.to_string()),
    })
}

/// The stored body as it is, sealed parts (and secret records) untouched.
fn stored_body(body: &Body) -> Body {
    match body {
        Body::Plain(text) => Body::Plain(text.clone()),
        Body::Secure(sealed) => Body::Secure(sealed.clone()),
        Body::Inline { template, secrets } => Body::Inline {
            template: template.clone(),
            secrets: secrets.clone(),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    use super::*;
    use crate::commands::sealing::{open_inline_with, seal_inline_with};
    use crate::db::{
        open_in_memory,
        todos::{self, TodoRecord},
    };

    const SECRETS: [&str; 4] = [
        "sk_live_51Hc9fQ2xYz",
        "hunter2-panel",
        "restic-4f8a2b\nschedule 03:00",
        "4321",
    ];

    fn key() -> VaultKey {
        Zeroizing::new(vec![7; 32])
    }

    fn note(conn: &Connection, project: i64, folder: Option<i64>, title: &str, body: Body) {
        let record = ItemRecord {
            project_id: project,
            folder_id: folder,
            title,
            body: &body,
            tags: &["env/prod".to_string()],
        };
        items::insert(conn, &record, 1).unwrap();
    }

    /// Acme (overview with a secret) / Infra / Stripe (inline secret), Acme / Restic (secure),
    /// Acme / Readme a/b (plain, a `/` in its title), an empty Muhit and a todo with a secret.
    fn vault(key: &VaultKey) -> Connection {
        let conn = open_in_memory();
        let acme = projects::insert(&conn, "Acme", "", 1).unwrap();
        let overview = format!("Panel `!{}!`", SECRETS[1]);
        let (template, sealed) = seal_inline_with(key, &overview).unwrap().unwrap();
        projects::update_readme(&conn, acme, &template, Some(&sealed), 1).unwrap();
        projects::insert(&conn, "Muhit", "", 1).unwrap();
        let infra = folders::insert(&conn, acme, None, "Infra", 1).unwrap();
        let stripe = format!("Key: `!{}!`\nUser: `apo`", SECRETS[0]);
        note(
            &conn,
            acme,
            Some(infra),
            "Stripe",
            sealed_body(key, &stripe, false, None).unwrap(),
        );
        note(
            &conn,
            acme,
            None,
            "Restic",
            sealed_body(key, SECRETS[2], true, None).unwrap(),
        );
        note(
            &conn,
            acme,
            None,
            "Readme a/b",
            Body::Plain("Deploys on Fridays".into()),
        );
        let description = format!("pin `!{}!`", SECRETS[3]);
        let (template, sealed) = seal_inline_with(key, &description).unwrap().unwrap();
        let todo = TodoRecord {
            project_id: Some(acme),
            item_id: None,
            title: "Rotate",
            description: &template,
            secrets: Some(&sealed),
            due_date: None,
        };
        todos::insert(&conn, &todo, 1).unwrap();
        conn
    }

    /// A fresh folder with the vault's masked copy in it.
    fn exported(conn: &Connection, key: &VaultKey) -> PathBuf {
        let tag: [u8; 8] = rand_tag();
        let parent = std::env::temp_dir().join(format!("coffer-masked-{}", hex(&tag)));
        fs::create_dir_all(&parent).unwrap();
        files::write(&parent, &export(conn, key).unwrap()).unwrap()
    }

    fn rand_tag() -> [u8; 8] {
        let mut tag = [0; 8];
        getrandom::fill(&mut tag).unwrap();
        tag
    }

    fn import(conn: &Connection, key: &VaultKey, root: &Path) -> AppResult<Preview> {
        let copy = files::read(root)?;
        let preview = preview(conn, key, &copy)?;
        apply(conn, key, &copy, &preview.token)?;
        Ok(preview)
    }

    /// The note's project, folder and whole text, secrets in place.
    fn text(conn: &Connection, key: &VaultKey, title: &str) -> (i64, Option<i64>, String) {
        let rows = vault::dump(conn).unwrap();
        let item = rows.items.iter().find(|i| i.title == title).unwrap();
        let text = match &item.body {
            Body::Plain(text) => text.clone(),
            Body::Inline { template, secrets } => open_inline_with(key, template, secrets)
                .unwrap()
                .to_string(),
            Body::Secure(sealed) => open_with(key, sealed).unwrap().to_string(),
        };
        (item.project_id, item.folder_id, text)
    }

    fn changes(preview: &Preview) -> Vec<(String, Vec<Action>)> {
        preview
            .changes
            .iter()
            .map(|c| (c.path.clone(), c.actions.clone()))
            .collect()
    }

    fn all_files(dir: &Path, into: &mut String) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                all_files(&path, into);
            } else {
                into.push_str(&fs::read_to_string(&path).unwrap());
            }
        }
    }

    #[test]
    fn the_copy_holds_no_secret() {
        let key = key();
        let conn = vault(&key);
        let root = exported(&conn, &key);
        let mut everything = String::new();
        all_files(&root, &mut everything);
        for secret in SECRETS {
            assert!(!everything.contains(secret), "{secret}");
        }
        assert!(everything.contains("`!{{s:n1.0:") && everything.contains("{{s:n2:"));
        assert!(everything.contains("{{s:p1.0:") && everything.contains("{{s:t1.0:"));
        assert!(root.join("Acme/Infra/Stripe.md").is_file());
        assert!(root.join("Acme/Readme a-b.md").is_file());
        assert!(root.join("Acme/README.md").is_file());
    }

    #[test]
    fn an_unchanged_copy_changes_nothing() {
        let key = key();
        let conn = vault(&key);
        let before = export(&conn, &key).unwrap().manifest.fingerprint;
        let preview = import(&conn, &key, &exported(&conn, &key)).unwrap();
        assert!(preview.changes.is_empty(), "{:?}", preview.changes);
        assert!(preview.kept.is_empty(), "{:?}", preview.kept);
        assert!(!preview.vault_changed);
        assert_eq!(export(&conn, &key).unwrap().manifest.fingerprint, before);
        assert_eq!(text(&conn, &key, "Readme a/b").2, "Deploys on Fridays");
    }

    #[test]
    fn moves_renames_and_creates_with_values_from_the_vault() {
        let key = key();
        let conn = vault(&key);
        let root = exported(&conn, &key);
        fs::rename(
            root.join("Acme/Infra/Stripe.md"),
            root.join("Muhit/Stripe live.md"),
        )
        .unwrap();
        fs::rename(root.join("Acme/Restic.md"), root.join("Muhit/Restic.md")).unwrap();
        fs::remove_dir(root.join("Acme/Infra")).unwrap();
        let stripe = fs::read_to_string(root.join("Muhit/Stripe live.md")).unwrap();
        let start = stripe.find("`!{{").unwrap();
        let end = stripe[start..].find("}}!`").unwrap() + start + 4;
        fs::create_dir(root.join("Muhit/Vaults")).unwrap();
        let keys = format!("Copy: {}\nNew: `!fresh-value-9!`", &stripe[start..end]);
        fs::write(root.join("Muhit/Vaults/Keys.md"), keys).unwrap();

        let preview = import(&conn, &key, &root).unwrap();
        let changes = changes(&preview);
        for expected in [
            ("Muhit / Stripe live", vec![Action::Move, Action::Rename]),
            ("Muhit / Restic", vec![Action::Move]),
            ("Muhit / Vaults", vec![Action::New]),
            ("Muhit / Vaults / Keys", vec![Action::New]),
            ("Acme / Infra", vec![Action::Delete]),
        ] {
            assert!(
                changes.contains(&(expected.0.to_string(), expected.1)),
                "{changes:?}"
            );
        }
        let (project, folder, body) = text(&conn, &key, "Stripe live");
        assert_eq!((project, folder), (2, None));
        assert_eq!(body, format!("Key: `!{}!`\nUser: `apo`", SECRETS[0]));
        let (project, _, body) = text(&conn, &key, "Restic");
        assert_eq!((project, body.as_str()), (2, SECRETS[2]));
        let (_, folder, body) = text(&conn, &key, "Keys");
        assert!(folder.is_some());
        assert_eq!(
            body,
            format!("Copy: `!{}!`\nNew: `!fresh-value-9!`", SECRETS[0])
        );
        let rows = vault::dump(&conn).unwrap();
        assert_eq!(rows.folders.len(), 1);
        let keys = rows.items.iter().find(|i| i.title == "Keys").unwrap();
        assert!(matches!(&keys.body, Body::Inline { template, .. } if !template.contains("sk_")));
    }

    #[test]
    fn tampered_or_unknown_placeholders_are_refused() {
        let key = key();
        let conn = vault(&key);
        let root = exported(&conn, &key);
        let path = root.join("Acme/Infra/Stripe.md");
        let original = fs::read_to_string(&path).unwrap();
        let start = original.find("{{s:n1.0:").unwrap() + "{{s:n1.0:".len();
        let flipped = if &original[start..start + 1] == "0" {
            "1"
        } else {
            "0"
        };
        let tampered = format!("{}{flipped}{}", &original[..start], &original[start + 1..]);
        fs::write(&path, tampered).unwrap();
        let error = import(&conn, &key, &root).unwrap_err();
        assert!(error.to_string().contains("was changed"), "{error}");

        let unknown = original.replacen(
            &original[start - "{{s:n1.0:".len()..start + 10],
            &placeholder(&key, "n9.0"),
            1,
        );
        fs::write(&path, unknown).unwrap();
        let error = import(&conn, &key, &root).unwrap_err();
        assert!(error.to_string().contains("No secret n9.0"), "{error}");

        // Outside a secret, a placeholder's value would land in plain text.
        let plain = original.replace("`!{{", "{{").replace("}}!`", "}}");
        fs::write(&path, plain).unwrap();
        let error = import(&conn, &key, &root).unwrap_err();
        assert!(error.to_string().contains("whole"), "{error}");
        assert_eq!(
            text(&conn, &key, "Stripe").2,
            format!("Key: `!{}!`\nUser: `apo`", SECRETS[0])
        );
    }

    #[test]
    fn a_removed_file_deletes_its_note_unless_a_secret_would_go() {
        let key = key();
        let conn = vault(&key);
        let root = exported(&conn, &key);
        fs::remove_file(root.join("Acme/Infra/Stripe.md")).unwrap();
        let error = import(&conn, &key, &root).unwrap_err();
        assert!(
            error.to_string().contains("Acme / Infra / Stripe"),
            "{error}"
        );

        let root = exported(&conn, &key);
        fs::remove_file(root.join("Acme/Readme a-b.md")).unwrap();
        let preview = import(&conn, &key, &root).unwrap();
        assert_eq!(
            changes(&preview),
            vec![("Acme / Readme a/b".to_string(), vec![Action::Delete])]
        );
        assert!(
            !vault::dump(&conn)
                .unwrap()
                .items
                .iter()
                .any(|i| i.title == "Readme a/b")
        );
    }

    #[test]
    fn notes_made_after_the_export_and_left_out_projects_stay() {
        let key = key();
        let conn = vault(&key);
        let root = exported(&conn, &key);
        note(&conn, 1, None, "Later", Body::Plain("new".into()));
        fs::remove_dir_all(root.join("Muhit")).unwrap();
        let preview = import(&conn, &key, &root).unwrap();
        assert!(preview.vault_changed);
        assert_eq!(
            preview.kept,
            vec!["Muhit".to_string(), "Acme / Later".to_string()]
        );
        assert!(preview.changes.is_empty(), "{:?}", preview.changes);
        let rows = vault::dump(&conn).unwrap();
        assert_eq!((rows.projects.len(), rows.items.len()), (2, 4));
    }

    #[test]
    fn a_secure_note_moves_intact() {
        let key = key();
        let conn = vault(&key);
        let root = exported(&conn, &key);
        fs::create_dir(root.join("Muhit/Backups")).unwrap();
        fs::rename(
            root.join("Acme/Restic.md"),
            root.join("Muhit/Backups/Restic.md"),
        )
        .unwrap();
        import(&conn, &key, &root).unwrap();
        let (project, folder, body) = text(&conn, &key, "Restic");
        assert_eq!(
            (project, folder.is_some(), body.as_str()),
            (2, true, SECRETS[2])
        );
        let rows = vault::dump(&conn).unwrap();
        let restic = rows.items.iter().find(|i| i.title == "Restic").unwrap();
        assert!(matches!(restic.body, Body::Secure(_)));
    }

    #[test]
    fn a_stale_preview_is_not_applied() {
        let key = key();
        let conn = vault(&key);
        let copy = files::read(&exported(&conn, &key)).unwrap();
        let preview = preview(&conn, &key, &copy).unwrap();
        projects::rename(&conn, 2, "Muhit Ltd", 2).unwrap();
        assert!(apply(&conn, &key, &copy, &preview.token).is_err());
    }
}
