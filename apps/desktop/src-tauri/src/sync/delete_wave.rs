//! Outgoing deletions wait until their wave is over (ADR-0110). The watcher
//! reports a mass deletion one entry at a time, and the bulk-delete guard can
//! only judge what has been recorded: nothing is sent before it has seen the
//! whole. Confirmed entries (ADR-0109) do not wait.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::db::{DeleteDirection, LocalDb};

use super::transfer::hold_bulk_delete;

/// A wave is over when nothing has been added to it for this long.
const QUIET: Duration = Duration::from_secs(10);
/// After this long without an addition, what still looks unfinished (a row
/// nobody can decide, a long walk) is not waited for any longer.
const STALLED: Duration = Duration::from_secs(30);
/// No deletion waits longer than this for a wave that keeps growing.
const LONGEST: Duration = Duration::from_secs(120);
/// The next look when the quiet time is over but something is still open.
const RECHECK: Duration = Duration::from_secs(2);

pub(crate) type DeleteWaves = HashMap<String, DeleteWave>;

/// What is known of one root's wave. In memory only: after a restart the
/// waiting deletions start a new one.
#[derive(Debug)]
pub(crate) struct DeleteWave {
    started: Instant,
    grown:   Instant,
    size:    usize,
    /// Whether deletions were ready to be sent at the last look.
    ready:   bool,
    wake:    Option<Instant>,
}

impl DeleteWave {
    fn new(now: Instant) -> Self {
        Self { started: now, grown: now, size: 0, ready: false, wake: None }
    }

    /// One look at the wave: `pending` deletions waiting to be sent,
    /// `disappeared` rows not judged yet, `busy` when more may be on its way.
    /// `true` when the pending ones are to be judged now.
    fn observe(&mut self, now: Instant, pending: usize, disappeared: usize, busy: bool) -> bool {
        let size = pending + disappeared;
        if size > self.size {
            // Rows nobody can decide may keep a wave around for hours; what
            // is added then starts its own.
            if !self.ready && now.duration_since(self.grown) >= STALLED {
                self.started = now;
            }
            self.grown = now;
        }
        self.size = size;
        self.ready = pending > 0;

        let quiet = now.duration_since(self.grown);
        let open = busy || disappeared > 0;
        let due = pending > 0
            && (now.duration_since(self.started) >= LONGEST
                || quiet >= STALLED
                || (!open && quiet >= QUIET));
        self.wake = if due {
            None
        } else if quiet < QUIET {
            Some(self.grown + QUIET)
        } else if quiet < STALLED {
            Some(now + RECHECK)
        } else {
            None
        };
        if pending > 0 {
            self.wake = self.wake.map(|wake| wake.min(self.started + LONGEST));
        }
        due
    }
}

/// Whether the deletions waiting for `root_id` are due to be judged.
pub(super) fn check(
    db: &LocalDb, waves: &mut DeleteWaves, root_id: &str, busy: bool, now: Instant,
) -> Result<bool> {
    let (pending, disappeared) = db.count_waiting_deletes(root_id)?;
    if pending + disappeared == 0 {
        waves.remove(root_id);
        return Ok(false);
    }
    let wave = waves.entry(root_id.to_string()).or_insert_with(|| DeleteWave::new(now));
    let due = wave.observe(now, pending, disappeared, busy);
    // Judged now, whatever the outcome: what comes after is the next wave.
    if due {
        waves.remove(root_id);
    }
    Ok(due)
}

/// Show the guard everything recorded. Without an objection it may be sent;
/// otherwise the root is paused and the count for the dialog returned.
pub(super) fn release(db: &LocalDb, root_id: &str, total_tracked: usize) -> Result<Option<usize>> {
    let shown = hold_bulk_delete(db, root_id, DeleteDirection::Outgoing, total_tracked)?;
    if shown.is_none() {
        db.release_deletes(root_id)?;
    }
    Ok(shown)
}

pub(super) fn next_wake(waves: &DeleteWaves) -> Option<Instant> {
    waves.values().filter_map(|w| w.wake).min()
}

/// Forget the wake-ups that have fired; the cycle they ask for sets new ones.
pub(super) fn take_due(waves: &mut DeleteWaves, now: Instant) {
    for wave in waves.values_mut() {
        wave.wake = wave.wake.filter(|wake| *wake > now);
    }
}

