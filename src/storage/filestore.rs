//! The plain-text snapshot store. Each version is written **once** to an immutable file and never
//! reopened for writing. Writes are crash-safe: content goes to a temp file in the destination
//! directory, is fsynced, then atomically renamed into place, so the database (committed *after*
//! the rename) never references a snapshot that does not exist.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};

use crate::domain::ContentHash;

/// Process-local counter that makes temp filenames unique even within a single process.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Writes and reads immutable content snapshots rooted at `files/`.
#[derive(Debug)]
pub struct FileStore {
    root: PathBuf,
}

impl FileStore {
    /// Create a store rooted at `root` (the configured `files_dir`).
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// Resolve a `/`-separated relative path against the store root in an OS-portable way.
    ///
    /// This is a defense-in-depth traversal guard layered on top of the validated newtypes
    /// (`ProjectName`/`FileName`): it rejects empty, `.`, `..`, and absolute-looking components, so a
    /// resolved snapshot path can never escape the store root even if a caller bypasses the domain
    /// types.
    fn resolve(&self, rel: &str) -> Result<PathBuf> {
        let mut path = self.root.clone();
        for segment in rel.split('/') {
            if segment.is_empty() || segment == "." || segment == ".." {
                anyhow::bail!("snapshot path '{rel}' contains an unsafe component");
            }
            if segment.contains('\\') || segment.contains(':') {
                anyhow::bail!("snapshot path '{rel}' contains an unsafe component");
            }
            path.push(segment);
        }
        Ok(path)
    }

    /// Atomically write `bytes` to the snapshot at `rel` and return their blake3 hash.
    ///
    /// # Errors
    /// Returns an error if the parent directory cannot be created or any I/O step fails.
    pub fn write_snapshot(&self, rel: &str, bytes: &[u8]) -> Result<ContentHash> {
        let dest = self.resolve(rel)?;
        let dir = dest
            .parent()
            .context("snapshot path has no parent directory")?;
        std::fs::create_dir_all(dir)
            .with_context(|| format!("creating snapshot directory {}", dir.display()))?;

        let temp = temp_path(dir, &dest);
        {
            let mut file = std::fs::File::create(&temp)
                .with_context(|| format!("creating temp snapshot {}", temp.display()))?;
            file.write_all(bytes)
                .with_context(|| format!("writing temp snapshot {}", temp.display()))?;
            file.sync_all()
                .with_context(|| format!("fsyncing temp snapshot {}", temp.display()))?;
        }

        std::fs::rename(&temp, &dest).with_context(|| {
            format!(
                "renaming {} into place at {}",
                temp.display(),
                dest.display()
            )
        })?;
        fsync_dir(dir);

        Ok(ContentHash::of(bytes))
    }

    /// Read the bytes of the snapshot at `rel`.
    ///
    /// # Errors
    /// Returns an error if the snapshot is missing or unreadable.
    pub fn read_snapshot(&self, rel: &str) -> Result<Vec<u8>> {
        let path = self.resolve(rel)?;
        std::fs::read(&path).with_context(|| format!("reading snapshot {}", path.display()))
    }

    /// Remove the given snapshots (used only by `purge`). Missing files are ignored because a crash may
    /// have left an orphan, and purge is a best-effort cleanup. Empty parent directories are pruned.
    ///
    /// # Errors
    /// Returns an error only if a present file cannot be removed.
    pub fn remove_snapshots(&self, rels: &[String]) -> Result<()> {
        for rel in rels {
            let path = self.resolve(rel)?;
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(e).with_context(|| format!("removing snapshot {}", path.display()))
                }
            }
            if let Some(dir) = path.parent() {
                // Best-effort: only succeeds when the directory is empty.
                let _ = std::fs::remove_dir(dir);
            }
        }
        Ok(())
    }

    /// Retain the given snapshots instead of deleting them: rename each in place with a `DELETED_`
    /// prefix (used by `purge` when `VAULT_MCP_PURGE_DELETE_FILES` is off). The database record is
    /// gone, but the bytes stay on disk for manual recovery. Missing files are ignored, matching
    /// [`Self::remove_snapshots`].
    ///
    /// # Errors
    /// Returns an error only if a present file cannot be renamed.
    pub fn retain_snapshots(&self, rels: &[String]) -> Result<()> {
        for rel in rels {
            let path = self.resolve(rel)?;
            let dest = deleted_target(&path);
            match std::fs::rename(&path, &dest) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(e).with_context(|| {
                        format!("renaming snapshot {} to {}", path.display(), dest.display())
                    })
                }
            }
        }
        Ok(())
    }
}

/// The `DELETED_`-prefixed path a retained snapshot is renamed to. If a prior purge of the same
/// `(project, name)` already retained a file under that name, disambiguate with a counter so both
/// survive (and so the rename does not fail on platforms where it would clobber the target).
fn deleted_target(path: &Path) -> PathBuf {
    let name = path.file_name().map_or_else(
        || "snapshot".to_string(),
        |n| n.to_string_lossy().into_owned(),
    );

    let primary = path.with_file_name(format!("DELETED_{name}"));
    if !primary.exists() {
        return primary;
    }
    (1..)
        .map(|n| path.with_file_name(format!("DELETED_{n}_{name}")))
        .find(|candidate| !candidate.exists())
        .expect("an unused DELETED_ filename always exists")
}

/// Build a unique temp path in `dir` for the eventual `dest` file.
fn temp_path(dir: &Path, dest: &Path) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let base = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "snapshot".to_string());
    dir.join(format!(
        ".{base}.{}.{stamp}.{counter}.tmp",
        std::process::id()
    ))
}

/// Best-effort directory fsync so the rename is durable. A no-op where opening a directory as a file
/// is not supported (e.g. Windows), where rename durability is handled by the OS.
fn fsync_dir(dir: &Path) {
    #[cfg(unix)]
    {
        if let Ok(file) = std::fs::File::open(dir) {
            let _ = file.sync_all();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_hashes() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(dir.path().to_path_buf());

        let hash = store
            .write_snapshot("proj/note/v0001.txt", b"hello")
            .unwrap();
        assert_eq!(hash, ContentHash::of(b"hello"));
        assert_eq!(
            store.read_snapshot("proj/note/v0001.txt").unwrap(),
            b"hello"
        );
    }

    #[test]
    fn remove_is_idempotent_for_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(dir.path().to_path_buf());
        store
            .remove_snapshots(&["proj/note/missing.txt".to_string()])
            .unwrap();
    }

    #[test]
    fn rejects_traversal_components() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(dir.path().to_path_buf());
        for bad in ["../escape.txt", "proj/../../etc/passwd", "proj/./x.txt"] {
            assert!(
                store.write_snapshot(bad, b"x").is_err(),
                "'{bad}' should be rejected"
            );
        }
    }
}
