//! The vault as `coffer --mcp` shows it: loaded once per call without the key, with every
//! secret as its handle (`[s41]`, or `[n12.0]` for a text not converted yet) and one plain-text
//! format for every tool. A text is shown exactly as Claude writes it back: handles bare, empty
//! secrets as `` `!!` ``, links in the header.

use rusqlite::Connection;

use super::spend;
use crate::{
    db::{
        items::Body,
        payments::{self, Payment},
        secrets::{Owner, Spans},
        vault::{self, TodoRow},
    },
    error::AppResult,
    links, secrets,
    time::local_date,
};

/// A readable text (note body, overview, todo description) and the handle behind each marker.
pub struct Text {
    /// Every secret, filled or empty, is a marker (`` `!0!` ``, `` `!1!` ``, …) in reading
    /// order. A legacy text keeps its empty secrets as `` `!!` ``.
    pub template: String,
    /// `[s41]` (or `[n12.0]` in a legacy text) per marker.
    pub handles: Vec<String>,
    /// Per marker: an empty secret, still to be filled.
    pub empty: Vec<bool>,
    /// Still one sealed list: its secrets can't move yet.
    pub legacy: bool,
}

impl Text {
    fn new(template: String, spans: Option<&Spans>, owner: Owner) -> Self {
        let letter = match owner {
            Owner::Item(_) => 'n',
            Owner::Project(_) => 'p',
            Owner::Todo(_) => 't',
        };
        let (handles, empty, legacy) = match spans {
            None => (Vec::new(), Vec::new(), false),
            Some(Spans::Legacy(_)) => {
                let count = crate::db::secrets::marker_count(&template);
                let handles = (0..count)
                    .map(|k| format!("[{letter}{}.{k}]", owner.id()))
                    .collect();
                (handles, vec![false; count], true)
            }
            Some(Spans::Records(records)) => (
                records
                    .iter()
                    .map(|r| format!("[s{}]", r.id.unwrap_or_default()))
                    .collect(),
                records.iter().map(|r| r.sealed.is_none()).collect(),
                false,
            ),
        };
        Self {
            template,
            handles,
            empty,
            legacy,
        }
    }

    /// The text as Claude reads and writes it: `[s41]`, and `[s42: empty]` for an empty secret.
    pub fn shown(&self) -> String {
        secrets::replace_markers(&self.template, |k| match self.handles.get(k) {
            Some(h) if self.empty.get(k) == Some(&true) => {
                format!("{}: empty]", h.trim_end_matches(']'))
            }
            Some(h) => h.clone(),
            None => String::new(),
        })
    }

    /// The handles of filled secrets.
    pub fn filled(&self) -> Vec<&str> {
        self.handles
            .iter()
            .zip(&self.empty)
            .filter(|(_, empty)| !**empty)
            .map(|(h, _)| h.as_str())
            .collect()
    }

    /// Each empty secret's field label ("" without one) and handle (`None` in a legacy text).
    pub fn empties(&self) -> Vec<(String, Option<String>)> {
        let mut handles = Vec::new();
        let text = secrets::replace_markers(&self.template, |k| {
            if self.empty.get(k) == Some(&true) {
                handles.push(self.handles[k].clone());
                "`!!`".to_string()
            } else {
                "`!0!`".to_string()
            }
        });
        let mut handles = handles.into_iter();
        secrets::empty_fields(&text)
            .into_iter()
            .map(|label| (label, if self.legacy { None } else { handles.next() }))
            .collect()
    }

    /// `secrets: [s41] · empty: Password [s42]`, or nothing.
    fn summary(&self) -> Vec<String> {
        let mut parts = Vec::new();
        let filled = self.filled();
        if !filled.is_empty() {
            parts.push(format!("secrets: {}", filled.join(" ")));
        }
        let empties = self.empties();
        if !empties.is_empty() {
            parts.push(format!("empty: {}", empty_labels(&empties)));
        }
        parts
    }

    /// `secret links: coffer://secret/s41 …`, or `None`.
    fn links(&self) -> Option<String> {
        (!self.handles.is_empty()).then(|| {
            let list: Vec<String> = self
                .handles
                .iter()
                .map(|h| links::secret(h.trim_matches(['[', ']'])))
                .collect();
            format!("secret links: {}", list.join(" "))
        })
    }

