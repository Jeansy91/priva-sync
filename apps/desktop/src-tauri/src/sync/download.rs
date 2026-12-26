//! Staging a server download on its way to disk.
//!
//! Downloads never pass through memory whole: the body streams into a
//! temp file next to its destination while a BLAKE3 hasher runs over the same
//! bytes, so one pass produces both the file and its hash. Only the closing
//! `rename` makes the result visible under its real name — that rename is the
//! atomic step every caller relies on.

use anyhow::Result;
use std::path::{Path, PathBuf};

use crate::api::ApiSnapshot;

/// A server version fully written to a temp file next to its destination,
/// with the hash of what was written.
///
/// The temp file is owned by this value: dropping it without [`publish`]
/// removes the file, so an abandoned download never leaves a stray `.tmp`
/// behind for the next local walk to trip over.
///
/// [`publish`]: StagedDownload::publish
pub(crate) struct StagedDownload {
    tmp:      Option<PathBuf>,
    /// BLAKE3 of the staged bytes, computed during the write.
    pub hash: Vec<u8>,
    pub size: i64,
}

impl StagedDownload {
    /// Move the staged bytes onto `dest`. This rename is the atomic step: the
    /// destination holds either its old contents or the complete new ones,
    /// never a half-written file. A failed rename cleans the temp file up
    /// rather than leaving it for the next local walk to find.
    pub fn publish(mut self, dest: &Path) -> Result<()> {
        let tmp = self.take();
        if let Err(e) = std::fs::rename(&tmp, dest) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }
        Ok(())
    }

    /// Hand the temp file's path over and give up the cleanup guard.
    fn take(&mut self) -> PathBuf {
        self.tmp.take().expect("a StagedDownload can only be taken once")
    }

    /// A winner already on disk, without a server in the loop. Test-only —
    /// production values come from [`stage_download`].
    #[cfg(test)]
    pub(super) fn staged_for_test(dest: &Path, data: &[u8]) -> Self {
        let tmp = staging_path(dest);
        std::fs::write(&tmp, data).expect("write staged test file");
        Self {
            tmp:  Some(tmp),
            hash: blake3::hash(data).as_bytes().to_vec(),
            size: data.len() as i64,
        }
    }
}

impl Drop for StagedDownload {
    fn drop(&mut self) {
        if let Some(tmp) = &self.tmp {
            let _ = std::fs::remove_file(tmp);
        }
    }
}

/// A staging path next to `dest`. Two properties matter and pull in opposite
/// directions: the name has to end in `.tmp`, because that is what the local
/// walk and the file watcher skip on, and it has to be unique, because
/// `dest.with_extension("tmp")` collides for `notes.txt` and `notes.md` in the
/// same directory — harmless while the file existed for a moment, a real race
/// once a multi-GB download holds it open for minutes.
pub(super) fn staging_path(dest: &Path) -> PathBuf {
    let name = dest.file_name().unwrap_or_default().to_string_lossy();
    dest.with_file_name(format!("{name}.{}.tmp", uuid::Uuid::new_v4()))
}

/// Whether `name` is one [`staging_path`] makes: a download of this client.
pub(super) fn is_staging_name(name: &str) -> bool {
    name.strip_suffix(".tmp")
        .and_then(|stem| stem.rsplit_once('.'))
        .is_some_and(|(_, id)| id.len() == 36 && uuid::Uuid::try_parse(id).is_ok())
}

/// What the server's feed promised about a file, checked against the bytes
/// that actually arrive. The body is untrusted: a server (or anything in the
/// path) may send more, less or other bytes than it announced.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ExpectedContent<'a> {
    /// Announced size. More bytes than this abort the download as soon as the
    /// limit is crossed; a different total is rejected at the end.
    pub size:       Option<u64>,
    /// Announced BLAKE3, lowercase/uppercase hex (the server's `content_hash`
    /// is the hex of the 32-byte BLAKE3 digest, same as `hash_file` computes
    /// locally). Anything that does not decode to 32 bytes is not comparable
    /// and ignored.
    pub blake3_hex: Option<&'a str>,
}

