//! The content format of a stored file. Drives the on-disk snapshot extension and gates the
//! structure-aware editors (`edit_section` is markdown-only; `edit_key` is JSON/YAML-only).

use crate::error::VaultError;

/// The supported plain-text content formats (v1 is text-only — no binary/blob).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Format {
    #[default]
    Text,
    Markdown,
    Json,
    Yaml,
}

impl Format {
    /// The file extension used for on-disk version snapshots.
    #[must_use]
    pub fn extension(self) -> &'static str {
        match self {
            Self::Text => "txt",
            Self::Markdown => "md",
            Self::Json => "json",
            Self::Yaml => "yaml",
        }
    }

    /// The lowercase canonical name persisted in the `files.format` column.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Markdown => "markdown",
            Self::Json => "json",
            Self::Yaml => "yaml",
        }
    }
}

impl std::str::FromStr for Format {
    type Err = VaultError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "text" | "txt" | "plain" => Ok(Self::Text),
            "markdown" | "md" => Ok(Self::Markdown),
            "json" => Ok(Self::Json),
            "yaml" | "yml" => Ok(Self::Yaml),
            other => Err(VaultError::InvalidFormat(format!(
                "unknown format '{other}' (expected one of: text, markdown, json, yaml)"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    #[test]
    fn parses_aliases() {
        assert_eq!(Format::from_str("md").unwrap(), Format::Markdown);
        assert_eq!(Format::from_str("YAML").unwrap(), Format::Yaml);
        assert_eq!(Format::from_str("txt").unwrap(), Format::Text);
        assert!(Format::from_str("toml").is_err());
    }

    #[test]
    fn extension_matches_format() {
        assert_eq!(Format::Json.extension(), "json");
        assert_eq!(Format::Markdown.extension(), "md");
    }
}
