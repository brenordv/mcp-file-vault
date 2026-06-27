//! The MCP boundary: wires the [`VaultService`] to `rmcp` tools, resources, and prompts over stdio.
//!
//! Every tool runs the synchronous storage/service work inside [`tokio::task::spawn_blocking`]
//! so the async executor is never blocked on `rusqlite`/filesystem calls. The service is cloned
//! (cheap, using `Arc`) into each blocking closure.

use std::path::PathBuf;
use std::str::FromStr;

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    AnnotateAble, ErrorData, GetPromptRequestParams, GetPromptResult, Implementation,
    ListPromptsResult, ListResourcesResult, PaginatedRequestParams, PromptMessage,
    PromptMessageRole, RawResource, ReadResourceRequestParams, ReadResourceResult,
    ResourceContents, ServerCapabilities, ServerInfo,
};
use rmcp::service::RequestContext;
use rmcp::{
    prompt, prompt_handler, prompt_router, tool, tool_handler, tool_router, Json, RoleServer,
    ServerHandler,
};
use serde::Deserialize;

use super::error_map::map_error;
use super::tools::{
    AppendArgs, ChildOut, EditKeyArgs, EditSectionArgs, GetArgs, GetOut, HistoryArgs,
    HistoryItemOut, HistoryOut, ListArgs, ListItemOut, ListOut, NameArgs, PurgeArgs, SaveArgs,
    SaveOut, SetMetaArgs, SetMetaOut, StatusOut,
};
use crate::domain::{FileName, Format, ProjectName};
use crate::service::{
    AppendReq, EditKeyReq, EditSectionReq, GetReq, HistoryReq, ListReq, NameRef, ParentUpdate,
    PurgeReq, SaveReq, SetMetaReq, VaultService,
};

/// The `rmcp` server handler. Holds the domain service and the process working directory used for
/// project resolution.
#[derive(Clone)]
pub struct VaultServer {
    /// The domain service that handles every operation; cloned cheaply into each `spawn_blocking` closure.
    service: VaultService,

    /// Process working directory, captured at startup, used to infer the project when none is given.
    cwd: PathBuf,
}

impl VaultServer {
    /// Build the handler over a service, capturing the current working directory for project
    /// inference.
    #[must_use]
    pub fn new(service: VaultService, cwd: PathBuf) -> Self {
        Self { service, cwd }
    }
}

/// Run synchronous work off the async executor, mapping panics and domain errors to MCP errors.
async fn blocking<F, T>(f: F) -> Result<T, ErrorData>
where
    F: FnOnce() -> anyhow::Result<T> + Send + 'static,
    T: Send + 'static,
{
    match tokio::task::spawn_blocking(f).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(err)) => Err(map_error(err)),
        Err(join) => Err(ErrorData::internal_error(
            format!("background task failed: {join}"),
            None,
        )),
    }
}

/// Parse an optional format string, defaulting to text.
fn parse_format(raw: Option<&str>) -> anyhow::Result<Format> {
    match raw {
        Some(s) => Ok(Format::from_str(s)?),
        None => Ok(Format::default()),
    }
}

/// Map the `parent`/`clear_parent` arguments into a [`ParentUpdate`], validating any supplied parent
/// name against the same charset rules as every other name. `clear` takes precedence over `parent`.
fn parent_update(parent: Option<String>, clear: bool) -> anyhow::Result<ParentUpdate> {
    if clear {
        return Ok(ParentUpdate::Clear);
    }
    match parent {
        Some(p) => Ok(ParentUpdate::Set(
            FileName::try_from(p.as_str())?.as_str().to_string(),
        )),
        None => Ok(ParentUpdate::Leave),
    }
}

#[tool_router]
impl VaultServer {
    /// Save content under a flat name, creating a new immutable version. Omit `base_version` only for
    /// the first-ever save of a name; otherwise pass the version you last read so stale writes are
    /// rejected as conflicts. To change only the summary, tags, or parent of an existing note, use
    /// `vault_set_meta` instead — you do not need to resend `content`.
    #[tool(name = "vault_save")]
    async fn vault_save(
        &self,
        Parameters(args): Parameters<SaveArgs>,
    ) -> Result<Json<SaveOut>, ErrorData> {
        let service = self.service.clone();

        let cwd = self.cwd.clone();

        let out = blocking(move || {
            let project = service.resolve_project(args.project.as_deref(), &cwd)?;

            let name = FileName::try_from(args.name.as_str())?;

            let format = parse_format(args.format.as_deref())?;

            let resp = service.save(SaveReq {
                project,
                name,
                content: args.content,
                summary: args.summary,
                base_version: args.base_version,
                tags: args.tags,
                format,
                parent: parent_update(args.parent, false)?,
            })?;

            Ok(SaveOut {
                version: resp.version,
                content_hash: resp.content_hash,
            })
        })
        .await?;

        Ok(Json(out))
    }