impl<'a> ExpectedContent<'a> {
    pub fn from_entry(entry: &'a crate::api::ServerFileEntry) -> Self {
        Self {
            size:       u64::try_from(entry.size).ok(),
            blake3_hex: entry.content_hash.as_deref(),
        }
    }

    /// Only a hash is known (e.g. the `server_hash` of a 409 response).
    pub fn hash_only(blake3_hex: &'a str) -> Self {
        Self { size: None, blake3_hex: Some(blake3_hex) }
    }

    /// The announced digest, if present and a well-formed BLAKE3 (32 bytes).
    fn digest(&self) -> Option<Vec<u8>> {
        self.blake3_hex
            .and_then(|h| hex::decode(h).ok())
            .filter(|d| d.len() == 32)
    }
}

/// Download `server_path` into a temp file next to `dest`, hashing as it goes.
/// The destination is not touched — the caller renames the staged file onto it
/// when it is ready to.
///
/// The result is only handed out when it matches `expected`: too many bytes
/// abort the transfer, a wrong total or a BLAKE3 that differs from the feed's
/// `content_hash` is an error. The staged temp file is then removed by the
/// guard, so nothing unverified is ever published.
pub(crate) async fn stage_download(
    api:         &ApiSnapshot,
    root_id:     &str,
    server_path: &str,
    is_mount:    bool,
    dest:        &Path,
    expected:    ExpectedContent<'_>,
) -> Result<StagedDownload> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let stream = api.download_stream(root_id, server_path, is_mount, None).await?;

    let tmp = staging_path(dest);
    // Guard from here on: every early return below must not leave the temp
    // file behind, so it is owned by a StagedDownload before the first write.
    let mut staged = StagedDownload {
        tmp:  Some(tmp.clone()),
        hash: Vec::new(),
        size: 0,
    };

    // `sink` is declared after `staged` and so drops first: on Windows the
    // guard's `remove_file` would fail while the handle is still open.
    let mut sink = HashingWriter::create(&tmp, expected.size).await?;
    let written  = stream.drain_to(&mut sink).await?;
    let hash     = sink.finish().await?;

    if let Some(size) = expected.size {
        anyhow::ensure!(
            written == size,
            "download of '{server_path}' has {written} bytes, the server announced {size}"
        );
    }
    if let Some(digest) = expected.digest() {
        anyhow::ensure!(
            hash == digest,
            "download of '{server_path}' does not match the server's content hash"
        );
    }

    staged.hash = hash;
    staged.size = written as i64;
    Ok(staged)
}

/// A file being written and hashed at the same time. Keeping the hasher on the
/// write path is what collapses the old write-then-read-back-and-hash into one
/// pass over the bytes.
struct HashingWriter {
    file:    tokio::fs::File,
    hasher:  blake3::Hasher,
    /// Refuse to accept more than this many bytes in total.
    limit:   Option<u64>,
    written: u64,
}

impl HashingWriter {
    async fn create(path: &Path, limit: Option<u64>) -> Result<Self> {
        Ok(Self {
            file:    tokio::fs::File::create(path).await?,
            hasher:  blake3::Hasher::new(),
            limit,
            written: 0,
        })
    }

    /// Flush the file and return the BLAKE3 of everything written through it.
    async fn finish(mut self) -> Result<Vec<u8>> {
        use tokio::io::AsyncWriteExt as _;
        self.file.flush().await?;
        Ok(self.hasher.finalize().as_bytes().to_vec())
    }
}

