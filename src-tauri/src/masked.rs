//! Masked export and import: the vault as one JSON file whose secrets are placeholders, so it
//! can be reorganised elsewhere (by hand, or by a model the owner trusts with the rest) and
//! brought back.
//!
//! Every secret becomes `{{s:<handle>:<mac>}}`: `n12.0` is secret 0 of note 12, `p3.0` one in
//! project 3's overview, `t4.0` one in todo 4's description and `n12` the whole body of secure
//! note 12. The MAC (HMAC-SHA256 with the vault key, 8 hex digits) makes placeholders
//! unforgeable: an import takes only the ones this vault issued and puts the vault's value
//! back, wherever the placeholder moved. No value ever leaves the vault.
//!
//! Projects hold their folders and notes as a tree, so moving is cutting and pasting. An import
//! is planned first (the preview) and applied in one transaction: entries with an id update
//! that project, folder or note, entries without one are created, ids the file leaves out stay
//! as they are, and only `"deleted": true` deletes. Todos and payments are in the file for
//! context; an import leaves them alone.

use std::collections::{HashMap, HashSet};

use hmac::{Hmac, KeyInit, Mac};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::{
    commands::{
        required_name,
        sealing::{open_spans, open_with, seal_inline_with, seal_with},
    },
    crypto::VaultKey,
    db::{
        Change, SecureBody, folders,
        items::{self, Body, ItemRecord},
        projects,
        vault::{self, FolderRow, ItemRow, ProjectRow, VaultRows},
    },
    error::{AppError, AppResult},
    secrets,
    time::now_millis,
};

const FORMAT: &str = "coffer-masked";
const VERSION: u32 = 1;
const OPEN: &str = "{{s:";
const CLOSE: &str = "}}";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MaskedVault {
    pub format: String,
    pub version: u32,
    pub exported_at: i64,
    /// Changes whenever the vault's masked content does, so an import can tell the vault
    /// changed since this export.
    pub fingerprint: String,
    pub projects: Vec<ProjectEntry>,
    #[serde(default)]
    pub todos: Vec<TodoEntry>,
    #[serde(default)]
    pub payments: Vec<PaymentEntry>,
}

fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    pub name: String,
    #[serde(default)]
    pub overview: String,
    #[serde(default)]
    pub folders: Vec<FolderEntry>,
    #[serde(default)]
    pub notes: Vec<NoteEntry>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub deleted: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FolderEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    pub name: String,
    #[serde(default)]
    pub folders: Vec<FolderEntry>,
    #[serde(default)]
    pub notes: Vec<NoteEntry>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub deleted: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NoteEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// The whole body is one secret.
    #[serde(default, skip_serializing_if = "is_false")]
    pub secure: bool,
    #[serde(default)]
    pub body: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub deleted: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TodoEntry {
    pub id: i64,
    pub project: Option<i64>,
    pub note: Option<i64>,
    pub title: String,
    pub description: String,
    pub due_date: Option<String>,
    pub done: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaymentEntry {
    pub id: i64,
    pub project: Option<i64>,
    pub name: String,
    pub currency: String,
    pub cycle: String,
    pub start_date: String,
    pub cancel_date: Option<String>,
    /// (from, amount in hundredths), oldest first.
    pub prices: Vec<(String, i64)>,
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

/// A note's body as the file shows it, and whether it is secure.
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

/// The vault as a masked file. Reads no secret: placeholders come from templates and handles.
pub fn export(conn: &Connection, key: &VaultKey) -> AppResult<MaskedVault> {
    let rows = vault::dump(conn)?;
    let mut projects: Vec<&ProjectRow> = rows.projects.iter().collect();
    by_name(&mut projects, |p| &p.name);
    let tree = Tree::new(&rows);
    let projects = projects
        .into_iter()
        .map(|p| ProjectEntry {
            id: Some(p.id),
            name: p.name.clone(),
            overview: masked_overview(key, p),
            folders: tree.folder_entries(key, p.id, None),
            notes: tree.note_entries(key, p.id, None),
            deleted: false,
        })
        .collect();
    let todos = rows
        .todos
        .iter()
        .map(|t| TodoEntry {
            id: t.id,
            project: t.project_id,
            note: t.item_id,
            title: t.title.clone(),
            description: match t.secrets {
                Some(_) => mask_template(key, 't', t.id, &t.description),
                None => t.description.clone(),
            },
            due_date: t.due_date.clone(),
            done: t.done,
        })
        .collect();
    let payments = rows
        .payments
        .iter()
        .map(|p| PaymentEntry {
            id: p.id,
            project: p.project_id,
            name: p.name.clone(),
            currency: p.currency.clone(),
            cycle: p.cycle.clone(),
            start_date: p.start_date.clone(),
            cancel_date: p.cancel_date.clone(),
            prices: p.prices.clone(),
        })
        .collect();
    let mut file = MaskedVault {
        format: FORMAT.to_string(),
        version: VERSION,
        exported_at: now_millis(),
        fingerprint: String::new(),
        projects,
        todos,
        payments,
    };
    file.fingerprint = fingerprint(&file);
    Ok(file)
}

/// A hash of everything but the header.
fn fingerprint(file: &MaskedVault) -> String {
    let content = serde_json::to_vec(&(&file.projects, &file.todos, &file.payments))
        .expect("a masked vault always serializes");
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

    fn folder_entries(
        &self,
        key: &VaultKey,
        project: i64,
        parent: Option<i64>,
    ) -> Vec<FolderEntry> {
        let mut list = self
            .folders
            .get(&(project, parent))
            .cloned()
            .unwrap_or_default();
        by_name(&mut list, |f| &f.name);
        list.into_iter()
            .map(|f| FolderEntry {
                id: Some(f.id),
                name: f.name.clone(),
                folders: self.folder_entries(key, project, Some(f.id)),
                notes: self.note_entries(key, project, Some(f.id)),
                deleted: false,
            })
            .collect()
    }

    fn note_entries(&self, key: &VaultKey, project: i64, folder: Option<i64>) -> Vec<NoteEntry> {
        let mut list = self
            .items
            .get(&(project, folder))
            .cloned()
            .unwrap_or_default();
        by_name(&mut list, |i| &i.title);
        list.into_iter()
            .map(|i| {
                let (secure, body) = masked_body(key, i);
                NoteEntry {
                    id: Some(i.id),
                    title: i.title.clone(),
                    tags: i.tags.clone(),
                    secure,
                    body,
                    deleted: false,
                }
            })
            .collect()
    }
}

pub fn parse(bytes: &[u8]) -> AppResult<MaskedVault> {
    let file: MaskedVault = serde_json::from_slice(bytes)
        .map_err(|e| AppError::Invalid(format!("Not a masked Coffer export: {e}")))?;
    if file.format != FORMAT {
        return Err(AppError::Invalid("Not a masked Coffer export".to_string()));
    }
    if file.version != VERSION {
        return Err(AppError::Invalid(
            "This export needs another version of Coffer".to_string(),
        ));
    }
    Ok(file)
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
    /// Where it ends up, e.g. `Acme / Infra / Stripe`.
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
    /// Vault entries the file leaves out: they stay as they are.
    pub kept: Vec<String>,
    /// Notes the file leaves out that go with a folder or project it deletes.
    pub lost_notes: usize,
    /// Secrets no note, overview or todo holds any more once applied.
    pub dropped_secrets: usize,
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
    MoveFolder {
        id: i64,
        project: Ref,
        parent: Option<Ref>,
    },
    RenameFolder(i64, String),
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
    DeleteProject(i64),
}

impl Op {
    fn is_delete(&self) -> bool {
        matches!(
            self,
            Op::DeleteNote(_) | Op::DeleteFolder(_) | Op::DeleteProject(_)
        )
    }
}

/// Secret values from the vault, decrypted once per source.
struct Values<'a> {
    key: &'a VaultKey,
    rows: &'a VaultRows,
    spans: HashMap<(char, i64), Zeroizing<Vec<String>>>,
}

impl Values<'_> {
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
                Some(Body::Secure(sealed)) if letter == 'n' => open_with(self.key, None, sealed),
                _ => Err(missing()),
            };
        };
        let index: usize = index.parse().map_err(|_| missing())?;
        if !self.spans.contains_key(&(letter, id)) {
            let sealed: Option<&SecureBody> = match letter {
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

struct Planner<'a> {
    key: &'a VaultKey,
    rows: &'a VaultRows,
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
    fn new(key: &'a VaultKey, rows: &'a VaultRows) -> Self {
        Self {
            key,
            rows,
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

    /// Each id may appear once in the file.
    fn claim(&mut self, kind: Kind, id: i64) -> AppResult<()> {
        if self.claimed.insert((kind, id)) {
            Ok(())
        } else {
            Err(AppError::Invalid(format!(
                "{} {id} appears twice in the file",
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
        let (template, spans) = secrets::extract(text);
        if template.contains(OPEN) {
            return Err(AppError::Invalid(
                "A secret placeholder must be a whole `!…!` secret".to_string(),
            ));
        }
        let mut values = Zeroizing::new(Vec::with_capacity(spans.len()));
        for span in spans {
            match span.strip_prefix(OPEN).and_then(|s| s.strip_suffix(CLOSE)) {
                Some(inner) => {
                    let handle = self.verify(inner)?;
                    if !handle.contains('.') {
                        return Err(AppError::Invalid(format!(
                            "{{{{s:{handle}:…}}}} is a whole secure note: it can only be the body of a secure note"
                        )));
                    }
                    values.push(self.values.value(&handle)?.to_string());
                }
                None if span.contains(OPEN) => {
                    return Err(AppError::Invalid(
                        "A secret placeholder must be a whole `!…!` secret".to_string(),
                    ));
                }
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

    fn project(&mut self, entry: &ProjectEntry) -> AppResult<()> {
        if entry.deleted {
            if let Some(id) = entry.id {
                let row = *self
                    .projects
                    .get(&id)
                    .ok_or_else(|| Self::unknown(Kind::Project, id))?;
                self.claim(Kind::Project, id)?;
                refuse_live(&row.name, &entry.folders, &entry.notes)?;
                self.ops.push(Op::DeleteProject(id));
                self.change(Kind::Project, vec![Action::Delete], row.name.clone(), None);
                self.deleted(&entry.folders, &entry.notes)?;
            }
            return Ok(());
        }
        let name = required_name(&entry.name, "Project name")?;
        let (project, path) = match entry.id {
            Some(id) => {
                let row = *self
                    .projects
                    .get(&id)
                    .ok_or_else(|| Self::unknown(Kind::Project, id))?;
                self.claim(Kind::Project, id)?;
                let mut actions = Vec::new();
                if name != row.name {
                    self.ops.push(Op::RenameProject(id, name.clone()));
                    actions.push(Action::Rename);
                }
                self.unmask(&entry.overview, false)?;
                if entry.overview != masked_overview(self.key, row) {
                    self.ops.push(Op::SetOverview(id, entry.overview.clone()));
                    actions.push(Action::Edit);
                }
                let from = actions.contains(&Action::Rename).then(|| row.name.clone());
                self.change(Kind::Project, actions, name.clone(), from);
                (Ref::Id(id), name)
            }
            None => {
                self.unmask(&entry.overview, false)?;
                let slot = self.slot();
                self.ops.push(Op::CreateProject {
                    slot,
                    name: name.clone(),
                    overview: entry.overview.clone(),
                });
                self.change(Kind::Project, vec![Action::New], name.clone(), None);
                (Ref::New(slot), name)
            }
        };
        for folder in &entry.folders {
            self.folder(folder, project, None, &path)?;
        }
        for note in &entry.notes {
            self.note(note, project, None, &path)?;
        }
        Ok(())
    }

    fn folder(
        &mut self,
        entry: &FolderEntry,
        project: Ref,
        parent: Option<Ref>,
        at: &str,
    ) -> AppResult<()> {
        if entry.deleted {
            if let Some(id) = entry.id {
                self.folders
                    .get(&id)
                    .ok_or_else(|| Self::unknown(Kind::Folder, id))?;
                self.claim(Kind::Folder, id)?;
                let from = self.folder_path(id);
                refuse_live(&from, &entry.folders, &entry.notes)?;
                self.ops.push(Op::DeleteFolder(id));
                self.change(Kind::Folder, vec![Action::Delete], from, None);
                self.deleted(&entry.folders, &entry.notes)?;
            }
            return Ok(());
        }
        let name = required_name(&entry.name, "Folder name")?;
        let path = format!("{at} / {name}");
        let folder = match entry.id {
            Some(id) => {
                let row = *self
                    .folders
                    .get(&id)
                    .ok_or_else(|| Self::unknown(Kind::Folder, id))?;
                self.claim(Kind::Folder, id)?;
                let mut actions = Vec::new();
                let here =
                    project == Ref::Id(row.project_id) && parent == row.parent_id.map(Ref::Id);
                if !here {
                    self.ops.push(Op::MoveFolder {
                        id,
                        project,
                        parent,
                    });
                    actions.push(Action::Move);
                }
                if name != row.name {
                    self.ops.push(Op::RenameFolder(id, name.clone()));
                    actions.push(Action::Rename);
                }
                let from = (!actions.is_empty()).then(|| self.folder_path(id));
                self.change(Kind::Folder, actions, path.clone(), from);
                Ref::Id(id)
            }
            None => {
                let slot = self.slot();
                self.ops.push(Op::CreateFolder {
                    slot,
                    project,
                    parent,
                    name,
                });
                self.change(Kind::Folder, vec![Action::New], path.clone(), None);
                Ref::New(slot)
            }
        };
        for child in &entry.folders {
            self.folder(child, project, Some(folder), &path)?;
        }
        for note in &entry.notes {
            self.note(note, project, Some(folder), &path)?;
        }
        Ok(())
    }

    fn note(
        &mut self,
        entry: &NoteEntry,
        project: Ref,
        folder: Option<Ref>,
        at: &str,
    ) -> AppResult<()> {
        if entry.deleted {
            if let Some(id) = entry.id {
                let row = *self
                    .items
                    .get(&id)
                    .ok_or_else(|| Self::unknown(Kind::Note, id))?;
                self.claim(Kind::Note, id)?;
                self.ops.push(Op::DeleteNote(id));
                self.change(Kind::Note, vec![Action::Delete], self.note_path(row), None);
            }
            return Ok(());
        }
        let title = required_name(&entry.title, "Note title")?;
        let tags = items::normalize_tags(&entry.tags);
        self.unmask(&entry.body, entry.secure)?;
        let path = format!("{at} / {title}");
        match entry.id {
            Some(id) => {
                let row = *self
                    .items
                    .get(&id)
                    .ok_or_else(|| Self::unknown(Kind::Note, id))?;
                self.claim(Kind::Note, id)?;
                // A note in a folder goes wherever its folder goes.
                let moved = match folder {
                    Some(folder) => Some(folder) != row.folder_id.map(Ref::Id),
                    None => row.folder_id.is_some() || project != Ref::Id(row.project_id),
                };
                let (secure, body) = masked_body(self.key, row);
                let edited = entry.body != body || entry.secure != secure || tags != row.tags;
                let mut actions = Vec::new();
                if moved {
                    actions.push(Action::Move);
                }
                if title != row.title {
                    actions.push(Action::Rename);
                }
                if edited {
                    actions.push(Action::Edit);
                }
                if actions.is_empty() {
                    return Ok(());
                }
                let body_changed = entry.body != body || entry.secure != secure;
                self.ops.push(Op::SaveNote {
                    id: Some(id),
                    project,
                    folder,
                    title,
                    tags,
                    body: body_changed.then(|| (entry.body.clone(), entry.secure)),
                });
                let from =
                    (moved || actions.contains(&Action::Rename)).then(|| self.note_path(row));
                self.change(Kind::Note, actions, path, from);
            }
            None => {
                self.ops.push(Op::SaveNote {
                    id: None,
                    project,
                    folder,
                    title,
                    tags,
                    body: Some((entry.body.clone(), entry.secure)),
                });
                self.change(Kind::Note, vec![Action::New], path, None);
            }
        }
        Ok(())
    }

    /// Claims the ids inside a deleted project or folder, so they aren't listed as kept.
    fn deleted(&mut self, folders: &[FolderEntry], notes: &[NoteEntry]) -> AppResult<()> {
        for note in notes {
            if let Some(id) = note.id {
                self.claim(Kind::Note, id)?;
            }
        }
        for folder in folders {
            if let Some(id) = folder.id {
                self.claim(Kind::Folder, id)?;
            }
            self.deleted(&folder.folders, &folder.notes)?;
        }
        Ok(())
    }

    /// Whether a folder the file leaves out is deleted with a folder or project the file deletes.
    fn goes_with_delete(&self, folder: Option<i64>, project: i64) -> bool {
        let mut at = folder;
        while let Some(id) = at {
            if self.claimed.contains(&(Kind::Folder, id)) {
                return self
                    .ops
                    .iter()
                    .any(|op| matches!(op, Op::DeleteFolder(f) if *f == id));
            }
            at = self.folders.get(&id).and_then(|f| f.parent_id);
        }
        self.ops
            .iter()
            .any(|op| matches!(op, Op::DeleteProject(p) if *p == project))
    }

    /// What the file leaves out: kept as is, or lost with a deleted parent. Their secrets stay
    /// referenced while they live.
    fn left_out(&mut self) -> (Vec<String>, usize) {
        let mut kept = Vec::new();
        let mut lost = 0;
        for project in &self.rows.projects {
            if !self.claimed.contains(&(Kind::Project, project.id)) {
                kept.push(project.name.clone());
                let overview = mask_template(self.key, 'p', project.id, &project.readme);
                self.reference(&overview);
            }
        }
        for folder in &self.rows.folders {
            let parent_in_file = folder
                .parent_id
                .is_none_or(|p| self.claimed.contains(&(Kind::Folder, p)));
            let project_in_file = self.claimed.contains(&(Kind::Project, folder.project_id));
            if !self.claimed.contains(&(Kind::Folder, folder.id))
                && parent_in_file
                && project_in_file
                && !self.goes_with_delete(folder.parent_id, folder.project_id)
            {
                kept.push(self.folder_path(folder.id));
            }
        }
        for item in &self.rows.items {
            if self.claimed.contains(&(Kind::Note, item.id)) {
                continue;
            }
            if self.goes_with_delete(item.folder_id, item.project_id) {
                lost += 1;
                continue;
            }
            let (_, body) = masked_body(self.key, item);
            self.reference(&body);
            let folder_in_file = item
                .folder_id
                .is_none_or(|f| self.claimed.contains(&(Kind::Folder, f)));
            if folder_in_file && self.claimed.contains(&(Kind::Project, item.project_id)) {
                kept.push(self.note_path(item));
            }
        }
        for todo in &self.rows.todos {
            if todo.secrets.is_some() {
                let description = mask_template(self.key, 't', todo.id, &todo.description);
                self.reference(&description);
            }
        }
        (kept, lost)
    }

    /// Marks the handles of the placeholders in a masked text as still held.
    fn reference(&mut self, masked: &str) {
        let mut rest = masked;
        while let Some(start) = rest.find(OPEN) {
            let after = &rest[start + OPEN.len()..];
            let Some(end) = after.find(CLOSE) else { break };
            if let Some((handle, _)) = after[..end].rsplit_once(':') {
                self.referenced.insert(handle.to_string());
            }
            rest = &after[end + CLOSE.len()..];
        }
    }

    /// Secrets the vault holds now that nothing holds once the import is applied.
    fn dropped(&self) -> usize {
        let mut held = HashSet::new();
        for item in &self.rows.items {
            let (_, body) = masked_body(self.key, item);
            collect_handles(&body, &mut held);
        }
        for project in &self.rows.projects {
            collect_handles(&masked_overview(self.key, project), &mut held);
        }
        held.difference(&self.referenced).count()
    }
}

fn collect_handles(masked: &str, into: &mut HashSet<String>) {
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

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Project => "Project",
        Kind::Folder => "Folder",
        Kind::Note => "Note",
    }
}

/// A deleted project or folder can't keep anything inside it.
fn refuse_live(name: &str, folders: &[FolderEntry], notes: &[NoteEntry]) -> AppResult<()> {
    let live = notes.iter().any(|n| !n.deleted)
        || folders
            .iter()
            .any(|f| !f.deleted || refuse_live(name, &f.folders, &f.notes).is_err());
    if live {
        return Err(AppError::Invalid(format!(
            "{name} is marked deleted but still holds folders or notes"
        )));
    }
    Ok(())
}

struct Plan<'a> {
    planner: Planner<'a>,
    preview: Preview,
}

fn plan<'a>(
    conn: &Connection,
    key: &'a VaultKey,
    rows: &'a VaultRows,
    bytes: &[u8],
) -> AppResult<Plan<'a>> {
    let file = parse(bytes)?;
    let mut planner = Planner::new(key, rows);
    for project in &file.projects {
        planner.project(project)?;
    }
    let (kept, lost_notes) = planner.left_out();
    let current = export(conn, key)?.fingerprint;
    let mut token = Sha256::new();
    token.update(bytes);
    token.update(current.as_bytes());
    let preview = Preview {
        token: hex(&token.finalize()[..16]),
        changes: std::mem::take(&mut planner.changes),
        kept,
        lost_notes,
        dropped_secrets: planner.dropped(),
        vault_changed: current != file.fingerprint,
    };
    Ok(Plan { planner, preview })
}

/// What importing `bytes` would change. Checks every placeholder; changes nothing.
pub fn preview(conn: &Connection, key: &VaultKey, bytes: &[u8]) -> AppResult<Preview> {
    let rows = vault::dump(conn)?;
    Ok(plan(conn, key, &rows, bytes)?.preview)
}

/// Applies the import previewed as `token`, in one change. Fails if the file or the vault
/// changed since the preview.
pub fn apply(conn: &Connection, key: &VaultKey, bytes: &[u8], token: &str) -> AppResult<()> {
    let rows = vault::dump(conn)?;
    let Plan {
        mut planner,
        preview,
    } = plan(conn, key, &rows, bytes)?;
    if preview.token != token {
        return Err(AppError::Invalid(
            "The file or the vault changed since the preview".to_string(),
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
    // Deletes last, so whatever the file moves out of a deleted folder is safe first.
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
            Op::MoveFolder {
                id: folder,
                project,
                parent,
            } => {
                let parent = parent.map(|p| id(p, &slots));
                folders::move_to(&tx, folder, id(project, &slots), parent)?;
            }
            Op::RenameFolder(folder, name) => folders::rename(&tx, folder, &name)?,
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
                        sealed_body(key, &text, secure)?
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
            Op::DeleteProject(project) => projects::delete(&tx, project)?,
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
    match seal_inline_with(planner.key, &text)? {
        Some((template, sealed)) => {
            projects::update_readme(conn, project, &template, Some(&sealed), now)
        }
        None => projects::update_readme(conn, project, &text, None, now),
    }
}

fn sealed_body(key: &VaultKey, text: &str, secure: bool) -> AppResult<Body> {
    if secure {
        return Ok(Body::Secure(seal_with(key, text)?));
    }
    Ok(match seal_inline_with(key, text)? {
        Some((template, secrets)) => Body::Inline { template, secrets },
        None => Body::Plain(text.to_string()),
    })
}

/// The stored body as it is, sealed parts untouched.
fn stored_body(body: &Body) -> Body {
    let copy = |s: &SecureBody| SecureBody {
        nonce: s.nonce.clone(),
        ciphertext: s.ciphertext.clone(),
    };
    match body {
        Body::Plain(text) => Body::Plain(text.clone()),
        Body::Secure(sealed) => Body::Secure(copy(sealed)),
        Body::Inline { template, secrets } => Body::Inline {
            template: template.clone(),
            secrets: copy(secrets),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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

    fn note(conn: &Connection, project: i64, folder: Option<i64>, title: &str, body: Body) -> i64 {
        items::insert(
            conn,
            &ItemRecord {
                project_id: project,
                folder_id: folder,
                title,
                body: &body,
                tags: &["env/prod".to_string()],
            },
            1,
        )
        .unwrap()
    }

    /// Acme (overview with a secret) / Infra / Stripe (inline secret), Acme / Restic (secure),
    /// Acme / Readme (plain), an empty Muhit and a todo with a secret.
    fn vault(key: &VaultKey) -> Connection {
        let conn = open_in_memory();
        let acme = projects::insert(&conn, "Acme", "", 1).unwrap();
        let (template, sealed) = seal_inline_with(key, &format!("Panel `!{}!`", SECRETS[1]))
            .unwrap()
            .unwrap();
        projects::update_readme(&conn, acme, &template, Some(&sealed), 1).unwrap();
        projects::insert(&conn, "Muhit", "", 1).unwrap();
        let infra = folders::insert(&conn, acme, None, "Infra", 1).unwrap();
        let stripe =
            sealed_body(key, &format!("Key: `!{}!`\nUser: `apo`", SECRETS[0]), false).unwrap();
        note(&conn, acme, Some(infra), "Stripe", stripe);
        note(
            &conn,
            acme,
            None,
            "Restic",
            sealed_body(key, SECRETS[2], true).unwrap(),
        );
        note(
            &conn,
            acme,
            None,
            "Readme",
            Body::Plain("Deploys on Fridays".into()),
        );
        let (template, sealed) = seal_inline_with(key, &format!("pin `!{}!`", SECRETS[3]))
            .unwrap()
            .unwrap();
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

    fn file(conn: &Connection, key: &VaultKey) -> MaskedVault {
        export(conn, key).unwrap()
    }

    fn bytes(file: &MaskedVault) -> Vec<u8> {
        serde_json::to_vec(file).unwrap()
    }

    fn import(conn: &Connection, key: &VaultKey, file: &MaskedVault) -> Preview {
        let bytes = bytes(file);
        let preview = preview(conn, key, &bytes).unwrap();
        apply(conn, key, &bytes, &preview.token).unwrap();
        preview
    }

    /// The note's whole text, secrets in place.
    fn text(conn: &Connection, key: &VaultKey, title: &str) -> (i64, Option<i64>, String) {
        let rows = vault::dump(conn).unwrap();
        let item = rows.items.iter().find(|i| i.title == title).unwrap();
        let text = match &item.body {
            Body::Plain(text) => text.clone(),
            Body::Inline { template, secrets } => {
                open_with(key, Some(template), secrets).unwrap().to_string()
            }
            Body::Secure(sealed) => open_with(key, None, sealed).unwrap().to_string(),
        };
        (item.project_id, item.folder_id, text)
    }

    fn acme(file: &mut MaskedVault) -> &mut ProjectEntry {
        file.projects.iter_mut().find(|p| p.name == "Acme").unwrap()
    }

    #[test]
    fn the_file_holds_no_secret() {
        let key = key();
        let conn = vault(&key);
        let json =
            String::from_utf8(serde_json::to_vec_pretty(&file(&conn, &key)).unwrap()).unwrap();
        for secret in SECRETS {
            assert!(!json.contains(secret), "{secret} in {json}");
        }
        assert!(
            json.contains("{{s:n1.0:") && json.contains("{{s:n2:") && json.contains("{{s:p1.0:")
        );
        assert!(json.contains("{{s:t1.0:") && json.contains("Deploys on Fridays"));
    }

    #[test]
    fn an_unchanged_file_changes_nothing() {
        let key = key();
        let conn = vault(&key);
        let before = file(&conn, &key);
        let preview = import(&conn, &key, &before);
        assert!(preview.changes.is_empty(), "{:?}", preview.changes);
        assert!(preview.kept.is_empty());
        assert_eq!((preview.dropped_secrets, preview.lost_notes), (0, 0));
        assert!(!preview.vault_changed);
        assert_eq!(file(&conn, &key).fingerprint, before.fingerprint);
    }

    #[test]
    fn moves_renames_and_creates_with_values_from_the_vault() {
        let key = key();
        let conn = vault(&key);
        let mut f = file(&conn, &key);
        let acme = acme(&mut f);
        let mut stripe = acme.folders[0].notes.remove(0);
        let restic = acme.notes.iter().position(|n| n.title == "Restic").unwrap();
        let restic = acme.notes.remove(restic);
        acme.folders[0].name = "Servers".into();
        let placeholder = stripe.body[5..stripe.body.find('\n').unwrap()].to_string();
        stripe.title = "Stripe live".into();
        let copy = NoteEntry {
            id: None,
            title: "Keys".into(),
            tags: vec![],
            secure: false,
            body: format!("Copy: {placeholder}\nNew: `!fresh-value-9!`"),
            deleted: false,
        };
        let muhit = f.projects.iter_mut().find(|p| p.name == "Muhit").unwrap();
        muhit.notes.push(stripe);
        muhit.notes.push(restic);
        muhit.folders.push(FolderEntry {
            id: None,
            name: "Vaults".into(),
            folders: vec![],
            notes: vec![copy],
            deleted: false,
        });
        let preview = import(&conn, &key, &f);
        let actions: Vec<(&str, &[Action])> = preview
            .changes
            .iter()
            .map(|c| (c.path.as_str(), c.actions.as_slice()))
            .collect();
        assert!(
            actions.contains(&("Acme / Servers", &[Action::Rename][..])),
            "{actions:?}"
        );
        assert!(actions.contains(&("Muhit / Stripe live", &[Action::Move, Action::Rename][..])));
        assert!(actions.contains(&("Muhit / Restic", &[Action::Move][..])));
        assert!(actions.contains(&("Muhit / Vaults", &[Action::New][..])));
        assert!(actions.contains(&("Muhit / Vaults / Keys", &[Action::New][..])));
        assert_eq!(preview.dropped_secrets, 0);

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
        // Values stay sealed: the plain template never holds them.
        let rows = vault::dump(&conn).unwrap();
        let keys = rows.items.iter().find(|i| i.title == "Keys").unwrap();
        assert!(
            matches!(&keys.body, Body::Inline { template, .. } if !template.contains("sk_live"))
        );
    }

    #[test]
    fn tampered_or_unknown_placeholders_are_refused() {
        let key = key();
        let conn = vault(&key);
        let original = file(&conn, &key);
        let json = String::from_utf8(bytes(&original)).unwrap();
        let start = json.find("{{s:n1.0:").unwrap() + "{{s:n1.0:".len();
        let flipped = if &json[start..start + 1] == "0" {
            "1"
        } else {
            "0"
        };
        let tampered = format!("{}{flipped}{}", &json[..start], &json[start + 1..]);
        assert!(preview(&conn, &key, tampered.as_bytes()).is_err());

        let unknown = json.replacen(
            &json[start - "{{s:n1.0:".len()..start + 8 + 2],
            &placeholder(&key, "n9.0"),
            1,
        );
        let error = preview(&conn, &key, unknown.as_bytes()).unwrap_err();
        assert!(error.to_string().contains("No secret n9.0"), "{error}");

        // A placeholder outside a secret would put its value in plain text.
        let mut f = file(&conn, &key);
        acme(&mut f).notes[0].body = placeholder(&key, "n1.0");
        let error = preview(&conn, &key, &bytes(&f)).unwrap_err();
        assert!(error.to_string().contains("whole"), "{error}");
        // A whole secure note can't become a one-line secret.
        let mut f = file(&conn, &key);
        acme(&mut f).notes[0].body = format!("`!{}!`", placeholder(&key, "n2"));
        assert!(preview(&conn, &key, &bytes(&f)).is_err());
    }

    #[test]
    fn left_out_notes_stay_and_only_marked_ones_go() {
        let key = key();
        let conn = vault(&key);
        let mut f = file(&conn, &key);
        let acme = acme(&mut f);
        acme.notes.retain(|n| n.title != "Readme");
        acme.folders[0].notes[0].deleted = true;
        let preview = import(&conn, &key, &f);
        assert_eq!(preview.kept, vec!["Acme / Readme".to_string()]);
        assert_eq!(preview.dropped_secrets, 1);
        let rows = vault::dump(&conn).unwrap();
        let titles: Vec<&str> = rows.items.iter().map(|i| i.title.as_str()).collect();
        assert!(titles.contains(&"Readme") && !titles.contains(&"Stripe"));
    }

    #[test]
    fn a_deleted_folder_cannot_keep_notes() {
        let key = key();
        let conn = vault(&key);
        let mut f = file(&conn, &key);
        acme(&mut f).folders[0].deleted = true;
        assert!(preview(&conn, &key, &bytes(&f)).is_err());
        acme(&mut f).folders[0].notes[0].deleted = true;
        let preview = import(&conn, &key, &f);
        assert!(
            preview
                .changes
                .iter()
                .any(|c| c.kind == Kind::Folder && c.actions == [Action::Delete])
        );
        assert!(vault::dump(&conn).unwrap().folders.is_empty());
    }

    #[test]
    fn a_stale_preview_is_not_applied() {
        let key = key();
        let conn = vault(&key);
        let f = file(&conn, &key);
        let preview = preview(&conn, &key, &bytes(&f)).unwrap();
        projects::rename(&conn, 2, "Muhit Ltd", 2).unwrap();
        assert!(apply(&conn, &key, &bytes(&f), &preview.token).is_err());
        assert!(
            super::preview(&conn, &key, &bytes(&f))
                .unwrap()
                .vault_changed
        );
    }
}
