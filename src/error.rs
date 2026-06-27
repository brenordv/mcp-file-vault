//! The domain error type.
//!
//! The `rust` skill mandates `anyhow` as the sole error-handling crate, so this crate does **not**
//! depend on `thiserror`. To still satisfy the MCP contract — which needs *discriminable* variants
//! so the assistant can branch deterministically on, e.g., a `Conflict` — [`VaultError`] is a
//! hand-written enum that implements [`std::error::Error`]. Fallible functions return
//! `anyhow::Result<T>`; a domain failure is constructed as a `VaultError` and converted into
//! `anyhow::Error` (which preserves the concrete type). The MCP adapter recovers the variant with
//! [`anyhow::Error::downcast_ref`] and maps it to a structured MCP error. Any error that is *not* a
//! `VaultError` is an internal failure and is surfaced generically.

use std::fmt;

/// A hint returned alongside a [`VaultError::Conflict`] so the caller can re-apply its edit without
/// blindly re-reading the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHint {
    /// The version the caller derived its write from.
    pub base_version: u32,
    /// The version currently stored (what the caller collided with).
    pub current_version: u32,
    /// A line-oriented unified-style diff from the base content to the current content.
    pub diff: String,
}

/// Discriminable domain errors surfaced to the MCP boundary.
///
/// Every variant maps to a stable MCP error `code` in the adapter layer. Storage/IO failures are
/// intentionally *not* represented here — they travel as plain `anyhow::Error` and are reported as
/// internal errors, so low-level details never leak to the assistant verbatim.
#[derive(Debug)]
pub enum VaultError {
    /// No active or archived file exists for `(project, name)`.
    NotFound { project: String, name: String },
    /// The write was derived from a stale version; `current_version` is what is stored now.
    Conflict {
        current_version: u32,
        hint: Option<DiffHint>,
    },
    /// The file exists but is archived; it must be restored before being written.
    Archived { project: String, name: String },
    /// A project or file name violated the allowed charset / traversal rules.
    InvalidName(String),
    /// The requested operation does not apply to the file's format (e.g. `edit_key` on text).
    InvalidFormat(String),
    /// Content exceeded the configured per-call byte limit.
    TooLarge { limit: usize, actual: usize },
    /// The project could not be resolved and must be supplied explicitly.
    AmbiguousProject { tried: Vec<String> },
    /// `edit_section` could not find the requested heading.
    HeadingNotFound { heading: String },
    /// `edit_section` found more than one identical heading.
    AmbiguousHeading { heading: String },
    /// `edit_key` could not resolve the key path in the document.
    KeyPathNotFound { key_path: String },
    /// A destructive operation (`purge`) was attempted without `confirm: true`.
    ConfirmationRequired,
    /// A `parent` link named a file that does not exist in the project.
    ParentNotFound { project: String, parent: String },
    /// A `parent` link would be invalid: self-referential, cross-project, or cycle-forming.
    InvalidParent { reason: String },
    /// A metadata-only update (`set_meta`) was called with no field to change.
    NothingToUpdate,
}

impl VaultError {
    /// A stable, machine-readable error code used by the MCP adapter and by tests. The assistant
    /// branches on these strings, so they must not change casually.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotFound { .. } => "not_found",
            Self::Conflict { .. } => "conflict",
            Self::Archived { .. } => "archived",
            Self::InvalidName(_) => "invalid_name",
            Self::InvalidFormat(_) => "invalid_format",
            Self::TooLarge { .. } => "too_large",
            Self::AmbiguousProject { .. } => "ambiguous_project",
            Self::HeadingNotFound { .. } => "heading_not_found",
            Self::AmbiguousHeading { .. } => "ambiguous_heading",
            Self::KeyPathNotFound { .. } => "key_path_not_found",
            Self::ConfirmationRequired => "confirmation_required",
            Self::ParentNotFound { .. } => "parent_not_found",
            Self::InvalidParent { .. } => "invalid_parent",
            Self::NothingToUpdate => "nothing_to_update",
        }
    }
}

impl fmt::Display for VaultError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound { project, name } => {
                write!(f, "no file named '{name}' in project '{project}'")
            }
            Self::Conflict {
                current_version, ..
            } => write!(
                f,
                "version conflict: the file has changed (current version is {current_version}); \
                 re-read, re-apply your edit, and retry with base_version = {current_version}"
            ),
            Self::Archived { project, name } => write!(
                f,
                "file '{name}' in project '{project}' is archived; restore it before editing"
            ),
            Self::InvalidName(msg) => write!(f, "invalid name: {msg}"),
            Self::InvalidFormat(msg) => write!(f, "invalid format: {msg}"),
            Self::TooLarge { limit, actual } => {
                write!(
                    f,
                    "content is {actual} bytes, which exceeds the {limit}-byte limit"
                )
            }
            Self::AmbiguousProject { tried } => write!(
                f,
                "could not resolve a project (tried: {}); pass `project` explicitly",
                tried.join(", ")
            ),
            Self::HeadingNotFound { heading } => {
                write!(f, "no markdown heading matching '{heading}'")
            }
            Self::AmbiguousHeading { heading } => write!(
                f,
                "heading '{heading}' is ambiguous (appears more than once); make it unique first"
            ),
            Self::KeyPathNotFound { key_path } => {
                write!(f, "key path '{key_path}' was not found in the document")
            }
            Self::ConfirmationRequired => {
                write!(
                    f,
                    "this operation is permanent and requires `confirm: true`"
                )
            }
            Self::ParentNotFound { project, parent } => {
                write!(f, "no parent file named '{parent}' in project '{project}'")
            }
            Self::InvalidParent { reason } => write!(f, "invalid parent link: {reason}"),
            Self::NothingToUpdate => write!(
                f,
                "set_meta requires at least one of `summary`, `tags`, or a parent change"
            ),
        }
    }
}

impl std::error::Error for VaultError {}
