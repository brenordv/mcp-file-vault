//! Lifecycle operations: soft delete (`archive`), `restore`, and permanent `purge`.

use anyhow::Result;

use super::{NameRef, PurgeReq, VaultService};
use crate::error::VaultError;
use crate::storage::State;

impl VaultService {
    /// Archive a file (soft delete). It stops appearing in listings/resources but is fully
    /// recoverable with [`VaultService::restore`].
    ///
    /// # Errors
    /// Returns [`VaultError::NotFound`] if the file does not exist.
    pub fn archive(&self, req: NameRef) -> Result<()> {
        self.repo
            .set_state(req.project.as_str(), req.name.as_str(), State::Archived)
    }

    /// Restore a previously archived file.
    ///
    /// # Errors
    /// Returns [`VaultError::NotFound`] if the file does not exist.
    pub fn restore(&self, req: NameRef) -> Result<()> {
        self.repo
            .set_state(req.project.as_str(), req.name.as_str(), State::Active)
    }

    /// Permanently remove a file and every version from the vault. Irreversible through the API —
    /// requires `confirm`.
    ///
    /// The database record (mapping, metadata, versions, FTS) is always deleted. What happens to the
    /// on-disk snapshots depends on [`crate::config::VaultConfig::purge_delete_files`]: when enabled they are
    /// deleted outright; otherwise they are renamed with a `DELETED_` prefix and kept for manual
    /// recovery.
    ///
    /// # Errors
    /// Returns [`VaultError::ConfirmationRequired`] if `confirm` is not `true` (checked before any
    /// deletion), or [`VaultError::NotFound`] if the file does not exist.
    pub fn purge(&self, req: PurgeReq) -> Result<()> {
        if !req.confirm {
            return Err(VaultError::ConfirmationRequired.into());
        }
        let rel_paths = self.repo.purge(req.project.as_str(), req.name.as_str())?;
        if self.cfg.purge_delete_files {
            self.files.remove_snapshots(&rel_paths)?;
        } else {
            self.files.retain_snapshots(&rel_paths)?;
        }
        Ok(())
    }
}
