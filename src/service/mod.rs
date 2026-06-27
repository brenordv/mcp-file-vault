//! The domain core. `VaultService` implements every v1 operation on top of the storage layer with
//! optimistic concurrency and project resolution.
//! The operations are split across submodules for readability; they all funnel mutations through
//! [`VaultService::commit_write`], the single OCC write path.

mod append;
mod edit;
mod lifecycle;
mod meta;
mod project;
mod query;
mod save;

use std::sync::Arc;

use anyhow::{Context, Result};

use crate::config::VaultConfig;
use crate::domain::{line_diff, ContentHash, FileName, Format, ProjectName};
use crate::error::{DiffHint, VaultError};
use crate::storage::{
    Committed, FileStore, NewFile, Op, Repository, State, Storage, VersionedWrite,
};

/// Conflict diffs are capped so a rejected save can't return an unbounded payload.
const MAX_DIFF_LINES: usize = 200;

/// Current UNIX time in whole seconds. Centralized so every timestamp uses the same clock.
#[must_use]
pub fn now_unix() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

/// The domain facade. Cheap to clone (everything behind it is an `Arc`), which suits the
/// `spawn_blocking` bridge in the adapter.
#[derive(Clone)]
pub struct VaultService {
    /// SQLite repository: mapping, metadata, versions, and FTS.
    repo: Arc<dyn Repository>,

    /// Plain-text snapshot store for immutable per-version content.
    files: Arc<FileStore>,

    /// Resolved configuration (paths, size/timeout limits, project override).
    cfg: VaultConfig,
}

impl VaultService {
    /// Build a service over an opened [`Storage`] and its configuration.
    #[must_use]
    pub fn new(storage: Storage, cfg: VaultConfig) -> Self {
        Self {
            repo: storage.repo,
            files: storage.files,
            cfg,
        }
    }

    /// The single optimistic-concurrency write path shared by save, append, and the editors.
    ///
    /// Ordering: hash and write the immutable snapshot to disk *first*, then commit the database
    /// row. A crash in between leaves a harmless orphan file, never a dangling pointer.
    /// On a version conflict the error is enriched with a base→current diff hint.
    ///
    /// `spec.base_version == None` means "first-ever save"; any other op must pass the version it
    /// read.
    fn commit_write(&self, spec: WriteSpec<'_>) -> Result<SaveResp> {
        let WriteSpec {
            project,
            name,
            content,
            format,
            summary,
            tags,
            base_version,
            op,
            parent,
        } = spec;

        if content.len() > self.cfg.max_content_bytes {
            return Err(VaultError::TooLarge {
                limit: self.cfg.max_content_bytes,
                actual: content.len(),
            }
            .into());
        }

        let hash = ContentHash::of(content);

        let new_version = base_version.map_or(1, |b| b + 1);

        let rel_path = format!(
            "{}/{}/v{:04}-{}.{}",
            project.as_str(),
            name.as_str(),
            new_version,
            hash.short(),
            format.extension()
        );

        self.files
            .write_snapshot(&rel_path, content)
            .context("writing content snapshot")?;

        let now = now_unix();

        let committed = match base_version {
            None => self.repo.create_first(NewFile {
                project: project.as_str().to_string(),
                name: name.as_str().to_string(),
                format,
                summary: summary.unwrap_or_default(),
                tags: tags.unwrap_or_default(),
                content_hash: hash,
                rel_path,
                byte_size: content.len(),
                // A `Clear` has nothing to clear on a brand-new file, so only `Set` carries a name.
                // If the named parent does not exist, `create_first` rejects the write *after* the
                // snapshot above was already written; that leaves only a harmless orphan snapshot
                // (reclaimable), never a dangling DB row — the same trade-off as the crash window.
                parent: match parent {
                    ParentUpdate::Set(name) => Some(name),
                    ParentUpdate::Leave | ParentUpdate::Clear => None,
                },
                created_at: now,
            }),
            Some(base) => self.repo.commit_version(VersionedWrite {
                project: project.as_str().to_string(),
                name: name.as_str().to_string(),
                base_version: base,
                new_version,
                format,
                summary,
                tags,
                content_hash: hash,
                rel_path,
                byte_size: content.len(),
                op,
                parent,
                updated_at: now,
            }),
        };

        match committed {
            Ok(Committed {
                version,
                content_hash,
            }) => Ok(SaveResp {
                version,
                content_hash: content_hash.as_hex().to_string(),
            }),
            Err(e) => Err(self.enrich_conflict(e, project, name, base_version)),
        }
    }

