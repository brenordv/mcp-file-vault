> [!IMPORTANT]
> I'm retiring this project in favor of this C# port I made: [file vault](https://github.com/brenordv/mcp-toolset/tree/master/src/RaccoonNinja.McpToolset.Server.FileVault) 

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
- **Metadata-only updates.** Change a note's summary, tags, or parent with `vault_set_meta`; no need to resend
`content`, and no new version is created.
- **Hierarchical notes.** Link a child note under a main note (`parent`) to split a large note into smaller related
ones; `vault_get` returns a note's parent and its children so an agent can discover related notes at a glance.
- **Soft delete.** `vault_archive` / `vault_restore`; permanent `vault_purge` requires explicit `confirm: true`. By
default purge keeps the on-disk snapshots (renamed with a `DELETED_` prefix) so nothing is lost without a manual sweep;
set `VAULT_MCP_PURGE_DELETE_FILES=true` to delete them.
- **MCP-native.** Files are exposed as `vault://<project>/<name>` resources, plus templated prompts
(`continue-draft`, `summarize-vault`).

## Tools

| Tool                              | Purpose                                                                                         |
|-----------------------------------|-------------------------------------------------------------------------------------------------|
| `vault_save`                      | Save content as a new version (omit `base_version` only for the first save; optional `parent`). |
| `vault_set_meta`                  | Update summary / tags / parent only — no content resend, no new version.                        |
| `vault_get`                       | Fetch content + metadata, including `parent` and `children`; returns `current_version`.         |
| `vault_list`                      | List active files (with `parent`); filter by project, tags, or keyword `query`.                 |
| `vault_append`                    | Append to the end of a file as a new version.                                                   |
| `vault_edit_section`              | Replace a markdown section by heading.                                                          |
| `vault_edit_key`                  | Set a JSON/YAML value at a dotted key path.                                                     |
| `vault_history`                   | List a file's version history.                                                                  |
| `vault_archive` / `vault_restore` | Soft-delete / restore.                                                                          |
| `vault_purge`                     | Permanently remove a file and all versions from the vault (requires `confirm: true`).           |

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

## Prompt suggestion
To help you configure your AI Agent to use it, here's a prompt suggestion that you can place on your `CLAUDE.md` file
or whatever general/global file your agent uses.

````markdown
# Cross-Project Lessons (vault)

A persistent, cross-project knowledge base lives in the `vault` MCP server under the **pinned namespace `project: "lessons"`**.
Always pass `project: "lessons"` explicitly on every lesson read and write — never let it default to the working-directory namespace, or lessons get siloed per-project and defeat the purpose.

## Before planning — ALWAYS read first

Before producing any plan, strategy, design, or architectural decision, query the vault for relevant prior lessons:

1. `vault_list` with `project: "lessons"` and either a `query` (keywords from the task) or concept `tags`. Pull the topic, not the tech — for a Python test task, search `tags: ["testing"]`, not `["pytest"]`.
2. **Triage on summaries first.** `vault_list` returns names, summaries, and `parent` links; scan those and only `vault_get` the handful that look directly applicable. Don't fetch everything that matched.
3. **Follow the hierarchy when you land on one.** `vault_get` returns the note's `parent` and active `children`. A child may be the tech-specific application you actually need; a parent may state the general principle a child is just one instance of. Read the family, not just the node.
4. Factor relevant lessons into the plan.

Do the lookup silently. **Disclose any lesson that materially shaped your answer** — changed the approach, ruled out an option, or contradicted what you would otherwise have done. "Materially" is the test, not "when convenient."

**If a lesson conflicts with what you were about to do:**

- In the common case, follow the lesson and say so.
- If you genuinely believe the lesson is outdated or wrong given current information, surface the conflict to the user and propose an update. Never silently ignore a lesson; never blindly follow one you have specific reason to doubt.

## When to write — capture lessons automatically

Save a lesson, without being asked, whenever:

- The user **corrects** you (a wrong assumption, a rejected approach, a "no, do it this way").
- You hit a **gotcha** that cost real time and would recur on other projects.
- The user states a **durable preference** about how they want work done.
- You discover a **non-obvious principle** worth reusing elsewhere.

**Filter test — a lesson must pass both:**

1. **Durable.** Would still apply six months from now on a different project.
2. **Non-obvious.** A competent practitioner wouldn't already do this by default.

If it fails either, skip the save. A correction like "use 4 spaces" is real but fails non-obviousness; a one-off project quirk is real but fails durability.

Do NOT save: project-specific trivia already recorded in that repo's code, `CLAUDE.md`, or git history, or one-off facts that only matter to the current conversation.

Before saving, `vault_list project: "lessons"` and check for an existing lesson on the same idea. Pick the right write based on what's actually changing:

- **Metadata only — the summary or tags need to be sharper, or the parent link needs to change.** Use `vault_set_meta`. No `content` resend, no new version. This is the cheap way to keep discovery working as you learn what surfaces well in retrieval. Use it freely.
- **Body changes — new insight, clarified Why/How, corrected Origin.** Read `current_version`, then `vault_save` with that `base_version`. New version, full history retained.
- **Related but distinct — a tech-specific application of an existing general lesson.** Save it as a **child** of the general lesson by passing `parent: "<general-lesson-name>"` on `vault_save`. Don't duplicate the principle; let the child carry the specifics and the parent stay general.

## How to write — generalize, then tag for retrieval

