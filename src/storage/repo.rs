//! The SQLite repository: the `Repository` trait and its `rusqlite` implementation.
//!
//! All SQL is parameterized. Every mutating method takes the cross-process write lock up front with
//! `BEGIN IMMEDIATE` and runs the optimistic-concurrency check inside that same transaction, so the
//! check-and-commit is race-free even across processes. The FTS index is kept in lockstep with
//! `files` inside the same transactions.

use std::collections::HashMap;

use anyhow::{Context, Result};
use rusqlite::types::Value;
use rusqlite::{params, params_from_iter, Connection, ErrorCode, TransactionBehavior};

use super::pool::SqlitePool;
use super::{
    ChildRow, Committed, FileRecord, FileSummary, ListFilter, MetaUpdate, NewFile, Op,
    ParentUpdate, State, VersionRow, VersionedWrite,
};
use crate::domain::{ContentHash, Format};
use crate::error::VaultError;

/// The persistence contract the domain service depends on. `Send + Sync` so it can be shared across
/// the async runtime's worker threads behind an `Arc`.
pub trait Repository: Send + Sync {
    /// Create a brand-new file at version 1. A pre-existing `(project, name)` is a `Conflict`.
    fn create_first(&self, f: NewFile) -> Result<Committed>;
    /// Commit the next version of an existing file under optimistic concurrency.
    fn commit_version(&self, w: VersionedWrite) -> Result<Committed>;
    /// Update a file's metadata (`summary`/`tags`/`parent`) in place without creating a new version.
    /// Returns the (unchanged) current version. See ADR-0009.
    fn set_meta(&self, update: MetaUpdate) -> Result<u32>;
    /// List the active children linked directly under `(project, name)`, name-sorted.
    fn children(&self, project: &str, name: &str) -> Result<Vec<ChildRow>>;
    /// Fetch the current version's record (metadata + snapshot pointer).
    fn get_current(&self, project: &str, name: &str) -> Result<FileRecord>;
    /// Fetch a specific historical version's record.
    fn get_version(&self, project: &str, name: &str, version: u32) -> Result<FileRecord>;
    /// List active files matching `filter`.
    fn list(&self, filter: ListFilter) -> Result<Vec<FileSummary>>;
    /// Return the full version history, newest first.
    fn history(&self, project: &str, name: &str) -> Result<Vec<VersionRow>>;
    /// Flip a file's lifecycle state (archive/restore).
    fn set_state(&self, project: &str, name: &str, state: State) -> Result<()>;
    /// Permanently delete a file and return the snapshot paths the caller must unlink.
    fn purge(&self, project: &str, name: &str) -> Result<Vec<String>>;
}

/// `rusqlite`-backed [`Repository`] over a WAL connection pool.
pub struct SqliteRepository {
    pool: SqlitePool,
}

impl SqliteRepository {
    #[must_use]
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }
}

impl Repository for SqliteRepository {
    fn create_first(&self, f: NewFile) -> Result<Committed> {
        let mut conn = self.pool.get().context("checking out a connection")?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .context("starting create transaction")?;

        // A brand-new file cannot yet be anyone's parent, so a parent link at creation only needs the
        // target to exist in the same project — no self/cycle check is possible or required.
        let parent_id = match &f.parent {
            Some(parent) => Some(resolve_parent_target(&tx, &f.project, parent)?),
            None => None,
        };

        let tags_joined = f.tags.join(" ");
        let insert = tx.execute(
            "INSERT INTO files(project, name, current_version, format, summary, state, parent_id, created_at, updated_at)
             VALUES(?1, ?2, 1, ?3, ?4, 'active', ?5, ?6, ?6)",
            params![f.project, f.name, f.format.as_str(), f.summary, parent_id, f.created_at],
        );

        match insert {
            Ok(_) => {}
            Err(e) if is_unique_violation(&e) => {
                // Someone created this `(project, name)` first; surface the current version so the
                // caller can switch to an OCC update.
                let current = current_version(&tx, &f.project, &f.name)?.unwrap_or(0);
                return Err(VaultError::Conflict {
                    current_version: current,
                    hint: None,
                }
                .into());
            }
            Err(e) => return Err(e).context("inserting file row"),
        }

        let file_id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO versions(file_id, version, content_hash, rel_path, byte_size, summary, op, created_at)
             VALUES(?1, 1, ?2, ?3, ?4, ?5, 'save', ?6)",
            params![
                file_id,
                f.content_hash.as_hex(),
                f.rel_path,
                f.byte_size as i64,
                f.summary,
                f.created_at
            ],
        )
        .context("inserting first version row")?;

