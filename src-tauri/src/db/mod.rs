pub mod changes;
pub mod folders;
pub mod items;
pub mod payments;
pub mod pins;
pub mod projects;
pub mod secrets;
pub mod settings;
pub mod todos;
pub mod vault;

use std::{path::Path, time::Duration};

use rusqlite::{Connection, OpenFlags};

use crate::{
    error::{AppError, AppResult},
    secrets as markup,
};

enum Migration {
    Sql(&'static str),
    /// Data changes SQL can't express. Runs inside the migration's transaction.
    Code(fn(&Connection) -> AppResult<()>),
}

/// Schema migrations, applied in order. `PRAGMA user_version` stores how many have run.
/// Never edit a shipped migration; append a new one instead.
const MIGRATIONS: &[Migration] = &[
    Migration::Sql(
        r#"
    CREATE TABLE projects (
        id         INTEGER PRIMARY KEY,
        name       TEXT    NOT NULL,
        readme     TEXT    NOT NULL DEFAULT '',
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );

    CREATE TABLE folders (
        id         INTEGER PRIMARY KEY,
        project_id INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
        parent_id  INTEGER REFERENCES folders (id) ON DELETE CASCADE,
        name       TEXT    NOT NULL,
        created_at INTEGER NOT NULL
    );

    CREATE TABLE items (
        id         INTEGER PRIMARY KEY,
        project_id INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
        folder_id  INTEGER REFERENCES folders (id) ON DELETE CASCADE,
        title      TEXT    NOT NULL,
        secure     INTEGER NOT NULL,
        body       TEXT,
        nonce      BLOB,
        ciphertext BLOB,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );

    CREATE TABLE item_tags (
        item_id INTEGER NOT NULL REFERENCES items (id) ON DELETE CASCADE,
        tag     TEXT    NOT NULL,
        PRIMARY KEY (item_id, tag)
    );

    CREATE INDEX folders_project ON folders (project_id);
    CREATE INDEX items_project ON items (project_id);
    CREATE INDEX items_folder ON items (folder_id);
"#,
    ),
    // Inline secrets in project overviews, same scheme as items.
    Migration::Sql(
        r#"
    ALTER TABLE projects ADD COLUMN readme_nonce BLOB;
    ALTER TABLE projects ADD COLUMN readme_ciphertext BLOB;
"#,
    ),
    // Secret markers moved from `{{n}}` to `` `!n!` ``.
    Migration::Code(upgrade_secret_markers),
    // Pins: one shared order across projects, folders and items (NULL = not pinned).
    Migration::Sql(
        r#"
    ALTER TABLE projects ADD COLUMN pin_order INTEGER;
    ALTER TABLE folders ADD COLUMN pin_order INTEGER;
    ALTER TABLE items ADD COLUMN pin_order INTEGER;
"#,
    ),
    // App settings as key/value rows; a missing key means the default (see `settings`).
    Migration::Sql(
        r#"
    CREATE TABLE settings (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );
"#,
    ),
    // Agenda: todos (general or per project) and payments with their price history.
    // Dates are local calendar days as `YYYY-MM-DD`; amounts are integer hundredths.
    Migration::Sql(
        r#"
    CREATE TABLE todos (
        id          INTEGER PRIMARY KEY,
        project_id  INTEGER REFERENCES projects (id) ON DELETE CASCADE,
        item_id     INTEGER REFERENCES items (id) ON DELETE SET NULL,
        title       TEXT    NOT NULL,
        description TEXT    NOT NULL DEFAULT '',
        nonce       BLOB,
        ciphertext  BLOB,
        due_date    TEXT,
        done        INTEGER NOT NULL DEFAULT 0,
        created_at  INTEGER NOT NULL,
        updated_at  INTEGER NOT NULL
    );

    CREATE TABLE payments (
        id          INTEGER PRIMARY KEY,
        project_id  INTEGER REFERENCES projects (id) ON DELETE CASCADE,
        name        TEXT    NOT NULL,
        currency    TEXT    NOT NULL,
        cycle       TEXT    NOT NULL CHECK (cycle IN ('monthly', 'yearly', 'once')),
        start_date  TEXT    NOT NULL,
        cancel_date TEXT,
        created_at  INTEGER NOT NULL,
        updated_at  INTEGER NOT NULL
    );

    -- A price applies to every due date from `effective_date` until the next price.
    CREATE TABLE payment_prices (
        payment_id     INTEGER NOT NULL REFERENCES payments (id) ON DELETE CASCADE,
        effective_date TEXT    NOT NULL,
        amount         INTEGER NOT NULL,
        PRIMARY KEY (payment_id, effective_date)
    );

    CREATE INDEX todos_project ON todos (project_id);
    CREATE INDEX todos_item ON todos (item_id);
    CREATE INDEX payments_project ON payments (project_id);
"#,
    ),
    // Assistant conversations. Titles and messages may hold anything the user typed, so both
    // are sealed with the vault key. Dropped again by migration 11.
    Migration::Sql(
        r#"
    CREATE TABLE conversations (
        id               INTEGER PRIMARY KEY,
        title_nonce      BLOB    NOT NULL,
        title_ciphertext BLOB    NOT NULL,
        created_at       INTEGER NOT NULL,
        updated_at       INTEGER NOT NULL
    );

    CREATE TABLE conversation_messages (
        id              INTEGER PRIMARY KEY,
        conversation_id INTEGER NOT NULL REFERENCES conversations (id) ON DELETE CASCADE,
        nonce           BLOB    NOT NULL,
        ciphertext      BLOB    NOT NULL,
        created_at      INTEGER NOT NULL
    );

    CREATE INDEX conversation_messages_conversation ON conversation_messages (conversation_id);
"#,
    ),
    // What `coffer --mcp` created, until the owner accepts or moves it. Rows go with what
    // they point at (cascades fire these triggers too).
    Migration::Sql(
        r#"
    CREATE TABLE inbox (
        kind       TEXT    NOT NULL CHECK (kind IN ('project', 'folder', 'item')),
        id         INTEGER NOT NULL,
        created_at INTEGER NOT NULL,
        PRIMARY KEY (kind, id)
    );

    CREATE TRIGGER inbox_project_gone AFTER DELETE ON projects BEGIN
        DELETE FROM inbox WHERE kind = 'project' AND id = old.id;
    END;
    CREATE TRIGGER inbox_folder_gone AFTER DELETE ON folders BEGIN
        DELETE FROM inbox WHERE kind = 'folder' AND id = old.id;
    END;
    CREATE TRIGGER inbox_item_gone AFTER DELETE ON items BEGIN
        DELETE FROM inbox WHERE kind = 'item' AND id = old.id;
    END;
"#,
    ),
    // One sealed record per inline secret, so a secret can move between texts without the key.
    // A text's template names its records by id (`` `!41!` ``). Texts still holding a sealed
    // list (their old ciphertext column set) are converted on the next unlock
    // (`commands::sealing::upgrade`), which records their old positional handles as aliases.
    Migration::Sql(
        r#"
    CREATE TABLE secrets (
        id         INTEGER PRIMARY KEY AUTOINCREMENT,
        owner_kind TEXT    NOT NULL CHECK (owner_kind IN ('item', 'project', 'todo')),
        owner_id   INTEGER NOT NULL,
        nonce      BLOB    NOT NULL,
        ciphertext BLOB    NOT NULL,
        created_at INTEGER NOT NULL
    );
    CREATE INDEX secrets_owner ON secrets (owner_kind, owner_id);

    CREATE TABLE secret_aliases (
        kind      TEXT    NOT NULL CHECK (kind IN ('item', 'project', 'todo')),
        owner_id  INTEGER NOT NULL,
        idx       INTEGER NOT NULL,
        secret_id INTEGER NOT NULL,
        PRIMARY KEY (kind, owner_id, idx)
    );

    CREATE TRIGGER secrets_item_gone AFTER DELETE ON items BEGIN
        DELETE FROM secrets WHERE owner_kind = 'item' AND owner_id = old.id;
    END;
    CREATE TRIGGER secrets_project_gone AFTER DELETE ON projects BEGIN
        DELETE FROM secrets WHERE owner_kind = 'project' AND owner_id = old.id;
    END;
    CREATE TRIGGER secrets_todo_gone AFTER DELETE ON todos BEGIN
        DELETE FROM secrets WHERE owner_kind = 'todo' AND owner_id = old.id;
    END;
"#,
    ),
    // What `coffer --mcp` wrote, each touched row before and after (`changes`), for the
    // Changes place, the Trash and undo. The Inbox becomes part of it.
    Migration::Code(add_change_log),
    // The in-app assistant and quick capture are gone: their conversations and settings go
    // too. A stored API key leaves its flag behind for the next unlock, which removes the
    // Keychain item (`settings::take_legacy_api_key`); `db` never touches the Keychain.
    Migration::Sql(
        r#"
    DROP TABLE conversation_messages;
    DROP TABLE conversations;
    DELETE FROM settings WHERE key IN (
        'assistant_enabled', 'assistant_url', 'assistant_model', 'assistant_context',
        'assistant_keep_alive_secs', 'capture_shortcut'
    );
    DELETE FROM settings WHERE key = 'assistant_key_set' AND value <> '1';
"#,
    ),
    // An empty secret (`` `!!` ``) is a record too, with no value yet, so it has a handle from
    // the start and keeps it once filled. No key is needed: nothing is sealed.
    Migration::Code(empty_secret_records),
];

fn add_change_log(conn: &Connection) -> AppResult<()> {
    conn.execute_batch(
        r#"
    CREATE TABLE mcp_changes (
        id        INTEGER PRIMARY KEY AUTOINCREMENT,
        at        INTEGER NOT NULL,
        client    TEXT    NOT NULL DEFAULT '',
        tool      TEXT    NOT NULL,
        summary   TEXT    NOT NULL,
        undo_of   INTEGER,
        undone_by INTEGER
    );
    CREATE TABLE mcp_change_rows (
        change_id INTEGER NOT NULL REFERENCES mcp_changes (id) ON DELETE CASCADE,
        seq       INTEGER NOT NULL,
        kind      TEXT    NOT NULL,
        row_id    INTEGER NOT NULL,
        before    TEXT,
        after     TEXT,
        PRIMARY KEY (change_id, seq)
    );
    CREATE INDEX mcp_change_rows_row ON mcp_change_rows (kind, row_id);

    -- "Allow MCP to create notes" became "Allow MCP to edit": consent to create isn't consent
    -- to edit, so it starts off.
    DELETE FROM settings WHERE key = 'mcp_create';
"#,
    )?;
    // Each Inbox entry becomes the change that created it, undoable like any other.
    let entries: Vec<(String, i64, i64)> = conn
        .prepare("SELECT kind, id, created_at FROM inbox ORDER BY created_at, rowid")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<Result<_, _>>()?;
    for (kind, id, at) in entries {
        let (kind, noun, name_sql) = match kind.as_str() {
            "project" => (
                changes::Kind::Project,
                "project",
                "SELECT name FROM projects WHERE id = ?1",
            ),
            "folder" => (
                changes::Kind::Folder,
                "folder",
                "SELECT name FROM folders WHERE id = ?1",
            ),
            _ => (
                changes::Kind::Item,
                "note",
                "SELECT title FROM items WHERE id = ?1",
            ),
        };
        let name: String = conn.query_row(name_sql, [id], |row| row.get(0))?;
        let mut recorder = changes::Recorder::new();
        recorder.created(kind, id);
        let meta = changes::Meta {
            client: String::new(),
            tool: "create".to_string(),
            summary: format!("created {noun} {name}"),
            undo_of: None,
        };
        // Kept as long as any change: the 30 days count from now.
        recorder.save(
            conn,
            &meta,
            at.max(crate::time::now_millis() - changes::KEEP_MILLIS + 1),
        )?;
    }
    conn.execute_batch(
        "DROP TRIGGER inbox_project_gone;
         DROP TRIGGER inbox_folder_gone;
         DROP TRIGGER inbox_item_gone;
         DROP TABLE inbox;",
    )?;
    Ok(())
}

fn empty_secret_records(conn: &Connection) -> AppResult<()> {
    // SQLite can't relax NOT NULL in place: rebuild the table, keeping ids and the sequence.
    conn.execute_batch(
        r#"
    CREATE TABLE secrets_new (
        id         INTEGER PRIMARY KEY AUTOINCREMENT,
        owner_kind TEXT    NOT NULL CHECK (owner_kind IN ('item', 'project', 'todo')),
        owner_id   INTEGER NOT NULL,
        nonce      BLOB,
        ciphertext BLOB,
        created_at INTEGER NOT NULL,
        CHECK ((nonce IS NULL) = (ciphertext IS NULL))
    );
    INSERT INTO secrets_new (id, owner_kind, owner_id, nonce, ciphertext, created_at)
        SELECT id, owner_kind, owner_id, nonce, ciphertext, created_at FROM secrets;
    DROP TRIGGER secrets_item_gone;
    DROP TRIGGER secrets_project_gone;
    DROP TRIGGER secrets_todo_gone;
    DROP TABLE secrets;
    ALTER TABLE secrets_new RENAME TO secrets;
    CREATE INDEX secrets_owner ON secrets (owner_kind, owner_id);
    CREATE TRIGGER secrets_item_gone AFTER DELETE ON items BEGIN
        DELETE FROM secrets WHERE owner_kind = 'item' AND owner_id = old.id;
    END;
    CREATE TRIGGER secrets_project_gone AFTER DELETE ON projects BEGIN
        DELETE FROM secrets WHERE owner_kind = 'project' AND owner_id = old.id;
    END;
    CREATE TRIGGER secrets_todo_gone AFTER DELETE ON todos BEGIN
        DELETE FROM secrets WHERE owner_kind = 'todo' AND owner_id = old.id;
    END;
"#,
    )?;
    // Every `!!` in a text already stored as records becomes an empty record. A text still
    // holding a sealed list keeps its `!!` until the unlock upgrade converts it.
    let tables = [
        ("items", "body", "item", "secure = 0 AND ciphertext IS NULL"),
        ("projects", "readme", "project", "readme_ciphertext IS NULL"),
        ("todos", "description", "todo", "ciphertext IS NULL"),
    ];
    let now = crate::time::now_millis();
    for (table, column, kind, filter) in tables {
        let rows: Vec<(i64, String)> = conn
            .prepare(&format!(
                "SELECT id, {column} FROM {table} WHERE {filter} AND {column} LIKE '%`!!`%'"
            ))?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        for (id, text) in rows {
            let mut failed = None;
            let text = markup::replace_empty_spans(&text, |_| {
                let inserted = conn.execute(
                    "INSERT INTO secrets (owner_kind, owner_id, created_at) VALUES (?1, ?2, ?3)",
                    rusqlite::params![kind, id, now],
                );
                match inserted {
                    Ok(_) => format!("`!{}!`", conn.last_insert_rowid()),
                    Err(e) => {
                        failed = Some(e);
                        String::new()
                    }
                }
            });
            if let Some(e) = failed {
                return Err(e.into());
            }
            conn.execute(
                &format!("UPDATE {table} SET {column} = ?2 WHERE id = ?1"),
                rusqlite::params![id, text],
            )?;
        }
    }
    Ok(())
}

fn upgrade_secret_markers(conn: &Connection) -> AppResult<()> {
    let tables = [
        ("items", "body", "secure = 0 AND ciphertext IS NOT NULL"),
        ("projects", "readme", "readme_ciphertext IS NOT NULL"),
    ];
    for (table, column, filter) in tables {
        let rows: Vec<(i64, String)> = conn
            .prepare(&format!("SELECT id, {column} FROM {table} WHERE {filter}"))?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        for (id, template) in rows {
            conn.execute(
                &format!("UPDATE {table} SET {column} = ?2 WHERE id = ?1"),
                rusqlite::params![id, markup::upgrade_legacy_markers(&template)],
            )?;
        }
    }
    Ok(())
}

/// How long a connection waits for another one to finish instead of failing at once: `coffer
/// --mcp` reads the file while the app may be writing it. Both take milliseconds.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

pub fn open(path: &Path) -> AppResult<Connection> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    migrate(&conn)?;
    Ok(conn)
}