**State the lesson at the most general level that's still true.** Put the principle in the summary and body; relegate tech-specific origin and application to a **child** note. A lesson learned via xUnit about test isolation is a *testing* lesson, not a C# lesson.

If a lesson is genuinely tech-specific and generalizing it would require mental gymnastics that make little sense, **keep the content specific but still tag a concept**. An Azure Functions cold-start workaround stays Azure-specific in its body, but tags as `performance` + `azure` — never `azure` alone. The content can be specific; the tagging must always include a concept layer so the lesson is discoverable cross-stack.

### Splitting with parent/child

When a lesson grows past one principle, split rather than stuff:

- The **parent** carries the general, language-agnostic principle (`name: lesson-<concept-slug>`).
- Each **child** carries one tech-specific application or origin (`name: lesson-<concept>-<stack>`), linked via `parent` at save time.

This works because `vault_get` returns both directions of the link, so reading either end surfaces the rest. Keep parents lean: if the parent's body would just enumerate the children, let the children speak for themselves and keep the parent to the principle.

To retro-link an existing top-level lesson under a new parent, use `vault_set_meta` with `parent: "<name>"` — no rewrite, no new version. To detach, pass `clear_parent: true`. Self-links and cycles are rejected. Purging a parent orphans its children (they become top-level) rather than cascading, so reorganizing is safe.

### Fields

- **name**: `lesson-<kebab-slug>` (e.g. `lesson-test-isolation-shared-state`)
- **summary**: one line, language-agnostic statement of the principle.
- **format**: `markdown`
- **parent** (optional): name of a more-general lesson this one specializes.
- **content** template:

```
## Lesson
<the general principle, phrased so it transfers across languages/stacks>

**Why:** <the reasoning, so future-you can judge when it applies>
**How to apply:** <concrete actionable guidance>
**Origin:** <what happened — the correction/gotcha — and on which stack>
```

### Tagging convention (layered — never tag-lock)

Apply tags in three layers; **always include layers 1 and 2**, add layer 3 only as extra:

1. **Kind** (always): one of `correction`, `gotcha`, `preference`, `principle`, `workflow`.
2. **Concept** (always, language-agnostic): the transferable topic — `testing`, `error-handling`, `concurrency`, `api-design`, `security`, `performance`, `logging`, `git`, `naming`, `dependency-mgmt`, `data-modeling`, `ci`.
3. **Tech** (optional, additive): `rust`, `csharp`, `python`, `xunit`, `azure`, etc. — only ever *in addition* to a concept tag, never as the sole handle.

Rule of thumb: if the only tag that fits is a tech tag, you haven't identified the concept yet — the concept exists, find it.

When retrieval fails to surface a lesson you know exists, the tags or summary are the bug — fix them with `vault_set_meta` immediately. No new version, no friction; treat discovery hygiene as cheap.

### Example of a well-formed lesson family

Parent (general principle):

```
name: lesson-test-isolation-shared-state
summary: Tests that share mutable global state can't run in parallel and produce flaky failures under load.
tags: [gotcha, testing, concurrency]
content:
## Lesson
When test cases share mutable global state — singletons, static caches, env vars,
fixed on-disk paths — they cannot reliably run in parallel; failures often surface
as intermittent timeouts or order-dependent assertions.

**Why:** Parallel runners assume per-test independence; shared mutable state breaks
that assumption invisibly until concurrency goes up.
**How to apply:** Default new tests to no shared mutable state; for unavoidable
shared resources, gate with a per-test fixture or mark the suite serial.
```

Child (xUnit-specific application, linked via `parent`):

```
name: lesson-test-isolation-shared-state-xunit
parent: lesson-test-isolation-shared-state
summary: In xUnit, group classes that share state under one [Collection] to force serial execution.
tags: [gotcha, testing, concurrency, xunit]
content:
## Lesson
xUnit runs test classes in parallel by default but tests within one class serially.
Group classes that touch the same mutable resource under [Collection("Name")] —
that collection runs serially even if other collections run in parallel.

**Why:** The default parallelism is per-class; without a Collection, two classes
touching the same static cache race.
**How to apply:** Co-locate classes sharing a resource under one [Collection]; for
truly isolated tests, leave the default and assert no statics are mutated.
**Origin:** Intermittent CI failures on project X — a static cache mutated by two
test classes flaked only under the parallel runner.
```

The pattern: the parent states the principle generally and is discoverable from any stack; the child gives the concrete recipe for one stack and inherits discoverability via the link. Tech tags appear only on the child.
````

**Notes:**
- `project: "lessons"` is the linchpin. The vault resolves the namespace from the working directory when omitted, so without pinning, a lesson saved in this repo wouldn't surface in another. The instruction makes pinning explicit on every call.
- One entry per lesson (rather than one append-log) so `vault_list`'s tag/keyword filtering does the retrieval work — that's why the tag layering matters.
- **Parent/child preserves "one entry per concept" without forcing over-generalization.** When a lesson is genuinely tech-specific, the agent gets a place to put the specifics (child) without duplicating the principle (parent) or losing discoverability — `vault_get` returns the family in one call.
- **`vault_set_meta` is the cheap-discovery lever.** Because metadata edits don't bump versions, the prompt encourages the agent to fix poor tags or vague summaries on sight rather than tolerating them. Discovery hygiene becomes a low-friction loop.
- The layer-1/layer-2 "always" rule is the concrete enforcement of the anti-tag-lock requirement: a tech tag can never be the sole handle on a lesson.
- The durable + non-obvious filter is the noise governor; without it, "save on correction" can produce a vault full of trivial preferences.