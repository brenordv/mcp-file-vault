//! `vault_append`: a versioned write that concatenates content onto the end of a file. Distinct from
//! save so logs, running notes, and lists read clearly in history.

use anyhow::Result;

use super::{AppendReq, SaveResp, VaultService, WriteSpec};
use crate::storage::{Op, ParentUpdate};

impl VaultService {
    /// Append `content` to the current version, producing the next version.
    ///
    /// # Errors
    /// Returns [`crate::error::VaultError::NotFound`] if the file is missing,
    /// [`crate::error::VaultError::Archived`] if it is archived, or
    /// [`crate::error::VaultError::Conflict`] if `base_version` is stale.
    pub fn append(&self, req: AppendReq) -> Result<SaveResp> {
        let loaded = self.load_active_current(&req.project, &req.name)?;

        let mut new_content = loaded.text.into_bytes();
        new_content.extend_from_slice(req.content.as_bytes());

        self.commit_write(WriteSpec {
            project: &req.project,
            name: &req.name,
            content: &new_content,
            format: loaded.format,
            summary: None,
            tags: None,
            base_version: Some(req.base_version),
            op: Op::Append,
            parent: ParentUpdate::Leave,
        })
    }
}
