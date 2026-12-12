//! Writing a text (note body, overview, todo description) as Claude sends it: secrets are
//! handles. A handle of this text keeps its secret, one from another text moves that secret
//! here (it leaves the other text), the same handle twice keeps a copy, `[s42: empty]` keeps an
//! empty one, and `` `!!` `` is a new empty secret with its own handle. A value is never taken:
//! the server has no key to seal one.

use std::collections::HashSet;

use rusqlite::Connection;

use super::{
    fail::{Fail, ToolResult},
    view::Vault,
};
use crate::{
    commands::changes::diff,
    db::{
        changes::{Kind, Recorder},
        secrets::{self as stored, Owner, Record, Spans},
    },
    secrets,
};

const MAX_TEXT_LEN: usize = 100_000;

const NO_VALUES: &str = "Secret values can't be written here: Coffer's server never holds the \
key. Put `!!` where a new secret goes (Password: `!!`): it becomes an empty secret with its \
own handle for the owner to fill in Coffer. Or write a \
handle like [s41] to move an existing secret here.";

/// A text ready to store, and the secrets it takes from other texts.
pub struct Composed {
    pub template: String,
    pub spans: Option<Spans>,
    /// (text it leaves, record id)
    pub moved: Vec<(Owner, i64)>,
}

enum Handle {
    Record(i64),
    /// An old positional handle: its text and index.
    Legacy(Owner, usize),
    Whole(i64),
}

/// The handle at the start of `text` (after its `[`): the handle and its length with brackets.
fn handle_at(text: &str) -> Option<(Handle, usize)> {
    let end = text.find(']')?;
    // `[s42: empty]` names an empty secret: the same handle.
    let inner = text[..end].strip_suffix(": empty").unwrap_or(&text[..end]);
    let mut chars = inner.chars();
    let letter = chars.next()?;
    let rest = chars.as_str();
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let handle = match (letter, rest.split_once('.')) {
        ('s', None) if digits(rest) => Handle::Record(rest.parse().ok()?),
        ('n', None) if digits(rest) => Handle::Whole(rest.parse().ok()?),
        ('n' | 'p' | 't', Some((id, index))) if digits(id) && digits(index) => {
            let id = id.parse().ok()?;
            let owner = match letter {
                'n' => Owner::Item(id),
                'p' => Owner::Project(id),
                _ => Owner::Todo(id),
            };
            Handle::Legacy(owner, index.parse().ok()?)
        }
        _ => return None,
    };
    Some((handle, end + 2))
}

fn owner_label(v: &Vault, owner: Owner) -> String {
    match owner {
        Owner::Item(id) => match v.note(id) {
            Some(n) => format!("note:{id} {}", v.note_path(n)),
            None => format!("note:{id}"),
        },
        Owner::Project(id) => match v.project(id) {
            Some(p) => format!("project:{id} {} overview", p.name),
            None => format!("project:{id}"),
        },
        Owner::Todo(id) => match v.todo(id) {
            Some(t) => format!("todo:{id} {}", t.row.title),
            None => format!("todo:{id}"),
        },
    }
}

fn is_legacy(v: &Vault, owner: Owner) -> bool {
    match owner {
        Owner::Item(id) => v
            .note(id)
            .and_then(|n| n.text.as_ref())
            .is_some_and(|t| t.legacy),
        Owner::Project(id) => v.project(id).is_some_and(|p| p.overview.legacy),
        Owner::Todo(id) => v.todo(id).is_some_and(|t| t.description.legacy),
    }
}

fn not_upgraded(what: &str) -> Fail {
    Fail::not_upgraded(format!(
        "{what} can't move yet: Coffer upgrades how it stores secrets the next time it is \
unlocked. Ask the owner to unlock Coffer once, then try again."
    ))
}

