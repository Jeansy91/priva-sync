//! The filesystem facts move detection rests on (ADR-0101), behind one trait so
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
    /// Whether the file is a placeholder marked in sync, told without opening
    /// it. `false` when that cannot be told.
    fn is_in_sync(&self, path: &Path) -> bool;
    /// Whether the file is a placeholder that has lost its in-sync mark, as
    /// Windows takes it away on a write or a rename. `false` when that cannot
    /// be told.
    fn lost_in_sync(&self, path: &Path) -> bool;
    /// What tells a later look whether the file has been written to, asked
    /// without keeping anyone out.
    fn stamp(&self, path: &Path) -> io::Result<Stamp> {
        let meta = path.metadata()?;
        Ok(Stamp { identity: self.identity(path)?, size: meta.len() as i64, changed: changed(path, &meta)? })
    }
    /// The hash of the file at `path`, read with full sharing: a large file
    /// takes long, and nobody is to wait for that.
    fn hash(&self, path: &Path) -> anyhow::Result<Vec<u8>> {
        super::hash_file(path)
    }
    /// The server path stored in a placeholder's identity blob.
    fn placeholder_path(&self, path: &Path) -> Option<String>;
    /// Point a placeholder's identity blob at `rel`; no-op for anything else.
    fn retarget_placeholder(&self, path: &Path, rel: &str, mark_in_sync: bool) -> anyhow::Result<()>;
    /// The file at `path`, kept from everyone else: what it is and what is done
    /// to it concern the same file, whatever the user does. The gate holds back
    /// this client only. Fails while another program has the file open.
    fn hold<'a>(&'a self, path: &Path) -> anyhow::Result<Box<dyn Held + 'a>>;
}

/// A file as it was at one look. `changed` moves with every write, also one
/// that keeps size and modification time: `ChangeTime` on Windows, `ctime` else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stamp {
    pub identity: Vec<u8>,
    pub size:     i64,
    pub changed:  i64,
}

#[cfg(windows)]
fn changed(path: &Path, _meta: &std::fs::Metadata) -> io::Result<i64> {
    cloud_files::change_time(path)
}

#[cfg(not(windows))]
fn changed(_path: &Path, meta: &std::fs::Metadata) -> io::Result<i64> {
    use std::os::unix::fs::MetadataExt;
    Ok(meta.ctime().saturating_mul(1_000_000_000).saturating_add(meta.ctime_nsec()))
}

/// A file [`LocalFs::hold`] keeps to itself.
pub(crate) trait Held {
    fn identity(&self) -> &[u8];
    fn size(&self) -> i64;
    /// Seconds since 1970.
    fn mtime(&self) -> i64;
    /// Whether it is marked in sync: then nothing has been written to it since.
    fn in_sync(&self) -> bool;
    /// [`LocalFs::stamp`] of the held file.
    fn stamp(&self) -> io::Result<Stamp>;
    /// Make it a placeholder for `rel` marked in sync, which lets Windows drop
    /// its bytes: only for a file the server has as it is.
    fn mark_in_sync(&mut self, rel: &str) -> anyhow::Result<()>;
    /// [`Held::mark_in_sync`], then drop the bytes.
    fn free(&mut self, rel: &str) -> anyhow::Result<()>;
}

fn seconds(meta: &std::fs::Metadata) -> i64 {
    meta.modified().ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

/// [`Held`] on the real file system.
struct SystemHeld {
    identity: Vec<u8>,
    size:     i64,
    mtime:    i64,
    #[cfg(windows)]
    file:     cloud_files::Exclusive,
    #[cfg(not(windows))]
    path:     PathBuf,
}

impl Held for SystemHeld {
    fn identity(&self) -> &[u8] {
        &self.identity
    }
    fn size(&self) -> i64 {
        self.size
    }
    fn mtime(&self) -> i64 {
        self.mtime
    }
    fn in_sync(&self) -> bool {
        #[cfg(windows)]
        return self.file.in_sync();
        #[cfg(not(windows))]
        false
    }
    fn stamp(&self) -> io::Result<Stamp> {
        #[cfg(windows)]
        let changed = self.file.change_time()?;
        #[cfg(not(windows))]
        let changed = changed(&self.path, &self.path.metadata()?)?;
        Ok(Stamp { identity: self.identity.clone(), size: self.size, changed })
    }
    fn mark_in_sync(&mut self, rel: &str) -> anyhow::Result<()> {
        #[cfg(windows)]
        return self.file.mark_in_sync(rel);
        #[cfg(not(windows))]
        {
            let _ = rel;
            Ok(())
        }
    }
    fn free(&mut self, rel: &str) -> anyhow::Result<()> {
        #[cfg(windows)]
        return self.file.free(rel);
        #[cfg(not(windows))]
        {
            let _ = rel;
            Ok(())
        }
    }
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
    fn is_in_sync(&self, path: &Path) -> bool {
        cloud_files::is_in_sync(path)
    }
    fn lost_in_sync(&self, path: &Path) -> bool {
        cloud_files::lost_in_sync(path)
    }
    fn placeholder_path(&self, path: &Path) -> Option<String> {
        cloud_files::placeholder_identity(path)
    }
    fn retarget_placeholder(&self, path: &Path, rel: &str, mark_in_sync: bool) -> anyhow::Result<()> {
        cloud_files::set_placeholder_identity(path, rel, mark_in_sync)
    }
    fn hold<'a>(&'a self, path: &Path) -> anyhow::Result<Box<dyn Held + 'a>> {
        #[cfg(windows)]
        {
            let file = cloud_files::Exclusive::open(path)?;
            let meta = file.metadata()?;
            Ok(Box::new(SystemHeld {
                identity: file.identity()?,
                size:     meta.len() as i64,
                mtime:    seconds(&meta),
                file,
            }))
        }
        #[cfg(not(windows))]
        {
            let meta = path.metadata()?;
            Ok(Box::new(SystemHeld {
                identity: crate::identity::read(path)?,
                size:     meta.len() as i64,
                mtime:    seconds(&meta),
                path:     path.to_path_buf(),
            }))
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
    fn is_in_sync(&self, _path: &Path) -> bool {
        false
    }
    fn lost_in_sync(&self, _path: &Path) -> bool {
        false
    }
    fn placeholder_path(&self, _path: &Path) -> Option<String> {
        None
    }
    fn retarget_placeholder(&self, _path: &Path, _rel: &str, _mark: bool) -> anyhow::Result<()> {
        Ok(())
    }
    fn hold<'a>(&'a self, path: &Path) -> anyhow::Result<Box<dyn Held + 'a>> {
        SystemFs.hold(path)
    }
}

