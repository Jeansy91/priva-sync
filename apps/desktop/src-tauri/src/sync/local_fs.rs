//! The filesystem facts move detection rests on (ADR-0100), behind one trait so
//! that Linux tests can inject what only Windows has: a file found by its id,
//! "dehydrated" and the path stored in a placeholder.

use std::io;
use std::path::{Path, PathBuf};

use crate::cloud_files;

/// Where the file with a given identity is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Location {
    /// Under this path. Inside the sync folder it is spelled as a child of it.
    At(PathBuf),
    /// No file has this identity any more.
    // Only Windows (and the test stand-in) can tell.
    #[cfg_attr(not(windows), allow(dead_code))]
    Gone,
    /// The filesystem cannot say.
    Unverifiable,
}

pub(crate) trait LocalFs: Send + Sync {
    /// Whether [`LocalFs::locate`] can answer at all.
    fn can_locate(&self) -> bool;
    fn identity(&self, path: &Path) -> io::Result<Vec<u8>> {
        crate::identity::read(path)
    }
    fn locate(&self, root_dir: &Path, identity: &[u8]) -> Location;
    /// Whether the file's content exists on the server only.
    fn is_dehydrated(&self, path: &Path) -> bool;
    /// The server path stored in a placeholder's identity blob.
    fn placeholder_path(&self, path: &Path) -> Option<String>;
    /// Point a placeholder's identity blob at `rel`; no-op for anything else.
    fn retarget_placeholder(&self, path: &Path, rel: &str, mark_in_sync: bool) -> anyhow::Result<()>;
    /// Make the file at `path` one whose bytes may be dropped: a placeholder
    /// marked in sync. Only for a file the server has as it is. Windows clears
    /// the mark on a rename, and a failed conversion leaves a plain file.
    fn ready_to_free(&self, path: &Path, rel: &str) -> anyhow::Result<()>;
}

/// [`LocalFs::locate`], believed only when the file really is where it says:
/// it may have moved on since the search saw it. Asked again then, and
/// unverifiable if it keeps moving.
pub(crate) fn find(fs: &dyn LocalFs, root_dir: &Path, identity: &[u8]) -> Location {
    for _ in 0..3 {
        match fs.locate(root_dir, identity) {
            Location::At(found) if fs.identity(&found).ok().as_deref() != Some(identity) => {}
            answer => return answer,
        }
    }
    Location::Unverifiable
}

/// The real filesystem.
pub(crate) struct SystemFs;

