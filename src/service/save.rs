//! `vault_save`: the first-class versioned write.

use anyhow::Result;

use super::{SaveReq, SaveResp, VaultService, WriteSpec};
use crate::storage::Op;

impl VaultService {
    /// Save content as a new version.
    ///
    /// Omit `base_version` only for the first-ever save of a `(project, name)`; supplying it on an
    /// existing file runs the optimistic-concurrency check.
    ///
    /// # Errors
    /// Returns [`crate::error::VaultError::TooLarge`] if content exceeds the limit,
    /// [`crate::error::VaultError::Conflict`] on a stale write, [`crate::error::VaultError::NotFound`]
    /// if a `base_version` is given for a missing file, or [`crate::error::VaultError::Archived`] if
    /// the target is archived.
    pub fn save(&self, req: SaveReq) -> Result<SaveResp> {
        self.commit_write(WriteSpec {
            project: &req.project,
            name: &req.name,
            content: req.content.as_bytes(),
            format: req.format,
            summary: Some(req.summary),
            tags: req.tags,
            base_version: req.base_version,
            op: Op::Save,
            parent: req.parent,
        })
    }
}