    /// If `err` is a [`VaultError::Conflict`] without a hint, attach a base→current line diff so the
    /// caller can re-apply instead of blindly re-reading. Any failure to build the diff degrades
    /// gracefully to a hint-less conflict.
    fn enrich_conflict(
        &self,
        err: anyhow::Error,
        project: &ProjectName,
        name: &FileName,
        base_version: Option<u32>,
    ) -> anyhow::Error {
        let current_version = match err.downcast_ref::<VaultError>() {
            Some(VaultError::Conflict {
                current_version,
                hint: None,
            }) => *current_version,
            _ => return err,
        };

        let Some(base) = base_version else {
            return err;
        };

        let hint = self
            .read_text(project, name, Some(base))
            .ok()
            .zip(self.read_text(project, name, None).ok())
            .map(|(base_text, current_text)| DiffHint {
                base_version: base,
                current_version,
                diff: line_diff(&base_text, &current_text, MAX_DIFF_LINES),
            });

        VaultError::Conflict {
            current_version,
            hint,
        }
        .into()
    }

    /// Read a version's content as UTF-8 text (`None` = current version).
    fn read_text(
        &self,
        project: &ProjectName,
        name: &FileName,
        version: Option<u32>,
    ) -> Result<String> {
        let record = match version {
            Some(v) => self.repo.get_version(project.as_str(), name.as_str(), v)?,
            None => self.repo.get_current(project.as_str(), name.as_str())?,
        };

        let bytes = self.files.read_snapshot(&record.rel_path)?;

        String::from_utf8(bytes).context("stored snapshot was not valid UTF-8")
    }
}

/// Parameters for the shared [`VaultService::commit_write`] path. Bundled into a struct to keep the
/// single write entry point readable (and clippy happy).
struct WriteSpec<'a> {
    /// Resolved project namespace this write targets.
    project: &'a ProjectName,

    /// Resolved file name within the project.
    name: &'a FileName,

    /// The full new content of this version (hashed and snapshotted as-is).
    content: &'a [u8],

    /// Format of the content (drives the snapshot file extension).
    format: Format,

    /// `Some` replaces the file summary; `None` keeps the existing one.
    summary: Option<String>,

    /// `Some` replaces the tag set; `None` keeps the existing tags.
    tags: Option<Vec<String>>,

    /// `None` only for the first-ever save.
    base_version: Option<u32>,

    /// The kind of write being recorded (save/append/edit/restore).
    op: Op,

    /// Parent-link change to apply alongside the write. `save` may set a link; `append`/`edit` pass
    /// [`ParentUpdate::Leave`].
    parent: ParentUpdate,
}

// ---- request / response DTOs (domain-level, MCP-agnostic) ------------------

/// Result of any versioned write.
#[derive(Debug, Clone)]
pub struct SaveResp {
    /// New version of the file.
    pub version: u32,

    /// Updated hash of the file.
    pub content_hash: String,
}

/// `vault_save` request.
#[derive(Debug, Clone)]
pub struct SaveReq {
    /// Project namespace to save under.
    pub project: ProjectName,

    /// File name within the project (unique per `(project, name)`).
    pub name: FileName,

    /// Full content of this version (UTF-8). Replaces the file's content; not a delta.
    pub content: String,

    /// Human-readable summary for this file. Always set on save.
    pub summary: String,

    /// The version being overwritten, for the optimistic-concurrency check.
    /// Omit only for the first-ever save of a `(project, name)`.
    pub base_version: Option<u32>,

    /// `Some` replaces the tag set; `None` leaves existing tags untouched.
    pub tags: Option<Vec<String>>,

    /// Content format (drives parsing/validation and the snapshot extension).
    pub format: Format,

    /// Optional parent link to apply: `Leave` keeps any existing parent, `Set` links under the named
    /// parent, `Clear` detaches. The MCP `vault_save` surface only ever produces `Leave`/`Set`.
    pub parent: ParentUpdate,
}

/// `vault_get` request.
#[derive(Debug, Clone)]
pub struct GetReq {
    /// Project namespace to save under.
    pub project: ProjectName,

    /// File name within the project (unique per `(project, name)`).
    pub name: FileName,

    /// Version to retrieve, or `None` for the latest.
    pub version: Option<u32>,
}

/// `vault_get` response (carries the conflict token for a later write).
#[derive(Debug, Clone)]
pub struct GetResp {
    /// The file's content for the returned version (UTF-8).
    pub content: String,

    /// Human-readable summary stored for the file.
    pub summary: String,

    /// Tags attached to the file.
    pub tags: Vec<String>,

    /// Content format.
    pub format: Format,

    /// The version actually returned (the requested one, or the latest if none was asked for).
    pub version: u32,

    /// blake3 content hash of this version, hex-encoded.
    pub content_hash: String,

    /// The file's *current* version — the conflict token to pass as `base_version` on a later write.
    /// Differs from `version` when a historical version was requested.
    pub current_version: u32,

    /// `true` if the file is archived.
    pub archived: bool,

