//! Shared, I/O-free value types: validated newtypes, the version/conflict primitives, the content
//! format enum, and a small line-diff helper. Nothing here touches MCP, SQLite, or the filesystem.

pub mod diff;
pub mod format;
pub mod ids;
pub mod version;

pub use diff::line_diff;
pub use format::Format;
pub use ids::{FileName, ProjectName};
pub use version::{ConflictToken, ContentHash, Version};
