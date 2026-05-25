//! Persistence layer: the SQLite repository (mapping/metadata/versions/FTS) and the plain-text file
//! store (immutable snapshots).

pub mod filestore;
pub mod migrate;
pub mod pool;
pub mod repo;

use std::sync::Arc;

use anyhow::{Context, Result};

use crate::config::VaultConfig;
use crate::domain::{ContentHash, Format};
pub use filestore::FileStore;
pub use repo::{Repository, SqliteRepository};

/// The kind of write that produced a version. Persisted in `versions.op`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Save,
    Append,
    EditSection,
    EditKey,
    Restore,
}

impl Op {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Save => "save",
            Self::Append => "append",
            Self::EditSection => "edit_section",
            Self::EditKey => "edit_key",
            Self::Restore => "restore",
        }
    }

    #[must_use]
    pub fn from_db(s: &str) -> Op {
        match s {
            "append" => Self::Append,
            "edit_section" => Self::EditSection,
            "edit_key" => Self::EditKey,
            "restore" => Self::Restore,
            _ => Self::Save,
        }
    }
}

/// The lifecycle state of a file. Persisted in `files.state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Active,
    Archived,
}

impl State {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Archived => "archived",
        }
    }

    #[must_use]
    pub fn from_db(s: &str) -> State {
        match s {
            "archived" => Self::Archived,
            _ => Self::Active,
        }
    }
}

/// Everything needed to create a brand-new file at version 1.
#[derive(Debug, Clone)]
pub struct NewFile {
    /// Project reference
    pub project: String,

    /// Name of the file
    pub name: String,

    /// File format
    pub format: Format,

    /// File summary
    pub summary: String,

    /// File tags, used for filtering and categorization
    pub tags: Vec<String>,

    /// Blake3 content hash, for integrity checks and the snapshot filename.
    pub content_hash: ContentHash,

    /// Per-version path of the file relative to the file store root (files/), used for storage and retrieval
    pub rel_path: String,

    /// Size of the file in bytes
    pub byte_size: usize,

    /// Timestamp of when the file was created, in Unix epoch seconds
    pub created_at: i64,
}

/// An OCC (optimistic concurrency control) write of the next version of an existing file.
/// The snapshot at `rel_path` has already been written to disk; the repository performs the version
/// check and commit atomically.
#[derive(Debug, Clone)]
pub struct VersionedWrite {
    /// Project reference
    pub project: String,

    /// Name of the file
    pub name: String,

    /// The version the caller derived this write from.
    pub base_version: u32,

    /// The version this write will create (`base_version + 1`).
    pub new_version: u32,

    /// File format
    pub format: Format,

    /// `Some` replaces the file summary; `None` keeps the existing one (append/edit).
    pub summary: Option<String>,

    /// `Some` replaces the tag set; `None` keeps the existing tags.
    pub tags: Option<Vec<String>>,

    /// Blake3 content hash, for integrity checks and the snapshot filename.
    pub content_hash: ContentHash,

    /// Per-version path of the file relative to the file store root (files/), used for storage and retrieval
    pub rel_path: String,

    /// Size of this version of the file in bytes
    pub byte_size: usize,

    /// The kind of write that produced this version (save/append/edit/restore).
    pub op: Op,

    /// Timestamp of when the file was updated, in Unix epoch seconds
    pub updated_at: i64,
}

/// The outcome of a successful commit.
#[derive(Debug, Clone)]
pub struct Committed {
    pub version: u32,
    pub content_hash: ContentHash,
}

/// A fully resolved view of one version of a file (metadata only — the caller reads the bytes from
/// the [`FileStore`] using `rel_path`).
#[derive(Debug, Clone)]
pub struct FileRecord {
    /// Project reference
    pub project: String,

    /// Name of the file
    pub name: String,

    /// File format
    pub format: Format,

    /// File summary
    pub summary: String,

    /// File tags, used for filtering and categorization
    pub tags: Vec<String>,

    /// The version this record describes.
    pub version: u32,

    /// Blake3 content hash, for integrity checks and the snapshot filename.
    pub content_hash: ContentHash,

    /// Per-version path of the file relative to the file store root (files/), used for storage and retrieval
    pub rel_path: String,

    /// Size of the file in bytes
    pub byte_size: usize,

    /// Current state of the file
    pub state: State,

    /// The file's current version (for the conflict token), which may differ from `version` when a
    /// historical version was requested.
    pub current_version: u32,
}

/// A cheap listing row for `vault_list`.
#[derive(Debug, Clone)]
pub struct FileSummary {
    /// Project reference
    pub project: String,

    /// Name of the file
    pub name: String,

    /// File summary
    pub summary: String,

    /// File tags, used for filtering and categorization
    pub tags: Vec<String>,

    /// The file's current version (for the conflict token), which may differ from `version` when a
    /// historical version was requested.
    pub current_version: u32,

    /// Timestamp of when the file was updated, in Unix epoch seconds
    pub updated_at: i64,
}

/// One row of version history for `vault_history`.
#[derive(Debug, Clone)]
pub struct VersionRow {
    /// The version this record describes.
    pub version: u32,

    /// The kind of write that produced this version (save/append/edit/restore).
    pub op: Op,

    /// File summary
    pub summary: String,

    /// Size of the file in bytes
    pub byte_size: usize,

    /// Blake3 content hash, for integrity checks and the snapshot filename.
    pub content_hash: ContentHash,

    /// Timestamp of when the file was created, in Unix epoch seconds
    pub created_at: i64,
}

/// Filter for [`Repository::list`]. An empty `tags` and `None` query match everything active.
#[derive(Debug, Clone, Default)]
pub struct ListFilter {
    /// Project reference that the files must belong to
    pub project: Option<String>,

    /// Files must carry *all* of these tags to match.
    pub tags: Vec<String>,

    /// FTS query over name/summary/tags. When `None`, all active files (subject to the other
    /// filters) are returned.
    pub query: Option<String>,
}

/// Bundles the repository and file store, opened against one [`VaultConfig`].
#[derive(Clone)]
pub struct Storage {
    /// The SQLite repository: mapping, metadata, versions, and FTS.
    pub repo: Arc<dyn Repository>,

    /// The plain-text snapshot store holding immutable per-version files (`files/`).
    pub files: Arc<FileStore>,
}

impl Storage {
    /// Open (and migrate) the store described by `cfg`.
    ///
    /// # Errors
    /// Returns an error if the directories cannot be created, the pool cannot be built, or
    /// migrations fail.
    pub fn open(cfg: &VaultConfig) -> Result<Self> {
        cfg.ensure_dirs()
            .context("preparing the store directories")?;

        let pool = pool::build_pool(cfg).context("opening the SQLite connection pool")?;

        migrate::run(&pool).context("applying database migrations")?;

        let repo = Arc::new(SqliteRepository::new(pool));

        let files = Arc::new(FileStore::new(cfg.files_dir.clone()));

        Ok(Self { repo, files })
    }
}