        insert_tags(&tx, file_id, &f.tags)?;
        sync_fts(&tx, file_id, &f.name, &f.summary, &tags_joined)?;

        tx.commit().context("committing create")?;
        Ok(Committed {
            version: 1,
            content_hash: f.content_hash,
        })
    }

    fn commit_version(&self, w: VersionedWrite) -> Result<Committed> {
        let mut conn = self.pool.get().context("checking out a connection")?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .context("starting commit transaction")?;

        let row = tx
            .query_row(
                "SELECT id, current_version, state, summary FROM files WHERE project = ?1 AND name = ?2",
                params![w.project, w.name],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                },
            )
            .optional_context("looking up file for commit")?;

        let (file_id, current_version, state, existing_summary) = match row {
            Some(v) => v,
            None => return Err(not_found(&w.project, &w.name)),
        };

        if State::from_db(&state) == State::Archived {
            return Err(VaultError::Archived {
                project: w.project,
                name: w.name,
            }
            .into());
        }

        // The optimistic-concurrency gate, inside the write lock.
        if current_version as u32 != w.base_version {
            return Err(VaultError::Conflict {
                current_version: current_version as u32,
                hint: None,
            }
            .into());
        }

        let effective_summary = w.summary.clone().unwrap_or(existing_summary);

        tx.execute(
            "INSERT INTO versions(file_id, version, content_hash, rel_path, byte_size, summary, op, created_at)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                file_id,
                w.new_version as i64,
                w.content_hash.as_hex(),
                w.rel_path,
                w.byte_size as i64,
                effective_summary,
                w.op.as_str(),
                w.updated_at
            ],
        )
        .context("inserting version row")?;

        tx.execute(
            "UPDATE files SET current_version = ?1, format = ?2, summary = ?3, updated_at = ?4 WHERE id = ?5",
            params![
                w.new_version as i64,
                w.format.as_str(),
                effective_summary,
                w.updated_at,
                file_id
            ],
        )
        .context("bumping current_version")?;

        apply_parent_update(&tx, file_id, &w.project, &w.name, &w.parent)?;

        // Replace tags only when the caller supplied a new set; otherwise keep the existing ones.
        let effective_tags = match &w.tags {
            Some(tags) => {
                tx.execute("DELETE FROM tags WHERE file_id = ?1", params![file_id])
                    .context("clearing old tags")?;
                insert_tags(&tx, file_id, tags)?;
                tags.clone()
            }
            None => load_tags(&tx, file_id)?,
        };

        sync_fts(
            &tx,
            file_id,
            &w.name,
            &effective_summary,
            &effective_tags.join(" "),
        )?;

        tx.commit().context("committing version")?;
        Ok(Committed {
            version: w.new_version,
            content_hash: w.content_hash,
        })
    }

    fn set_meta(&self, update: MetaUpdate) -> Result<u32> {
        let mut conn = self.pool.get().context("checking out a connection")?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .context("starting set_meta transaction")?;

        let row = tx
            .query_row(
                "SELECT id, current_version, state, summary FROM files WHERE project = ?1 AND name = ?2",
                params![update.project, update.name],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                },
            )
            .optional_context("looking up file for set_meta")?;

        let (file_id, current_version, state, existing_summary) = match row {
            Some(v) => v,
            None => return Err(not_found(&update.project, &update.name)),
        };

        if State::from_db(&state) == State::Archived {
            return Err(VaultError::Archived {
                project: update.project,
                name: update.name,
            }
            .into());
        }

        // Optional optimistic-concurrency guard. Unlike a content write, a metadata update never
        // bumps `current_version`, so omitting the guard is safe (last-writer-wins on cosmetic
        // metadata); supplying it lets a careful caller reject a stale edit.
        if let Some(base) = update.base_version {
            if current_version as u32 != base {
                return Err(VaultError::Conflict {
                    current_version: current_version as u32,
                    hint: None,
                }
                .into());
            }
        }

        let now = crate::service::now_unix();
        let effective_summary = match &update.summary {
            Some(summary) => {
                tx.execute(
                    "UPDATE files SET summary = ?1, updated_at = ?2 WHERE id = ?3",
                    params![summary, now, file_id],
                )
                .context("updating summary")?;
                summary.clone()
            }
            None => {
                tx.execute(
                    "UPDATE files SET updated_at = ?1 WHERE id = ?2",
                    params![now, file_id],
                )
                .context("bumping updated_at")?;
                existing_summary
            }
        };

        // Replace the tag set only when a new one was supplied.
        if let Some(tags) = &update.tags {
            tx.execute("DELETE FROM tags WHERE file_id = ?1", params![file_id])
                .context("clearing old tags")?;
            insert_tags(&tx, file_id, tags)?;
        }

        apply_parent_update(&tx, file_id, &update.project, &update.name, &update.parent)?;

        // FTS indexes name/summary/tags only; a parent-only update leaves the index untouched, so
        // re-sync just when the summary or tags actually changed.
        if update.summary.is_some() || update.tags.is_some() {
            let tags_joined = match &update.tags {
                Some(tags) => tags.join(" "),
                None => load_tags(&tx, file_id)?.join(" "),
            };
            sync_fts(&tx, file_id, &update.name, &effective_summary, &tags_joined)?;
        }

        tx.commit().context("committing set_meta")?;
        Ok(current_version as u32)
    }

    fn children(&self, project: &str, name: &str) -> Result<Vec<ChildRow>> {
        let conn = self.pool.get().context("checking out a connection")?;
        let parent_id = require_id(&conn, project, name)?;

        let mut stmt = conn
            .prepare(
                "SELECT name, summary FROM files WHERE parent_id = ?1 AND state = 'active' \
                 ORDER BY name ASC",
            )
            .context("preparing children query")?;
        let rows = stmt
            .query_map(params![parent_id], |r| {
                Ok(ChildRow {
                    name: r.get::<_, String>(0)?,
                    summary: r.get::<_, String>(1)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
            .context("collecting children")?;
        Ok(rows)
    }

    fn get_current(&self, project: &str, name: &str) -> Result<FileRecord> {
        let conn = self.pool.get().context("checking out a connection")?;
        let (file_id, record) = fetch_record(&conn, project, name, None)?;
        let _ = file_id;
        Ok(record)
    }

    fn get_version(&self, project: &str, name: &str, version: u32) -> Result<FileRecord> {
        let conn = self.pool.get().context("checking out a connection")?;
        let (_, record) = fetch_record(&conn, project, name, Some(version))?;
        Ok(record)
    }

    fn list(&self, filter: ListFilter) -> Result<Vec<FileSummary>> {
        let conn = self.pool.get().context("checking out a connection")?;

        // Optional FTS pre-filter producing a set of matching file ids.
        let fts_ids: Option<Vec<i64>> = match filter.query.as_deref().and_then(fts_query) {
            Some(query) => {
                let mut stmt = conn
                    .prepare("SELECT rowid FROM files_fts WHERE files_fts MATCH ?1")
                    .context("preparing FTS query")?;
                let ids = stmt
                    .query_map(params![query], |r| r.get::<_, i64>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .context("collecting FTS matches")?;
                Some(ids)
            }
            None => None,
        };

        if matches!(&fts_ids, Some(ids) if ids.is_empty()) {
            return Ok(Vec::new());
        }

        let mut sql = String::from(
            "SELECT f.id, f.project, f.name, f.current_version, f.summary, f.updated_at, p.name \
             FROM files f LEFT JOIN files p ON f.parent_id = p.id WHERE f.state = 'active'",
        );
        let mut bind: Vec<Value> = Vec::new();
        if let Some(project) = &filter.project {
            sql.push_str(" AND f.project = ?");
            bind.push(Value::Text(project.clone()));
        }
        if let Some(ids) = &fts_ids {
            let placeholders = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
            sql.push_str(&format!(" AND f.id IN ({placeholders})"));
            bind.extend(ids.iter().map(|&id| Value::Integer(id)));
        }
        sql.push_str(" ORDER BY f.updated_at DESC, f.name ASC");

        let mut stmt = conn.prepare(&sql).context("preparing list query")?;
        let raw_rows = stmt
            .query_map(params_from_iter(bind), |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    FileSummary {
                        project: r.get::<_, String>(1)?,
                        name: r.get::<_, String>(2)?,
                        current_version: r.get::<_, i64>(3)? as u32,
                        summary: r.get::<_, String>(4)?,
                        updated_at: r.get::<_, i64>(5)?,
                        parent: r.get::<_, Option<String>>(6)?,
                        tags: Vec::new(),
                    },
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
            .context("collecting list rows")?;

        // Bulk-load tags for the matched files, then attach and apply the tag filter in Rust.
        let ids: Vec<i64> = raw_rows.iter().map(|(id, _)| *id).collect();
        let tag_map = load_tags_bulk(&conn, &ids)?;

        let required = &filter.tags;
        let mut out = Vec::with_capacity(raw_rows.len());
        for (id, mut summary) in raw_rows {
            let tags = tag_map.get(&id).cloned().unwrap_or_default();
            if !required.is_empty() && !required.iter().all(|t| tags.contains(t)) {
                continue;
            }
            summary.tags = tags;
            out.push(summary);
        }
        Ok(out)
    }

    fn history(&self, project: &str, name: &str) -> Result<Vec<VersionRow>> {
        let conn = self.pool.get().context("checking out a connection")?;
        let file_id = require_id(&conn, project, name)?;

        let mut stmt = conn
            .prepare(
                "SELECT version, op, summary, byte_size, content_hash, created_at
                 FROM versions WHERE file_id = ?1 ORDER BY version DESC",
            )
            .context("preparing history query")?;
        let rows = stmt
            .query_map(params![file_id], |r| {
                Ok(VersionRow {
                    version: r.get::<_, i64>(0)? as u32,
                    op: Op::from_db(&r.get::<_, String>(1)?),
                    summary: r.get::<_, String>(2)?,
                    byte_size: r.get::<_, i64>(3)? as usize,
                    content_hash: ContentHash::from_hex(r.get::<_, String>(4)?),
                    created_at: r.get::<_, i64>(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
            .context("collecting history rows")?;
        Ok(rows)
    }

    fn set_state(&self, project: &str, name: &str, state: State) -> Result<()> {
        let now = crate::service::now_unix();
        let conn = self.pool.get().context("checking out a connection")?;
        let changed = conn
            .execute(
                "UPDATE files SET state = ?1, updated_at = ?2 WHERE project = ?3 AND name = ?4",
                params![state.as_str(), now, project, name],
            )
            .context("updating file state")?;
        if changed == 0 {
            return Err(not_found(project, name));
        }
        Ok(())
    }

    fn purge(&self, project: &str, name: &str) -> Result<Vec<String>> {
        let mut conn = self.pool.get().context("checking out a connection")?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .context("starting purge transaction")?;

        let file_id = require_id(&tx, project, name)?;

        let mut stmt = tx
            .prepare("SELECT rel_path FROM versions WHERE file_id = ?1")
            .context("preparing rel_path query")?;
        let rel_paths = stmt
            .query_map(params![file_id], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()
            .context("collecting rel_paths")?;
        drop(stmt);

        // `ON DELETE CASCADE` removes versions and tags; the FTS index is not covered by the foreign
        // key, so it is deleted explicitly.
        tx.execute("DELETE FROM files WHERE id = ?1", params![file_id])
            .context("deleting file row")?;
        tx.execute("DELETE FROM files_fts WHERE rowid = ?1", params![file_id])
            .context("deleting FTS row")?;

        tx.commit().context("committing purge")?;
        Ok(rel_paths)
    }
}

// ---- helpers ---------------------------------------------------------------

/// Fetch a [`FileRecord`] for the current version (`version = None`) or a specific one.
fn fetch_record(
    conn: &Connection,
    project: &str,
    name: &str,
    version: Option<u32>,
) -> Result<(i64, FileRecord)> {
    let file = conn
        .query_row(
            "SELECT f.id, f.format, f.state, f.current_version, f.summary, p.name \
             FROM files f LEFT JOIN files p ON f.parent_id = p.id \
             WHERE f.project = ?1 AND f.name = ?2",
            params![project, name],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)? as u32,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            },
        )
        .optional_context("looking up file")?;

    let (file_id, format, state, current_version, file_summary, parent) = match file {
        Some(v) => v,
        None => return Err(not_found(project, name)),
    };

    let target = version.unwrap_or(current_version);
    let ver = conn
        .query_row(
            "SELECT content_hash, rel_path, byte_size, summary FROM versions WHERE file_id = ?1 AND version = ?2",
            params![file_id, target as i64],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)? as usize,
                    r.get::<_, String>(3)?,
                ))
            },
        )
        .optional_context("looking up version")?;

    let (content_hash, rel_path, byte_size, version_summary) = match ver {
        Some(v) => v,
        None => return Err(not_found(project, &format!("{name} (version {target})"))),
    };

    // `files.summary` is the file's *current* metadata (mutable via set_meta); `versions.summary` is
    // the summary captured when that version was written (immutable). The default "current" read
    // (version = None) returns the live file summary, which set_meta updates in place; a request for
    // a specific version returns that version's captured summary, matching vault_history for every
    // version (including the current one). See ADR-0009 §4.1.
    let summary = if version.is_none() {
        file_summary
    } else {
        version_summary
    };

    let tags = load_tags(conn, file_id)?;
    let record = FileRecord {
        project: project.to_string(),
        name: name.to_string(),
        format: parse_format(&format)?,
        summary,
        tags,
        version: target,
        content_hash: ContentHash::from_hex(content_hash),
        rel_path,
        byte_size,
        state: State::from_db(&state),
        parent,
        current_version,
    };
    Ok((file_id, record))
}

/// Look up a file's id by `(project, name)`.
fn current_id(conn: &Connection, project: &str, name: &str) -> Result<Option<i64>> {
    conn.query_row(
        "SELECT id FROM files WHERE project = ?1 AND name = ?2",
        params![project, name],
        |r| r.get::<_, i64>(0),
    )
    .optional_context("looking up file id")
}

/// Look up a file's id, failing with [`VaultError::NotFound`] when no `(project, name)` row exists.
fn require_id(conn: &Connection, project: &str, name: &str) -> Result<i64> {
    current_id(conn, project, name)?.ok_or_else(|| not_found(project, name))
}

/// Resolve a parent file's id within `project`, failing with [`VaultError::ParentNotFound`] if no
/// such file exists. Looking up by `(project, name)` is what keeps a parent same-project by
/// construction.
fn resolve_parent_target(conn: &Connection, project: &str, parent: &str) -> Result<i64> {
    current_id(conn, project, parent)?.ok_or_else(|| {
        VaultError::ParentNotFound {
            project: project.to_string(),
            parent: parent.to_string(),
        }
        .into()
    })
}

/// Apply a [`ParentUpdate`] to `file_id`. `Leave` is a no-op; `Clear` detaches to top-level; `Set`
/// resolves the named parent (same project), rejects self-links and cycles, then links.
fn apply_parent_update(
    conn: &Connection,
    file_id: i64,
    project: &str,
    name: &str,
    update: &ParentUpdate,
) -> Result<()> {
    match update {
        ParentUpdate::Leave => {}
        ParentUpdate::Clear => {
            conn.execute(
                "UPDATE files SET parent_id = NULL WHERE id = ?1",
                params![file_id],
            )
            .context("clearing parent link")?;
        }
        ParentUpdate::Set(parent) => {
            let parent_id = resolve_parent_target(conn, project, parent)?;
            if parent_id == file_id {
                return Err(VaultError::InvalidParent {
                    reason: format!("'{name}' cannot be its own parent"),
                }
                .into());
            }
            assert_no_cycle(conn, file_id, parent_id)?;
            conn.execute(
                "UPDATE files SET parent_id = ?1 WHERE id = ?2",
                params![parent_id, file_id],
            )
            .context("setting parent link")?;
        }
    }
    Ok(())
}

/// Reject a parent link that would create a cycle: walk upward from `parent_id` following
/// `parent_id`; if `file_id` is reached, linking would close a loop. A hard iteration cap guards
/// against a pre-existing inconsistency producing an unbounded walk.
fn assert_no_cycle(conn: &Connection, file_id: i64, parent_id: i64) -> Result<()> {
    const MAX_DEPTH: usize = 10_000;
    let mut cursor = Some(parent_id);
    let mut steps = 0usize;
    while let Some(current) = cursor {
        if current == file_id {
            return Err(VaultError::InvalidParent {
                reason: "the link would create a cycle in the hierarchy".to_string(),
            }
            .into());
        }
        steps += 1;
        if steps > MAX_DEPTH {
            return Err(VaultError::InvalidParent {
                reason: "hierarchy is too deep or already contains a cycle".to_string(),
            }
            .into());
        }
        cursor = conn
            .query_row(
                "SELECT parent_id FROM files WHERE id = ?1",
                params![current],
                |r| r.get::<_, Option<i64>>(0),
            )
            .optional_context("walking the parent chain")?
            .flatten();
    }
    Ok(())
}

/// Build a [`VaultError::NotFound`] for `(project, name)`.
fn not_found(project: &str, name: &str) -> anyhow::Error {
    VaultError::NotFound {
        project: project.to_string(),
        name: name.to_string(),
    }
    .into()
}

/// Look up a file's current version by `(project, name)`.
fn current_version(conn: &Connection, project: &str, name: &str) -> Result<Option<u32>> {
    conn.query_row(
        "SELECT current_version FROM files WHERE project = ?1 AND name = ?2",
        params![project, name],
        |r| r.get::<_, i64>(0),
    )
    .optional_context("looking up current_version")
    .map(|opt| opt.map(|v| v as u32))
}

fn insert_tags(conn: &Connection, file_id: i64, tags: &[String]) -> Result<()> {
    let mut stmt = conn
        .prepare("INSERT OR IGNORE INTO tags(file_id, tag) VALUES(?1, ?2)")
        .context("preparing tag insert")?;
    for tag in tags {
        stmt.execute(params![file_id, tag])
            .context("inserting tag")?;
    }
    Ok(())
}

fn load_tags(conn: &Connection, file_id: i64) -> Result<Vec<String>> {
    let mut stmt = conn
        .prepare("SELECT tag FROM tags WHERE file_id = ?1 ORDER BY tag")
        .context("preparing tag load")?;
    let tags = stmt
        .query_map(params![file_id], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()
        .context("collecting tags")?;
    Ok(tags)
}

fn load_tags_bulk(conn: &Connection, ids: &[i64]) -> Result<HashMap<i64, Vec<String>>> {
    let mut map: HashMap<i64, Vec<String>> = HashMap::new();
    if ids.is_empty() {
        return Ok(map);
    }
    let placeholders = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let sql =
        format!("SELECT file_id, tag FROM tags WHERE file_id IN ({placeholders}) ORDER BY tag");
    let mut stmt = conn.prepare(&sql).context("preparing bulk tag load")?;
    let bind: Vec<Value> = ids.iter().map(|&id| Value::Integer(id)).collect();
    let rows = stmt
        .query_map(params_from_iter(bind), |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()
        .context("collecting bulk tags")?;
    for (id, tag) in rows {
        map.entry(id).or_default().push(tag);
    }
    Ok(map)
}

/// Replace the FTS row for `file_id` (delete-then-insert keeps a standard FTS5 table consistent).
fn sync_fts(
    conn: &Connection,
    file_id: i64,
    name: &str,
    summary: &str,
    tags_joined: &str,
) -> Result<()> {
    conn.execute("DELETE FROM files_fts WHERE rowid = ?1", params![file_id])
        .context("clearing FTS row")?;
    conn.execute(
        "INSERT INTO files_fts(rowid, name, summary, tags) VALUES(?1, ?2, ?3, ?4)",
        params![file_id, name, summary, tags_joined],
    )
    .context("inserting FTS row")?;
    Ok(())
}

fn parse_format(s: &str) -> Result<Format> {
    s.parse::<Format>()
        .with_context(|| format!("decoding stored format '{s}'"))
}

/// Build a safe FTS5 `MATCH` expression from free user text: each whitespace-separated token becomes
/// a quoted term (AND-combined), so user punctuation cannot create invalid query syntax. Returns
/// `None` when the input has no usable tokens.
fn fts_query(raw: &str) -> Option<String> {
    let terms: Vec<String> = raw
        .split_whitespace()
        .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
        .collect();
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" "))
    }
}

/// Is this rusqlite error a UNIQUE/PK constraint violation?
fn is_unique_violation(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(e, _) if e.code == ErrorCode::ConstraintViolation
    )
}

/// Small extension so `query_row` callers can turn "no rows" into `Ok(None)` with context, mirroring
/// `OptionalExtension` but threading an `anyhow` context message.
trait OptionalContext<T> {
    fn optional_context(self, msg: &'static str) -> Result<Option<T>>;
}

impl<T> OptionalContext<T> for rusqlite::Result<T> {
    fn optional_context(self, msg: &'static str) -> Result<Option<T>> {
        match self {
            Ok(v) => Ok(Some(v)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e).context(msg),
        }
    }
}
