//! Shared helpers for integration tests: build a [`VaultService`] over an isolated temp store.
#![allow(dead_code)]

use tempfile::TempDir;
use vault_mcp::config::VaultConfig;
use vault_mcp::domain::{FileName, ProjectName};
use vault_mcp::service::VaultService;
use vault_mcp::storage::Storage;

/// A service backed by a fresh temp store. The returned [`TempDir`] must be kept alive for the
/// duration of the test (dropping it deletes the store).
pub fn temp_service() -> (VaultService, TempDir) {
    temp_service_with(|_| {})
}

/// Like [`temp_service`] but lets the caller tweak the config (e.g. shrink `max_content_bytes`).
pub fn temp_service_with(tweak: impl FnOnce(&mut VaultConfig)) -> (VaultService, TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut cfg = VaultConfig::with_home(dir.path().to_path_buf()).expect("config");
    tweak(&mut cfg);
    let storage = Storage::open(&cfg).expect("open store");
    let service = VaultService::new(storage, cfg);
    (service, dir)
}

/// Open a second, independent service against the same store directory — approximates a second OS
/// process (its own pool and connections) sharing one on-disk store.
pub fn reopen_service(dir: &TempDir) -> VaultService {
    let cfg = VaultConfig::with_home(dir.path().to_path_buf()).expect("config");
    let storage = Storage::open(&cfg).expect("reopen store");
    VaultService::new(storage, cfg)
}

#[must_use]
pub fn project(name: &str) -> ProjectName {
    ProjectName::try_from(name).expect("valid project")
}

#[must_use]
pub fn file_name(name: &str) -> FileName {
    FileName::try_from(name).expect("valid file name")
}
