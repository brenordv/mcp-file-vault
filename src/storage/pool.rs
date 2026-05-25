//! The r2d2 connection pool. Per-connection pragmas (WAL, NORMAL sync, foreign keys, busy timeout)
//! are applied once per physical connection via the manager's init hook and persist for that
//! connection's lifetime, so they apply on every pool checkout.

use anyhow::Result;
use r2d2::Pool;
use r2d2_sqlite::SqliteConnectionManager;

use crate::config::VaultConfig;

/// A pooled SQLite connection type alias used throughout the storage layer.
pub type SqlitePool = Pool<SqliteConnectionManager>;

/// Build the WAL-mode connection pool for the configured database path.
///
/// The pool is intentionally small: there is one stdio MCP client per process, so a handful of
/// connections is enough. WAL plus `busy_timeout` absorb cross-process write contention.
///
/// # Errors
/// Returns an error if the pool cannot establish an initial connection.
pub fn build_pool(cfg: &VaultConfig) -> Result<SqlitePool> {
    let busy_timeout_ms = cfg.busy_timeout_ms;
    let manager = SqliteConnectionManager::file(&cfg.db_path).with_init(move |conn| {
        // `journal_mode` is persistent at the DB level once set; re-asserting is harmless and keeps
        // behavior explicit. `foreign_keys` and `busy_timeout` are per-connection and MUST be set
        // on every connection.
        conn.busy_timeout(std::time::Duration::from_millis(u64::from(busy_timeout_ms)))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        Ok(())
    });

    let pool = Pool::builder().max_size(4).build(manager)?;
    Ok(pool)
}
