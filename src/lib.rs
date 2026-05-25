//! Vault MCP — a Model Context Protocol server that acts as a personal, cross-conversation file
//! vault with immutable versioning, optimistic-concurrency conflict detection, and structure-aware
//! editing.
//!
//! The crate is a layered monolith — `adapter → service → storage` — with dependencies pointing
//! strictly inward (architecture §2). The library exposes the layers so the domain and storage can
//! be tested without an MCP client; `main.rs` is a thin stdio bootstrap.

pub mod adapter;
pub mod config;
pub mod domain;
pub mod error;
pub mod platform;
pub mod service;
pub mod storage;