impl tokio::io::AsyncWrite for HashingWriter {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx:       &mut std::task::Context<'_>,
        buf:      &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let this = &mut *self;
        if let Some(limit) = this.limit {
            if this.written.saturating_add(buf.len() as u64) > limit {
                return std::task::Poll::Ready(Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("download exceeds the announced size of {limit} bytes"),
                )));
            }
        }
        let written = std::task::ready!(std::pin::Pin::new(&mut this.file).poll_write(cx, buf))?;
        this.written += written as u64;
        // Hash exactly what the file accepted — a short write must not put the
        // hasher ahead of the file's contents.
        this.hasher.update(&buf[..written]);
        std::task::Poll::Ready(Ok(written))
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx:       &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.file).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx:       &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.file).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn snap_for(url: String) -> ApiSnapshot {
        let mut client = crate::api::ApiClient::new(url, Arc::new(crate::api::TransferStats::default()));
        client.set_token("test-token");
        client.snapshot().expect("snapshot")
    }

    // The single pass: the bytes land in a sibling temp file and the hash
    // comes out of the same pass, so nothing has to re-read the file to learn
    // what it holds.
    #[tokio::test]
    async fn stage_download_writes_a_sibling_temp_file_and_hashes_it_in_one_pass() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", mockito::Matcher::Any)
            .with_status(200)
            .with_body(b"server-payload".as_slice())
            .create_async()
            .await;

        let dir  = tempfile::tempdir().unwrap();
        let dest = dir.path().join("notes.txt");

        let staged = stage_download(&snap_for(server.url()), "r1", "/notes.txt", false, &dest, ExpectedContent::default())
            .await
            .expect("stage");

        assert_eq!(staged.size, "server-payload".len() as i64);
        assert_eq!(staged.hash, blake3::hash(b"server-payload").as_bytes().to_vec());

        assert!(!dest.exists(), "the destination stays untouched until it is published");
        let staged_now: Vec<_> = std::fs::read_dir(dir.path()).unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .collect();
        assert_eq!(staged_now.len(), 1, "exactly one temp file, next to the destination");
        assert_eq!(staged_now[0].extension().and_then(|e| e.to_str()), Some("tmp"));

        staged.publish(&dest).expect("publish");
        assert_eq!(std::fs::read(&dest).unwrap(), b"server-payload");
    }

    fn leftovers(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir).unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect()
    }

    // A server that sends more than it announced must be cut off, not
    // buffered to disk without limit; nothing is left behind.
    #[tokio::test]
    async fn stage_download_aborts_when_more_bytes_arrive_than_announced() {
        let mut server = mockito::Server::new_async().await;
        let _m = server.mock("GET", mockito::Matcher::Any)
            .with_status(200).with_body(b"0123456789".as_slice()).create_async().await;
        let dir  = tempfile::tempdir().unwrap();
        let dest = dir.path().join("big.bin");

        let expected = ExpectedContent { size: Some(4), blake3_hex: None };
        let err = stage_download(&snap_for(server.url()), "r1", "/big.bin", false, &dest, expected)
            .await.err().expect("must abort");

        assert!(format!("{err:#}").contains("exceeds"), "unexpected error: {err:#}");
        assert!(!dest.exists());
        assert!(leftovers(dir.path()).is_empty(), "temp file must be removed");
    }

    #[tokio::test]
    async fn stage_download_rejects_a_short_body() {
        let mut server = mockito::Server::new_async().await;
        let _m = server.mock("GET", mockito::Matcher::Any)
            .with_status(200).with_body(b"abc".as_slice()).create_async().await;
        let dir  = tempfile::tempdir().unwrap();
        let dest = dir.path().join("f.bin");

        let expected = ExpectedContent { size: Some(10), blake3_hex: None };
        assert!(stage_download(&snap_for(server.url()), "r1", "/f.bin", false, &dest, expected).await.is_err());
        assert!(leftovers(dir.path()).is_empty());
    }

    // Bytes whose BLAKE3 differs from the feed's content_hash are never
    // published: the staged file is dropped and the destination untouched.
    #[tokio::test]
    async fn stage_download_rejects_content_that_does_not_match_the_feed_hash() {
        let mut server = mockito::Server::new_async().await;
        let _m = server.mock("GET", mockito::Matcher::Any)
            .with_status(200).with_body(b"tampered".as_slice()).create_async().await;
        let dir  = tempfile::tempdir().unwrap();
        let dest = dir.path().join("f.txt");
        std::fs::write(&dest, b"original").unwrap();

        let announced = hex::encode(blake3::hash(b"genuine").as_bytes());
        let expected = ExpectedContent { size: Some(8), blake3_hex: Some(&announced) };
        let err = stage_download(&snap_for(server.url()), "r1", "/f.txt", false, &dest, expected)
            .await.err().expect("must reject");

        assert!(format!("{err:#}").contains("content hash"), "unexpected error: {err:#}");
        assert_eq!(std::fs::read(&dest).unwrap(), b"original", "destination must stay untouched");
        assert_eq!(leftovers(dir.path()), vec!["f.txt".to_string()], "no staged leftovers");
    }

    #[tokio::test]
    async fn stage_download_accepts_content_matching_size_and_hash() {
        let mut server = mockito::Server::new_async().await;
        let _m = server.mock("GET", mockito::Matcher::Any)
            .with_status(200).with_body(b"genuine".as_slice()).create_async().await;
        let dir  = tempfile::tempdir().unwrap();
        let dest = dir.path().join("f.txt");

        let announced = hex::encode(blake3::hash(b"genuine").as_bytes()).to_uppercase();
        let expected = ExpectedContent { size: Some(7), blake3_hex: Some(&announced) };
        let staged = stage_download(&snap_for(server.url()), "r1", "/f.txt", false, &dest, expected)
            .await.expect("matching content");
        staged.publish(&dest).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"genuine");
    }

    // A hash that is not a 32-byte digest is another algorithm/format: not
    // comparable, so it must not reject an otherwise fine download.
    #[tokio::test]
    async fn stage_download_ignores_a_content_hash_of_another_format() {
        let mut server = mockito::Server::new_async().await;
        let _m = server.mock("GET", mockito::Matcher::Any)
            .with_status(200).with_body(b"x".as_slice()).create_async().await;
        let dir  = tempfile::tempdir().unwrap();
        let dest = dir.path().join("f.txt");

        let expected = ExpectedContent { size: None, blake3_hex: Some("abcd") };
        assert!(stage_download(&snap_for(server.url()), "r1", "/f.txt", false, &dest, expected).await.is_ok());
    }

    // An abandoned download must not leave a `.tmp` behind — the local walk
    // skips those, so a stray one would sit in the sync root forever.
    #[tokio::test]
    async fn an_abandoned_download_takes_its_temp_file_with_it() {
        let mut server = mockito::Server::new_async().await;
        let _m = server
            .mock("GET", mockito::Matcher::Any)
            .with_status(200)
            .with_body(b"abandoned".as_slice())
            .create_async()
            .await;

        let dir  = tempfile::tempdir().unwrap();
        let dest = dir.path().join("notes.txt");

        let staged = stage_download(&snap_for(server.url()), "r1", "/notes.txt", false, &dest, ExpectedContent::default())
            .await
            .expect("stage");
        drop(staged);

        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(leftovers.is_empty(), "temp files left behind: {leftovers:?}");
    }

    // Two downloads into one directory must not fight over the same temp file.
    // `dest.with_extension("tmp")` used to give `notes.txt` and `notes.md` the
    // same one; the `.tmp` extension itself has to stay, because that is what
    // the walk and the watcher skip on.
    #[test]
    fn staging_paths_are_unique_but_still_end_in_tmp() {
        let a = staging_path(Path::new("/root/notes.txt"));
        let b = staging_path(Path::new("/root/notes.md"));
        let c = staging_path(Path::new("/root/notes.txt"));

        for p in [&a, &b, &c] {
            assert_eq!(p.extension().and_then(|e| e.to_str()), Some("tmp"), "{p:?}");
            assert_eq!(p.parent(), Some(Path::new("/root")), "{p:?}");
        }
        assert_ne!(a, b, "different destinations must not collide");
        assert_ne!(a, c, "two downloads of the same file must not collide");
    }
}
