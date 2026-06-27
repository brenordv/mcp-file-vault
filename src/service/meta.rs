//! `vault_set_meta`: a metadata-only update. Changes `summary`/`tags`/`parent` in place **without**
//! creating a new content version or touching any snapshot, so an agent can refresh a one-line
//! summary (or re-link a note) without resending the whole document. See ADR-0009.

use anyhow::Result;

use super::{SetMetaReq, VaultService};
use crate::error::VaultError;
use crate::storage::{MetaUpdate, ParentUpdate};

impl VaultService {
    /// Apply a metadata-only change and return the file's (unchanged) current version.
    ///
    /// At least one of `summary`, `tags`, or a parent change must be present; an empty update is
    /// rejected as [`VaultError::NothingToUpdate`]. Unlike a content write this never creates a new
    /// version, so an optional `base_version` is only a defensive staleness guard.
    ///
    /// # Errors
    /// Returns [`VaultError::NothingToUpdate`] when no field is supplied,
    /// [`VaultError::NotFound`] if the file is missing, [`VaultError::Archived`] if it is archived,
    /// [`VaultError::Conflict`] if a supplied `base_version` is stale, or
    /// [`VaultError::ParentNotFound`] / [`VaultError::InvalidParent`] for a bad parent link.
    pub fn set_meta(&self, req: SetMetaReq) -> Result<u32> {
        if req.summary.is_none() && req.tags.is_none() && matches!(req.parent, ParentUpdate::Leave)
        {
            return Err(VaultError::NothingToUpdate.into());
        }

        self.repo.set_meta(MetaUpdate {
            project: req.project.as_str().to_string(),
            name: req.name.as_str().to_string(),
            summary: req.summary,
            tags: req.tags,
            parent: req.parent,
            base_version: req.base_version,
        })
    }
}
