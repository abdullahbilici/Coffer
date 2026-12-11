//! Debug-only switches for unattended development: parallel dev runs and scripted testing.
//! Compiled out of release builds.

use std::{collections::BTreeMap, fs, path::Path, sync::Mutex};

use zeroize::Zeroizing;

use crate::{
    backup,
    crypto::VaultKey,
    db,
    error::{AppError, AppResult},
    mcp,
};

/// `COFFER_DEV_INSECURE=1` skips Touch ID and the Keychain and unlocks with a fixed key, so a dev
/// build can be driven without any prompt.
pub fn insecure() -> bool {
    std::env::var("COFFER_DEV_INSECURE").is_ok_and(|v| v == "1")
}

/// Not secret: it only ever encrypts fake dev data.
pub fn insecure_key() -> VaultKey {
    Zeroizing::new(vec![7; 32])
}

/// `COFFER_DEV_DB` picks the vault file, so dev runs in parallel worktrees never share one.
/// Insecure runs default to their own file: data sealed with the fixed key can't be read with the
/// Keychain key, and the other way round.
pub fn db_file() -> String {
    std::env::var("COFFER_DEV_DB").unwrap_or_else(|_| {
        if insecure() {
            "coffer-dev-insecure.db".to_string()
        } else {
            "coffer-dev.db".to_string()
        }
    })
}

/// Stands in for the Keychain in insecure runs (the backup key, the assistant's API key), so a rebuilt dev binary never
/// waits on a Keychain access prompt. Lost when the app quits.
static SECRETS: Mutex<BTreeMap<String, Zeroizing<Vec<u8>>>> = Mutex::new(BTreeMap::new());

pub fn load_secret(account: &str) -> Option<Zeroizing<Vec<u8>>> {
    SECRETS
        .lock()
        .expect("dev secrets lock poisoned")
        .get(account)
        .cloned()
}

pub fn store_secret(account: &str, bytes: &[u8]) {
    SECRETS
        .lock()
        .expect("dev secrets lock poisoned")
        .insert(account.to_string(), Zeroizing::new(bytes.to_vec()));
}

pub fn delete_secret(account: &str) {
    SECRETS
        .lock()
        .expect("dev secrets lock poisoned")
        .remove(account);
}

/// `coffer --dev-export-backup <db file name> <out .coffer path> <passphrase file>`: writes a
/// dev vault sealed with `insecure_key` (a file in the app's folder, e.g.
/// `coffer-dev-morning.db`) as a normal backup sealed with the passphrase in the file, so its
/// real data can be merged into the real vault. Prints no secret, not even the passphrase.
pub fn export_backup(args: &[String]) -> i32 {
    let [db_name, out, passphrase_file] = args else {
        eprintln!(
            "usage: coffer --dev-export-backup <db file name> <out .coffer path> <passphrase file>"
        );
        return 2;
    };
    match write_backup(db_name, Path::new(out), Path::new(passphrase_file)) {
        Ok(projects) => {
            println!("Wrote {out} ({projects} projects)");
            0
        }
        Err(e) => {
            eprintln!("coffer --dev-export-backup: {e}");
            1
        }
    }
}

fn write_backup(db_name: &str, out: &Path, passphrase_file: &Path) -> AppResult<usize> {
    if db_name.contains('/') {
        return Err(AppError::Invalid(
            "Give the vault's file name, e.g. coffer-dev-morning.db".to_string(),
        ));
    }
    let path = mcp::app_dir()?.join(db_name);
    if !path.exists() {
        return Err(AppError::File(format!("No vault at {}", path.display())));
    }
    let passphrase = Zeroizing::new(fs::read_to_string(passphrase_file)?);
    let passphrase = passphrase.trim_end_matches(['\n', '\r']);
    if passphrase.is_empty() {
        return Err(AppError::Invalid(
            "The passphrase file is empty".to_string(),
        ));
    }
    // Opening migrates the dev vault to the current schema, as a dev run would.
    let conn = db::open(&path)?;
    let key = insecure_key();
    // Exporting decrypts every secret, so a vault not sealed with the dev key fails here.
    backup::write_with_passphrase(&conn, &key, passphrase, out)?;
    Ok(db::projects::list(&conn)?.len())
}
