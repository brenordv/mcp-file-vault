//! Structure-aware editing: `edit_section` (markdown) and `edit_key` (JSON/YAML). Both are ordinary
//! OCC versioned writes; they read the current content, transform a targeted region, and
//! commit the result as the next version.
//!
//! `edit_section` splices the source so every byte outside the target section is preserved verbatim.
//! `edit_key` re-serializes the whole document: JSON key *order* is preserved (serde_json
//! `preserve_order`) so only the targeted value changes, while YAML is normalized by its emitter,
//! which is an accepted asymmetry for machine-managed structured files.

use anyhow::{Context, Result};
use pulldown_cmark::{Event, HeadingLevel, Parser, Tag, TagEnd};
use serde_json::Value;
use yaml_rust2::yaml::Hash;
use yaml_rust2::{Yaml, YamlEmitter, YamlLoader};

use super::{EditKeyReq, EditSectionReq, SaveResp, VaultService, WriteSpec};
use crate::domain::Format;
use crate::error::VaultError;
use crate::storage::{Op, ParentUpdate};

impl VaultService {
    /// Replace the body of a markdown section identified by its heading text.
    ///
    /// # Errors
    /// Returns [`VaultError::InvalidFormat`] if the file is not markdown,
    /// [`VaultError::HeadingNotFound`] / [`VaultError::AmbiguousHeading`] for heading lookup
    /// failures, plus the standard OCC/NotFound/Archived errors.
    pub fn edit_section(&self, req: EditSectionReq) -> Result<SaveResp> {
        let loaded = self.load_active_current(&req.project, &req.name)?;
        if loaded.format != Format::Markdown {
            return Err(VaultError::InvalidFormat(
                "edit_section can only edit markdown files".to_string(),
            )
            .into());
        }

        let new_content = splice_section(&loaded.text, &req.heading, &req.content)?;
        self.commit_write(WriteSpec {
            project: &req.project,
            name: &req.name,
            content: new_content.as_bytes(),
            format: Format::Markdown,
            summary: None,
            tags: None,
            base_version: Some(req.base_version),
            op: Op::EditSection,
            parent: ParentUpdate::Leave,
        })
    }

    /// Set the value at a dotted key path in a JSON or YAML document.
    ///
    /// # Errors
    /// Returns [`VaultError::InvalidFormat`] if the file is not JSON/YAML,
    /// [`VaultError::KeyPathNotFound`] if the path does not resolve, plus the standard OCC errors.
    pub fn edit_key(&self, req: EditKeyReq) -> Result<SaveResp> {
        let loaded = self.load_active_current(&req.project, &req.name)?;
        let new_content = match loaded.format {
            Format::Json => set_json_key(&loaded.text, &req.key_path, &req.value)?,
            Format::Yaml => set_yaml_key(&loaded.text, &req.key_path, &req.value)?,
            _ => {
                return Err(VaultError::InvalidFormat(
                    "edit_key can only edit json or yaml files".to_string(),
                )
                .into())
            }
        };
        self.commit_write(WriteSpec {
            project: &req.project,
            name: &req.name,
            content: new_content.as_bytes(),
            format: loaded.format,
            summary: None,
            tags: None,
            base_version: Some(req.base_version),
            op: Op::EditKey,
            parent: ParentUpdate::Leave,
        })
    }
}

// ---- markdown section splicing --------------------------------------------

/// A heading discovered in the source, with its level, byte start, and text.
struct HeadingInfo {
    /// Heading depth, 1–6 (`#` = 1 … `######` = 6); used to find the next same-or-higher heading.
    level: u8,

    /// Byte offset into the source where the heading line begins.
    start: usize,

    /// The heading's text (raw, before [`normalize_heading`]).
    text: String,
}

