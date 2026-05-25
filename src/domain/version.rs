//! The optimistic-concurrency primitives: a monotonic [`Version`], a content [`ContentHash`]
//! (blake3), and the [`ConflictToken`] returned on every read and echoed back on every write.

/// A monotonic, 1-based version number. Versions only ever increase; each is an immutable snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u32);

impl Version {
    /// The next version after this one.
    #[must_use]
    pub fn next(self) -> Version {
        Version(self.0 + 1)
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The blake3 hash of a snapshot's bytes, stored as lowercase hex. Used as a version-token integrity
/// check and to make concurrent snapshot filenames collision-free.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentHash(String);

impl ContentHash {
    /// Compute the blake3 hash of `bytes`.
    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        Self(blake3::hash(bytes).to_hex().to_string())
    }

    /// Wrap an already-computed lowercase-hex hash (e.g. read back from the database).
    #[must_use]
    pub fn from_hex(hex: String) -> Self {
        Self(hex)
    }

    /// The full lowercase-hex digest.
    #[must_use]
    pub fn as_hex(&self) -> &str {
        &self.0
    }

    /// A short prefix suitable for embedding in a snapshot filename.
    #[must_use]
    pub fn short(&self) -> &str {
        &self.0[..self.0.len().min(12)]
    }
}

impl std::fmt::Display for ContentHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The pair returned on every read. The integer `current_version` is the primary OCC gate; the
/// `content_hash` is a defense-in-depth integrity check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictToken {
    /// The file's current version. This is the primary OCC gate, echoed back as `base_version` on a write.
    pub current_version: u32,

    /// blake3 hash of the current content. This is the secondary integrity check against the version.
    pub content_hash: ContentHash,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_deterministic_and_short_prefix_bounded() {
        let h = ContentHash::of(b"hello");
        assert_eq!(h, ContentHash::of(b"hello"));
        assert_ne!(h, ContentHash::of(b"world"));
        assert_eq!(h.short().len(), 12);
    }

    #[test]
    fn version_increments() {
        assert_eq!(Version(1).next(), Version(2));
    }
}