/// Sleeps until `wake`, for ever without one.
pub(super) async fn sleep_until(wake: Option<Instant>) {
    match wake {
        Some(wake) => tokio::time::sleep_until(wake.into()).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::SyncStatus;
    use crate::test_support::{sync_root, temp_dir};

    const FILES: usize = 6000;

    /// A root of synced files, and the deletion part of an upload cycle.
    struct World {
        _tmp:  tempfile::TempDir,
        db:    LocalDb,
        waves: DeleteWaves,
        start: Instant,
    }

    impl World {
        fn new(files: usize) -> Self {
            let tmp = temp_dir();
            let db = LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
            db.upsert_sync_root("r1", "R", "/r", "srv", "eager", false, "owned").unwrap();
            {
                let mut conn = db.conn.lock().unwrap();
                let tx = conn.transaction().unwrap();
                for i in 0..files {
                    tx.execute(
                        "INSERT INTO local_files
                           (sync_root_id, path, size, mtime, content_hash, sync_status, server_hash, updated_at)
                         VALUES ('r1', ?1, 1, 1, X'68', 'synced', X'68', 0)",
                        [Self::file(i)],
                    )
                    .unwrap();
                }
                tx.commit().unwrap();
            }
            Self { _tmp: tmp, db, waves: DeleteWaves::new(), start: Instant::now() }
        }

        fn file(i: usize) -> String {
            format!("/d/{i:05}")
        }

        fn set(&self, files: std::ops::Range<usize>, status: SyncStatus) {
            for i in files {
                self.db.set_status("r1", &Self::file(i), status.clone()).unwrap();
            }
        }

        fn delete(&self, files: std::ops::Range<usize>) {
            self.set(files, SyncStatus::PendingDelete);
        }

        /// A cycle `secs` after the start: what it would send, or the count of
        /// the dialog that paused the root.
        fn cycle(&mut self, secs: u64) -> Result<Vec<String>, usize> {
            let now = self.start + Duration::from_secs(secs);
            if check(&self.db, &mut self.waves, "r1", false, now).unwrap() {
                let total = self.db.count_tracked_files("r1").unwrap();
                if let Some(count) = release(&self.db, "r1", total).unwrap() {
                    return Err(count);
                }
            }
            Ok(self.db.list_sendable_batch("r1", 2000).unwrap().into_iter().map(|f| f.path).collect())
        }

        fn wake(&self) -> Option<u64> {
            next_wake(&self.waves).map(|w| w.duration_since(self.start).as_secs())
        }
    }

    #[test]
    fn a_trickling_mass_deletion_is_judged_before_anything_is_sent() {
        let mut w = World::new(FILES);
        w.delete(0..44);
        assert_eq!(w.cycle(0), Ok(vec![]), "the first 44 are under the threshold and wait");
        assert_eq!(w.wake(), Some(10));

        w.delete(44..4500);
        assert_eq!(w.cycle(8), Ok(vec![]));
        assert_eq!(w.wake(), Some(18));
        assert_eq!(w.cycle(12), Ok(vec![]), "quiet counts from the last addition");
        assert_eq!(w.cycle(18), Err(4500), "the dialog names the whole wave");
        assert_eq!(w.wake(), None);
    }

    #[test]
    fn rows_not_judged_yet_keep_the_wave_open() {
        let mut w = World::new(100);
        w.delete(0..4);
        w.set(4..60, SyncStatus::Disappeared);
        assert_eq!(w.cycle(0), Ok(vec![]));
        assert_eq!(w.cycle(11), Ok(vec![]));
        assert_eq!(w.wake(), Some(13), "looked at again soon");

        w.delete(4..60);
        assert_eq!(w.cycle(13), Err(60));
    }

    #[test]
    fn a_single_deletion_is_sent_after_the_quiet_time() {
        let mut w = World::new(100);
        w.delete(0..1);
        assert_eq!(w.cycle(0), Ok(vec![]));
        assert_eq!(w.cycle(9), Ok(vec![]));
        assert_eq!(w.cycle(10), Ok(vec![World::file(0)]));
        assert_eq!(w.wake(), None);
        assert_eq!(w.cycle(11), Ok(vec![World::file(0)]), "released stays released");
    }

    #[test]
    fn a_deletion_noticed_as_disappeared_wakes_for_its_second_look() {
        let mut w = World::new(100);
        w.set(0..1, SyncStatus::Disappeared);
        assert_eq!(w.cycle(0), Ok(vec![]));
        assert_eq!(w.wake(), Some(10));
        w.delete(0..1);
        assert_eq!(w.cycle(10), Ok(vec![World::file(0)]));
    }

    #[test]
    fn a_steady_drip_does_not_wait_for_ever() {
        let mut w = World::new(1000);
        for step in 0..24 {
            w.delete(step..step + 1);
            assert_eq!(w.cycle(step as u64 * 5), Ok(vec![]), "step {step}");
        }
        assert!(w.wake().unwrap() <= 120);
        w.delete(24..25);
        assert_eq!(w.cycle(120).unwrap().len(), 25);
    }

    #[test]
    fn the_guard_judges_all_recorded_when_the_wait_is_cut_short() {
        let mut w = World::new(100);
        for step in 0..24 {
            w.delete(step..step + 1);
            assert_eq!(w.cycle(step as u64 * 5), Ok(vec![]));
        }
        w.delete(24..40);
        assert_eq!(w.cycle(120), Err(40));
    }

    #[test]
    fn a_row_nobody_decides_delays_but_does_not_block() {
        let mut w = World::new(100);
        w.set(0..1, SyncStatus::Disappeared);
        assert_eq!(w.cycle(0), Ok(vec![]));
        assert_eq!(w.cycle(60), Ok(vec![]));
        assert_eq!(w.wake(), None, "no wake-ups for it alone");

        w.delete(1..2);
        assert_eq!(w.cycle(3600), Ok(vec![]), "a new wave, however old the row is");
        assert_eq!(w.cycle(3610), Ok(vec![]));
        assert_eq!(w.cycle(3630), Ok(vec![World::file(1)]));
    }

    #[test]
    fn confirmed_batches_do_not_wait_again() {
        let mut w = World::new(FILES);
        w.delete(0..4500);
        w.cycle(0).unwrap();
        assert_eq!(w.cycle(10), Err(4500));
        w.db.confirm_shown_bulk_delete("r1", DeleteDirection::Outgoing).unwrap();
        w.db.set_sync_root_paused("r1", false).unwrap();

        for batch in 0..3 {
            let sent = w.cycle(11 + batch).unwrap();
            assert_eq!(sent.len(), if batch < 2 { 2000 } else { 500 });
            assert!(w.waves.is_empty());
            w.db.delete_file_records("r1", &sent).unwrap();
        }
    }

    #[test]
    fn uploads_go_out_while_deletions_wait() {
        let mut w = World::new(FILES);
        w.delete(0..2500);
        w.db.upsert_file("r1", "/z.txt", 1, 1, b"n", SyncStatus::Pending, None).unwrap();

        // More held deletions, sorting ahead, than one batch takes.
        assert_eq!(w.cycle(0), Ok(vec!["/z.txt".to_string()]));
    }

    #[test]
    fn a_path_deleted_and_made_anew_is_only_uploaded() {
        let tmp = temp_dir();
        let db = LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let root = sync_root("r1", tmp.path());
        let path = tmp.path().join("a.txt");
        db.upsert_file("r1", "/a.txt", 1, 1, b"old", SyncStatus::PendingDelete, Some(b"old")).unwrap();

        std::fs::write(&path, b"new").unwrap();
        super::super::events::stage_upload(&db, &root, &path).unwrap();

        assert_eq!(db.count_waiting_deletes("r1").unwrap(), (0, 0));
        assert_eq!(db.list_sendable_batch("r1", 10).unwrap()[0].sync_status, SyncStatus::Pending);
    }

    #[test]
    fn the_same_content_back_takes_the_deletion_with_it() {
        let tmp = temp_dir();
        let db = LocalDb::open(tmp.path().join("db.sqlite")).unwrap();
        let root = sync_root("r1", tmp.path());
        let path = tmp.path().join("a.txt");
        std::fs::write(&path, b"same").unwrap();
        let hash = super::super::hash_file(&path).unwrap();
        db.upsert_file("r1", "/a.txt", 0, 0, &[], SyncStatus::PendingDelete, Some(&hash)).unwrap();

        super::super::events::stage_upload_with(&db, &super::super::local_fs::NoLocate, &root, &path).unwrap();

        assert_eq!(db.get_file("r1", "/a.txt").unwrap().unwrap().sync_status, SyncStatus::Synced);
    }

    #[test]
    fn an_upload_waits_for_a_held_deletion_in_its_way() {
        let mut w = World::new(0);
        w.db.upsert_file("r1", "/was-file", 1, 1, b"h", SyncStatus::PendingDelete, None).unwrap();
        w.db.upsert_file("r1", "/was-dir/x", 1, 1, b"h", SyncStatus::PendingDelete, None).unwrap();
        let waits = |db: &LocalDb, path, dir| db.upload_waits_for_delete("r1", path, dir).unwrap();

        assert!(waits(&w.db, "/was-file/new", false));
        assert!(waits(&w.db, "/was-dir", false));
        assert!(!waits(&w.db, "/was-dir", true), "a folder there is what the server has");
        assert!(!waits(&w.db, "/was-dir/y", false));

        w.cycle(0).unwrap();
        w.cycle(10).unwrap();
        assert!(!waits(&w.db, "/was-file/new", false), "goes along with the deletion");
        assert!(!waits(&w.db, "/was-dir", false));
    }
}