/// Checks a text and turns its handles into markers for `owner`.
pub fn compose(conn: &Connection, v: &Vault, owner: Owner, text: &str) -> ToolResult<Composed> {
    if text.len() > MAX_TEXT_LEN {
        return Err(Fail::invalid(
            "That text is too long (100,000 characters at most).",
        ));
    }
    if !secrets::extract(text).1.is_empty() {
        return Err(Fail::value_refused(NO_VALUES));
    }
    refuse_plain_values(text)?;

    let legacy_here = is_legacy(v, owner);
    let mut template = String::with_capacity(text.len());
    let mut records: Vec<Record> = Vec::new();
    let mut used: HashSet<i64> = HashSet::new();
    let mut legacy_markers = false;
    let mut moved: Vec<(Owner, i64)> = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        template.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some((handle, len)) = handle_at(after) else {
            template.push('[');
            rest = after;
            continue;
        };
        let shown = &rest[open..open + len];
        rest = &rest[open + len..];
        let record = match handle {
            Handle::Whole(id) => {
                return Err(Fail::invalid(format!(
                    "{shown} is the whole text of secure note:{id}; a text can't hold it. Move \
the note instead."
                )));
            }
            Handle::Legacy(from, index) if from == owner && legacy_here => {
                legacy_markers = true;
                template.push_str(&format!("`!{index}!`"));
                continue;
            }
            Handle::Legacy(from, index) => match stored::alias(conn, from, index)? {
                Some(id) => id,
                None if is_legacy(v, from) => return Err(not_upgraded(shown)),
                None => {
                    return Err(Fail::not_found(format!(
                        "{shown} is an old handle that no longer names a secret. Read {} again \
for its handles.",
                        owner_label(v, from)
                    )));
                }
            },
            Handle::Record(id) => id,
        };
        if legacy_here {
            return Err(not_upgraded(&format!(
                "{} still stores its secrets the old way, so {shown}",
                owner_label(v, owner)
            )));
        }
        let Some(from) = stored::owner_of(conn, record)? else {
            return Err(Fail::not_found(format!(
                "There is no secret {shown}. Use the handles get shows."
            )));
        };
        let sealed = stored::get(conn, record)?.1;
        template.push_str(&format!("`!{}!`", records.len()));
        if used.insert(record) {
            if from != owner {
                moved.push((from, record));
            }
            records.push(Record {
                id: Some(record),
                sealed,
            });
        } else {
            records.push(Record { id: None, sealed });
        }
    }
    template.push_str(rest);
    if legacy_markers && !records.is_empty() {
        return Err(not_upgraded(&owner_label(v, owner)));
    }
    let spans = if legacy_markers {
        stored::load(conn, owner)?.1
    } else if records.is_empty() {
        None
    } else {
        Some(Spans::Records(records))
    };
    Ok(Composed {
        template,
        spans,
        moved,
    })
}

/// Labels that always mean a secret, in English and Turkish.
fn names_secret(label: &str) -> bool {
    const PARTS: [&str; 12] = [
        "password",
        "passwd",
        "şifre",
        "sifre",
        "parola",
        "secret",
        "token",
        "private",
        "api key",
        "apikey",
        "recovery",
        "yedek kod",
    ];
    const WORDS: [&str; 8] = [
        "pin", "otp", "2fa", "code", "codes", "kod", "kodu", "kodları",
    ];
    let label = normalize(label);
    PARTS.iter().any(|p| label.contains(p)) || label.split(' ').any(|w| WORDS.contains(&w))
}