    /// `2 secrets, 1 empty`, or "".
    fn counts(&self) -> String {
        let mut parts = Vec::new();
        match self.filled().len() {
            0 => {}
            1 => parts.push("1 secret".to_string()),
            n => parts.push(format!("{n} secrets")),
        }
        match self.empties().len() {
            0 => {}
            n => parts.push(format!("{n} empty")),
        }
        parts.join(", ")
    }
}

/// `Password [s42], API key [s43]`, or the label alone without a handle.
pub fn empty_labels(empties: &[(String, Option<String>)]) -> String {
    empties
        .iter()
        .map(|(label, handle)| {
            let label = if label.is_empty() {
                "(no label)"
            } else {
                label
            };
            match handle {
                Some(h) => format!("{label} {h}"),
                None => label.to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// A text as stored, every secret (filled or empty) a handle.
fn full_text(conn: &Connection, owner: Owner) -> AppResult<Text> {
    let (template, spans) = crate::db::secrets::load_full(conn, owner)?;
    Ok(Text::new(template, spans.as_ref(), owner))
}

pub struct Project {
    pub id: i64,
    pub name: String,
    pub overview: Text,
}

pub struct Folder {
    pub id: i64,
    pub project_id: i64,
    pub parent_id: Option<i64>,
    pub name: String,
}

pub struct Note {
    pub id: i64,
    pub project_id: i64,
    pub folder_id: Option<i64>,
    pub title: String,
    pub tags: Vec<String>,
    pub updated_at: i64,
    /// `None` for a secure note.
    pub text: Option<Text>,
}

pub struct Todo {
    pub row: TodoRow,
    pub description: Text,
}

pub struct Vault {
    pub projects: Vec<Project>,
    pub folders: Vec<Folder>,
    pub notes: Vec<Note>,
    pub todos: Vec<Todo>,
    pub payments: Vec<Payment>,
    pub today: String,
}

impl Vault {
    pub fn load(conn: &Connection, today: &str) -> AppResult<Self> {
        let rows = vault::dump(conn)?;
        let mut projects: Vec<Project> = rows
            .projects
            .into_iter()
            .map(|p| {
                Ok(Project {
                    id: p.id,
                    overview: full_text(conn, Owner::Project(p.id))?,
                    name: p.name,
                })
            })
            .collect::<AppResult<_>>()?;
        projects.sort_by_key(|p| p.name.to_lowercase());
        let mut folders: Vec<Folder> = rows
            .folders
            .into_iter()
            .map(|f| Folder {
                id: f.id,
                project_id: f.project_id,
                parent_id: f.parent_id,
                name: f.name,
            })
            .collect();
        folders.sort_by_key(|f| f.name.to_lowercase());
        let mut notes: Vec<Note> = rows
            .items
            .into_iter()
            .map(|i| {
                let text = match i.body {
                    Body::Secure(_) => None,
                    _ => Some(full_text(conn, Owner::Item(i.id))?),
                };
                Ok(Note {
                    id: i.id,
                    project_id: i.project_id,
                    folder_id: i.folder_id,
                    title: i.title,
                    tags: i.tags,
                    updated_at: i.updated_at,
                    text,
                })
            })
            .collect::<AppResult<_>>()?;
        notes.sort_by_key(|n| n.title.to_lowercase());
        let todos = rows
            .todos
            .into_iter()
            .map(|t| {
                Ok(Todo {
                    description: full_text(conn, Owner::Todo(t.id))?,
                    row: t,
                })
            })
            .collect::<AppResult<_>>()?;
        Ok(Self {
            projects,
            folders,
            notes,
            todos,
            payments: payments::list(conn)?,
            today: today.to_string(),
        })
    }

    pub fn project(&self, id: i64) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    pub fn folder(&self, id: i64) -> Option<&Folder> {
        self.folders.iter().find(|f| f.id == id)
    }

    pub fn note(&self, id: i64) -> Option<&Note> {
        self.notes.iter().find(|n| n.id == id)
    }

    pub fn todo(&self, id: i64) -> Option<&Todo> {
        self.todos.iter().find(|t| t.row.id == id)
    }

    pub fn payment(&self, id: i64) -> Option<&Payment> {
        self.payments.iter().find(|p| p.id == id)
    }

    fn project_name(&self, id: Option<i64>) -> &str {
        id.and_then(|id| self.project(id))
            .map_or("no project", |p| p.name.as_str())
    }

    /// `Skyline/Servers/Old` for a project and a folder in it.
    pub fn place(&self, project_id: i64, mut folder: Option<i64>) -> String {
        let mut parts = Vec::new();
        while let Some(f) = folder.and_then(|id| self.folder(id)) {
            parts.push(f.name.as_str());
            folder = f.parent_id;
        }
        parts.push(self.project_name(Some(project_id)));
        parts.reverse();
        parts.join("/")
    }

    pub fn folder_path(&self, folder: &Folder) -> String {
        self.place(folder.project_id, Some(folder.id))
    }

    pub fn note_path(&self, note: &Note) -> String {
        format!(
            "{}/{}",
            self.place(note.project_id, note.folder_id),
            note.title
        )
    }

    /// Folders directly inside a project root (`parent` `None`) or a folder.
    pub fn subfolders(&self, project_id: i64, parent: Option<i64>) -> Vec<&Folder> {
        self.folders
            .iter()
            .filter(|f| f.project_id == project_id && f.parent_id == parent)
            .collect()
    }

    pub fn notes_in(&self, project_id: i64, folder: Option<i64>) -> Vec<&Note> {
        self.notes
            .iter()
            .filter(|n| n.project_id == project_id && n.folder_id == folder)
            .collect()
    }

    /// Whether `folder` is `ancestor` or inside it.
    pub fn within(&self, mut folder: Option<i64>, ancestor: i64) -> bool {
        while let Some(id) = folder {
            if id == ancestor {
                return true;
            }
            folder = self.folder(id).and_then(|f| f.parent_id);
        }
        false
    }

    // Lines and blocks.

    /// `note:12 Nimbus server · env/prod · 2 secrets, 1 empty` (with `path` the full path).
    pub fn note_line(&self, note: &Note, path: bool) -> String {
        let mut line = format!(
            "note:{} {}",
            note.id,
            if path {
                self.note_path(note)
            } else {
                note.title.clone()
            }
        );
        if !note.tags.is_empty() {
            line.push_str(&format!(" · {}", note.tags.join(", ")));
        }
        match &note.text {
            None => line.push_str(" · secure"),
            Some(text) => {
                let counts = text.counts();
                if !counts.is_empty() {
                    line.push_str(&format!(" · {counts}"));
                }
            }
        }
        line
    }

    /// A note in full.
    pub fn note_block(&self, note: &Note, cut: Option<usize>) -> String {
        let mut out = format!(
            "note:{} · {} · {}",
            note.id,
            self.note_path(note),
            links::note(note.id)
        );
        let mut facts = Vec::new();
        if !note.tags.is_empty() {
            facts.push(format!("tags: {}", note.tags.join(", ")));
        }
        facts.push(format!("updated {}", local_date(note.updated_at)));
        if let Some(text) = &note.text {
            facts.extend(text.summary());
        }
        out.push_str(&format!("\n{}", facts.join(" · ")));
        let todos: Vec<String> = self
            .todos
            .iter()
            .filter(|t| t.row.item_id == Some(note.id))
            .map(|t| self.todo_short(t))
            .collect();
        match &note.text {
            None => out.push_str(&format!(
                "\nsecure: the whole text is secret [n{0}] {1}",
                note.id,
                links::secret(&format!("n{}", note.id))
            )),
            Some(text) => {
                if let Some(links) = text.links() {
                    out.push_str(&format!("\n{links}"));
                }
            }
        }
        if !todos.is_empty() {
            out.push_str(&format!("\ntodos: {}", todos.join(" · ")));
        }
        if let Some(text) = &note.text {
            let shown = text.shown();
            if shown.trim().is_empty() {
                out.push_str("\n\n(empty)");
            } else {
                out.push_str(&format!("\n\n{}", clipped(&shown, cut, note.id)));
            }
        }
        out
    }

    /// An indented tree of a project root or folder: folders, then notes.
    pub fn tree(
        &self,
        project_id: i64,
        folder: Option<i64>,
        indent: usize,
        depth: Option<usize>,
    ) -> String {
        let mut out = String::new();
        let pad = "  ".repeat(indent);
        for f in self.subfolders(project_id, folder) {
            out.push_str(&format!("{pad}folder:{} {}/\n", f.id, f.name));
            if depth.is_none_or(|d| d > 1) {
                out.push_str(&self.tree(project_id, Some(f.id), indent + 1, depth.map(|d| d - 1)));
            } else {
                let inside = self.count_inside(project_id, f.id);
                if inside > 0 {
                    out.push_str(&format!("{pad}  ({inside} notes inside)\n"));
                }
            }
        }
        for n in self.notes_in(project_id, folder) {
            out.push_str(&format!("{pad}{}\n", self.note_line(n, false)));
        }
        out
    }

    fn count_inside(&self, project_id: i64, folder: i64) -> usize {
        self.notes
            .iter()
            .filter(|n| n.project_id == project_id && self.within(n.folder_id, folder))
            .count()
    }

    pub fn open_todos(&self, project: Option<i64>) -> Vec<&Todo> {
        self.todos
            .iter()
            .filter(|t| !t.row.done && t.row.project_id == project)
            .collect()
    }

    /// `todo:4 Renew SSL (due 2027-01-15)`.
    fn todo_short(&self, t: &Todo) -> String {
        let mut line = format!("todo:{} {}", t.row.id, t.row.title);
        if t.row.done {
            line.push_str(" (done)");
        } else if let Some(due) = &t.row.due_date {
            if due.as_str() < self.today.as_str() {
                line.push_str(&format!(" (overdue since {due})"));
            } else {
                line.push_str(&format!(" (due {due})"));
            }
        }
        line
    }

    /// `todo:4 Renew SSL · Skyline · due 2027-01-15 · note:12`.
    pub fn todo_line(&self, t: &Todo) -> String {
        let mut parts = vec![
            format!("todo:{} {}", t.row.id, t.row.title),
            self.project_name(t.row.project_id).to_string(),
        ];
        match &t.row.due_date {
            _ if t.row.done => parts.push("done".to_string()),
            Some(due) if due.as_str() < self.today.as_str() => {
                parts.push(format!("overdue since {due}"))
            }
            Some(due) => parts.push(format!("due {due}")),
            None => {}
        }
        if let Some(note) = t.row.item_id {
            parts.push(format!("note:{note}"));
        }
        let counts = t.description.counts();
        if !counts.is_empty() {
            parts.push(counts);
        }
        parts.join(" · ")
    }

    pub fn todo_block(&self, t: &Todo) -> String {
        let mut out = self.todo_line(t);
        let summary = t.description.summary();
        if !summary.is_empty() {
            out.push_str(&format!("\n{}", summary.join(" · ")));
        }
        if let Some(links) = t.description.links() {
            out.push_str(&format!("\n{links}"));
        }
        let shown = t.description.shown();
        if !shown.trim().is_empty() {
            out.push_str(&format!("\n\n{shown}"));
        }
        out
    }

    /// `payment:2 Nimbus VPS · Skyline · 24.90 EUR monthly since 2026-03-01 · next 2027-01-01`.
    pub fn payment_line(&self, p: &Payment) -> String {
        let today = self.today.as_str();
        let price = spend::price_on(p, today.max(p.start_date.as_str()));
        let mut line = format!(
            "payment:{} {} · {} · {} ",
            p.id,
            p.name,
            self.project_name(p.project_id),
            spend::money(price, &p.currency)
        );
        if p.cycle == "once" {
            line.push_str(&format!("once on {}", p.start_date));
        } else {
            line.push_str(&format!("{} since {}", p.cycle, p.start_date));
        }
        if p.prices.len() > 1 {
            let history: Vec<String> = p
                .prices
                .iter()
                .map(|x| format!("{} from {}", spend::money(x.amount, &p.currency), x.from))
                .collect();
            line.push_str(&format!(" (prices: {})", history.join(", ")));
        }
        match (&p.cancel_date, spend::next_due(p, today)) {
            (Some(cancel), _) if cancel.as_str() <= today => {
                line.push_str(&format!(" · cancelled from {cancel}"));
            }
            (cancel, next) => {
                if let Some(next) = next {
                    line.push_str(&format!(" · next {next}"));
                }
                if let Some(cancel) = cancel {
                    line.push_str(&format!(" · ends {cancel}"));
                }
            }
        }
        line
    }

    /// `spend Skyline: 24.90 EUR/month · 298.80 EUR/year`.
    pub fn spend_line<'a>(
        &self,
        label: &str,
        payments: impl IntoIterator<Item = &'a Payment>,
    ) -> String {
        let rate = spend::monthly_rate(payments, &self.today);
        let per_month = spend::totals_text(&rate);
        let per_year: spend::Totals = rate.iter().map(|(c, a)| (c.clone(), a * 12)).collect();
        format!(
            "spend {label}: {per_month} per month · {} per year",
            spend::totals_text(&per_year)
        )
    }

    pub fn folder_block(&self, folder: &Folder, full: bool) -> String {
        let mut out = format!(
            "folder:{} · {} · {}",
            folder.id,
            self.folder_path(folder),
            links::folder(folder.id)
        );
        let subfolders = self.subfolders(folder.project_id, Some(folder.id));
        if !subfolders.is_empty() {
            let list: Vec<String> = subfolders
                .iter()
                .map(|f| {
                    format!(
                        "folder:{} {}/ ({} notes)",
                        f.id,
                        f.name,
                        self.count_inside(folder.project_id, f.id)
                    )
                })
                .collect();
            out.push_str(&format!("\nfolders: {}", list.join(" · ")));
        }
        let notes = self.notes_in(folder.project_id, Some(folder.id));
        if notes.is_empty() && subfolders.is_empty() {
            out.push_str("\n(empty)");
        } else if !notes.is_empty() {
            out.push_str("\nnotes:");
            for n in &notes {
                out.push_str(&format!("\n- {}", self.note_line(n, false)));
            }
        }
        if full {
            for n in self.notes.iter().filter(|n| {
                n.project_id == folder.project_id && self.within(n.folder_id, folder.id)
            }) {
                out.push_str(&format!("\n\n{}", self.note_block(n, None)));
            }
        }
        out
    }

    pub fn project_block(&self, project: &Project, full: bool) -> String {
        let mut out = format!(
            "project:{} · {} · {}",
            project.id,
            project.name,
            links::project(project.id)
        );
        let summary = project.overview.summary();
        if !summary.is_empty() {
            out.push_str(&format!("\n{}", summary.join(" · ")));
        }
        if let Some(links) = project.overview.links() {
            out.push_str(&format!("\n{links}"));
        }
        let overview = project.overview.shown();
        if overview.trim().is_empty() {
            out.push_str("\noverview: (empty)");
        } else {
            out.push_str(&format!("\noverview:\n{}", overview.trim_end()));
        }
        let tree = self.tree(project.id, None, 1, None);
        if tree.is_empty() {
            out.push_str("\ntree: (empty)");
        } else {
            out.push_str(&format!("\ntree:\n{}", tree.trim_end()));
        }
        let todos: Vec<String> = self
            .open_todos(Some(project.id))
            .into_iter()
            .map(|t| self.todo_short(t))
            .collect();
        if !todos.is_empty() {
            out.push_str(&format!("\ntodos: {}", todos.join(" · ")));
        }
        let payments: Vec<&Payment> = self
            .payments
            .iter()
            .filter(|p| p.project_id == Some(project.id))
            .collect();
        if !payments.is_empty() {
            out.push_str("\npayments:");
            for p in &payments {
                out.push_str(&format!("\n- {}", self.payment_line(p)));
            }
            out.push_str(&format!(
                "\n{}",
                self.spend_line(&project.name, payments.iter().copied())
            ));
        }
        if full {
            for n in self.notes.iter().filter(|n| n.project_id == project.id) {
                out.push_str(&format!("\n\n{}", self.note_block(n, None)));
            }
        }
        out
    }

    /// Every empty secret, with where it is and its label.
    pub fn empty_secrets(&self) -> Vec<String> {
        let line = |place: String, (label, handle): (String, Option<String>)| {
            let label = if label.is_empty() {
                "(no label)".to_string()
            } else {
                label
            };
            match handle {
                Some(h) => format!(
                    "{place} · {label} · {h} {}",
                    links::secret(h.trim_matches(['[', ']']))
                ),
                None => format!("{place} · {label}"),
            }
        };
        let mut out = Vec::new();
        for n in &self.notes {
            if let Some(text) = &n.text {
                for empty in text.empties() {
                    out.push(line(format!("note:{} {}", n.id, self.note_path(n)), empty));
                }
            }
        }
        for p in &self.projects {
            for empty in p.overview.empties() {
                out.push(line(format!("project:{} {} overview", p.id, p.name), empty));
            }
        }
        for t in &self.todos {
            for empty in t.description.empties() {
                out.push(line(format!("todo:{} {}", t.row.id, t.row.title), empty));
            }
        }
        out
    }
}

/// A body cut at about `max` characters on a line break, with how to read the rest.
fn clipped(text: &str, max: Option<usize>, note: i64) -> String {
    match max {
        Some(max) if text.len() > max => {
            let mut end = max;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            let end = text[..end].rfind('\n').unwrap_or(end);
            format!("{}\n(cut; get note:{note} for the rest)", &text[..end])
        }
        _ => text.to_string(),
    }
}
