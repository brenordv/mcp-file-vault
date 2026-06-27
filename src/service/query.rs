//! Read-side operations: `vault_get`, `vault_list`, `vault_history`.

use anyhow::{Context, Result};

use super::{GetReq, GetResp, HistoryItem, HistoryReq, ListItem, ListReq, VaultService};
use crate::storage::{ListFilter, State};

impl VaultService {
    /// Fetch a file's content and metadata, returning the conflict token needed for a later write.
    ///
    /// # Errors
    /// Returns [`crate::error::VaultError::NotFound`] if the file or requested version does not exist.
    pub fn get(&self, req: GetReq) -> Result<GetResp> {
        let record = match req.version {
            Some(v) => self
                .repo
                .get_version(req.project.as_str(), req.name.as_str(), v)?,
            None => self
                .repo
                .get_current(req.project.as_str(), req.name.as_str())?,
        };
        let bytes = self.files.read_snapshot(&record.rel_path)?;
        let content = String::from_utf8(bytes).context("stored snapshot was not valid UTF-8")?;

        let children = self
            .repo
            .children(req.project.as_str(), req.name.as_str())?;

        Ok(GetResp {
            content,
            summary: record.summary,
            tags: record.tags,
            format: record.format,
            version: record.version,
            content_hash: record.content_hash.as_hex().to_string(),
            current_version: record.current_version,
            archived: record.state == State::Archived,
            parent: record.parent,
            children,
        })
    }

    /// List active files, optionally filtered by project, required tags, and an FTS query over
    /// name/summary/tags.
    ///
    /// # Errors
    /// Returns an error only on a storage failure.
    pub fn list(&self, req: ListReq) -> Result<Vec<ListItem>> {
        self.repo.list(ListFilter {
            project: req.project.map(|p| p.as_str().to_string()),
            tags: req.tags,
            query: req.query,
        })
    }

    /// Return the version history of a file, newest first.
    ///
    /// # Errors
    /// Returns [`crate::error::VaultError::NotFound`] if the file does not exist.
    pub fn history(&self, req: HistoryReq) -> Result<Vec<HistoryItem>> {
        self.repo.history(req.project.as_str(), req.name.as_str())
    }
}
