//! Project resolution (architecture §8). `project` namespaces files; the same name may exist under
//! different projects. Resolution is deterministic and, when it cannot infer a project, returns
//! `AmbiguousProject` rather than guessing — the assistant is expected to ask the user.

use std::path::{Path, PathBuf};

use anyhow::Result;

use super::VaultService;
use crate::domain::ProjectName;
use crate::error::VaultError;

/// Workspace markers that indicate a monorepo root, so a sub-app cwd resolves to `<repo>/<app>`.
const WORKSPACE_MARKERS: &[&str] = &[
    "pnpm-workspace.yaml",
    "nx.json",
    "turbo.json",
    "lerna.json",
    "go.work",
];

impl VaultService {
    /// Resolve a project name in priority order: explicit argument → `VAULT_MCP_PROJECT` → derived
    /// from the working directory (with monorepo detection) → `AmbiguousProject`.
    ///
    /// # Errors
    /// Returns [`VaultError::InvalidName`] if an explicit/env value is malformed, or
    /// [`VaultError::AmbiguousProject`] if no valid project can be inferred.
    pub fn resolve_project(&self, explicit: Option<&str>, cwd: &Path) -> Result<ProjectName> {
        let mut tried: Vec<String> = Vec::new();

        if let Some(arg) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
            return Ok(ProjectName::try_from(arg)?);
        }

        if let Some(env) = self
            .cfg
            .project_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Ok(ProjectName::try_from(env)?);
        }

        if let Some(derived) = derive_from_cwd(cwd) {
            match ProjectName::try_from(derived.as_str()) {
                Ok(p) => return Ok(p),
                Err(_) => tried.push(derived),
            }
        }

        Err(VaultError::AmbiguousProject { tried }.into())
    }
}

/// Derive a project string from the working directory: `<repo>/<app>` when the cwd sits beneath an
/// enclosing root, else the bare folder name.
///
/// The enclosing root is found in two stages: first the nearest ancestor carrying a workspace
/// marker (the precise monorepo signal); failing that, the surrounding git repository, which still
/// anchors a sensible project name for an ordinary repo that has no workspace marker. Git is only
/// consulted as a fallback because it is a coarser, external signal.
fn derive_from_cwd(cwd: &Path) -> Option<String> {
    let app = cwd.file_name()?.to_str()?.to_string();

    // Primary signal: an explicit workspace/monorepo marker at or above the cwd.
    if let Some(root) = find_workspace_root(cwd) {
        return Some(namespace_from_root(cwd, root, &app));
    }

    // Fallback: no workspace marker, but a git repo root still names the project. This turns
    // `myrepo/src` into `myrepo/src` rather than a bare, ambiguous `src`.
    if let Some(root) = git_top_level(cwd) {
        return Some(namespace_from_root(cwd, &root, &app));
    }

    Some(app)
}

/// Compose the namespace for `cwd` given an enclosing `root`: `<root-name>/<app>` when `root` is a
/// *parent* of the cwd, or just `app` when the cwd is itself the root (or the root has no readable
/// name). The directory comparison canonicalizes both sides, so it is robust to path-style
/// differences (e.g., git emits forward slashes on Windows).
fn namespace_from_root(cwd: &Path, root: &Path, app: &str) -> String {
    if !same_dir(cwd, root) {
        if let Some(repo) = root.file_name().and_then(|n| n.to_str()) {
            return format!("{repo}/{app}");
        }
    }
    app.to_string()
}

/// True if both paths point at the same directory, comparing canonicalized forms when available and
/// falling back to a literal comparison if either path cannot be canonicalized.
fn same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Best-effort `git rev-parse --show-toplevel` run from `cwd`. Returns `None` if git is not
/// installed, the cwd is not inside a work tree, or the command fails for any reason. Every such
/// case simply falls back to the directory name, so git is a bonus signal, never a hard dependency.
fn git_top_level(cwd: &Path) -> Option<PathBuf> {
    let output = std::process::Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(cwd)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let top = String::from_utf8(output.stdout).ok()?;
    let top = top.trim();
    if top.is_empty() {
        return None;
    }
    Some(PathBuf::from(top))
}