/// Opens an existing vault that this connection can never write: no migrations, no schema
/// changes. A vault the app hasn't migrated yet is refused rather than misread.
pub fn open_read_only(path: &Path) -> AppResult<Connection> {
    let conn = open_existing(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.pragma_update(None, "query_only", true)?;
    Ok(conn)
}

/// Opens an existing vault to add rows to it, for `coffer --mcp`'s create tools: no
/// migrations, and a vault at another schema version is refused.
pub fn open_writer(path: &Path) -> AppResult<Connection> {
    let conn = open_existing(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    Ok(conn)
}

fn open_existing(path: &Path, mode: OpenFlags) -> AppResult<Connection> {
    if !path.exists() {
        return Err(AppError::File(format!("No vault at {}", path.display())));
    }
    let conn = Connection::open_with_flags(path, mode | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    let applied: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    match applied.cmp(&(MIGRATIONS.len() as i64)) {
        std::cmp::Ordering::Equal => Ok(conn),
        std::cmp::Ordering::Less => Err(AppError::Invalid(
            "Open Coffer once to update the vault".to_string(),
        )),
        std::cmp::Ordering::Greater => Err(AppError::Invalid(
            "The vault is from a newer Coffer".to_string(),
        )),
    }
}

/// Moves whenever another connection commits to the vault file (not this one's own commits).
pub fn data_version(conn: &Connection) -> AppResult<i64> {
    Ok(conn.pragma_query_value(None, "data_version", |row| row.get(0))?)
}

fn migrate(conn: &Connection) -> AppResult<()> {
    migrate_to(conn, MIGRATIONS.len())
}

/// Applies pending migrations up to (not including) index `target`.
fn migrate_to(conn: &Connection, target: usize) -> AppResult<()> {
    let applied: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let pending = MIGRATIONS
        .iter()
        .enumerate()
        .take(target)
        .skip(applied as usize);
    for (index, migration) in pending {
        let tx = conn.unchecked_transaction()?;
        match migration {
            Migration::Sql(sql) => tx.execute_batch(sql)?,
            Migration::Code(run) => run(&tx)?,
        }
        tx.pragma_update(None, "user_version", (index + 1) as i64)?;
        tx.commit()?;
    }
    Ok(())
}

/// An AES-GCM ciphertext and its nonce.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecureBody {
    pub nonce: Vec<u8>,
    pub ciphertext: Vec<u8>,
}

/// A change that commits or rolls back as a whole, nestable: a savepoint opens a transaction
/// when none is open, and otherwise joins the outer one (an MCP write or an import applies
/// many changes in one transaction). Rolls back when dropped without `commit`.
pub struct Change<'a> {
    conn: &'a Connection,
    done: bool,
}

impl<'a> Change<'a> {
    pub fn begin(conn: &'a Connection) -> rusqlite::Result<Self> {
        conn.execute_batch("SAVEPOINT change")?;
        Ok(Self { conn, done: false })
    }

    pub fn commit(mut self) -> rusqlite::Result<()> {
        self.done = true;
        self.conn.execute_batch("RELEASE change")
    }
}

impl std::ops::Deref for Change<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        self.conn
    }
}

