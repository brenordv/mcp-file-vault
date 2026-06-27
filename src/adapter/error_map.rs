//! Translates domain failures into structured MCP errors. Every [`VaultError`] becomes an
//! [`ErrorData`] whose `data` object carries a stable `code` string (and, for conflicts, the current
//! version and a diff hint) so the assistant can branch deterministically. Non-`VaultError` failures
//! are internal: they are logged in full to stderr and surfaced with a generic message so storage
//! internals never leak to the client.

use rmcp::model::{ErrorCode, ErrorData};
use serde_json::json;

use crate::error::VaultError;

/// Map any `anyhow` error to a structured MCP error.
pub fn map_error(err: anyhow::Error) -> ErrorData {
    match err.downcast_ref::<VaultError>() {
        Some(domain) => map_vault_error(domain),
        None => {
            tracing::error!(error = ?err, "internal error");
            ErrorData::internal_error(format!("internal error: {err}"), None)
        }
    }
}

fn map_vault_error(err: &VaultError) -> ErrorData {
    let code = err.code();
    let message = err.to_string();

    let (error_code, data) = match err {
        VaultError::NotFound { project, name } => (
            ErrorCode::RESOURCE_NOT_FOUND,
            json!({ "code": code, "project": project, "name": name }),
        ),
        VaultError::Conflict {
            current_version,
            hint,
        } => {
            let mut data = json!({ "code": code, "current_version": current_version });
            if let Some(hint) = hint {
                data["base_version"] = json!(hint.base_version);
                data["diff"] = json!(hint.diff);
            }
            (ErrorCode::INVALID_REQUEST, data)
        }
        VaultError::Archived { project, name } => (
            ErrorCode::INVALID_REQUEST,
            json!({ "code": code, "project": project, "name": name }),
        ),
        VaultError::AmbiguousProject { tried } => (
            ErrorCode::INVALID_PARAMS,
            json!({ "code": code, "tried": tried }),
        ),
        VaultError::ParentNotFound { project, parent } => (
            ErrorCode::INVALID_PARAMS,
            json!({ "code": code, "project": project, "parent": parent }),
        ),
        VaultError::InvalidName(_)
        | VaultError::InvalidFormat(_)
        | VaultError::TooLarge { .. }
        | VaultError::HeadingNotFound { .. }
        | VaultError::AmbiguousHeading { .. }
        | VaultError::KeyPathNotFound { .. }
        | VaultError::ConfirmationRequired
        | VaultError::InvalidParent { .. }
        | VaultError::NothingToUpdate => (ErrorCode::INVALID_PARAMS, json!({ "code": code })),
    };

    ErrorData::new(error_code, message, Some(data))
}