    /// Update only a note's metadata — `summary`, `tags`, and/or `parent` — without resending or
    /// changing its content. This does **not** create a new version. Provide at least one of
    /// `summary`, `tags`, or a parent change. Set `clear_parent: true` to detach a note from its
    /// parent (top-level); otherwise `parent` links it under the named note in the same project.
    #[tool(name = "vault_set_meta")]
    async fn vault_set_meta(
        &self,
        Parameters(args): Parameters<SetMetaArgs>,
    ) -> Result<Json<SetMetaOut>, ErrorData> {
        let service = self.service.clone();

        let cwd = self.cwd.clone();

        let out = blocking(move || {
            let project = service.resolve_project(args.project.as_deref(), &cwd)?;

            let name = FileName::try_from(args.name.as_str())?;

            // `clear_parent` takes precedence; otherwise a provided `parent` is validated and links,
            // and an omitted one leaves the existing link untouched.
            let parent = parent_update(args.parent, args.clear_parent)?;

            let current_version = service.set_meta(SetMetaReq {
                project,
                name,
                summary: args.summary,
                tags: args.tags,
                parent,
                base_version: args.base_version,
            })?;

            Ok(SetMetaOut {
                ok: true,
                current_version,
            })
        })
        .await?;

        Ok(Json(out))
    }

    /// Fetch a file's content and metadata. Returns `current_version`, and pass it back as
    /// `base_version` on your next write.
    #[tool(name = "vault_get")]
    async fn vault_get(
        &self,
        Parameters(args): Parameters<GetArgs>,
    ) -> Result<Json<GetOut>, ErrorData> {
        let service = self.service.clone();

        let cwd = self.cwd.clone();

        let out = blocking(move || {
            let project = service.resolve_project(args.project.as_deref(), &cwd)?;

            let name = FileName::try_from(args.name.as_str())?;

            let resp = service.get(GetReq {
                project,
                name,
                version: args.version,
            })?;

            Ok(GetOut {
                content: resp.content,
                summary: resp.summary,
                tags: resp.tags,
                format: resp.format.as_str().to_string(),
                version: resp.version,
                content_hash: resp.content_hash,
                current_version: resp.current_version,
                archived: resp.archived,
                parent: resp.parent,
                children: resp.children.into_iter().map(ChildOut::from).collect(),
            })
        })
        .await?;

        Ok(Json(out))
    }

    /// List active files with their summaries and tags. Optionally filter by project, required tags,
    /// or a keyword query (full-text over name/summary/tags).
    #[tool(name = "vault_list")]
    async fn vault_list(
        &self,
        Parameters(args): Parameters<ListArgs>,
    ) -> Result<Json<ListOut>, ErrorData> {
        let service = self.service.clone();

        let cwd = self.cwd.clone();

        let out = blocking(move || {
            let project = match args.project.as_deref() {
                Some(p) => Some(service.resolve_project(Some(p), &cwd)?),
                None => None,
            };

            let items = service.list(ListReq {
                project,
                tags: args.tags.unwrap_or_default(),
                query: args.query,
            })?;

            Ok(ListOut {
                items: items.into_iter().map(ListItemOut::from).collect(),
            })
        })
        .await?;

        Ok(Json(out))
    }

    /// Append content to the end of a file as a new version. Distinct from save — for logs, running
    /// notes, and lists.
    #[tool(name = "vault_append")]
    async fn vault_append(
        &self,
        Parameters(args): Parameters<AppendArgs>,
    ) -> Result<Json<SaveOut>, ErrorData> {
        let service = self.service.clone();

        let cwd = self.cwd.clone();

        let out = blocking(move || {
            let project = service.resolve_project(args.project.as_deref(), &cwd)?;

            let name = FileName::try_from(args.name.as_str())?;

            let resp = service.append(AppendReq {
                project,
                name,
                content: args.content,
                base_version: args.base_version,
            })?;
            Ok(SaveOut {
                version: resp.version,
                content_hash: resp.content_hash,
            })
        })
        .await?;

        Ok(Json(out))
    }

    /// Replace the body of a markdown section by heading, leaving the rest of the document byte-for-
    /// byte intact. Markdown files only.
    #[tool(name = "vault_edit_section")]
    async fn vault_edit_section(
        &self,
        Parameters(args): Parameters<EditSectionArgs>,
    ) -> Result<Json<SaveOut>, ErrorData> {
        let service = self.service.clone();

        let cwd = self.cwd.clone();

        let out = blocking(move || {
            let project = service.resolve_project(args.project.as_deref(), &cwd)?;

            let name = FileName::try_from(args.name.as_str())?;

            let resp = service.edit_section(EditSectionReq {
                project,
                name,
                heading: args.heading,
                content: args.content,
                base_version: args.base_version,
            })?;
            Ok(SaveOut {
                version: resp.version,
                content_hash: resp.content_hash,
            })
        })
        .await?;

        Ok(Json(out))
    }

