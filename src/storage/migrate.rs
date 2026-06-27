//! Forward-only schema migrations driven by `meta(schema_version)`.
//!
//! Migrations are embedded at compile time and applied in order. Each runs inside a transaction and
//! bumps the stored `schema_version`, so a fresh database reaches the latest version, and re-running
//! is idempotent.

use anyhow::{Context, Result};
use rusqlite::Connection;

use super::pool::SqlitePool;

/// The ordered list of `(version, sql)` migrations. Append new entries; never edit or reorder
/// existing ones.
const MIGRATIONS: &[(i64, &str)] = &[
    (1, include_str!("schema/0001_init.sql")),
    (2, include_str!("schema/0002_hierarchy.sql")),
];

/// Apply every pending migration to the database behind `pool`.
///
/// # Errors
/// Returns an error if a connection cannot be checked out or any migration statement fails.
pub fn run(pool: &SqlitePool) -> Result<()> {
    let mut conn = pool
        .get()
        .context("checking out a connection for migration")?;
    let current = current_version(&conn)?;

    for &(version, sql) in MIGRATIONS {
        if version <= current {
            continue;
        }
        let tx = conn
            .transaction()
            .context("starting migration transaction")?;
        tx.execute_batch(sql)
            .with_context(|| format!("applying migration {version}"))?;
        tx.execute(
            "INSERT INTO meta(key, value) VALUES('schema_version', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [version.to_string()],
        )
        .with_context(|| format!("recording schema_version = {version}"))?;
        tx.commit()
            .with_context(|| format!("committing migration {version}"))?;
        tracing::info!(version, "applied database migration");
    }
    Ok(())
}

/// Read the current `schema_version`, treating a missing `meta` table (brand-new database) as 0.
fn current_version(conn: &Connection) -> Result<i64> {
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .or_else(|err| match err {
            // `meta` does not exist yet, or there is no row — both mean "version 0".
            rusqlite::Error::SqliteFailure(_, _) | rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(other),
        })
        .context("reading schema_version")?;

    match value {
        Some(v) => v.parse::<i64>().context("parsing stored schema_version"),
        None => Ok(0),
    }
}
