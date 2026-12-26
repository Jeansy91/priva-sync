use anyhow::Result;
use rusqlite::params;
use super::LocalDb;

/// Config key holding the global sync-exclusion patterns. One value for
/// the whole client — applies to every sync root.
const IGNORE_PATTERNS_KEY: &str = "ignore_patterns";

/// Config key holding the server URL that issued the stored refresh token.
const REFRESH_ISSUER_KEY: &str = "refresh_token_issuer";

/// Patterns excluded from sync out of the box: OS junk, editor/Office
/// temp + lock files, and transient database sidecars. gitignore syntax; the
/// list is the seed shown in Settings and is fully editable by the user. Lines
/// starting with `#` are comments, blank lines are ignored.
pub const DEFAULT_IGNORE_PATTERNS: &str = "\
# System-Dateien
.DS_Store
._*
.Spotlight-V100
.Trashes
.AppleDouble
Thumbs.db
ehthumbs.db
desktop.ini
$RECYCLE.BIN/
System Volume Information/

# Temporäre Dateien & Sperren
*.tmp
*.temp
*.swp
*.bak
*~
~$*
.~lock.*#
.goutputstream-*

# Datenbank-Hilfsdateien (transient)
*.db-journal
*.sqlite-journal
*.sqlite-wal
*.sqlite-shm
# Access/Jet-Sperrdateien: existieren nur, solange die Datenbank offen ist
*.ldb
*.laccdb
# Legacy Family Tree: kurzlebige Hilfsdatei beim Schreiben
*.kil
";

impl LocalDb {
    /// Global sync-exclusion patterns. Returns the user's saved value, or
    /// [`DEFAULT_IGNORE_PATTERNS`] when none was ever saved — so the sensible
    /// defaults apply on a fresh client without the user touching Settings.
    pub fn get_ignore_patterns(&self) -> Result<String> {
        Ok(self.config_get(IGNORE_PATTERNS_KEY)?
            .unwrap_or_else(|| DEFAULT_IGNORE_PATTERNS.to_string()))
    }

    /// Replace the global exclusion patterns. The next reconcile/watcher
    /// pass applies them; an empty string disables all exclusions.
    pub fn set_ignore_patterns(&self, patterns: &str) -> Result<()> {
        self.config_set(IGNORE_PATTERNS_KEY, patterns)
    }

    /// Persist the refresh token together with the server that issued it. The
    /// issuer lives next to the token (not in the secret store: it is not a
    /// secret) so a token is only ever sent back to its own server.
    pub fn store_refresh_token(&self, token: &str, issuer_url: &str) -> Result<()> {
        self.config_set(REFRESH_ISSUER_KEY, &crate::public_url::normalize_public_url(issuer_url))?;
        self.config_set("refresh_token", token)
    }

    /// The stored refresh token, but only if `base_url` issued it. Tokens
    /// stored before the issuer was recorded count as issued by the persisted
    /// `server_url`. A mismatch yields `None`: never send a token to a server
    /// other than the one that issued it.
    ///
    /// `Err` means the token could not be read (e.g. the credential store did
    /// not answer), which says nothing about whether there is one.
    pub fn refresh_token_for(&self, base_url: &str) -> Result<Option<String>> {
        let Some(token) = self.config_get("refresh_token")?.filter(|t| !t.is_empty()) else {
            return Ok(None);
        };
        let issuer = match self.config_get(REFRESH_ISSUER_KEY)?.filter(|o| !o.is_empty()) {
            Some(issuer) => Some(issuer),
            None         => self.config_get("server_url")?,
        };
        let same = issuer.is_some_and(|issuer| {
            crate::public_url::normalize_public_url(&issuer)
                == crate::public_url::normalize_public_url(base_url)
        });
        Ok(same.then_some(token))
    }

    /// Drop both auth tokens and the refresh token's issuer.
    pub fn clear_session_tokens(&self) {
        for key in ["access_token", "refresh_token", REFRESH_ISSUER_KEY] {
            if let Err(e) = self.config_set(key, "") {
                tracing::warn!("clearing '{key}' failed: {e:#}");
            }
        }
    }

    pub fn config_set(&self, key: &str, value: &str) -> Result<()> {
        if let Some(store) = self.secrets.get().filter(|_| crate::secret_store::is_secret_key(key)) {
            return if value.is_empty() { store.delete(key) } else { store.set(key, value) };
        }
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO config (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn config_get(&self, key: &str) -> Result<Option<String>> {
        if let Some(store) = self.secrets.get().filter(|_| crate::secret_store::is_secret_key(key)) {
            return store.get(key);
        }
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT value FROM config WHERE key = ?1")?;
        let mut rows = stmt.query(params![key])?;
        match rows.next()? {
            Some(row) => Ok(Some(row.get(0)?)),
            None      => Ok(None),
        }
    }
}
