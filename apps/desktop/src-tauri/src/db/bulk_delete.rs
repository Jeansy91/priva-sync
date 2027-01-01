//! What a bulk-delete dialog showed and the user confirmed (ADR-0109): marks
//! on the rows themselves, so a confirmation covers exactly those entries,
//! over any number of upload batches and restarts, and nothing added later.

use anyhow::Result;
use rusqlite::params;

use super::files::outermost_dirs;
use super::LocalDb;

/// The two independent bulk-delete guards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteDirection {
    /// Local deletions about to be sent to the server.
    Outgoing,
    /// Server deletions about to be applied to the disk.
    Incoming,
}

/// `delete_scope` bit of an outgoing deletion that waited for its wave to end
/// and passed the guard (ADR-0110): it goes out without waiting again.
const RELEASED: i64 = 16;
/// The outgoing bits that let a `pending_delete` row be sent: confirmed by the
/// user, or released by the guard.
pub(super) const SENDABLE: i64 = 2 | RELEASED;

impl DeleteDirection {
    fn status(self) -> &'static str {
        match self {
            Self::Outgoing => "pending_delete",
            Self::Incoming => "pending_incoming_delete",
        }
    }

    /// The `delete_scope` bits: shown in a dialog, confirmed by the user.
    fn bits(self) -> (i64, i64) {
        match self {
            Self::Outgoing => (1, 2),
            Self::Incoming => (4, 8),
        }
    }
}

impl LocalDb {
    /// `(all, unconfirmed)` entries waiting to be deleted in `direction`,
    /// folder content included.
    pub fn count_bulk_delete(&self, root_id: &str, direction: DeleteDirection) -> Result<(usize, usize)> {
        let (_, confirmed) = direction.bits();
        Ok((
            self.count_with_descendants(root_id, direction.status())?,
            self.count_without_mark(root_id, direction.status(), confirmed)?,
        ))
    }

    /// Note what the dialog about to open counts. Whatever was shown or
    /// confirmed in this direction before is void.
    pub fn mark_bulk_delete_shown(&self, root_id: &str, direction: DeleteDirection) -> Result<()> {
        let (shown, confirmed) = direction.bits();
        // Asked about again, so not released any longer.
        let released = match direction {
            DeleteDirection::Outgoing => RELEASED,
            DeleteDirection::Incoming => 0,
        };
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE local_files SET delete_scope = delete_scope & ~?2
              WHERE sync_root_id = ?1 AND delete_scope & ?2 != 0",
            params![root_id, shown | confirmed | released],
        )?;
        tx.execute(
            "UPDATE local_files SET delete_scope = delete_scope | ?3
              WHERE sync_root_id = ?1 AND sync_status = ?2",
            params![root_id, direction.status(), shown],
        )?;
        for dir in outermost_dirs(&tx, root_id, direction.status())? {
            tx.execute(
                "UPDATE local_files SET delete_scope = delete_scope | ?3
                  WHERE sync_root_id = ?1 AND path > ?2 || '/' AND path < ?2 || '0'",
                params![root_id, dir, shown],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// `(deletions waiting for their wave to end, rows gone from their path
    /// and not judged yet)`.
    pub fn count_waiting_deletes(&self, root_id: &str) -> Result<(usize, usize)> {
        let (pending, disappeared): (i64, i64) = self.conn.lock().unwrap().query_row(
            "SELECT COALESCE(SUM(sync_status = 'pending_delete' AND delete_scope & ?2 = 0), 0),
                    COALESCE(SUM(sync_status = 'disappeared'), 0)
               FROM local_files
              WHERE sync_root_id = ?1 AND sync_status IN ('pending_delete', 'disappeared')",
            params![root_id, SENDABLE],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok((pending as usize, disappeared as usize))
    }

    /// The guard has judged every deletion recorded so far: they may go.
    pub fn release_deletes(&self, root_id: &str) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "UPDATE local_files SET delete_scope = delete_scope | ?2
              WHERE sync_root_id = ?1 AND sync_status = 'pending_delete'",
            params![root_id, RELEASED],
        )?;
        Ok(())
    }

    /// Whether an upload to `path` has to wait for a deletion that is still
    /// held back: of a file where the upload needs a folder, or of entries
    /// below the path the upload puts a file at (order per path, ADR-0102).
    pub fn upload_waits_for_delete(&self, root_id: &str, path: &str, is_dir: bool) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let mut file_above = conn.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM local_files
              WHERE sync_root_id = ?1 AND path = ?2 AND is_dir = 0
                AND sync_status = 'pending_delete' AND delete_scope & ?3 = 0)",
        )?;
        for (end, _) in path.match_indices('/').filter(|(i, _)| *i > 0) {
            if file_above.query_row(params![root_id, &path[..end], SENDABLE], |r| r.get(0))? {
                return Ok(true);
            }
        }
        if is_dir {
            return Ok(false);
        }
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM local_files
              WHERE sync_root_id = ?1 AND path > ?2 || '/' AND path < ?2 || '0'
                AND sync_status = 'pending_delete' AND delete_scope & ?3 = 0)",
            params![root_id, path, SENDABLE],
            |r| r.get(0),
        )?)
    }

    /// The user agreed to what the dialog showed, and to nothing else.
    pub fn confirm_shown_bulk_delete(&self, root_id: &str, direction: DeleteDirection) -> Result<()> {
        let (shown, confirmed) = direction.bits();
        self.conn.lock().unwrap().execute(
            "UPDATE local_files SET delete_scope = (delete_scope & ~?2) | ?3
              WHERE sync_root_id = ?1 AND delete_scope & ?2 != 0",
            params![root_id, shown, confirmed],
        )?;
        Ok(())
    }

    /// Forget everything shown or confirmed for this root, both directions.
    pub fn discard_bulk_delete_confirmations(&self, root_id: &str) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "UPDATE local_files SET delete_scope = 0 WHERE sync_root_id = ?1 AND delete_scope != 0",
            params![root_id],
        )?;
        Ok(())
    }

    /// The user pauses the root, or keeps it paused: a later resume asks anew.
    pub fn pause_sync_root_by_user(&self, root_id: &str) -> Result<()> {
        self.set_sync_root_paused(root_id, true)?;
        self.discard_bulk_delete_confirmations(root_id)
    }
}