/// Path and content of a file as it was marked in sync.
#[cfg(test)]
type AsMarked = (PathBuf, Vec<u8>);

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
    /// Where each file was, and with what content, when it was marked: a write
    /// or a rename takes the mark away.
    as_marked:      std::sync::Mutex<std::collections::HashMap<Vec<u8>, AsMarked>>,
    /// Make re-pointing fail, as a refused Cloud Files call would.
    pub refuse:     std::sync::atomic::AtomicBool,
    /// Where the next search for an identity wrongly finds it, once.
    pub stale:      std::sync::Mutex<std::collections::HashMap<Vec<u8>, PathBuf>>,
    /// What the user does while the client is in the middle of something.
    pub race:       std::sync::Mutex<Option<Race>>,
    /// How often a file was taken exclusively.
    pub holds:      std::sync::atomic::AtomicUsize,
    /// Files held exclusively right now.
    holding:        std::sync::atomic::AtomicUsize,
    /// The files "free up space" dropped the bytes of.
    pub freed:      std::sync::Mutex<Vec<Vec<u8>>>,
    /// What another program does right after a file has been hashed, once.
    pub after_hash: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

/// The content stands for `ChangeTime`: the host's clock may not tick between
/// two writes of a test.
#[cfg(test)]
fn fake_stamp(path: &Path) -> io::Result<Stamp> {
    let content = std::fs::read(path)?;
    let mut changed = [0; 8];
    changed.copy_from_slice(&blake3::hash(&content).as_bytes()[..8]);
    Ok(Stamp {
        identity: crate::identity::read(path)?,
        size:     content.len() as i64,
        changed:  i64::from_le_bytes(changed),
    })
}

#[cfg(test)]
struct FakeHeld<'a> {
    fs:       &'a FakeFs,
    identity: Vec<u8>,
    size:     i64,
    mtime:    i64,
    path:     PathBuf,
}

#[cfg(test)]
impl Held for FakeHeld<'_> {
    fn identity(&self) -> &[u8] {
        &self.identity
    }
    fn size(&self) -> i64 {
        self.size
    }
    fn mtime(&self) -> i64 {
        self.mtime
    }
    fn in_sync(&self) -> bool {
        self.fs.is_in_sync(&self.path)
    }
    fn stamp(&self) -> io::Result<Stamp> {
        fake_stamp(&self.path)
    }
    fn mark_in_sync(&mut self, rel: &str) -> anyhow::Result<()> {
        anyhow::ensure!(!self.fs.refuse.load(std::sync::atomic::Ordering::Relaxed), "refused");
        self.fs.note_marked(&self.identity, &self.path);
        self.fs.blobs.lock().unwrap().entry(self.identity.clone()).or_insert_with(|| rel.to_string());
        Ok(())
    }
    fn free(&mut self, rel: &str) -> anyhow::Result<()> {
        self.mark_in_sync(rel)?;
        if self.fs.dehydrated.lock().unwrap().insert(self.identity.clone()) {
            self.fs.freed.lock().unwrap().push(self.identity.clone());
        }
        Ok(())
    }
}

