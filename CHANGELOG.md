
# 1.1.0

### Added
- **`vault_set_meta` tool** — update a note's `summary`, `tags`, and/or `parent` without resending
  `content`. It does not create a new version, so refreshing a one-line summary is a small, cheap call.
- **Hierarchical notes (single parent).** Link a child note under a main note via `parent` on
  `vault_save` or `vault_set_meta`; detach a note with `clear_parent`. `vault_get` now returns a
  note's `parent` and its active `children`, and `vault_list` rows include `parent`, so an agent can
  split a large note into smaller related ones and discover them at a glance. Self-links and cycles
  are rejected; purging a parent orphans its children rather than deleting them.

### Changed
- `vault_save` accepts an optional `parent` to create a note already linked under another.
- The default `vault_get` read (no `version`) now reports the live summary as updated by
  `vault_set_meta`; requesting a specific `version` still returns that version's captured summary,
  consistent with `vault_history`.
- Updated dependencies.

### Database
- Migration `0002` adds the nullable `files.parent_id` column. Existing notes become top-level; the
  upgrade is forward-only and fully backward compatible.

# 1.0.0
Initial Release