impl LocalFs for SystemFs {
    fn can_locate(&self) -> bool {
        cfg!(windows)
    }
    fn locate(&self, root_dir: &Path, identity: &[u8]) -> Location {
        #[cfg(windows)]
        {
            match crate::identity::locate(root_dir, identity) {
                Ok(Some(path)) => Location::At(path),
                Ok(None) => Location::Gone,
                Err(e) => {
                    tracing::debug!("cannot locate a file by id under '{}': {e}", root_dir.display());
                    Location::Unverifiable
                }
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (root_dir, identity);
            Location::Unverifiable
        }
    }
    fn is_dehydrated(&self, path: &Path) -> bool {
        cloud_files::is_dehydrated(path)
    }
    fn placeholder_path(&self, path: &Path) -> Option<String> {
        cloud_files::placeholder_identity(path)
    }
    fn retarget_placeholder(&self, path: &Path, rel: &str, mark_in_sync: bool) -> anyhow::Result<()> {
        cloud_files::set_placeholder_identity(path, rel, mark_in_sync)
    }
    fn ready_to_free(&self, path: &Path, rel: &str) -> anyhow::Result<()> {
        match cloud_files::convert_to_placeholder(path, rel, true) {
            cloud_files::ConvertOutcome::Succeeded => Ok(()),
            cloud_files::ConvertOutcome::AlreadyPlaceholder => cloud_files::mark_in_sync(path),
            cloud_files::ConvertOutcome::NotUnderSyncRoot => anyhow::bail!("the sync folder is not ready"),
            cloud_files::ConvertOutcome::Failed(e) => Err(e),
        }
    }
}

/// A filesystem that cannot find files by id, as on Linux and macOS.
#[cfg(test)]
pub(crate) struct NoLocate;

#[cfg(test)]
impl LocalFs for NoLocate {
    fn can_locate(&self) -> bool {
        false
    }
    fn locate(&self, _root_dir: &Path, _identity: &[u8]) -> Location {
        Location::Unverifiable
    }
    fn is_dehydrated(&self, _path: &Path) -> bool {
        false
    }
    fn placeholder_path(&self, _path: &Path) -> Option<String> {
        None
    }
    fn retarget_placeholder(&self, _path: &Path, _rel: &str, _mark: bool) -> anyhow::Result<()> {
        Ok(())
    }
    fn ready_to_free(&self, _path: &Path, _rel: &str) -> anyhow::Result<()> {
        Ok(())
    }
}

/// A stand-in for Windows on any host: files are found by searching `area` for
/// their inode, and "placeholder" state travels with the identity, as it does
/// with a real placeholder across a rename.
#[cfg(test)]
pub(crate) struct FakeFs {
    /// How often a file identity was read: what a walk costs.
    pub identity_reads: std::sync::atomic::AtomicUsize,
    pub area:       PathBuf,
    pub dehydrated: std::sync::Mutex<std::collections::HashSet<Vec<u8>>>,
    pub blobs:      std::sync::Mutex<std::collections::HashMap<Vec<u8>, String>>,
    /// Whether the last re-pointing of an entry marked it in sync.
    pub marked:     std::sync::Mutex<std::collections::HashMap<Vec<u8>, bool>>,
    /// Make re-pointing fail, as a refused Cloud Files call would.
    pub refuse:     std::sync::atomic::AtomicBool,
    /// Where the next search for an identity wrongly finds it, once.
    pub stale:      std::sync::Mutex<std::collections::HashMap<Vec<u8>, PathBuf>>,
}

#[cfg(test)]
impl FakeFs {
    pub fn new(area: &Path) -> Self {
        Self {
            area:       area.to_path_buf(),
            dehydrated: Default::default(),
            blobs:      Default::default(),
            marked:     Default::default(),
            refuse:     Default::default(),
            stale:      Default::default(),
            identity_reads: Default::default(),
        }
    }
    /// Make `path` a placeholder for `rel`, dehydrated or not.
    pub fn placeholder(&self, path: &Path, rel: &str, dehydrated: bool) {
        let id = crate::identity::read(path).unwrap();
        self.blobs.lock().unwrap().insert(id.clone(), rel.to_string());
        if dehydrated {
            self.dehydrated.lock().unwrap().insert(id);
        }
    }
}

#[cfg(test)]
impl LocalFs for FakeFs {
    fn can_locate(&self) -> bool {
        true
    }
    fn identity(&self, path: &Path) -> io::Result<Vec<u8>> {
        self.identity_reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        crate::identity::read(path)
    }
    fn locate(&self, _root_dir: &Path, identity: &[u8]) -> Location {
        if let Some(old) = self.stale.lock().unwrap().remove(identity) {
            return Location::At(old);
        }
        walkdir::WalkDir::new(&self.area)
            .into_iter()
            .filter_map(|e| e.ok())
            .find(|e| crate::identity::read(e.path()).is_ok_and(|id| id == identity))
            .map_or(Location::Gone, |e| Location::At(e.path().to_path_buf()))
    }
    fn is_dehydrated(&self, path: &Path) -> bool {
        crate::identity::read(path).is_ok_and(|id| self.dehydrated.lock().unwrap().contains(&id))
    }
    fn placeholder_path(&self, path: &Path) -> Option<String> {
        let id = crate::identity::read(path).ok()?;
        self.blobs.lock().unwrap().get(&id).cloned()
    }
    fn retarget_placeholder(&self, path: &Path, rel: &str, mark_in_sync: bool) -> anyhow::Result<()> {
        anyhow::ensure!(!self.refuse.load(std::sync::atomic::Ordering::Relaxed), "refused");
        let id = self.identity(path)?;
        self.marked.lock().unwrap().insert(id.clone(), mark_in_sync);
        if let Some(blob) = self.blobs.lock().unwrap().get_mut(&id) {
            *blob = rel.to_string();
        }
        Ok(())
    }
    fn ready_to_free(&self, path: &Path, rel: &str) -> anyhow::Result<()> {
        anyhow::ensure!(!self.refuse.load(std::sync::atomic::Ordering::Relaxed), "refused");
        let id = self.identity(path)?;
        self.marked.lock().unwrap().insert(id.clone(), true);
        self.blobs.lock().unwrap().entry(id).or_insert_with(|| rel.to_string());
        Ok(())
    }
}
