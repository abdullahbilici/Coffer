//! Handles name where a secret lives: `[n12.0]` is secret 0 of note 12, `[p3.0]` one in project
//! 3's overview, `[t4.0]` one in todo 4's description, `[n12]` the whole body of secure note 12
//! and `[n12.3]` value 3 inside it (`inputs::note_values`). Tools build them from templates
//! without decrypting anything; the in-app assistant also reads the value next to each handle
//! while the vault is unlocked (`plain`). What the user sees is always resolved here, from the
//! vault. Mirrored by `src/lib/assistant.ts`.

use std::fmt;

use rusqlite::Connection;
use zeroize::Zeroizing;

use super::inputs;
use crate::{
    commands::sealing::{open_spans, open_with},
    crypto::VaultKey,
    db::{
        items::{self, Encrypted},
        projects, secrets as stored, todos,
    },
    error::{AppError, AppResult},
    secrets,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    Note,
    Overview,
    Todo,
    /// One stored secret, wherever it lives (`[s41]`): stable while it moves between texts.
    Secret,
}

impl Source {
    fn letter(self) -> char {
        match self {
            Self::Note => 'n',
            Self::Overview => 'p',
            Self::Todo => 't',
            Self::Secret => 's',
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Handle {
    pub source: Source,
    pub id: i64,
    /// The secret's position in its template; `None` for a whole secure note.
    pub index: Option<usize>,
}

impl fmt::Display for Handle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}{}", self.source.letter(), self.id)?;
        if let Some(index) = self.index {
            write!(f, ".{index}")?;
        }
        write!(f, "]")
    }
}

impl Handle {
    /// Parses `n12.0` or `[n12.0]`.
    pub fn parse(text: &str) -> AppResult<Self> {
        let invalid = || AppError::Invalid(format!("Invalid secret handle: {text}"));
        let inner = text.trim();
        let inner = inner
            .strip_prefix('[')
            .and_then(|t| t.strip_suffix(']'))
            .unwrap_or(inner);
        let mut chars = inner.chars();
        let source = match chars.next() {
            Some('n') => Source::Note,
            Some('p') => Source::Overview,
            Some('t') => Source::Todo,
            Some('s') => Source::Secret,
            _ => return Err(invalid()),
        };
        let rest = chars.as_str();
        let (id, index) = match rest.split_once('.') {
            Some((id, index)) => (id, Some(index.parse().map_err(|_| invalid())?)),
            None => (rest, None),
        };
        let id = id.parse::<u32>().map_err(|_| invalid())?.into();
        if (index.is_none() && !matches!(source, Source::Note | Source::Secret))
            || (index.is_some() && source == Source::Secret)
        {
            return Err(invalid());
        }
        Ok(Self { source, id, index })
    }
}

/// The value behind a handle. Only the user sees it, or a draft they apply copies it.
pub fn reveal(conn: &Connection, key: &VaultKey, handle: Handle) -> AppResult<Zeroizing<String>> {
    let sealed = match handle.source {
        Source::Secret => return open_with(key, &stored::get(conn, handle.id)?.1),
        Source::Note => match items::encrypted(conn, handle.id)? {
            Encrypted::Secure(sealed) => {
                let body = open_with(key, &sealed)?;
                return match handle.index {
                    None => Ok(body),
                    Some(index) => inputs::note_values(handle.id, &body)
                        .1
                        .get(index)
                        .map(|value| Zeroizing::new(value.clone()))
                        .ok_or(AppError::NotFound),
                };
            }
            Encrypted::Inline { spans, .. } => spans,
        },
        Source::Overview => projects::readme_secrets(conn, handle.id)?.1,
        Source::Todo => todos::description_secrets(conn, handle.id)?.1,
    };
    let index = handle.index.ok_or(AppError::NotFound)?;
    open_spans(key, &sealed)?
        .get(index)
        .map(|value| Zeroizing::new(value.clone()))
        .ok_or(AppError::NotFound)
}

/// A readable template with every `` `!n!` `` marker replaced by its handle.
pub fn mask(template: &str, source: Source, id: i64) -> String {
    secrets::replace_markers(template, |index| {
        Handle {
            source,
            id,
            index: Some(index),
        }
        .to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_markers_and_keeps_copyable_values() {
        assert_eq!(
            mask("user: `apo`\npass: `!0!` key `!1!`", Source::Note, 12),
            "user: `apo`\npass: [n12.0] key [n12.1]"
        );
        assert_eq!(mask("no secrets", Source::Todo, 1), "no secrets");
    }

    #[test]
    fn parses_what_it_prints() {
        for text in ["[n12.0]", "[p3.1]", "[t4.0]", "[n7]", "[s41]"] {
            assert_eq!(Handle::parse(text).unwrap().to_string(), text);
        }
        assert_eq!(Handle::parse(" n12.3 ").unwrap().index, Some(3));
        for bad in [
            "[x1.0]", "[n]", "[n1.]", "[p3]", "[n-1.0]", "n1.0.0", "[s4.1]", "",
        ] {
            assert!(Handle::parse(bad).is_err(), "{bad}");
        }
    }
}
