//! Validated newtypes for the two pieces of caller-controlled text that become on-disk path
//! components: the project namespace and the file name.
//!
//! These types are the *only* sanctioned way to build a path segment. Their charset guard rejects
//! path separators, traversal (`.`/`..`), and anything outside `[A-Za-z0-9._-]`. Phase 6 layers a
//! second, defense-in-depth check on top (canonicalize the resolved path and assert it stays inside
//! the store root), but this newtype is the first line of defense.

use crate::error::VaultError;

/// Returns `true` if `seg` is a single, safe path segment.
fn is_valid_segment(seg: &str) -> bool {
    if seg.is_empty() || seg == "." || seg == ".." {
        return false;
    }
    seg.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// A project namespace: one or more `[A-Za-z0-9._-]` segments joined by `/` (e.g. `vault-mcp` or
/// `monorepo/api`). Each segment is individually validated; traversal is impossible by construction.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProjectName(String);

impl ProjectName {
    /// The canonical `/`-joined string form (always uses `/`, never OS separators).
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The individual path segments, in order.
    pub fn segments(&self) -> std::str::Split<'_, char> {
        self.0.split('/')
    }
}

impl TryFrom<&str> for ProjectName {
    type Error = VaultError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        if value.is_empty() {
            return Err(VaultError::InvalidName("project name is empty".to_string()));
        }
        let segments: Vec<&str> = value.split('/').collect();
        if !segments.iter().all(|s| is_valid_segment(s)) {
            return Err(VaultError::InvalidName(format!(
                "project '{value}' must be one or more '/'-joined segments of [A-Za-z0-9._-], \
                 with no '.' or '..' segment"
            )));
        }
        Ok(Self(value.to_string()))
    }
}

impl std::fmt::Display for ProjectName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A single-segment file name (no `/`), matching `[A-Za-z0-9._-]` and never `.`/`..`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FileName(String);

impl FileName {
    /// The validated name as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<&str> for FileName {
    type Error = VaultError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        if !is_valid_segment(value) {
            return Err(VaultError::InvalidName(format!(
                "file name '{value}' must be a single segment of [A-Za-z0-9._-], not '.'/'..', \
                 and contain no path separators"
            )));
        }
        Ok(Self(value.to_string()))
    }
}

impl std::fmt::Display for FileName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_documented_charset() {
        assert!(FileName::try_from("draft-letter_v2.md").is_ok());
        assert!(ProjectName::try_from("vault-mcp").is_ok());
        assert!(ProjectName::try_from("monorepo/api").is_ok());
    }

    #[test]
    fn rejects_traversal_and_separators() {
        for bad in ["..", ".", "", "a/b", "a\\b", "../etc", "na me", "name;rm"] {
            assert!(
                FileName::try_from(bad).is_err(),
                "file name '{bad}' should be rejected"
            );
        }
        for bad in ["", "..", "a/../b", "a//b", "a/.", "/leading"] {
            assert!(
                ProjectName::try_from(bad).is_err(),
                "project '{bad}' should be rejected"
            );
        }
    }

    #[test]
    fn project_segments_round_trip() {
        let p = ProjectName::try_from("monorepo/api").unwrap();
        assert_eq!(p.segments().collect::<Vec<_>>(), vec!["monorepo", "api"]);
        assert_eq!(p.as_str(), "monorepo/api");
    }
}
