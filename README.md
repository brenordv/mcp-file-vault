# Vault MCP

A [Model Context Protocol](https://modelcontextprotocol.io) server that acts as a personal, cross-conversation **file vault**.
Ask an AI assistant to save content by name in one chat and retrieve, list, version, or edit it from any other, without 
configuring filesystem access per project or remembering where things live on disk.

Content is stored as plain text on disk (so you can grep, back up, and sync it with anything), while an SQLite database 
on top provides the things a bare folder can't: a flat namespace, AI-written summaries and tags, immutable versioning,
and safe concurrent access with conflict detection.

## Features

- **Flat namespace.** Save as `draft-letter`, not a path. Uniqueness is `(project, name)`, so the same name can live
under different projects.
- **AI-written summaries & tags.** A one-line `summary` is required on every save; optional `tags` enable filtering.
Listings show them so the assistant can survey the vault cheaply.
- **Keyword search.** Full-text search over name/summary/tags (`vault_list` with a `query`).
- **Immutable versioning.** Every write creates a new version; raw overwrite is impossible. Any prior version is
retrievable, and rollback is just a save of an old version's content.
- **Conflict detection (optimistic concurrency).** Reads return the current version; writes echo the `base_version`
they were derived from. A stale write is rejected as a `Conflict` with a base→current diff hint instead of clobbering
newer content.
- **Structure-aware editing.** Replace a markdown section by heading (`vault_edit_section`) or set a value at a
JSON/YAML key path (`vault_edit_key`) without rewriting the whole file.
- **Soft delete.** `vault_archive` / `vault_restore`; permanent `vault_purge` requires explicit `confirm: true`. By
default purge keeps the on-disk snapshots (renamed with a `DELETED_` prefix) so nothing is lost without a manual sweep;
set `VAULT_MCP_PURGE_DELETE_FILES=true` to delete them.
- **MCP-native.** Files are exposed as `vault://<project>/<name>` resources, plus templated prompts
(`continue-draft`, `summarize-vault`).

## Tools

| Tool                              | Purpose                                                                                |
|-----------------------------------|----------------------------------------------------------------------------------------|
| `vault_save`                      | Save content as a new version (omit `base_version` only for the first save).           |
| `vault_get`                       | Fetch content + metadata; returns `current_version` to use as the next `base_version`. |
| `vault_list`                      | List active files; filter by project, tags, or keyword `query`.                        |
| `vault_append`                    | Append to the end of a file as a new version.                                          |
| `vault_edit_section`              | Replace a markdown section by heading.                                                 |
| `vault_edit_key`                  | Set a JSON/YAML value at a dotted key path.                                            |
| `vault_history`                   | List a file's version history.                                                         |
| `vault_archive` / `vault_restore` | Soft-delete / restore.                                                                 |
| `vault_purge`                     | Permanently remove a file and all versions from the vault (requires `confirm: true`).  |

## Install

Requires a stable Rust toolchain (edition 2021). SQLite is bundled (no system dependency).

```bash
cargo build --release
# binary at target/release/vault-mcp
```

Or install it onto your `PATH`, so the Claude Code command can be a bare `vault-mcp` instead of an absolute path:

```bash
cargo install --path .
# binary at ~/.cargo/bin/vault-mcp
```

## Configure in Claude Code

The recommended setup is **global** (Claude Code's `user` scope), which makes the vault available in every project on
your machine; exactly what a cross-conversation vault is for. Point Claude Code at the release binary you built above:

```bash
claude mcp add --scope user vault -- /absolute/path/to/target/release/vault-mcp
```

- `--scope user` registers the server globally (in `~/.claude.json`) rather than for the current project only. The other
scopes are `local` (default; this project, just you) and `project` (shared via a checked-in `.mcp.json`).
- Everything after `--` is the command Claude Code runs over stdio. Use an **absolute path** to the binary or, if you
ran `cargo install --path .`, just `vault-mcp`.

For a global installation, it's usually best **not** to pin `VAULT_MCP_PROJECT`: with it unset, the server infers the
project from the working directory of each session (with monorepo `<repo>/<app>` detection), so the same global server
namespaces files per project automatically. Set it only when you want every session to share one fixed namespace:

```bash
claude mcp add --scope user --env VAULT_MCP_PROJECT=my-project vault -- /absolute/path/to/target/release/vault-mcp
```

Pass any of the [environment variables](#environment-variables) below with repeated `--env` flags, e.g.:
`--env VAULT_MCP_HOME=/data/vault --env VAULT_MCP_LOG=debug`.

Verify and manage the server:

```bash
claude mcp list           # show configured servers and their status
claude mcp get vault      # inspect the vault server's config
claude mcp remove vault   # remove it
```

### Manual configuration

If you prefer to edit config directly, add the server under the **top-level** `mcpServers` key of `~/.claude.json`
(this is the `user`/global scope; a project-scoped entry would instead live in a `.mcp.json` at the project root):

```json
{
  "mcpServers": {
    "vault": {
      "command": "/absolute/path/to/target/release/vault-mcp",
      "env": {
        "VAULT_MCP_PROJECT": "my-project"
      }
    }
  }
}
```

### Environment variables

| Variable                       | Default             | Meaning                                                                                                                                                                                                      |
|--------------------------------|---------------------|--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `VAULT_MCP_HOME`               | `~/.vault-mcp`      | Store root (database + plain-text snapshots). **Must be on a local filesystem.**                                                                                                                             |
| `VAULT_MCP_PROJECT`            | *(inferred)*        | Explicit project namespace. If unset, the project is derived from the working directory (with monorepo `<repo>/<app>` detection); if it can't be inferred, the server asks you to pass `project` explicitly. |
| `VAULT_MCP_MAX_BYTES`          | `10485760` (10 MiB) | Per-call content size limit.                                                                                                                                                                                 |
| `VAULT_MCP_BUSY_TIMEOUT_MS`    | `5000`              | SQLite busy timeout.                                                                                                                                                                                         |
| `VAULT_MCP_PURGE_DELETE_FILES` | `false`             | When `true`, `vault_purge` deletes the on-disk snapshots. When `false`, purge removes the database record but renames each snapshot with a `DELETED_` prefix, keeping the bytes on disk for manual recovery. |
| `VAULT_MCP_LOG` / `RUST_LOG`   | `info`              | Log filter (logs go to **stderr** only).                                                                                                                                                                     |

## On-disk layout

```
~/.vault-mcp/
├── vault.db                 # SQLite (WAL): source of truth for mapping/metadata/versions/FTS
└── files/
    └── <project>/<name>/        # e.g. monorepo/api/draft-letter
        ├── v0001-<hash>.md      # immutable version snapshots
        ├── v0002-<hash>.md
        └── DELETED_v0003-<hash>.md  # a purged snapshot kept on disk (default purge behavior)
```

## Caveats

- **Plain text only (v1).** No binary/blob content. Semantic search is a v2 item (ADR-0004).
- **SQLite is the source of truth.** The files under `files/` are immutable, read-only snapshots (great for 
grep/backup/sync), but **editing them by hand is not seen by the server**. All edits go through the API.
- **Local filesystem required.** SQLite's cross-process WAL locking is unreliable on network/synced drives; the server
warns at startup if it suspects one.
- **Single-user, local trust model.** No authentication or per-project access control. Any local client can read any
project's files.
- **stdout is reserved for the MCP protocol.** All logs go to stderr.
- **Version snapshots accumulate.** No automatic pruning in v1 (retention control is for a future version); the per-call size limit guards against accidental blow-ups.

## Development

```bash
cargo test                       # unit + integration (incl. concurrency & MCP handshake)
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

The test suite includes a guard that fails if any `println!`/`print!`/`dbg!` appears in `src/` (stdout is the JSON-RPC
channel), and an MCP handshake smoke test asserting stdout carries only valid JSON-RPC.

## Glossary

- `ACL`: Access Control List (Windows/NTFS file permissions)
- `ADR`: Architecture Decision Record (the documents under `.docs/adr`)
- `AI`: Artificial Intelligence (the assistant driving the vault)
- `API`: Application Programming Interface
- `DB`: Database
- `FTS`: Full-Text Search (SQLite's FTS5 keyword index over name/summary/tags)
- `JSON`: JavaScript Object Notation
- `JSON-RPC`: JSON Remote Procedure Call (the wire protocol MCP speaks over stdio)
- `LCS`: Longest Common Subsequence (the algorithm behind the conflict diff hint)
- `MCP`: Model Context Protocol
- `MiB`: Mebibyte (1,048,576 bytes)
- `NTFS`: New Technology File System (the default Windows filesystem)
- `OCC`: Optimistic Concurrency Control
- `OS`: Operating System
- `SDK`: Software Development Kit (here, the `rmcp` MCP SDK)
- `SQL`: Structured Query Language
- `stderr`: Standard Error (the stream all logs are written to)
- `stdio`: Standard Input/Output (the transport between Claude Code and the server)
- `stdout`: Standard Output (reserved exclusively for the JSON-RPC protocol)
- `UNC`: Universal Naming Convention (Windows network paths like `\\server\share`)
- `URI`: Uniform Resource Identifier (e.g. `vault://<project>/<name>`)
- `UTF-8`: 8-bit Unicode Transformation Format (the required text encoding)
- `WAL`: Write-Ahead Logging (SQLite's journaling mode)
- `YAML`: YAML Ain't Markup Language

## License

GPL-3.0-only.