fn level_num(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

/// Normalize a heading for comparison: trim, drop a leading run of `#`, trim again.
fn normalize_heading(s: &str) -> String {
    s.trim().trim_start_matches('#').trim().to_string()
}

/// Replace the body under `heading` (up to the next same-or-higher heading) with `new_body`,
/// preserving every byte outside that range.
fn splice_section(source: &str, heading: &str, new_body: &str) -> Result<String> {
    let headings = collect_headings(source);
    let target_text = normalize_heading(heading);

    let matches: Vec<usize> = headings
        .iter()
        .enumerate()
        .filter(|(_, h)| normalize_heading(&h.text) == target_text)
        .map(|(i, _)| i)
        .collect();

    let idx = match matches.as_slice() {
        [] => {
            return Err(VaultError::HeadingNotFound {
                heading: heading.to_string(),
            }
            .into())
        }
        [one] => *one,
        _ => {
            return Err(VaultError::AmbiguousHeading {
                heading: heading.to_string(),
            }
            .into())
        }
    };

    let target = &headings[idx];
    // Body starts on the line after the heading line.
    let body_start = match source[target.start..].find('\n') {
        Some(nl) => target.start + nl + 1,
        None => source.len(),
    };
    // Section ends at the next heading of the same or higher level.
    let section_end = headings[idx + 1..]
        .iter()
        .find(|h| h.level <= target.level)
        .map_or(source.len(), |h| h.start);
    let body_start = body_start.min(section_end);

    let mut replacement = new_body.trim_end_matches('\n').to_string();
    replacement.push('\n');
    if section_end < source.len() {
        // Keep a blank line before the following heading.
        replacement.push('\n');
    }

    let mut out = String::with_capacity(source.len() + replacement.len());
    out.push_str(&source[..body_start]);
    out.push_str(&replacement);
    out.push_str(&source[section_end..]);
    Ok(out)
}

fn collect_headings(source: &str) -> Vec<HeadingInfo> {
    let mut headings = Vec::new();
    let mut current: Option<(u8, usize, String)> = None;

    for (event, range) in Parser::new(source).into_offset_iter() {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                current = Some((level_num(level), range.start, String::new()));
            }
            Event::End(TagEnd::Heading(_)) => {
                if let Some((level, start, text)) = current.take() {
                    headings.push(HeadingInfo { level, start, text });
                }
            }
            Event::Text(t) | Event::Code(t) => {
                if let Some((_, _, text)) = current.as_mut() {
                    text.push_str(&t);
                }
            }
            _ => {}
        }
    }
    headings
}

// ---- JSON / YAML key editing ----------------------------------------------

fn set_json_key(source: &str, key_path: &str, value: &Value) -> Result<String> {
    let mut root: Value = serde_json::from_str(source).context("parsing JSON document")?;
    let segments: Vec<&str> = key_path.split('.').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return Err(key_not_found(key_path));
    }

    let mut node = &mut root;
    for (i, seg) in segments.iter().enumerate() {
        node = match descend_json(node, seg) {
            Some(child) => child,
            None => return Err(key_not_found(key_path)),
        };
        if i == segments.len() - 1 {
            *node = value.clone();
        }
    }

    serde_json::to_string_pretty(&root).context("re-serializing JSON document")
}

fn descend_json<'a>(node: &'a mut Value, seg: &str) -> Option<&'a mut Value> {
    match node {
        Value::Object(map) => map.get_mut(seg),
        Value::Array(arr) => arr.get_mut(seg.parse::<usize>().ok()?),
        _ => None,
    }
}

fn set_yaml_key(source: &str, key_path: &str, value: &Value) -> Result<String> {
    let mut docs = YamlLoader::load_from_str(source).context("parsing YAML document")?;
    let doc = docs
        .first_mut()
        .ok_or_else(|| VaultError::InvalidFormat("YAML document is empty".to_string()))?;

    let segments: Vec<&str> = key_path.split('.').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return Err(key_not_found(key_path));
    }

    let mut node = doc;
    for (i, seg) in segments.iter().enumerate() {
        node = match descend_yaml(node, seg) {
            Some(child) => child,
            None => return Err(key_not_found(key_path)),
        };
        if i == segments.len() - 1 {
            *node = json_to_yaml(value);
        }
    }

    let mut out = String::new();
    let mut emitter = YamlEmitter::new(&mut out);
    emitter
        .dump(&docs[0])
        .map_err(|e| anyhow::anyhow!("emitting YAML: {e}"))?;
    out.push('\n');
    Ok(out)
}

