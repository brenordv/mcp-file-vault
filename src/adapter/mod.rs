//! The MCP boundary (rmcp).
//! Translates tool, resource, and prompt calls to/from the domain service and serves them
//! over stdio.

pub mod error_map;
pub mod server;
pub mod tools;

pub use server::VaultServer;

use std::path::PathBuf;

use anyhow::{Context, Result};
use rmcp::transport::stdio;
use rmcp::ServiceExt;

use crate::config::VaultConfig;
use crate::service::VaultService;
use crate::storage::Storage;

/// Build the vault server and serve the MCP protocol over stdio until the client disconnects.
///
/// stdout carries only the JSON-RPC stream; all diagnostics go to stderr via `tracing`.
///
/// # Errors
/// Returns an error if configuration, storage initialization, or the MCP transport fails.
pub async fn run() -> Result<()> {
    let cfg = VaultConfig::load().context("loading configuration")?;

    crate::platform::warn_if_non_local(&cfg.home);

    let storage = Storage::open(&cfg).context("opening the vault store")?;

    let service = VaultService::new(storage, cfg);

    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));

    let server = VaultServer::new(service, cwd);

    tracing::info!("vault-mcp ready; serving MCP over stdio");

    let running = server.serve(stdio()).await.context("starting MCP server")?;

    running.waiting().await.context("MCP server run loop")?;

    Ok(())
}
