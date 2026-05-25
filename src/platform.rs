//! Platform-specific hardening: restrictive store permissions and a best-effort network/synced-drive
//! warning. SQLite's cross-process WAL locking is unreliable on network volumes, so the server warns
//! but does not refuse when it suspects the store is not on a local disk.

use std::path::Path;

use anyhow::Result;

/// Restrict the store root to the current user.
///
/// On Unix this sets mode `0700`.
///
/// # Errors
/// Returns an error only if querying or updating the filesystem metadata fails on Unix.
#[cfg(unix)]
pub fn restrict_permissions(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let metadata = std::fs::metadata(path)?;
    let mut perms = metadata.permissions();
    perms.set_mode(0o700);
    std::fs::set_permissions(path, perms)?;
    Ok(())
}

/// Restrict the store root to the current user.
///
/// On Windows, NTFS ACLs already default to per-user profile directories under `~`;
/// tightening them further requires the Win32 ACL API, which we deliberately avoid pulling in
/// for v1. This is documented in the README.
///
/// # Errors
/// Never returns an error on this platform.
#[cfg(not(unix))]
pub fn restrict_permissions(_path: &Path) -> Result<()> {
    Ok(())
}

/// Emit a startup warning if `path` looks like it lives on a network or synced volume.
///
/// This is a heuristic, not a guarantee: on Windows it flags UNC paths (`\\server\share`). Detecting
/// mapped network drives or third-party sync folders reliably would require platform APIs beyond the
/// v1 dependency budget, so a clean result does not prove the volume is local.
pub fn warn_if_non_local(path: &Path) {
    if looks_like_network_path(path) {
        tracing::warn!(
            path = %path.display(),
            "the vault store appears to be on a network or synced drive; SQLite's cross-process \
             locking is unreliable there — move VAULT_MCP_HOME to a local disk if you see corruption"
        );
    }
}

/// The dependency-free portion of the heuristic, split out so it can be unit-tested.
fn looks_like_network_path(path: &Path) -> bool {
    let s = path.to_string_lossy();

    // Windows UNC paths (`\\host\share`) and the verbatim-UNC prefix (`\\?\UNC\`).
    s.starts_with("\\\\")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn flags_unc_paths() {
        assert!(looks_like_network_path(&PathBuf::from(r"\\nas\vault")));

        assert!(!looks_like_network_path(&PathBuf::from(
            r"C:\Users\me\.vault-mcp"
        )));

        assert!(!looks_like_network_path(&PathBuf::from(
            "/home/me/.vault-mcp"
        )));
    }
}