    /// Set a value at a dotted key path in a JSON or YAML file without rewriting the rest. JSON/YAML
    /// files only.
    #[tool(name = "vault_edit_key")]
    async fn vault_edit_key(
        &self,
        Parameters(args): Parameters<EditKeyArgs>,
    ) -> Result<Json<SaveOut>, ErrorData> {
        let service = self.service.clone();

        let cwd = self.cwd.clone();

        let out = blocking(move || {
            let project = service.resolve_project(args.project.as_deref(), &cwd)?;

            let name = FileName::try_from(args.name.as_str())?;

            let resp = service.edit_key(EditKeyReq {
                project,
                name,
                key_path: args.key_path,
                value: args.value,
                base_version: args.base_version,
            })?;

            Ok(SaveOut {
                version: resp.version,
                content_hash: resp.content_hash,
            })
        })
        .await?;

        Ok(Json(out))
    }

    /// List the full version history of a file, newest first.
    #[tool(name = "vault_history")]
    async fn vault_history(
        &self,
        Parameters(args): Parameters<HistoryArgs>,
    ) -> Result<Json<HistoryOut>, ErrorData> {
        let service = self.service.clone();

        let cwd = self.cwd.clone();

        let out = blocking(move || {
            let project = service.resolve_project(args.project.as_deref(), &cwd)?;

            let name = FileName::try_from(args.name.as_str())?;

            let versions = service.history(HistoryReq { project, name })?;

            Ok(HistoryOut {
                versions: versions.into_iter().map(HistoryItemOut::from).collect(),
            })
        })
        .await?;

        Ok(Json(out))
    }

    /// Archive a file (soft delete). It disappears from listings but is fully recoverable.
    #[tool(name = "vault_archive")]
    async fn vault_archive(
        &self,
        Parameters(args): Parameters<NameArgs>,
    ) -> Result<Json<StatusOut>, ErrorData> {
        let service = self.service.clone();

        let cwd = self.cwd.clone();

        let out = blocking(move || {
            let project = service.resolve_project(args.project.as_deref(), &cwd)?;

            let name = FileName::try_from(args.name.as_str())?;

            service.archive(NameRef { project, name })?;

            Ok(StatusOut {
                ok: true,
                message: "archived".to_string(),
            })
        })
        .await?;

        Ok(Json(out))
    }

    /// Restore a previously archived file.
    #[tool(name = "vault_restore")]
    async fn vault_restore(
        &self,
        Parameters(args): Parameters<NameArgs>,
    ) -> Result<Json<StatusOut>, ErrorData> {
        let service = self.service.clone();

        let cwd = self.cwd.clone();

        let out = blocking(move || {
            let project = service.resolve_project(args.project.as_deref(), &cwd)?;

            let name = FileName::try_from(args.name.as_str())?;

            service.restore(NameRef { project, name })?;

            Ok(StatusOut {
                ok: true,
                message: "restored".to_string(),
            })
        })
        .await?;

        Ok(Json(out))
    }

    /// Permanently delete a file and all its versions. Irreversible — requires `confirm: true`.
    #[tool(name = "vault_purge")]
    async fn vault_purge(
        &self,
        Parameters(args): Parameters<PurgeArgs>,
    ) -> Result<Json<StatusOut>, ErrorData> {
        let service = self.service.clone();

        let cwd = self.cwd.clone();

        let out = blocking(move || {
            let project = service.resolve_project(args.project.as_deref(), &cwd)?;

            let name = FileName::try_from(args.name.as_str())?;

            service.purge(PurgeReq {
                project,
                name,
                confirm: args.confirm,
            })?;

            Ok(StatusOut {
                ok: true,
                message: "purged".to_string(),
            })
        })
        .await?;

        Ok(Json(out))
    }
}

/// Arguments for the `continue-draft` prompt.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ContinueDraftArgs {
    /// The name of the draft to continue.
    pub name: String,
    /// The project namespace (optional; resolved from the environment if omitted).
    #[serde(default)]
    pub project: Option<String>,
}

/// Arguments for the `summarize-vault` prompt.
#[derive(Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct SummarizeVaultArgs {
    /// Restrict the summary to a single project (optional).
    #[serde(default)]
    pub project: Option<String>,
}