    /// The parent file's name, if this file is linked under one; `None` for top-level files.
    pub parent: Option<String>,

    /// The file's active children (notes linked directly under it), as lightweight metadata rows so
    /// an agent can discover related notes without listing the whole vault.
    pub children: Vec<ChildItem>,
}

/// `vault_list` request.
#[derive(Debug, Clone, Default)]
pub struct ListReq {
    /// Restrict to this project; `None` lists across all projects.
    pub project: Option<ProjectName>,

    /// Only files carrying *all* of these tags match; empty means no tag filter.
    pub tags: Vec<String>,

    /// FTS query over name/summary/tags; `None` means no keyword filter.
    pub query: Option<String>,
}

/// `vault_append` request.
#[derive(Debug, Clone)]
pub struct AppendReq {
    /// Project namespace the file lives in.
    pub project: ProjectName,

    /// File name within the project.
    pub name: FileName,

    /// Content concatenated onto the end of the current version.
    pub content: String,

    /// The version being appended to, for the optimistic-concurrency check.
    pub base_version: u32,
}

/// `vault_history` request.
#[derive(Debug, Clone)]
pub struct HistoryReq {
    /// Project namespace the file lives in.
    pub project: ProjectName,

    /// File name within the project.
    pub name: FileName,
}

/// `vault_archive` / `vault_restore` request.
#[derive(Debug, Clone)]
pub struct NameRef {
    /// Project namespace the file lives in.
    pub project: ProjectName,

    /// File name within the project.
    pub name: FileName,
}

/// `vault_purge` request — `confirm` must be `true` or the call is rejected before any deletion.
#[derive(Debug, Clone)]
pub struct PurgeReq {
    /// Project namespace the file lives in.
    pub project: ProjectName,

    /// File name within the project.
    pub name: FileName,

    /// Must be `true` to authorize the irreversible purge; `false` is rejected.
    pub confirm: bool,
}

/// `vault_edit_section` request (markdown only).
#[derive(Debug, Clone)]
pub struct EditSectionReq {
    /// Project namespace the file lives in.
    pub project: ProjectName,

    /// File name within the project.
    pub name: FileName,

    /// Heading text identifying the section whose body is replaced.
    pub heading: String,

    /// New body for that section (content outside it is preserved verbatim).
    pub content: String,

    /// The version being edited, for the optimistic-concurrency check.
    pub base_version: u32,
}

/// `vault_edit_key` request (JSON/YAML only).
#[derive(Debug, Clone)]
pub struct EditKeyReq {
    /// Project namespace the file lives in.
    pub project: ProjectName,

    /// File name within the project.
    pub name: FileName,

    /// Dotted path to the target key (e.g. `a.b.c`).
    pub key_path: String,

    /// New value to set at `key_path`.
    pub value: serde_json::Value,

    /// The version being edited, for the optimistic-concurrency check.
    pub base_version: u32,
}

// Re-export storage rows/types used directly in requests and responses, so adapter/tests need only
// this module.
pub use crate::storage::{
    ChildRow as ChildItem, FileSummary as ListItem, ParentUpdate, VersionRow as HistoryItem,
};

/// `vault_set_meta` request: a metadata-only change (summary/tags/parent) that does **not** create a
/// new content version. See ADR-0009.
#[derive(Debug, Clone)]
pub struct SetMetaReq {
    /// Project namespace the file lives in.
    pub project: ProjectName,

    /// File name within the project.
    pub name: FileName,

    /// `Some` replaces the file summary; `None` leaves it unchanged.
    pub summary: Option<String>,

    /// `Some` replaces the tag set; `None` leaves the existing tags untouched.
    pub tags: Option<Vec<String>>,

    /// Tri-state change to the parent link (leave/clear/set).
    pub parent: ParentUpdate,

    /// Optional optimistic-concurrency guard; the version is never bumped by a metadata update.
    pub base_version: Option<u32>,
}

/// A loaded record plus its decoded text, used internally by append/edit before a re-commit.
struct LoadedText {
    /// Format of the loaded file, carried through to the re-commit.
    format: Format,

    /// The current version's content, decoded as UTF-8.
    text: String,
}

impl VaultService {
    /// Load the current version's text and guard that the file is active. Shared by append/edit.
    fn load_active_current(&self, project: &ProjectName, name: &FileName) -> Result<LoadedText> {
        let record = self.repo.get_current(project.as_str(), name.as_str())?;

        if record.state == State::Archived {
            return Err(VaultError::Archived {
                project: project.as_str().to_string(),
                name: name.as_str().to_string(),
            }
            .into());
        }

        let bytes = self.files.read_snapshot(&record.rel_path)?;

        let text = String::from_utf8(bytes).context("stored snapshot was not valid UTF-8")?;

        Ok(LoadedText {
            format: record.format,
            text,
        })
    }
}
