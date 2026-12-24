//! Fixtures shared by the unit tests.

use std::path::Path;

use crate::db::{SyncRootEntry, ROOT_KIND_OWNED};

/// A scratch directory, removed on drop.
///
/// The explicit prefix replaces tempfile's default `.tmp`: a hidden directory
/// name could be picked up by path filtering in the code under test.
pub(crate) fn temp_dir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("priva-sync-test-")
        .tempdir()
        .unwrap()
}

/// An owned, writable, on-demand, running sync root. Tests override what they
/// care about with struct update syntax.
pub(crate) fn sync_root(id: &str, local_path: impl AsRef<Path>) -> SyncRootEntry {
    SyncRootEntry {
        id:             id.to_string(),
        name:           "test".to_string(),
        local_path:     local_path.as_ref().to_string_lossy().into_owned(),
        server_root_id: "srv-1".to_string(),
        download_mode:  "on_demand".to_string(),
        read_only:      false,
        paused:         false,
        kind:           ROOT_KIND_OWNED.to_string(),
    }
}
