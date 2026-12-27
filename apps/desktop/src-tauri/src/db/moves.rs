//! The journal of server moves still owed (ADR-0101), and the row queries the
//! move detection needs.
//!
//! A row follows its file the moment a move is known. What the server has not
//! heard of yet is an entry here, so it survives a restart and is retried in
//! order until it is through.

use anyhow::Result;
use rusqlite::{params, OptionalExtension};

use super::files::{escape_like, rename_rows};
use super::{LocalDb, LocalFile, SyncStatus, LOCAL_FILE_COLUMNS};

/// See [`LocalDb::note_unclaimed`].
pub struct Unclaimed {
    pub path:       String,
    pub hash:       Vec<u8>,
    pub version:    i64,
    pub created_at: i64,
}

/// One operation the server still has to perform, or whose placeholders still
/// have to be re-pointed (`remote_done`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveOp {
    pub id:          i64,
    pub from_path:   String,
    /// Empty for a delete (the file a move replaced).
    pub to_path:     String,
    pub is_delete:   bool,
    pub is_dir:      bool,
    /// `If-Match` of a delete; a move reads it from the row at execution time.
    pub version:     i64,
    pub remote_done: bool,
}

/// The file a journaled delete removes, as its row knew it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replaced {
    pub identity:       Vec<u8>,
    pub server_hash:    Option<Vec<u8>>,
    pub server_file_id: Option<String>,
    pub size:           i64,
    pub mtime:          i64,
}

/// A lock the thread holding it may take again. Where one decision uses another
/// (a walk settling a file moves a folder, which records each move), both hold
/// it.
#[derive(Default)]
pub(crate) struct Gate {
    held: std::sync::Mutex<Option<(std::thread::ThreadId, usize)>>,
    free: std::sync::Condvar,
}

pub(crate) struct GateGuard<'a> {
    gate: &'a Gate,
    _stays_on_its_thread: std::marker::PhantomData<*const ()>,
}

impl Gate {
    fn enter(&self) -> GateGuard<'_> {
        let me = std::thread::current().id();
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        match *held {
            None => *held = Some((me, 1)),
            Some((owner, depth)) if owner == me => *held = Some((me, depth + 1)),
            Some(_) => {
                drop(held);
                off_worker(|| {
                    let held = self.held.lock().unwrap_or_else(|e| e.into_inner());
                    let mut held = self.free.wait_while(held, |h| h.is_some()).unwrap_or_else(|e| e.into_inner());
                    *held = Some((me, 1));
                });
            }
        }
        GateGuard { gate: self, _stays_on_its_thread: Default::default() }
    }
}

impl Drop for GateGuard<'_> {
    fn drop(&mut self) {
        let mut held = self.gate.held.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((owner, depth)) = *held {
            *held = (depth > 1).then_some((owner, depth - 1));
        }
        if held.is_none() {
            self.gate.free.notify_one();
        }
    }
}

/// Waiting on an async worker would stall the tasks queued on it.
fn off_worker<T>(wait: impl FnOnce() -> T) -> T {
    use tokio::runtime::{Handle, RuntimeFlavor};
    if Handle::try_current().is_ok_and(|h| h.runtime_flavor() == RuntimeFlavor::MultiThread) {
        tokio::task::block_in_place(wait)
    } else {
        wait()
    }
}

