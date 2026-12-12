//! Encryption helpers shared by commands that store secrets (items, project overviews, todos)
//! and by backups, which re-seal a whole vault with the same key.

use rusqlite::Connection;
use zeroize::Zeroizing;

use crate::{
    crypto::{self, VaultKey},
    db::{
        Change, SecureBody,
        items::Encrypted,
        secrets::{self as stored, Owner, Record, Spans},
    },
    error::{AppError, AppResult},
    secrets,
    state::AppState,
};

/// Encrypts with the session key; fails with `Locked` when the unlock window is closed.
pub fn seal(state: &AppState, plaintext: &str) -> AppResult<SecureBody> {
    seal_with(&state.session().active_key()?, plaintext)
}

/// Splits the `` `!...!` `` spans and empty secrets (`` `!!` ``) out of `body` and seals each
/// value with the session key, keeping `previous`'s records (and so their handles) where it can
/// (see `reseal_inline_with`). Returns `None` when the body has neither.
pub fn reseal_inline(
    state: &AppState,
    body: &str,
    previous: Option<&Spans>,
) -> AppResult<Option<(String, Spans)>> {
    reseal_inline_with(&state.session().active_key()?, body, previous)
}

/// Every secret `owner`'s text holds now, empty ones too, to keep their records through an
/// edit. `None` for a text without secrets, a secure note or one that doesn't exist yet.
pub fn previous_spans(conn: &Connection, owner: Owner) -> AppResult<Option<Spans>> {
    match stored::load_full(conn, owner) {
        Ok((_, spans)) => Ok(spans),
        Err(AppError::NotFound) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Puts a template's decrypted secrets back into it, with the session key.
pub fn open_inline(state: &AppState, template: &str, spans: &Spans) -> AppResult<String> {
    Ok(open_inline_with(&state.session().active_key()?, template, spans)?.to_string())
}

pub fn seal_with(key: &VaultKey, plaintext: &str) -> AppResult<SecureBody> {
    let (nonce, ciphertext) = crypto::encrypt(key, plaintext)?;
    Ok(SecureBody { nonce, ciphertext })
}

/// Like `reseal_inline` with nothing to keep: every secret becomes a new record.
pub fn seal_inline_with(key: &VaultKey, body: &str) -> AppResult<Option<(String, Spans)>> {
    reseal_inline_with(key, body, None)
}

/// Like `reseal_inline`, with an explicit key. Returns a template where every secret, filled
/// or empty, is a marker into the records. `previous`'s records are kept in two passes: a value
/// it already holds keeps that record; then the rest take the remaining records in reading
/// order, so filling an empty secret, emptying a filled one or changing a value keeps its
/// handle.
pub fn reseal_inline_with(
    key: &VaultKey,
    body: &str,
    previous: Option<&Spans>,
) -> AppResult<Option<(String, Spans)>> {
    let (template, slots) = secrets::extract_slots(body);
    let slots = Zeroizing::new(slots);
    if slots.is_empty() {
        return Ok(None);
    }
    // (id, decrypted value or `None` while empty), in reading order.
    let old: Vec<(i64, Option<Zeroizing<String>>)> = match previous {
        Some(Spans::Records(records)) => records
            .iter()
            .filter_map(|r| r.id.map(|id| (id, &r.sealed)))
            .map(|(id, sealed)| Ok((id, sealed.as_ref().map(|s| open_with(key, s)).transpose()?)))
            .collect::<AppResult<_>>()?,
        _ => Vec::new(),
    };
    let mut taken = vec![false; old.len()];
    let mut ids: Vec<Option<i64>> = slots
        .iter()
        .map(|slot| {
            let value = slot.as_deref()?;
            let found = old.iter().enumerate().position(|(k, (_, v))| {
                !taken[k] && v.as_ref().is_some_and(|v| v.as_str() == value)
            })?;
            taken[found] = true;
            Some(old[found].0)
        })
        .collect();
    let mut rest = old
        .iter()
        .enumerate()
        .filter(|(k, _)| !taken[*k])
        .map(|(_, (id, _))| *id);
    for id in ids.iter_mut().filter(|id| id.is_none()) {
        *id = rest.next();
    }
    let records = slots
        .iter()
        .zip(ids)
        .map(|(slot, id)| {
            Ok(Record {
                id,
                sealed: slot.as_deref().map(|v| seal_with(key, v)).transpose()?,
            })
        })
        .collect::<AppResult<_>>()?;
    Ok(Some((template, Spans::Records(records))))
}

/// Decrypts a whole sealed text, e.g. a secure body.
pub fn open_with(key: &VaultKey, sealed: &SecureBody) -> AppResult<Zeroizing<String>> {
    crypto::decrypt(key, &sealed.nonce, &sealed.ciphertext)
}

/// A note's whole text: its secure body, or its template with the secrets put back.
pub fn open_encrypted(key: &VaultKey, encrypted: &Encrypted) -> AppResult<Zeroizing<String>> {
    match encrypted {
        Encrypted::Secure(sealed) => open_with(key, sealed),
        Encrypted::Inline { template, spans } => open_inline_with(key, template, spans),
    }
}

/// A positional template with its secrets decrypted back into it.
pub fn open_inline_with(
    key: &VaultKey,
    template: &str,
    spans: &Spans,
) -> AppResult<Zeroizing<String>> {
    Ok(Zeroizing::new(secrets::restore(
        template,
        &open_spans(key, spans)?,
    )))
}

/// The secret values of a text, in marker order.
pub fn open_spans(key: &VaultKey, spans: &Spans) -> AppResult<Zeroizing<Vec<String>>> {
    match spans {
        Spans::Legacy(sealed) => {
            let plaintext = open_with(key, sealed)?;
            Ok(Zeroizing::new(serde_json::from_str(&plaintext).map_err(
                |_| AppError::Crypto("Corrupted secrets".to_string()),
            )?))
        }
        // An empty secret's "value" is empty, which `restore` writes back as `!!`.
        Spans::Records(records) => Ok(Zeroizing::new(
            records
                .iter()
                .map(|r| match &r.sealed {
                    Some(sealed) => Ok(open_with(key, sealed)?.to_string()),
                    None => Ok(String::new()),
                })
                .collect::<AppResult<_>>()?,
        )),
    }
}

/// Converts every text still holding one sealed list into one record per secret, in one change,
/// and remembers each old positional handle as an alias of its record. Every converted text is
/// opened again and compared before the change commits, so a value can never change. Returns
/// how many texts it converted.
pub fn upgrade(conn: &Connection, key: &VaultKey, now: i64) -> AppResult<usize> {
    let legacy = stored::legacy(conn)?;
    if legacy.is_empty() {
        return Ok(0);
    }
    let tx = Change::begin(conn)?;
    for (owner, template, sealed) in &legacy {
        let spans = Spans::Legacy(sealed.clone());
        let before = open_inline_with(key, template, &spans)?;
        let values = open_spans(key, &spans)?;
        // The old index behind each marker, in reading order.
        let mut order = Vec::new();
        let positional = secrets::replace_markers(template, |index| {
            let at = order.len();
            order.push(index);
            format!("`!{at}!`")
        });
        let records = order
            .iter()
            .map(|&index| {
                let value = values
                    .get(index)
                    .ok_or_else(|| AppError::Crypto("Corrupted secrets".to_string()))?;
                Ok(Record {
                    id: None,
                    sealed: Some(seal_with(key, value)?),
                })
            })
            .collect::<AppResult<_>>()?;
        stored::store(
            &tx,
            *owner,
            &positional,
            Some(&Spans::Records(records)),
            now,
        )?;
        let (after_template, after_spans) = stored::load(&tx, *owner)?;
        let after_spans = after_spans.ok_or_else(|| AppError::Crypto("Upgrade failed".into()))?;
        if *open_inline_with(key, &after_template, &after_spans)? != *before {
            return Err(AppError::Crypto("Upgrade failed".to_string()));
        }
        for (at, id) in after_spans.ids().into_iter().enumerate() {
            let id = id.ok_or_else(|| AppError::Crypto("Upgrade failed".into()))?;
            stored::add_alias(&tx, *owner, order[at], id)?;
        }
    }
    tx.commit()?;
    Ok(legacy.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{
        items::{self, Body, ItemRecord},
        open_in_memory, projects,
        todos::{self, TodoRecord},
    };

    fn key() -> VaultKey {
        Zeroizing::new(vec![7; 32])
    }

    /// The pre-migration-9 way: one sealed JSON list.
    fn legacy(key: &VaultKey, body: &str) -> (String, Spans) {
        let (template, values) = secrets::extract(body);
        let json = serde_json::to_string(&values).unwrap();
        (template, Spans::Legacy(seal_with(key, &json).unwrap()))
    }

    fn reveal(conn: &Connection, key: &VaultKey, id: i64) -> String {
        open_encrypted(key, &items::encrypted(conn, id).unwrap())
            .unwrap()
            .to_string()
    }

    #[test]
    fn an_empty_secret_keeps_its_handle_when_filled_and_cleared() {
        let key = key();
        let conn = open_in_memory();
        let project = projects::insert(&conn, "Acme", "", 0).unwrap();
        let save = |id: Option<i64>, body: &str| {
            let previous = id.and_then(|id| previous_spans(&conn, Owner::Item(id)).unwrap());
            let (template, secrets) = reseal_inline_with(&key, body, previous.as_ref())
                .unwrap()
                .unwrap();
            let body = Body::Inline { template, secrets };
            let record = ItemRecord {
                project_id: project,
                folder_id: None,
                title: "N",
                body: &body,
                tags: &[],
            };
            match id {
                Some(id) => {
                    items::update(&conn, id, &record, 1).unwrap();
                    id
                }
                None => items::insert(&conn, &record, 0).unwrap(),
            }
        };
        let empties = |id| stored::empty_ids(&conn, Owner::Item(id)).unwrap();
        let id = save(None, "user `!apo!`\npass `!!`\npin `!!`");
        let [pass, pin] = empties(id)[..] else {
            panic!()
        };
        // The app reads them as `!!`, and doesn't count them as secrets to reveal.
        assert_eq!(
            items::get(&conn, id).unwrap().body.unwrap(),
            "user `!0!`\npass `!!`\npin `!!`"
        );

        // Filling the second keeps its record; the first stays empty.
        save(Some(id), "user `!apo!`\npass `!!`\npin `!4242!`");
        assert_eq!(empties(id), [pass]);
        let full = stored::load_full(&conn, Owner::Item(id))
            .unwrap()
            .1
            .unwrap();
        assert_eq!(full.ids()[2], Some(pin));
        assert_eq!(
            reveal(&conn, &key, id),
            "user `!apo!`\npass `!!`\npin `!4242!`"
        );

        // Cleared back, it is the same empty record again.
        save(Some(id), "user `!apo!`\npass `!!`\npin `!!`");
        assert_eq!(empties(id), [pass, pin]);
    }

    #[test]
    fn editing_around_secrets_keeps_their_records() {
        let key = key();
        let (template, spans) = seal_inline_with(&key, "a `!one!` b `!two!`")
            .unwrap()
            .unwrap();
        let conn = open_in_memory();
        let project = projects::insert(&conn, "Acme", "", 0).unwrap();
        let body = Body::Inline {
            template,
            secrets: spans,
        };
        let record = ItemRecord {
            project_id: project,
            folder_id: None,
            title: "N",
            body: &body,
            tags: &[],
        };
        let id = items::insert(&conn, &record, 0).unwrap();
        let Encrypted::Inline { spans, .. } = items::encrypted(&conn, id).unwrap() else {
            panic!()
        };
        let before = spans.ids();

        let (template, resealed) =
            reseal_inline_with(&key, "`!two!` new `!three!` and `!one!`", Some(&spans))
                .unwrap()
                .unwrap();
        let ids = resealed.ids();
        assert_eq!(ids[0], before[1]);
        assert_eq!(ids[1], None);
        assert_eq!(ids[2], before[0]);
        let body = Body::Inline {
            template,
            secrets: resealed,
        };
        items::update(
            &conn,
            id,
            &ItemRecord {
                body: &body,
                ..record
            },
            1,
        )
        .unwrap();
        assert_eq!(reveal(&conn, &key, id), "`!two!` new `!three!` and `!one!`");
    }

    #[test]
    fn upgrade_converts_legacy_texts_and_keeps_old_handles() {
        let key = key();
        let conn = open_in_memory();
        let project = projects::insert(&conn, "Acme", "", 0).unwrap();
        let (template, spans) = legacy(&key, "u: `apo`\np: `!hunter2!` k: `!AKIA!`");
        let body = Body::Inline {
            template,
            secrets: spans,
        };
        let record = ItemRecord {
            project_id: project,
            folder_id: None,
            title: "Panel",
            body: &body,
            tags: &[],
        };
        let item = items::insert(&conn, &record, 0).unwrap();
        let (readme, spans) = legacy(&key, "root `!r00t!`");
        projects::update_readme(&conn, project, &readme, Some(&spans), 0).unwrap();
        let (description, spans) = legacy(&key, "pin `!4242!`");
        let todo = todos::insert(
            &conn,
            &TodoRecord {
                project_id: None,
                item_id: None,
                title: "T",
                description: &description,
                secrets: Some(&spans),
                due_date: None,
            },
            0,
        )
        .unwrap();

        assert_eq!(upgrade(&conn, &key, 1).unwrap(), 3);
        assert_eq!(upgrade(&conn, &key, 2).unwrap(), 0);

        assert_eq!(
            reveal(&conn, &key, item),
            "u: `apo`\np: `!hunter2!` k: `!AKIA!`"
        );
        let Encrypted::Inline { spans, .. } = items::encrypted(&conn, item).unwrap() else {
            panic!()
        };
        let ids = spans.ids();
        assert!(matches!(spans, Spans::Records(_)));
        let alias: i64 = conn
            .query_row(
                "SELECT secret_id FROM secret_aliases WHERE kind = 'item' AND owner_id = ?1
                 AND idx = 1",
                [item],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(Some(alias), ids[1]);
        let (readme, spans) = projects::readme_secrets(&conn, project).unwrap();
        assert_eq!(
            *open_inline_with(&key, &readme, &spans).unwrap(),
            "root `!r00t!`"
        );
        let (description, spans) = todos::description_secrets(&conn, todo).unwrap();
        assert_eq!(
            *open_inline_with(&key, &description, &spans).unwrap(),
            "pin `!4242!`"
        );
        assert!(stored::legacy(&conn).unwrap().is_empty());
    }

    #[test]
    fn a_failed_upgrade_changes_nothing() {
        let key = key();
        let conn = open_in_memory();
        let project = projects::insert(&conn, "Acme", "", 0).unwrap();
        let (readme, spans) = legacy(&key, "root `!r00t!`");
        projects::update_readme(&conn, project, &readme, Some(&spans), 0).unwrap();
        let wrong = Zeroizing::new(vec![8; 32]);
        assert!(upgrade(&conn, &wrong, 1).is_err());
        assert_eq!(stored::legacy(&conn).unwrap().len(), 1);
    }
}