/// Lowercase words only, so "API key", "api-key:" and "**Api Key**" compare equal.
fn normalize(label: &str) -> String {
    label
        .chars()
        .map(|c| match c {
            'ı' | 'İ' => 'i',
            c if c.is_alphanumeric() => c.to_lowercase().next().unwrap_or(c),
            _ => ' ',
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether a field's value looks like a credential rather than words: one token of six or
/// more characters with a digit or a symbol in it (`hunter2`, `sk_live_…`, not `monthly`).
fn looks_secret(value: &str) -> bool {
    let value = value.trim().trim_matches('`');
    value.chars().count() >= 6
        && !value.contains(char::is_whitespace)
        && value.chars().any(|c| !c.is_alphabetic())
}

/// A line like `Password: hunter2` would keep a secret readable: refused.
fn refuse_plain_values(text: &str) -> ToolResult<()> {
    for line in text.lines() {
        let Some((label, value)) = line.split_once(':') else {
            continue;
        };
        let label = label.trim_start_matches(['-', '*', '#', '|', ' ']);
        let value = value.trim();
        let handled =
            value.contains("`!!`") || value.split('[').skip(1).any(|h| handle_at(h).is_some());
        if names_secret(label) && !handled && looks_secret(value) {
            return Err(Fail::value_refused(format!(
                "The {} line looks like a secret written as plain text. {NO_VALUES}",
                label.trim()
            )));
        }
    }
    Ok(())
}

/// Stores a composed text for `owner` and takes each moved secret out of the text it left.
/// Every row it changes is noted in `recorder` first. Returns one line per text a secret left.
pub fn store(
    conn: &Connection,
    v: &Vault,
    recorder: &mut Recorder,
    owner: Owner,
    composed: Composed,
    now: i64,
) -> ToolResult<Vec<String>> {
    let kind = kind_of(owner);
    recorder.touch_text(conn, kind, owner.id())?;
    let mut sources: Vec<Owner> = Vec::new();
    for (from, _) in &composed.moved {
        if !sources.contains(from) {
            sources.push(*from);
            recorder.touch_text(conn, kind_of(*from), from.id())?;
        }
    }
    stored::store(
        conn,
        owner,
        &composed.template,
        composed.spans.as_ref(),
        now,
    )?;
    touch_updated(conn, owner, now)?;
    let mut lines = Vec::new();
    for from in sources {
        let ids: Vec<i64> = composed
            .moved
            .iter()
            .filter(|(o, _)| *o == from)
            .map(|(_, id)| *id)
            .collect();
        let (template, spans) = stored::load_full(conn, from)?;
        let Some(Spans::Records(records)) = spans else {
            continue;
        };
        // The records still there (the moved ones belong to `owner` now and aren't listed).
        let positions: Vec<Option<usize>> = {
            let mut next = 0;
            records
                .iter()
                .map(|r| {
                    if r.id.is_some_and(|id| ids.contains(&id)) {
                        None
                    } else {
                        next += 1;
                        Some(next - 1)
                    }
                })
                .collect()
        };
        let kept: Vec<Record> = records
            .iter()
            .filter(|r| !r.id.is_some_and(|id| ids.contains(&id)))
            .cloned()
            .collect();
        let handle = |r: &Record| match r.sealed {
            Some(_) => format!("[s{}]", r.id.unwrap_or_default()),
            None => format!("[s{}: empty]", r.id.unwrap_or_default()),
        };
        let before = secrets::replace_markers(&template, |k| {
            records.get(k).map(handle).unwrap_or_default()
        });
        let left =
            secrets::replace_markers(&template, |k| match positions.get(k).copied().flatten() {
                Some(j) => format!("`!{j}!`"),
                None => GONE.to_string(),
            });
        let left = drop_bare_labels(&left);
        let after =
            secrets::replace_markers(&left, |j| kept.get(j).map(handle).unwrap_or_default());
        let spans = (!kept.is_empty()).then_some(Spans::Records(kept));
        stored::store(conn, from, &left, spans.as_ref(), now)?;
        touch_updated(conn, from, now)?;
        let handles: Vec<String> = ids.iter().map(|id| format!("[s{id}]")).collect();
        let mut line = format!(
            "moved {} here from {}; there:",
            handles.join(" "),
            owner_label(v, from)
        );
        for change in diff(&before, &after) {
            match change.op {
                "del" => line.push_str(&format!("\n  - {}", change.text)),
                "add" => line.push_str(&format!("\n  + {}", change.text)),
                _ => {}
            }
        }
        lines.push(line);
    }
    for id in stored::ids_of(conn, owner)? {
        if !recorder.knows(Kind::Secret, id) {
            recorder.created(Kind::Secret, id);
        }
    }
    Ok(lines)
}

/// Marks where a moved secret was, until its line is looked at.
const GONE: &str = "\u{1}";

/// The text with the marks of moved secrets taken out, and every line they leave holding only a
/// label (`Password:`) or nothing removed.
fn drop_bare_labels(text: &str) -> String {
    text.split('\n')
        .filter_map(|line| {
            if !line.contains(GONE) {
                return Some(line.to_string());
            }
            let line = line.replace(GONE, "");
            let t = line.trim();
            let label = t
                .strip_suffix(':')
                .is_some_and(|l| !l.contains(':') && !l.contains('`'));
            (!t.is_empty() && !label).then_some(line)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn kind_of(owner: Owner) -> Kind {
    match owner {
        Owner::Item(_) => Kind::Item,
        Owner::Project(_) => Kind::Project,
        Owner::Todo(_) => Kind::Todo,
    }
}

fn touch_updated(conn: &Connection, owner: Owner, now: i64) -> ToolResult<()> {
    let table = match owner {
        Owner::Item(_) => "items",
        Owner::Project(_) => "projects",
        Owner::Todo(_) => "todos",
    };
    conn.execute(
        &format!("UPDATE {table} SET updated_at = ?2 WHERE id = ?1"),
        rusqlite::params![owner.id(), now],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_that_name_a_secret() {
        for label in [
            "Password",
            "DB şifresi",
            "API key",
            "**Api-Key**",
            "Auth token",
            "PIN",
            "2FA yedek kodları",
        ] {
            assert!(names_secret(label), "{label}");
        }
        for label in [
            "User",
            "Host",
            "Access key ID",
            "Publishable key",
            "URL",
            "Postcode",
        ] {
            assert!(!names_secret(label), "{label}");
        }
    }
}
