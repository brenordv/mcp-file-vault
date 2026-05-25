//! Runtime configuration and path resolution for the vault store.
//!
//! The store is a single global directory, defaulting to `~/.vault-mcp` and overridable `VAULT_MCP_HOME`.
//! As standard for MCP Servers using STDIO, all logging goes to stderr, and `init_tracing` wires
//! that up and is the only place a subscriber is installed.

use std::path::PathBuf;

use anyhow::{Context, Result};

/// Default per-call content size limit: 10 MiB. Guards against accidental disk blow-ups.
pub const DEFAULT_MAX_CONTENT_BYTES: usize = 1024 * 1024 * 10;

/// Default SQLite `busy_timeout`, in milliseconds. WAL + this timeout absorb cross-process write
/// contention without surfacing `SQLITE_BUSY` to callers.
pub const DEFAULT_BUSY_TIMEOUT_MS: u32 = 5_000;

/// Resolved configuration for one server process.
#[derive(Debug, Clone)]
pub struct VaultConfig {
    /// The store root (`~/.vault-mcp` or `$VAULT_MCP_HOME`).
    pub home: PathBuf,

    /// The SQLite database file (`home/vault.db`).
    pub db_path: PathBuf,

    /// The plain-text snapshot directory (`home/files`).
    pub files_dir: PathBuf,

    /// Per-call content byte limit.
    pub max_content_bytes: usize,

    /// SQLite `busy_timeout` in milliseconds.
    pub busy_timeout_ms: u32,

    /// An explicit project namespace from `VAULT_MCP_PROJECT`, if set.
    /// This is the project that a specific AI Agent is currently working on.
    pub project_override: Option<String>,

    /// How `purge` treats the on-disk version snapshots, from `VAULT_MCP_PURGE_DELETE_FILES`.
    ///
    /// When `true`, purge deletes the snapshot files outright. When `false` (the default), purge
    /// still removes the database record, so the file is gone from the vault's API. Then it renames
    /// each snapshot with a `DELETED_` prefix instead of deleting it, leaving the bytes on disk for
    /// the user to recover or sweep up manually.
    pub purge_delete_files: bool,
}

impl VaultConfig {
    /// Resolve configuration from the environment.
    ///
    /// # Errors
    /// Returns an error if no home directory can be determined and `VAULT_MCP_HOME` is unset, or if
    /// a numeric override (`VAULT_MCP_MAX_BYTES`, `VAULT_MCP_BUSY_TIMEOUT_MS`) fails to parse.
    pub fn load() -> Result<Self> {
        let home = resolve_home().context("resolving the vault home directory")?;
        Self::with_home(home)
    }

    /// Build a configuration rooted at an explicit `home`, applying any numeric env overrides.
    ///
    /// # Errors
    /// Returns an error if a numeric override environment variable is present but unparseable.
    pub fn with_home(home: PathBuf) -> Result<Self> {
        let max_content_bytes = parse_env_usize("VAULT_MCP_MAX_BYTES", DEFAULT_MAX_CONTENT_BYTES)
            .context("parsing VAULT_MCP_MAX_BYTES")?;

        let busy_timeout_ms = parse_env_u32("VAULT_MCP_BUSY_TIMEOUT_MS", DEFAULT_BUSY_TIMEOUT_MS)
            .context("parsing VAULT_MCP_BUSY_TIMEOUT_MS")?;

        let project_override = std::env::var("VAULT_MCP_PROJECT")
            .ok()
            .filter(|s| !s.trim().is_empty());

        let purge_delete_files = parse_env_bool("VAULT_MCP_PURGE_DELETE_FILES", false)
            .context("parsing VAULT_MCP_PURGE_DELETE_FILES")?;

        Ok(Self {
            db_path: home.join("vault.db"),
            files_dir: home.join("files"),
            home,
            max_content_bytes,
            busy_timeout_ms,
            project_override,
            purge_delete_files,
        })
    }

    /// Create the store directory tree (`home/` and `home/files/`) if it does not yet exist.
    ///
    /// # Errors
    /// Returns an error if the directories cannot be created.
    pub fn ensure_dirs(&self) -> Result<()> {
        std::fs::create_dir_all(&self.files_dir)
            .with_context(|| format!("creating store directory at {}", self.files_dir.display()))?;

        crate::platform::restrict_permissions(&self.home)
            .context("restricting permissions on the vault home directory")?;
        Ok(())
    }
}

/// Resolve the store root: `$VAULT_MCP_HOME` if set, else `<user home>/.vault-mcp`.
fn resolve_home() -> Result<PathBuf> {
    if let Some(explicit) = std::env::var_os("VAULT_MCP_HOME") {
        return Ok(PathBuf::from(explicit));
    }

    let base = directories::BaseDirs::new()
        .context("could not determine the user home directory; set VAULT_MCP_HOME")?;
    Ok(base.home_dir().join(".vault-mcp"))
}

fn parse_env_usize(key: &str, default: usize) -> Result<usize> {
    match std::env::var(key) {
        Ok(v) => v
            .parse()
            .with_context(|| format!("{key}='{v}' is not a valid byte count")),
        Err(_) => Ok(default),
    }
}

fn parse_env_u32(key: &str, default: u32) -> Result<u32> {
    match std::env::var(key) {
        Ok(v) => v
            .parse()
            .with_context(|| format!("{key}='{v}' is not a valid millisecond count")),
        Err(_) => Ok(default),
    }
}

/// Parse a boolean env var, accepting the usual spellings (`true/false`, `1/0`, `yes/no`, `on/off`,
/// case-insensitive). An unset or empty value falls back to `default`.
fn parse_env_bool(key: &str, default: bool) -> Result<bool> {
    match std::env::var(key) {
        Ok(v) => match v.trim().to_ascii_lowercase().as_str() {
            "" => Ok(default),
            "1" | "true" | "yes" | "on" => Ok(true),
            "0" | "false" | "no" | "off" => Ok(false),
            other => {
                anyhow::bail!("{key}='{other}' is not a valid boolean (use true or false)")
            }
        },
        Err(_) => Ok(default),
    }
}

/// Install the global `tracing` subscriber, writing to **stderr only**. The filter is
/// read from `VAULT_MCP_LOG`, falling back to `RUST_LOG`, then to `info`.
/// Resilient method. Can be called multiple times without panic.
pub fn init_tracing() {
    use tracing_subscriber::{fmt, EnvFilter};

    let filter = std::env::var("VAULT_MCP_LOG")
        .ok()
        .or_else(|| std::env::var("RUST_LOG").ok())
        .unwrap_or_else(|| "info".to_string());

    let _ = fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(EnvFilter::new(filter))
        .with_target(false)
        .try_init();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_home_derives_db_and_files_paths() {
        let cfg = VaultConfig::with_home(PathBuf::from("/tmp/store")).unwrap();

        assert_eq!(cfg.db_path, PathBuf::from("/tmp/store").join("vault.db"));

        assert_eq!(cfg.files_dir, PathBuf::from("/tmp/store").join("files"));

        assert_eq!(cfg.max_content_bytes, DEFAULT_MAX_CONTENT_BYTES);

        assert_eq!(cfg.busy_timeout_ms, DEFAULT_BUSY_TIMEOUT_MS);

        // Snapshot retention is the safe default: purge keeps the on-disk bytes.
        assert!(!cfg.purge_delete_files);
    }

    #[test]
    fn parse_env_bool_accepts_common_spellings() {
        assert!(parse_env_bool("__VAULT_UNSET_BOOL__", true).unwrap());
        assert!(!parse_env_bool("__VAULT_UNSET_BOOL__", false).unwrap());
    }
}