impl Drop for Change<'_> {
    fn drop(&mut self) {
        if !self.done {
            let _ = self
                .conn
                .execute_batch("ROLLBACK TO change; RELEASE change");
        }
    }
}

/// Turns an UPDATE that matched no rows into `NotFound`.
fn expect_changed(changed: usize) -> AppResult<()> {
    if changed == 0 {
        Err(AppError::NotFound)
    } else {
        Ok(())
    }
}

#[cfg(test)]
pub fn open_in_memory() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    migrate(&conn).unwrap();
    conn
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_nest_and_roll_back_as_a_whole() {
        let conn = open_in_memory();
        let count = |conn: &Connection| -> i64 {
            conn.query_row("SELECT COUNT(*) FROM projects", [], |r| r.get(0))
                .unwrap()
        };
        {
            let outer = Change::begin(&conn).unwrap();
            let inner = Change::begin(&outer).unwrap();
            inner
                .execute("INSERT INTO projects (name, readme, created_at, updated_at) VALUES ('a', '', 0, 0)", [])
                .unwrap();
            inner.commit().unwrap();
            assert_eq!(count(&outer), 1);
        }
        assert_eq!(count(&conn), 0);
        let change = Change::begin(&conn).unwrap();
        change
            .execute("INSERT INTO projects (name, readme, created_at, updated_at) VALUES ('b', '', 0, 0)", [])
            .unwrap();
        change.commit().unwrap();
        assert_eq!(count(&conn), 1);
    }

    #[test]
    fn migration_3_upgrades_legacy_secret_markers() {
        let conn = Connection::open_in_memory().unwrap();
        migrate_to(&conn, 2).unwrap();
        conn.execute_batch(
            "INSERT INTO projects (id, name, readme, readme_ciphertext, created_at, updated_at)
             VALUES (1, 'Acme', 'vpn: {{0}}', x'00', 0, 0);
             INSERT INTO items (project_id, title, secure, body, ciphertext, created_at, updated_at)
             VALUES (1, 'Login', 0, 'pass: {{0}} {{1}}', x'00', 0, 0),
                    (1, 'Plain', 0, 'literal {{0}}', NULL, 0, 0);",
        )
        .unwrap();

        migrate(&conn).unwrap();

        let readme: String = conn
            .query_row("SELECT readme FROM projects", [], |r| r.get(0))
            .unwrap();
        let bodies: Vec<String> = conn
            .prepare("SELECT body FROM items ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(readme, "vpn: `!0!`");
        assert_eq!(bodies, vec!["pass: `!0!` `!1!`", "literal {{0}}"]);
    }

    #[test]
    fn migration_5_adds_settings_with_defaults() {
        let conn = Connection::open_in_memory().unwrap();
        migrate_to(&conn, 4).unwrap();
        conn.execute_batch(
            "INSERT INTO projects (id, name, created_at, updated_at, pin_order)
             VALUES (1, 'Acme', 0, 0, 0);",
        )
        .unwrap();

        migrate(&conn).unwrap();

        let name: String = conn
            .query_row("SELECT name FROM projects WHERE pin_order = 0", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(name, "Acme");
        let loaded = settings::load(&conn).unwrap();
        assert_eq!(loaded.unlock_window_secs, Some(600));
        assert!(!loaded.backup.configured);
    }

    #[test]
    fn migration_6_adds_agenda_tables() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        // Migration 6 adds the agenda tables.
        migrate_to(&conn, 5).unwrap();
        conn.execute_batch(
            "INSERT INTO projects (id, name, created_at, updated_at, pin_order)
             VALUES (1, 'Acme', 0, 0, 0);
             INSERT INTO items (id, project_id, title, secure, body, created_at, updated_at)
             VALUES (1, 1, 'Login', 0, 'user: `apo`', 0, 0);",
        )
        .unwrap();

        migrate(&conn).unwrap();

        conn.execute_batch(
            "INSERT INTO todos (project_id, item_id, title, created_at, updated_at)
             VALUES (1, 1, 'Rotate key', 0, 0);
             INSERT INTO payments (project_id, name, currency, cycle, start_date, created_at,
             updated_at) VALUES (1, 'Hosting', 'USD', 'monthly', '2026-01-01', 0, 0);",
        )
        .unwrap();
        let todos = todos::list(&conn).unwrap();
        assert_eq!(todos.len(), 1);
        assert_eq!(todos[0].item_id, Some(1));
        assert_eq!(items::list(&conn).unwrap().len(), 1);
        assert!(
            conn.execute(
                "INSERT INTO payments (name, currency, cycle, start_date, created_at, updated_at)
                 VALUES ('Bad', 'USD', 'weekly', '2026-01-01', 0, 0)",
                [],
            )
            .is_err()
        );
    }

    #[test]
    fn migration_7_adds_conversations() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        migrate_to(&conn, 6).unwrap();
        conn.execute_batch(
            "INSERT INTO projects (id, name, created_at, updated_at) VALUES (1, 'Acme', 0, 0);
             INSERT INTO settings (key, value) VALUES ('unlock_window_secs', '60');
             INSERT INTO todos (project_id, title, created_at, updated_at)
             VALUES (1, 'Rotate key', 0, 0);",
        )
        .unwrap();

        migrate_to(&conn, 7).unwrap();

        let todos: i64 = conn
            .query_row("SELECT COUNT(*) FROM todos", [], |r| r.get(0))
            .unwrap();
        assert_eq!(todos, 1);
        conn.execute_batch(
            "INSERT INTO conversations (id, title_nonce, title_ciphertext, created_at, updated_at)
             VALUES (1, x'01', x'02', 5, 5);
             INSERT INTO conversation_messages (conversation_id, nonce, ciphertext, created_at)
             VALUES (1, x'01', x'02', 6);
             DELETE FROM conversations WHERE id = 1;",
        )
        .unwrap();
        let orphans: i64 = conn
            .query_row("SELECT COUNT(*) FROM conversation_messages", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(orphans, 0);
    }

    #[test]
    fn migration_12_gives_empty_secrets_records() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        migrate_to(&conn, 11).unwrap();
        conn.execute_batch(
            "INSERT INTO projects (id, name, readme, created_at, updated_at)
             VALUES (1, 'Acme', 'root `!!`', 0, 0);
             INSERT INTO items (id, project_id, title, secure, body, created_at, updated_at)
             VALUES (1, 1, 'Panel', 0, 'pass `!5!` pin `!!` and `!!`', 0, 0),
                    (2, 1, 'Old', 0, 'list `!0!` empty `!!`', 0, 0);
             UPDATE items SET nonce = x'01', ciphertext = x'02' WHERE id = 2;
             INSERT INTO secrets (id, owner_kind, owner_id, nonce, ciphertext, created_at)
             VALUES (5, 'item', 1, x'01', x'02', 0);",
        )
        .unwrap();

        migrate(&conn).unwrap();

        let body: String = conn
            .query_row("SELECT body FROM items WHERE id = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(body, "pass `!5!` pin `!6!` and `!7!`");
        assert_eq!(
            secrets::empty_ids(&conn, secrets::Owner::Item(1)).unwrap(),
            [6, 7]
        );
        assert_eq!(
            secrets::empty_ids(&conn, secrets::Owner::Project(1)).unwrap(),
            [8]
        );
        // The app still reads them as `!!`; a sealed list keeps its own until the upgrade.
        assert_eq!(
            items::get(&conn, 1).unwrap().body.unwrap(),
            "pass `!0!` pin `!!` and `!!`"
        );
        assert_eq!(
            items::get(&conn, 2).unwrap().body.unwrap(),
            "list `!0!` empty `!!`"
        );
        assert!(!projects::get(&conn, 1).unwrap().has_secrets);
        // Ids go on from the old sequence.
        let next = secrets::store(&conn, secrets::Owner::Project(1), "a `!!` b `!!`", None, 1);
        assert!(next.is_ok());
        assert_eq!(
            secrets::empty_ids(&conn, secrets::Owner::Project(1)).unwrap(),
            [8, 9]
        );
    }

    #[test]
    fn migration_11_drops_assistant_data() {
        let legacy = |api_key: &str| {
            let conn = Connection::open_in_memory().unwrap();
            conn.pragma_update(None, "foreign_keys", true).unwrap();
            migrate_to(&conn, 10).unwrap();
            conn.execute_batch(&format!(
                "INSERT INTO projects (id, name, created_at, updated_at) VALUES (1, 'Acme', 0, 0);
                 INSERT INTO conversations (id, title_nonce, title_ciphertext, created_at,
                 updated_at) VALUES (1, x'01', x'02', 5, 5);
                 INSERT INTO conversation_messages (conversation_id, nonce, ciphertext,
                 created_at) VALUES (1, x'01', x'02', 6);
                 INSERT INTO settings (key, value) VALUES
                     ('unlock_window_secs', '60'), ('mcp_access', '1'),
                     ('assistant_enabled', '1'), ('assistant_url', 'http://localhost:11434'),
                     ('assistant_model', 'qwen'), ('assistant_context', 'I work at Acme'),
                     ('assistant_keep_alive_secs', 'off'), ('capture_shortcut', 'Alt+Shift+Space'),
                     ('assistant_key_set', '{api_key}');"
            ))
            .unwrap();
            migrate(&conn).unwrap();
            conn
        };

        let conn = legacy("1");
        let tables: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name LIKE 'conversation%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 0);
        let keys: Vec<String> = conn
            .prepare("SELECT key FROM settings ORDER BY key")
            .unwrap()
            .query_map([], |r| r.get("key"))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            keys,
            ["assistant_key_set", "mcp_access", "unlock_window_secs"]
        );
        let loaded = settings::load(&conn).unwrap();
        assert_eq!(loaded.unlock_window_secs, Some(60));
        assert!(loaded.mcp_access);
        assert_eq!(projects::list(&conn).unwrap().len(), 1);
        // The flag goes once the next unlock has removed the Keychain item.
        assert!(settings::take_legacy_api_key(&conn).unwrap());
        assert!(!settings::take_legacy_api_key(&conn).unwrap());

        // No key was stored: nothing is left for the unlock.
        assert!(!settings::take_legacy_api_key(&legacy("0")).unwrap());
    }

    #[test]
    fn migration_9_keeps_sealed_lists_readable_until_the_upgrade() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        migrate_to(&conn, 8).unwrap();
        conn.execute_batch(
            "INSERT INTO projects (id, name, readme, readme_nonce, readme_ciphertext, created_at,
             updated_at) VALUES (1, 'Acme', 'root `!0!`', x'01', x'02', 0, 0);",
        )
        .unwrap();

        migrate(&conn).unwrap();

        let (template, spans) = secrets::load(&conn, secrets::Owner::Project(1)).unwrap();
        assert_eq!(template, "root `!0!`");
        assert!(matches!(spans, Some(secrets::Spans::Legacy(_))));
        assert!(projects::get(&conn, 1).unwrap().has_secrets);
        assert_eq!(secrets::legacy(&conn).unwrap().len(), 1);
    }

    #[test]
    fn migration_10_turns_the_inbox_into_changes() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        migrate_to(&conn, 9).unwrap();
        conn.execute_batch(
            "INSERT INTO projects (id, name, created_at, updated_at) VALUES (1, 'Acme', 0, 0);
             INSERT INTO inbox (kind, id, created_at) VALUES ('project', 1, 5);
             INSERT INTO settings (key, value) VALUES ('mcp_create', 'true');",
        )
        .unwrap();

        migrate(&conn).unwrap();

        let list = changes::list(&conn, 10).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].summary, "created project Acme");
        assert!(!settings::load(&conn).unwrap().mcp_edit);
        let inbox: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name LIKE 'inbox%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(inbox, 0);
        changes::undo(&conn, list[0].id, false, "Coffer", 10).unwrap();
        assert!(projects::list(&conn).unwrap().is_empty());
    }
}