#[prompt_router]
impl VaultServer {
    /// Continue a draft stored in the vault: loads the current content and asks the model to keep
    /// writing from where it left off.
    #[prompt(name = "continue-draft")]
    async fn continue_draft(
        &self,
        Parameters(args): Parameters<ContinueDraftArgs>,
    ) -> Result<Vec<PromptMessage>, ErrorData> {
        let service = self.service.clone();

        let cwd = self.cwd.clone();

        let text = blocking(move || {
            let project = service.resolve_project(args.project.as_deref(), &cwd)?;

            let name = FileName::try_from(args.name.as_str())?;

            let resp = service.get(GetReq {
                project,
                name,
                version: None,
            })?;

            Ok(format!(
                "Here is the current draft (version {}). Continue it from where it leaves off, \
                 preserving voice and intent. Do not repeat what is already written.\n\n{}",
                resp.version, resp.content
            ))
        })
        .await?;

        Ok(vec![PromptMessage::new_text(PromptMessageRole::User, text)])
    }

    /// Summarize the current contents of the vault (optionally for one project) so the user can see
    /// what is available at a glance.
    #[prompt(name = "summarize-vault")]
    async fn summarize_vault(
        &self,
        Parameters(args): Parameters<SummarizeVaultArgs>,
    ) -> Result<Vec<PromptMessage>, ErrorData> {
        let service = self.service.clone();

        let cwd = self.cwd.clone();

        let text = blocking(move || {
            let project = match args.project.as_deref() {
                Some(p) => Some(service.resolve_project(Some(p), &cwd)?),
                None => None,
            };

            let items = service.list(ListReq {
                project,
                tags: Vec::new(),
                query: None,
            })?;

            let mut body = String::from(
                "Summarize the following vault items for the user, grouping related ones:\n\n",
            );

            if items.is_empty() {
                body.push_str("(the vault is empty)");
            }

            for item in items {
                body.push_str(&format!(
                    "- {}/{} (v{}): {}\n",
                    item.project, item.name, item.current_version, item.summary
                ));
            }
            Ok(body)
        })
        .await?;
        Ok(vec![PromptMessage::new_text(PromptMessageRole::User, text)])
    }
}

#[tool_handler]
#[prompt_handler]
impl ServerHandler for VaultServer {
    fn get_info(&self) -> ServerInfo {
        let capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_resources()
            .enable_prompts()
            .build();
        // Use *this* crate's build env for the server identity. `Implementation::from_build_env`
        // would report `rmcp` (it captures the SDK crate's package metadata).
        ServerInfo::new(capabilities)
            .with_server_info(Implementation::new(
                env!("CARGO_PKG_NAME"),
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(
                "A personal, cross-conversation file vault. Save content by name with a one-line \
                 summary; retrieve, list, version, and edit it from any chat. Writes use optimistic \
                 concurrency: pass the `base_version` you read, and re-read on a conflict. To change \
                 only a note's summary, tags, or parent, use `vault_set_meta` — you never need to \
                 resend content. Notes can be organized hierarchically: link a child note under a \
                 main note via `parent`, and `vault_get` returns a note's parent and children so you \
                 can split a large note into smaller related ones.",
            )
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        let service = self.service.clone();
        let resources = blocking(move || {
            let items = service.list(ListReq::default())?;
            Ok(items
                .into_iter()
                .map(|item| {
                    let uri = format!("vault://{}/{}", item.project, item.name);
                    RawResource::new(uri, item.name)
                        .with_description(item.summary)
                        .no_annotation()
                })
                .collect::<Vec<_>>())
        })
        .await?;
        Ok(ListResourcesResult::with_all_items(resources))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResult, ErrorData> {
        let uri = request.uri.clone();
        let service = self.service.clone();
        let contents = blocking(move || {
            let (project, name) = parse_vault_uri(&uri)?;
            let resp = service.get(GetReq {
                project,
                name,
                version: None,
            })?;
            Ok(vec![ResourceContents::text(resp.content, uri)])
        })
        .await?;
        Ok(ReadResourceResult::new(contents))
    }
}

/// Parse a `vault://<project>/<name>` URI into its validated components. The project may itself
/// contain `/` (monorepo `repo/app`), so the file name is taken as the final path segment.
fn parse_vault_uri(uri: &str) -> anyhow::Result<(ProjectName, FileName)> {
    let rest = uri.strip_prefix("vault://").ok_or_else(|| {
        crate::error::VaultError::InvalidName(format!("'{uri}' is not a vault:// URI"))
    })?;
    let (project, name) = rest.rsplit_once('/').ok_or_else(|| {
        crate::error::VaultError::InvalidName(format!(
            "vault URI '{uri}' must be vault://<project>/<name>"
        ))
    })?;
    Ok((ProjectName::try_from(project)?, FileName::try_from(name)?))
}