/// Walk from `start` up to the filesystem root, returning the nearest ancestor that carries a
/// workspace marker (a `Cargo.toml`/`pyproject.toml` with a workspace table, or any of
/// [`WORKSPACE_MARKERS`]).
fn find_workspace_root(start: &Path) -> Option<&Path> {
    let mut dir = Some(start);
    while let Some(d) = dir {
        if has_workspace_marker(d) {
            return Some(d);
        }
        dir = d.parent();
    }
    None
}

fn has_workspace_marker(dir: &Path) -> bool {
    if WORKSPACE_MARKERS.iter().any(|m| dir.join(m).is_file()) {
        return true;
    }
    // `Cargo.toml` and `pyproject.toml` live in every single-package project, so they only mark a
    // monorepo root when they carry an explicit workspace table.
    if let Some(c) = read_file(&dir.join("Cargo.toml")) {
        if c.contains("[workspace]") {
            return true;
        }
    }
    if let Some(c) = read_file(&dir.join("pyproject.toml")) {
        if c.contains("[tool.uv.workspace]") || c.contains("[tool.rye.workspace]") {
            return true;
        }
    }
    false
}

/// Read a file to a string, returning `None` if it is absent or unreadable.
fn read_file(path: &Path) -> Option<String> {
    if path.is_file() {
        std::fs::read_to_string(path).ok()
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_folder_resolves_to_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("my-project");
        std::fs::create_dir_all(&app).unwrap();
        assert_eq!(derive_from_cwd(&app).unwrap(), "my-project");
    }

    #[test]
    fn monorepo_resolves_to_repo_slash_app() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("pnpm-workspace.yaml"), "packages:\n").unwrap();
        let app = root.path().join("api");
        std::fs::create_dir_all(&app).unwrap();

        let derived = derive_from_cwd(&app).unwrap();
        let root_name = root.path().file_name().unwrap().to_str().unwrap();
        assert_eq!(derived, format!("{root_name}/api"));
    }

    #[test]
    fn pyproject_with_uv_workspace_is_a_marker() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("pyproject.toml"),
            "[tool.uv.workspace]\nmembers = [\"packages/*\"]\n",
        )
        .unwrap();
        let app = root.path().join("packages").join("api");
        std::fs::create_dir_all(&app).unwrap();

        let derived = derive_from_cwd(&app).unwrap();
        let root_name = root.path().file_name().unwrap().to_str().unwrap();
        assert_eq!(derived, format!("{root_name}/api"));
    }

    #[test]
    fn bare_pyproject_is_not_a_marker() {
        let root = tempfile::tempdir().unwrap();
        // A normal single-package project file, no workspace table.
        std::fs::write(
            root.path().join("pyproject.toml"),
            "[project]\nname = \"thing\"\n",
        )
        .unwrap();
        // No marker and (system temp is not a git repo) no git root → just the folder name.
        assert_eq!(
            derive_from_cwd(root.path()).unwrap(),
            root_basename(root.path())
        );
    }

    #[test]
    fn git_repo_without_marker_resolves_to_repo_slash_app() {
        let root = tempfile::tempdir().unwrap();
        if !git_init(root.path()) {
            return; // git unavailable in this environment; skip.
        }
        let app = root.path().join("src");
        std::fs::create_dir_all(&app).unwrap();

        let derived = derive_from_cwd(&app).unwrap();
        assert_eq!(derived, format!("{}/src", root_basename(root.path())));
    }

    #[test]
    fn git_repo_root_resolves_to_bare_name() {
        let root = tempfile::tempdir().unwrap();
        if !git_init(root.path()) {
            return; // git unavailable; skip.
        }
        // At the repo root itself, `<repo>/<repo>` would be redundant — expect the bare name.
        assert_eq!(
            derive_from_cwd(root.path()).unwrap(),
            root_basename(root.path())
        );
    }

    fn root_basename(p: &Path) -> String {
        p.file_name().unwrap().to_str().unwrap().to_string()
    }

    fn git_init(dir: &Path) -> bool {
        std::process::Command::new("git")
            .arg("init")
            .current_dir(dir)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
}