impl LocalDb {
    /// Held from looking at rows and disk to recording the move that follows
    /// from it, by every caller, and by whoever applies server state from the
    /// check that no move is open to the write that relies on it (ADR-0101).
    /// The same thread may take it again. Never held across an await: the guard
    /// cannot leave its thread.
    pub(crate) fn gate(&self) -> GateGuard<'_> {
        self.moves_gate.enter()
    }

    /// Note that the server refused the journal entry `id`; how often by now.
    pub fn count_refusal(&self, id: i64) -> u32 {
        let mut counts = self.move_refusals.lock().unwrap_or_else(|e| e.into_inner());
        let count = counts.entry(id).or_insert(0);
        *count += 1;
        *count
    }

    /// Let the rows at `from` (and below) follow their files to `to`, and, with
    /// `journal`, owe the server the same move. One transaction, so a crash
    /// cannot keep one half. Returns `false` when there is no row to move.
    pub fn record_move(
        &self,
        root_id: &str,
        from: &str,
        to: &str,
        is_dir: bool,
        journal: bool,
    ) -> Result<bool> {
        self.record_move_if(root_id, from, to, is_dir, journal, || Ok(true))
    }

    /// [`LocalDb::record_move`], if `allowed` still says so once no other move
    /// can come in between. `allowed` must not record one itself.
    pub fn record_move_if(
        &self,
        root_id: &str,
        from: &str,
        to: &str,
        is_dir: bool,
        journal: bool,
        allowed: impl FnOnce() -> Result<bool>,
    ) -> Result<bool> {
        let subtree = format!("{}/%", escape_like(from));
        let _gate = self.gate();
        if !allowed()? {
            return Ok(false);
        }
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let found: i64 = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM local_files
              WHERE sync_root_id = ?1 AND (path = ?2 OR path LIKE ?3 ESCAPE '\\'))",
            params![root_id, from, subtree],
            |r| r.get(0),
        )?;
        if found == 0 || from == to {
            return Ok(false);
        }
        if journal {
            tx.execute(
                "INSERT INTO local_moves (sync_root_id, from_path, to_path, is_delete, is_dir)
                 VALUES (?1, ?2, ?3, 0, ?4)",
                params![root_id, from, to, is_dir],
            )?;
        }
        rename_rows(&tx, root_id, from, to, true)?;
        tx.commit()?;
        Ok(true)
    }

    /// Let the rows follow a rename the server already made. The entry owes no
    /// request, only the re-pointing of the placeholders: the caller removes it
    /// once that is through, `execute_moves` retries it until then, and
    /// hydration resolves the stale path through it. Returns its id.
    pub fn record_pulled_move(&self, root_id: &str, from: &str, to: &str) -> Result<i64> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO local_moves (sync_root_id, from_path, to_path, is_delete, is_dir, remote_done)
             VALUES (?1, ?2, ?3, 0,
                     COALESCE((SELECT is_dir FROM local_files
                               WHERE sync_root_id = ?1 AND path = ?2), 0),
                     1)",
            params![root_id, from, to],
        )?;
        let id = tx.last_insert_rowid();
        rename_rows(&tx, root_id, from, to, false)?;
        tx.commit()?;
        Ok(id)
    }

    /// Owe the server the deletion of the file a move replaced, and drop its row.
    pub fn record_replaced(
        &self, root_id: &str, path: &str, version: i64, journal: bool,
        allowed: impl FnOnce() -> Result<bool>,
    ) -> Result<bool> {
        let _gate = self.gate();
        if !allowed()? {
            return Ok(false);
        }
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        if journal {
            tx.execute(
                "INSERT INTO local_moves (sync_root_id, from_path, to_path, is_delete, is_dir, version,
                                          file_identity, server_hash, server_file_id, size, mtime)
                 SELECT ?1, ?2, '', 1, 0, ?3, f.file_identity, f.server_hash, f.server_file_id,
                        COALESCE(f.size, 0), COALESCE(f.mtime, 0)
                 FROM (SELECT 1) LEFT JOIN local_files f ON f.sync_root_id = ?1 AND f.path = ?2",
                params![root_id, path, version],
            )?;
        }
        tx.execute(
            "DELETE FROM local_files WHERE sync_root_id = ?1 AND path = ?2",
            params![root_id, path],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// What the delete `id` removes; `None` when its file has no identity.
    pub fn replaced_file(&self, id: i64) -> Result<Option<Replaced>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                "SELECT file_identity, server_hash, server_file_id, size, mtime FROM local_moves
                 WHERE id = ?1 AND file_identity IS NOT NULL",
                params![id],
                |r| {
                    Ok(Replaced {
                        identity:       r.get(0)?,
                        server_hash:    r.get(1)?,
                        server_file_id: r.get(2)?,
                        size:           r.get(3)?,
                        mtime:          r.get(4)?,
                    })
                },
            )
            .optional()?)
    }

    /// Give the file of the delete `op` its row again, at `path`, and drop the
    /// delete. With `move_there` the server still has to move the file from
    /// where it has it to `path`, and the entry becomes that move.
    pub fn restore_replaced(
        &self, root_id: &str, op: &MoveOp, file: &Replaced, path: &str, status: SyncStatus, move_there: bool,
    ) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO local_files
               (sync_root_id, path, size, mtime, content_hash, sync_status, server_hash,
                server_version, file_identity, server_file_id, updated_at)
             VALUES (?1, ?2, ?3, ?4, COALESCE(?5, X''), ?6, ?5, ?7, ?8, ?9, unixepoch())",
            params![
                root_id, path, file.size, file.mtime, file.server_hash, status,
                op.version, file.identity, file.server_file_id,
            ],
        )?;
        if move_there {
            tx.execute(
                "UPDATE local_moves SET to_path = ?2, is_delete = 0 WHERE id = ?1",
                params![op.id, path],
            )?;
        } else {
            tx.execute("DELETE FROM local_moves WHERE id = ?1", params![op.id])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Owe the server the removal of a folder whose content was merged into
    /// another one, and drop its row.
    pub fn record_folder_removal(&self, root_id: &str, path: &str) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO local_moves (sync_root_id, from_path, to_path, is_delete, is_dir)
             VALUES (?1, ?2, '', 1, 1)",
            params![root_id, path],
        )?;
        tx.execute(
            "DELETE FROM local_files WHERE sync_root_id = ?1 AND path = ?2",
            params![root_id, path],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The journal of a root, oldest first.
    pub fn list_moves(&self, root_id: &str) -> Result<Vec<MoveOp>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, from_path, to_path, is_delete, is_dir, version, remote_done
             FROM local_moves WHERE sync_root_id = ?1 ORDER BY id",
        )?;
        let rows = stmt.query_map(params![root_id], |r| {
            Ok(MoveOp {
                id:          r.get(0)?,
                from_path:   r.get(1)?,
                to_path:     r.get(2)?,
                is_delete:   r.get(3)?,
                is_dir:      r.get(4)?,
                version:     r.get(5)?,
                remote_done: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn finish_move(&self, id: i64) -> Result<()> {
        self.complete_move(id, &[], &[])
    }

    /// [`LocalDb::finish_move`] for a move the server has just performed: it
    /// raised the version of the files at `rows`, which the journaled
    /// `deletes` name as well. One transaction, so that a retry after a crash
    /// cannot raise them twice.
    pub fn complete_move(&self, id: i64, rows: &[String], deletes: &[i64]) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        for path in rows {
            tx.execute(
                "UPDATE local_files SET server_version = server_version + 1
                 WHERE server_version >= 0 AND path = ?2
                   AND sync_root_id = (SELECT sync_root_id FROM local_moves WHERE id = ?1)",
                params![id, path],
            )?;
        }
        for delete in deletes {
            tx.execute("UPDATE local_moves SET version = version + 1 WHERE id = ?1", params![delete])?;
        }
        // The server reports a directory move back through the changes feed.
        tx.execute(
            "INSERT INTO local_move_echoes (sync_root_id, from_path, to_path)
             SELECT sync_root_id, from_path, to_path FROM local_moves
             WHERE id = ?1 AND is_dir = 1 AND is_delete = 0 AND remote_done = 0",
            params![id],
        )?;
        tx.execute("UPDATE local_moves SET remote_done = 1 WHERE id = ?1", params![id])?;
        tx.commit()?;
        Ok(())
    }

    /// What the server has for the row, leaving open what is to happen with it:
    /// only a `synced` row becomes `pending`.
    pub fn set_server_state(&self, root_id: &str, path: &str, hash: &[u8], version: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE local_files
             SET server_hash = ?3, server_version = ?4,
                 sync_status = CASE WHEN sync_status = 'synced' THEN 'pending' ELSE sync_status END
             WHERE sync_root_id = ?1 AND path = ?2",
            params![root_id, path, hash, version],
        )?;
        Ok(())
    }

    /// Note an upload of the content `hash` to `path` whose result no row holds:
    /// `version` -1 while it is unanswered.
    pub fn note_unclaimed(&self, root_id: &str, path: &str, hash: &[u8], version: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO local_unclaimed (sync_root_id, path, hash, version) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (sync_root_id, path, hash)
             DO UPDATE SET version = excluded.version, created_at = unixepoch()",
            params![root_id, path, hash, version],
        )?;
        Ok(())
    }

    pub fn drop_unclaimed(&self, root_id: &str, path: &str, hash: &[u8]) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM local_unclaimed WHERE sync_root_id = ?1 AND path = ?2 AND hash = ?3",
            params![root_id, path, hash],
        )?;
        Ok(())
    }

    /// Oldest first.
    pub fn list_unclaimed(&self, root_id: &str) -> Result<Vec<Unclaimed>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT path, hash, version, created_at FROM local_unclaimed
             WHERE sync_root_id = ?1 ORDER BY rowid",
        )?;
        let rows = stmt.query_map(params![root_id], |r| {
            Ok(Unclaimed { path: r.get(0)?, hash: r.get(1)?, version: r.get(2)?, created_at: r.get(3)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The version a journaled delete sends.
    pub fn set_move_version(&self, id: i64, version: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("UPDATE local_moves SET version = ?2 WHERE id = ?1", params![id, version])?;
        Ok(())
    }

    /// How many echoes of this directory move the changes feed still owes:
    /// moves this client made itself. They stay until the cursor is past them
    /// ([`LocalDb::take_move_echo`]): a page cut short comes again.
    pub fn move_echoes(&self, root_id: &str, from: &str, to: &str) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.query_row(
            "SELECT COUNT(*) FROM local_move_echoes
              WHERE sync_root_id = ?1 AND from_path = ?2 AND to_path = ?3",
            params![root_id, from, to],
            |r| r.get::<_, i64>(0),
        )? as usize)
    }

    /// Forget one echo of this move: the feed has reported it for good.
    pub fn take_move_echo(&self, root_id: &str, from: &str, to: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let taken = conn.execute(
            "DELETE FROM local_move_echoes WHERE rowid =
                (SELECT rowid FROM local_move_echoes
                  WHERE sync_root_id = ?1 AND from_path = ?2 AND to_path = ?3 LIMIT 1)",
            params![root_id, from, to],
        )?;
        Ok(taken > 0)
    }

    /// Replace journal entries (by id) and, with `rows`, let the rows follow a
    /// local rename, all in one transaction.
    pub fn rewrite_moves(
        &self,
        root_id: &str,
        changed: &[MoveOp],
        removed: &[i64],
        rows: Option<(&str, &str)>,
    ) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        for op in changed {
            tx.execute(
                "UPDATE local_moves SET from_path = ?2, to_path = ?3, is_delete = ?4, version = ?5
                 WHERE id = ?1",
                params![op.id, op.from_path, op.to_path, op.is_delete, op.version],
            )?;
        }
        for id in removed {
            tx.execute("DELETE FROM local_moves WHERE id = ?1", params![id])?;
        }
        if let Some((from, to)) = rows {
            rename_rows(&tx, root_id, from, to, true)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn delete_move(&self, id: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM local_moves WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Every row strictly below `dir_path`.
    pub fn list_rows_under(&self, root_id: &str, dir_path: &str) -> Result<Vec<LocalFile>> {
        let subtree = format!("{}/%", escape_like(dir_path));
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {LOCAL_FILE_COLUMNS} FROM local_files
             WHERE sync_root_id = ?1 AND path LIKE ?2 ESCAPE '\\' ORDER BY path"
        ))?;
        let rows = stmt.query_map(params![root_id, subtree], LocalFile::from_row)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    /// Identities more than one row carries.
    pub fn list_shared_identities(&self, root_id: &str) -> Result<Vec<Vec<u8>>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare_cached(
            "SELECT file_identity FROM local_files
             WHERE sync_root_id = ?1 AND file_identity IS NOT NULL
             GROUP BY file_identity HAVING COUNT(*) > 1",
        )?;
        let rows = stmt.query_map(params![root_id], |r| r.get(0))?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn clear_file_identity(&self, root_id: &str, path: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE local_files SET file_identity = NULL WHERE sync_root_id = ?1 AND path = ?2",
            params![root_id, path],
        )?;
        Ok(())
    }

    /// Rows carrying this OS file identity.
    pub fn list_rows_by_identity(&self, root_id: &str, identity: &[u8]) -> Result<Vec<LocalFile>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {LOCAL_FILE_COLUMNS} FROM local_files
             WHERE sync_root_id = ?1 AND file_identity = ?2 AND file_identity IS NOT NULL"
        ))?;
        let rows = stmt.query_map(params![root_id, identity], LocalFile::from_row)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    /// Rows whose identity ends in the file id `file_id`, the half the
    /// hydration callback reports. A scan: only for a placeholder whose stored
    /// path names a row of another identity.
    pub fn list_rows_by_file_id(&self, root_id: &str, file_id: i64) -> Result<Vec<LocalFile>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {LOCAL_FILE_COLUMNS} FROM local_files
             WHERE sync_root_id = ?1 AND substr(file_identity, 9, 8) = ?2"
        ))?;
        let rows = stmt.query_map(params![root_id, file_id.to_le_bytes()], LocalFile::from_row)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    /// Rows whose file is missing from its path: moved or deleted.
    pub fn list_vacated(&self, root_id: &str) -> Result<Vec<LocalFile>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {LOCAL_FILE_COLUMNS} FROM local_files
             WHERE sync_root_id = ?1 AND sync_status IN ('disappeared', 'pending_delete')"
        ))?;
        let rows = stmt.query_map(params![root_id], LocalFile::from_row)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    /// Whether a walk has to look behind placeholders for the source of a
    /// rename: a row without identity, or a whole folder, is missing.
    pub fn has_vacated_without_identity(&self, root_id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM local_files
              WHERE sync_root_id = ?1 AND (file_identity IS NULL OR is_dir = 1)
                AND sync_status IN ('disappeared', 'pending_delete'))",
            params![root_id],
            |r| r.get(0),
        )?)
    }

    /// Change only the status of a row.
    pub fn set_status(&self, root_id: &str, path: &str, status: SyncStatus) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE local_files SET sync_status = ?3 WHERE sync_root_id = ?1 AND path = ?2",
            params![root_id, path, status],
        )?;
        Ok(())
    }

    /// The server raises `server_version` by one on every row a move rewrites;
    /// follow it, or hydration and `If-Match` of the moved rows would fail.
    pub fn bump_versions(&self, root_id: &str, path: &str) -> Result<()> {
        let subtree = format!("{}/%", escape_like(path));
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE local_files SET server_version = server_version + 1
             WHERE sync_root_id = ?1 AND server_version >= 0
               AND (path = ?2 OR path LIKE ?3 ESCAPE '\\')",
            params![root_id, path, subtree],
        )?;
        Ok(())
    }

    /// Forget what the server knew about a row, so it goes out as a new file.
    pub fn reset_to_new(&self, root_id: &str, path: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE local_files
             SET sync_status = 'pending', server_hash = NULL, server_version = -1, server_file_id = NULL
             WHERE sync_root_id = ?1 AND path = ?2",
            params![root_id, path],
        )?;
        Ok(())
    }

    /// Fill many missing identities in one transaction (walk contact). A row
    /// that has one by now keeps it: the batch may be older.
    pub fn set_file_identities(&self, root_id: &str, identities: &[(String, Vec<u8>)]) -> Result<()> {
        if identities.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "UPDATE local_files SET file_identity = ?3
                 WHERE sync_root_id = ?1 AND path = ?2 AND file_identity IS NULL",
            )?;
            for (path, identity) in identities {
                stmt.execute(params![root_id, path, identity])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    // ── Walk confirmation ────────────────────────────────────────────────────
    //
    // `disappeared_seen`: 0 fresh, 1 missed once, 2 covered by the running full
    // walk, 3 a full walk that started after the file vanished did not find it.

    /// A full walk starts: it covers everything vacated so far.
    pub fn mark_walk_covering(&self, root_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE local_files SET disappeared_seen = 2
             WHERE sync_root_id = ?1 AND disappeared_seen < 2
               AND sync_status IN ('disappeared', 'pending_delete')",
            params![root_id],
        )?;
        Ok(())
    }

    /// The walk marked this row itself, so its own completion confirms it.
    pub fn mark_covered_by_walk(&self, root_id: &str, path: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE local_files SET disappeared_seen = 2 WHERE sync_root_id = ?1 AND path = ?2",
            params![root_id, path],
        )?;
        Ok(())
    }

    pub fn confirm_walk(&self, root_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE local_files SET disappeared_seen = 3
             WHERE sync_root_id = ?1 AND disappeared_seen = 2
               AND sync_status IN ('disappeared', 'pending_delete')",
            params![root_id],
        )?;
        Ok(())
    }

    pub fn walk_confirmed(&self, root_id: &str, path: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let seen: Option<i64> = conn
            .query_row(
                "SELECT disappeared_seen FROM local_files WHERE sync_root_id = ?1 AND path = ?2",
                params![root_id, path],
                |r| r.get(0),
            )
            .optional()?;
        Ok(seen == Some(3))
    }
}
