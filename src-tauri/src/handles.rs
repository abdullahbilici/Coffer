//! Handles name where a secret lives, as MCP results, `coffer://secret/…` links and the masked
//! copy write them: `[s41]` is one stored secret wherever it is, `[n12.0]` secret 0 of note 12,
//! `[p3.0]` one in project 3's overview, `[t4.0]` one in todo 4's description and `[n12]` the
//! whole body of secure note 12. Pasted into search, a handle finds its secret; the value
//! shown is always resolved here, from the vault.

use rusqlite::Connection;
use zeroize::Zeroizing;

use crate::{
    commands::sealing::{open_spans, open_with},
    crypto::VaultKey,
    db::{
        items::{self, Encrypted},
        projects, secrets as stored, todos,
    },
    error::{AppError, AppResult},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Note,
    Overview,
    Todo,
    /// One stored secret, wherever it lives (`[s41]`): stable while it moves between texts.
    Secret,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Handle {
    pub source: Source,
    pub id: i64,
    /// The secret's position in its template; `None` for a whole secure note or a stored secret.
    pub index: Option<usize>,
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

/// The value behind a handle, for the user to see or copy.
pub fn reveal(conn: &Connection, key: &VaultKey, handle: Handle) -> AppResult<Zeroizing<String>> {
    let sealed = match handle.source {
        Source::Secret => {
            let sealed = stored::get(conn, handle.id)?.1.ok_or_else(|| {
                AppError::Invalid("That secret is empty: fill it in Coffer first".to_string())
            })?;
            return open_with(key, &sealed);
        }
        Source::Note => match items::encrypted(conn, handle.id)? {
            // A secure note is one secret: only its whole body has a handle.
            Encrypted::Secure(sealed) if handle.index.is_none() => return open_with(key, &sealed),
            Encrypted::Secure(_) => return Err(AppError::NotFound),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_handles() {
        let parsed = |text| {
            let h = Handle::parse(text).unwrap();
            (h.source, h.id, h.index)
        };
        assert_eq!(parsed("[n12.0]"), (Source::Note, 12, Some(0)));
        assert_eq!(parsed("[p3.1]"), (Source::Overview, 3, Some(1)));
        assert_eq!(parsed("[t4.0]"), (Source::Todo, 4, Some(0)));
        assert_eq!(parsed("[n7]"), (Source::Note, 7, None));
        assert_eq!(parsed("[s41]"), (Source::Secret, 41, None));
        assert_eq!(parsed(" n12.3 "), (Source::Note, 12, Some(3)));
        for bad in [
            "[x1.0]", "[n]", "[n1.]", "[p3]", "[n-1.0]", "n1.0.0", "[s4.1]", "",
        ] {
            assert!(Handle::parse(bad).is_err(), "{bad}");
        }
    }
}