#[cfg(test)]
impl Drop for FakeHeld<'_> {
    fn drop(&mut self) {
        self.fs.holding.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// After `reads` more identity reads the file at `from` replaces the one at
/// `to`, which is put away as `bin`.
#[cfg(test)]
pub(crate) struct Race {
    pub reads: usize,
    pub from:  PathBuf,
    pub to:    PathBuf,
    pub bin:   PathBuf,
    pub done:  bool,
}

#[cfg(test)]
impl FakeFs {
    pub fn new(area: &Path) -> Self {
        Self {
            area:       area.to_path_buf(),
            dehydrated: Default::default(),
            blobs:      Default::default(),
            marked:     Default::default(),
            as_marked:  Default::default(),
            refuse:     Default::default(),
            stale:      Default::default(),
            race:       Default::default(),
            holding:    Default::default(),
            freed:      Default::default(),
            after_hash: Default::default(),
            holds:      Default::default(),
            identity_reads: Default::default(),
        }
    }
    pub fn note_marked(&self, identity: &[u8], path: &Path) {
        self.marked.lock().unwrap().insert(identity.to_vec(), true);
        let content = std::fs::read(path).unwrap_or_default();
        self.as_marked.lock().unwrap().insert(identity.to_vec(), (path.to_path_buf(), content));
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
    fn stamp(&self, path: &Path) -> io::Result<Stamp> {
        fake_stamp(path)
    }
    fn hash(&self, path: &Path) -> anyhow::Result<Vec<u8>> {
        assert_eq!(self.holding.load(std::sync::atomic::Ordering::SeqCst), 0, "hashed while held");
        let hash = super::hash_file(path);
        let after = self.after_hash.lock().unwrap().take();
        if let Some(after) = after {
            after();
        }
        hash
    }
    fn identity(&self, path: &Path) -> io::Result<Vec<u8>> {
        self.identity_reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let answer = crate::identity::read(path);
        // Strikes after the answer: what was just read is outdated at once.
        if let Some(race) = self.race.lock().unwrap().as_mut().filter(|r| !r.done) {
            race.reads -= 1;
            let held = self.holding.load(std::sync::atomic::Ordering::SeqCst) > 0;
            if race.reads == 0 && !held && race.from.is_file() && race.to.is_file() {
                std::fs::rename(&race.to, &race.bin)?;
                std::fs::rename(&race.from, &race.to)?;
                race.done = true;
            }
            race.reads = race.reads.max(1);
        }
        answer
    }
    fn locate(&self, _root_dir: &Path, identity: &[u8]) -> Location {
        if let Some(old) = self.stale.lock().unwrap().remove(identity) {
            return Location::At(old);
        }
        walkdir::WalkDir::new(&self.area)
            .into_iter()
            .filter_map(|e| e.ok())
            // A link is not the entry it points to, as with a real id lookup.
            .find(|e| !e.path_is_symlink() && crate::identity::read(e.path()).is_ok_and(|id| id == identity))
            .map_or(Location::Gone, |e| Location::At(e.path().to_path_buf()))
    }
    fn is_dehydrated(&self, path: &Path) -> bool {
        crate::identity::read(path).is_ok_and(|id| self.dehydrated.lock().unwrap().contains(&id))
    }
    fn is_in_sync(&self, path: &Path) -> bool {
        crate::identity::read(path).is_ok_and(|id| {
            self.marked.lock().unwrap().get(&id) == Some(&true)
                && self.as_marked.lock().unwrap().get(&id).is_none_or(|(at, content)| {
                    at == path && std::fs::read(path).is_ok_and(|now| now == *content)
                })
        })
    }
    fn lost_in_sync(&self, path: &Path) -> bool {
        crate::identity::read(path).is_ok_and(|id| self.blobs.lock().unwrap().contains_key(&id))
            && !self.is_in_sync(path)
    }
    fn placeholder_path(&self, path: &Path) -> Option<String> {
        let id = crate::identity::read(path).ok()?;
        self.blobs.lock().unwrap().get(&id).cloned()
    }
    fn retarget_placeholder(&self, path: &Path, rel: &str, mark_in_sync: bool) -> anyhow::Result<()> {
        anyhow::ensure!(!self.refuse.load(std::sync::atomic::Ordering::Relaxed), "refused");
        let id = self.identity(path)?;
        // As Windows: re-pointing without the flag leaves the mark as it is.
        if mark_in_sync {
            self.note_marked(&id, path);
        } else {
            self.marked.lock().unwrap().entry(id.clone()).or_insert(false);
        }
        if let Some(blob) = self.blobs.lock().unwrap().get_mut(&id) {
            *blob = rel.to_string();
        }
        Ok(())
    }
    fn hold<'a>(&'a self, path: &Path) -> anyhow::Result<Box<dyn Held + 'a>> {
        let meta = path.metadata()?;
        let identity = crate::identity::read(path)?;
        // As on Windows: nothing replaces the file while it is held.
        self.holding.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.holds.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let path = path.to_path_buf();
        Ok(Box::new(FakeHeld { fs: self, identity, size: meta.len() as i64, mtime: seconds(&meta), path }))
    }
}
