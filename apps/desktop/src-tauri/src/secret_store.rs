//! Auth tokens live in the OS credential store instead of the SQLite config
//! table. If no store is available the tokens stay in the DB and the DB file
//! is restricted to the current user (Unix) with a logged warning.

use std::path::Path;
use std::sync::Arc;

use anyhow::Result;

use crate::db::LocalDb;

/// Config keys that are kept in the credential store.
const SECRET_KEYS: [&str; 2] = ["access_token", "refresh_token"];

pub fn is_secret_key(key: &str) -> bool {
    SECRET_KEYS.contains(&key)
}

pub trait SecretStore: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<String>>;
    fn set(&self, key: &str, value: &str) -> Result<()>;
    /// Deleting a missing entry is not an error.
    fn delete(&self, key: &str) -> Result<()>;
}

/// Backed by the platform credential store (Credential Manager, Keychain,
/// Secret Service).
pub struct OsStore {
    service: String,
}

impl Default for OsStore {
    fn default() -> Self {
        Self { service: crate::app_id::identifier().to_string() }
    }
}

impl OsStore {
    fn entry(&self, key: &str) -> Result<keyring::Entry> {
        Ok(keyring::Entry::new(&self.service, key)?)
    }
}

impl SecretStore for OsStore {
    fn get(&self, key: &str) -> Result<Option<String>> {
        match self.entry(key)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        Ok(self.entry(key)?.set_password(value)?)
    }

    fn delete(&self, key: &str) -> Result<()> {
        match self.entry(key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Backend {
    /// Tokens are kept in the credential store.
    Store,
    /// Store unavailable; tokens remain in the DB.
    DbFallback,
}

/// Attaches `store` to `db` and migrates any tokens from the DB into it.
/// On any store failure the DB is left untouched and keeps holding the tokens.
pub fn init(db: &LocalDb, db_path: &Path, store: Arc<dyn SecretStore>) -> Backend {
    match migrate(db, store.as_ref()) {
        Ok(()) => {
            let _ = db.secrets.set(store);
            Backend::Store
        }
        Err(e) => {
            tracing::warn!(
                "credential store unavailable, auth tokens stay in the local database: {e:#}"
            );
            restrict_file(db_path);
            Backend::DbFallback
        }
    }
}

fn migrate(db: &LocalDb, store: &dyn SecretStore) -> Result<()> {
    for key in SECRET_KEYS {
        match db.config_get(key)?.filter(|v| !v.is_empty()) {
            Some(value) => {
                store.set(key, &value)?;
                // Only drop the DB copy once the store returns the value.
                anyhow::ensure!(
                    store.get(key)?.as_deref() == Some(value.as_str()),
                    "credential store read-back mismatch"
                );
            }
            None => {
                // Probe availability.
                store.get(key)?;
            }
        }
        db.conn.lock().unwrap().execute("DELETE FROM config WHERE key = ?1", [key])?;
    }
    Ok(())
}

#[cfg(unix)]
fn restrict_file(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut p = path.as_os_str().to_owned();
        p.push(suffix);
        let p = std::path::PathBuf::from(p);
        if p.exists() {
            if let Err(e) = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)) {
                tracing::warn!("cannot restrict permissions of {}: {e}", p.display());
            }
        }
    }
}

#[cfg(not(unix))]
fn restrict_file(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[test]
    fn os_store_uses_app_identifier_as_service() {
        assert_eq!(OsStore::default().service, crate::app_id::identifier());
    }

    #[derive(Default)]
    struct MockStore {
        map: Mutex<HashMap<String, String>>,
        broken: bool,
    }

    impl SecretStore for MockStore {
        fn get(&self, key: &str) -> Result<Option<String>> {
            anyhow::ensure!(!self.broken, "no store");
            Ok(self.map.lock().unwrap().get(key).cloned())
        }
        fn set(&self, key: &str, value: &str) -> Result<()> {
            anyhow::ensure!(!self.broken, "no store");
            self.map.lock().unwrap().insert(key.into(), value.into());
            Ok(())
        }
        fn delete(&self, key: &str) -> Result<()> {
            anyhow::ensure!(!self.broken, "no store");
            self.map.lock().unwrap().remove(key);
            Ok(())
        }
    }

    fn db_with_tokens(dir: &Path) -> (LocalDb, std::path::PathBuf) {
        let path = dir.join("t.db");
        let db = LocalDb::open(&path).unwrap();
        db.config_set("access_token", "at").unwrap();
        db.config_set("refresh_token", "rt").unwrap();
        db.config_set("server_url", "http://x").unwrap();
        (db, path)
    }

    fn raw_row(db: &LocalDb, key: &str) -> Option<String> {
        db.conn.lock().unwrap()
            .query_row("SELECT value FROM config WHERE key = ?1", [key], |r| r.get(0))
            .ok()
    }

    #[test]
    fn migrates_tokens_out_of_the_db() {
        let dir = tempfile::tempdir().unwrap();
        let (db, path) = db_with_tokens(dir.path());
        let store = Arc::new(MockStore::default());
        assert_eq!(init(&db, &path, store.clone()), Backend::Store);

        assert_eq!(raw_row(&db, "access_token"), None);
        assert_eq!(raw_row(&db, "refresh_token"), None);
        assert_eq!(raw_row(&db, "server_url").as_deref(), Some("http://x"));
        assert_eq!(db.config_get("refresh_token").unwrap().as_deref(), Some("rt"));

        // New writes go to the store, never back to the DB; empty clears.
        db.config_set("access_token", "at2").unwrap();
        assert_eq!(store.get("access_token").unwrap().as_deref(), Some("at2"));
        assert_eq!(raw_row(&db, "access_token"), None);
        db.config_set("access_token", "").unwrap();
        assert_eq!(db.config_get("access_token").unwrap(), None);
    }

    #[test]
    fn falls_back_to_db_when_store_is_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let (db, path) = db_with_tokens(dir.path());
        let store = Arc::new(MockStore { broken: true, ..Default::default() });
        assert_eq!(init(&db, &path, store), Backend::DbFallback);

        assert_eq!(db.config_get("refresh_token").unwrap().as_deref(), Some("rt"));
        db.config_set("refresh_token", "rt2").unwrap();
        assert_eq!(raw_row(&db, "refresh_token").as_deref(), Some("rt2"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }
}