fn descend_yaml<'a>(node: &'a mut Yaml, seg: &str) -> Option<&'a mut Yaml> {
    match node {
        Yaml::Hash(map) => map.get_mut(&Yaml::String(seg.to_string())),
        Yaml::Array(arr) => arr.get_mut(seg.parse::<usize>().ok()?),
        _ => None,
    }
}

/// Convert a JSON value into the equivalent `yaml-rust2` value.
fn json_to_yaml(value: &Value) -> Yaml {
    match value {
        Value::Null => Yaml::Null,
        Value::Bool(b) => Yaml::Boolean(*b),
        Value::Number(n) => n
            .as_i64()
            .map_or_else(|| Yaml::Real(n.to_string()), Yaml::Integer),
        Value::String(s) => Yaml::String(s.clone()),
        Value::Array(a) => Yaml::Array(a.iter().map(json_to_yaml).collect()),
        Value::Object(o) => {
            let mut hash = Hash::new();
            for (k, v) in o {
                hash.insert(Yaml::String(k.clone()), json_to_yaml(v));
            }
            Yaml::Hash(hash)
        }
    }
}

fn key_not_found(key_path: &str) -> anyhow::Error {
    VaultError::KeyPathNotFound {
        key_path: key_path.to_string(),
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splices_only_the_target_section() {
        let src = "# Title\n\nintro\n\n## A\n\nold a\n\n## B\n\nbody b\n";
        let out = splice_section(src, "A", "new a").unwrap();
        // The B section and the title/intro are untouched.
        assert!(out.contains("## B\n\nbody b\n"));
        assert!(out.contains("# Title\n\nintro\n"));
        assert!(out.contains("new a"));
        assert!(!out.contains("old a"));
    }

    #[test]
    fn nested_subsections_are_included_in_the_section() {
        let src = "## A\n\na body\n\n### A.1\n\nsub\n\n## B\n\nb body\n";
        let out = splice_section(src, "A", "replaced").unwrap();
        assert!(!out.contains("A.1"));
        assert!(!out.contains("sub"));
        assert!(out.contains("## B\n\nb body\n"));
    }

    #[test]
    fn missing_and_ambiguous_headings_error() {
        let src = "## A\n\nx\n\n## A\n\ny\n";
        assert!(matches!(
            splice_section("# Only\n\nx\n", "Nope", "z")
                .unwrap_err()
                .downcast_ref::<VaultError>(),
            Some(VaultError::HeadingNotFound { .. })
        ));
        assert!(matches!(
            splice_section(src, "A", "z")
                .unwrap_err()
                .downcast_ref::<VaultError>(),
            Some(VaultError::AmbiguousHeading { .. })
        ));
    }

    #[test]
    fn json_sets_nested_value_and_preserves_order() {
        let src = "{\n  \"a\": 1,\n  \"b\": {\n    \"c\": 2\n  }\n}";
        let out = set_json_key(src, "b.c", &Value::from(42)).unwrap();
        let parsed: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["b"]["c"], Value::from(42));
        assert_eq!(parsed["a"], Value::from(1));
        // `a` still precedes `b` in the serialized form.
        assert!(out.find("\"a\"").unwrap() < out.find("\"b\"").unwrap());
    }

    #[test]
    fn json_missing_path_errors() {
        let src = "{\"a\": 1}";
        assert!(matches!(
            set_json_key(src, "a.b.c", &Value::from(1))
                .unwrap_err()
                .downcast_ref::<VaultError>(),
            Some(VaultError::KeyPathNotFound { .. })
        ));
    }

    #[test]
    fn yaml_sets_nested_value() {
        let src = "a: 1\nb:\n  c: 2\n";
        let out = set_yaml_key(src, "b.c", &Value::from(42)).unwrap();
        let docs = YamlLoader::load_from_str(&out).unwrap();
        assert_eq!(docs[0]["b"]["c"], Yaml::Integer(42));
        assert_eq!(docs[0]["a"], Yaml::Integer(1));
    }
}
