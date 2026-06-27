//! Serde/JSON-Schema DTOs for the MCP tool surface. These map 1:1 to the tool contracts in
//! Keeping them separate from the handler keeps the wire shape in one place.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::service::{ChildItem, HistoryItem, ListItem};

// ---- inputs ----------------------------------------------------------------

/// Input for `vault_save`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct SaveArgs {
    /// The flat name to save under (e.g. `draft-letter`). No paths.
    pub name: String,
    /// The full content to store as a new version.
    pub content: String,
    /// A one-line, human-readable summary of this version (required; written by the assistant).
    pub summary: String,
    /// The version this write is derived from. Omit **only** for the first-ever save of this name.
    #[serde(default)]
    pub base_version: Option<u32>,
    /// The project namespace. If omitted, it is resolved from the environment / working directory.
    #[serde(default)]
    pub project: Option<String>,
    /// Optional tags for filtering and grouping.
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    /// Content format: one of `text`, `markdown`, `json`, `yaml`. Defaults to `text`.
    #[serde(default)]
    pub format: Option<String>,
    /// Optional parent file name (same project) to link this note under. To change only the parent
    /// of an existing note (or to detach one), use `vault_set_meta` instead.
    #[serde(default)]
    pub parent: Option<String>,
}

/// Input for `vault_set_meta` — a metadata-only update that does **not** resend or change content.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct SetMetaArgs {
    /// The file whose metadata to update.
    pub name: String,
    /// The project namespace. If omitted, it is resolved from the environment / working directory.
    #[serde(default)]
    pub project: Option<String>,
    /// New one-line summary. Omit to leave the summary unchanged.
    #[serde(default)]
    pub summary: Option<String>,
    /// New complete tag set (replaces the existing tags). Omit to leave tags unchanged.
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    /// Parent file name (same project) to link this note under. Omit to leave the parent unchanged;
    /// to detach the note instead, set `clear_parent: true`.
    #[serde(default)]
    pub parent: Option<String>,
    /// Set to `true` to detach the note from its parent (make it top-level). Takes precedence over
    /// `parent`.
    #[serde(default)]
    pub clear_parent: bool,
    /// Optional staleness guard: if given and it does not match the current version, the update is
    /// rejected as a conflict. A metadata update never bumps the version.
    #[serde(default)]
    pub base_version: Option<u32>,
}

/// Input for `vault_get`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetArgs {
    pub name: String,
    #[serde(default)]
    pub project: Option<String>,
    /// A specific version to fetch. Defaults to the current version.
    #[serde(default)]
    pub version: Option<u32>,
}

/// Input for `vault_list`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ListArgs {
    #[serde(default)]
    pub project: Option<String>,
    /// Only return files carrying all of these tags.
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    /// Keyword query over name/summary/tags (FTS).
    #[serde(default)]
    pub query: Option<String>,
}

/// Input for `vault_append`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct AppendArgs {
    pub name: String,
    /// Content to append to the end of the current version.
    pub content: String,
    /// The version this append is derived from (for conflict detection).
    pub base_version: u32,
    #[serde(default)]
    pub project: Option<String>,
}

/// Input for `vault_edit_section` (markdown only).
#[derive(Debug, Deserialize, JsonSchema)]
pub struct EditSectionArgs {
    pub name: String,
    /// The heading text whose body should be replaced (without leading `#`).
    pub heading: String,
    /// The new body for that section.
    pub content: String,
    pub base_version: u32,
    #[serde(default)]
    pub project: Option<String>,
}

/// Input for `vault_edit_key` (JSON/YAML only).
#[derive(Debug, Deserialize, JsonSchema)]
pub struct EditKeyArgs {
    pub name: String,
    /// Dotted path to the value to set (e.g. `server.port`).
    pub key_path: String,
    /// The new value (any JSON value).
    pub value: serde_json::Value,
    pub base_version: u32,
    #[serde(default)]
    pub project: Option<String>,
}

/// Input for `vault_history`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct HistoryArgs {
    pub name: String,
    #[serde(default)]
    pub project: Option<String>,
}

/// Input for `vault_archive` / `vault_restore`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct NameArgs {
    pub name: String,
    #[serde(default)]
    pub project: Option<String>,
}

/// Input for `vault_purge` — permanent; requires explicit confirmation.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct PurgeArgs {
    pub name: String,
    #[serde(default)]
    pub project: Option<String>,
    /// Must be `true` to actually delete. Any other value is rejected before deletion.
    #[serde(default)]
    pub confirm: bool,
}

// ---- outputs ---------------------------------------------------------------

/// Result of a versioned write (`save`/`append`/`edit_*`).
#[derive(Debug, Serialize, JsonSchema)]
pub struct SaveOut {
    pub version: u32,
    pub content_hash: String,
}

/// Result of `vault_get`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct GetOut {
    pub content: String,
    pub summary: String,
    pub tags: Vec<String>,
    pub format: String,
    /// The version returned.
    pub version: u32,
    pub content_hash: String,
    /// The file's current version — pass this back as `base_version` on your next write.
    pub current_version: u32,
    pub archived: bool,
    /// The parent note's name, if this note is linked under one; `null` for top-level notes.
    pub parent: Option<String>,
    /// The note's active children (related notes linked under it), as lightweight metadata rows.
    pub children: Vec<ChildOut>,
}

/// One related child note in a `vault_get` result.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ChildOut {
    pub name: String,
    pub summary: String,
}

/// Result of `vault_set_meta`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SetMetaOut {
    pub ok: bool,
    /// The file's current version (a metadata update does not change it).
    pub current_version: u32,
}

/// One row in a `vault_list` result.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ListItemOut {
    pub name: String,
    pub project: String,
    pub summary: String,
    pub tags: Vec<String>,
    pub current_version: u32,
    pub updated_at: i64,
    /// The parent note's name, if this note is linked under one; `null` for top-level notes.
    pub parent: Option<String>,
}

/// Result of `vault_list`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ListOut {
    pub items: Vec<ListItemOut>,
}

/// One row in a `vault_history` result.
#[derive(Debug, Serialize, JsonSchema)]
pub struct HistoryItemOut {
    pub version: u32,
    pub op: String,
    pub summary: String,
    pub byte_size: u64,
    pub content_hash: String,
    pub created_at: i64,
}

/// Result of `vault_history`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct HistoryOut {
    pub versions: Vec<HistoryItemOut>,
}

/// Result of a lifecycle action (`archive`/`restore`/`purge`).
#[derive(Debug, Serialize, JsonSchema)]
pub struct StatusOut {
    pub ok: bool,
    pub message: String,
}

impl From<ListItem> for ListItemOut {
    fn from(item: ListItem) -> Self {
        Self {
            name: item.name,
            project: item.project,
            summary: item.summary,
            tags: item.tags,
            current_version: item.current_version,
            updated_at: item.updated_at,
            parent: item.parent,
        }
    }
}

impl From<ChildItem> for ChildOut {
    fn from(item: ChildItem) -> Self {
        Self {
            name: item.name,
            summary: item.summary,
        }
    }
}

impl From<HistoryItem> for HistoryItemOut {
    fn from(item: HistoryItem) -> Self {
        Self {
            version: item.version,
            op: item.op.as_str().to_string(),
            summary: item.summary,
            byte_size: item.byte_size as u64,
            content_hash: item.content_hash.as_hex().to_string(),
            created_at: item.created_at,
        }
    }
}
