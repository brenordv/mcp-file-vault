//! Phase 2 acceptance: the domain service operations against a temp store, plus the structure-aware
//! editors (Phase 4) and the size guard (Phase 6) at the service level.

mod common;

use common::{file_name, project, temp_service, temp_service_with};
use serde_json::json;
use vault_mcp::domain::Format;
use vault_mcp::error::VaultError;
use vault_mcp::service::{
    AppendReq, EditKeyReq, EditSectionReq, GetReq, HistoryReq, ListReq, NameRef, ParentUpdate,
    PurgeReq, SaveReq,
};

/// Build a `SaveReq` for the common case.
fn save_req(name: &str, content: &str, base: Option<u32>, fmt: Format) -> SaveReq {
    SaveReq {
        project: project("proj"),
        name: file_name(name),
        content: content.to_string(),
        summary: format!("summary for {name}"),
        base_version: base,
        tags: Some(vec!["draft".to_string()]),
        format: fmt,
        parent: ParentUpdate::Leave,
    }
}

#[test]
fn save_get_round_trip_returns_token() {
    let (svc, _dir) = temp_service();

    let saved = svc
        .save(save_req("note", "hello", None, Format::Text))
        .unwrap();
    assert_eq!(saved.version, 1);

    let got = svc
        .get(GetReq {
            project: project("proj"),
            name: file_name("note"),
            version: None,
        })
        .unwrap();
    assert_eq!(got.content, "hello");
    assert_eq!(got.current_version, 1);
    assert_eq!(got.tags, vec!["draft".to_string()]);
    assert!(!got.archived);
}

#[test]
fn second_save_without_base_version_conflicts() {
    let (svc, _dir) = temp_service();
    svc.save(save_req("note", "v1", None, Format::Text))
        .unwrap();

    let err = svc
        .save(save_req("note", "again", None, Format::Text))
        .unwrap_err();
    assert!(matches!(
        err.downcast_ref::<VaultError>(),
        Some(VaultError::Conflict {
            current_version: 1,
            ..
        })
    ));
}

#[test]
fn stale_save_conflicts_with_diff_hint() {
    let (svc, _dir) = temp_service();
    svc.save(save_req("note", "line one\n", None, Format::Text))
        .unwrap();
    // Move to v2.
    svc.save(save_req(
        "note",
        "line one\nline two\n",
        Some(1),
        Format::Text,
    ))
    .unwrap();

    // Try to write again from the now-stale base_version = 1.
    let err = svc
        .save(save_req(
            "note",
            "line one\nmy edit\n",
            Some(1),
            Format::Text,
        ))
        .unwrap_err();

    match err.downcast_ref::<VaultError>() {
        Some(VaultError::Conflict {
            current_version,
            hint: Some(hint),
        }) => {
            assert_eq!(*current_version, 2);
            assert_eq!(hint.base_version, 1);
            assert!(hint.diff.contains("+line two"), "diff was: {}", hint.diff);
        }
        other => panic!("expected conflict with hint, got {other:?}"),
    }
}

#[test]
fn versions_are_monotonic_and_history_is_complete() {
    let (svc, _dir) = temp_service();
    svc.save(save_req("log", "a", None, Format::Text)).unwrap();
    svc.save(save_req("log", "ab", Some(1), Format::Text))
        .unwrap();
    svc.save(save_req("log", "abc", Some(2), Format::Text))
        .unwrap();

    let history = svc
        .history(HistoryReq {
            project: project("proj"),
            name: file_name("log"),
        })
        .unwrap();
    let versions: Vec<u32> = history.iter().map(|h| h.version).collect();
    assert_eq!(versions, vec![3, 2, 1]); // newest first
}

#[test]
fn append_concatenates_as_new_version() {
    let (svc, _dir) = temp_service();
    svc.save(save_req("log", "first\n", None, Format::Text))
        .unwrap();

    let appended = svc
        .append(AppendReq {
            project: project("proj"),
            name: file_name("log"),
            content: "second\n".to_string(),
            base_version: 1,
        })
        .unwrap();
    assert_eq!(appended.version, 2);

    let got = svc
        .get(GetReq {
            project: project("proj"),
            name: file_name("log"),
            version: None,
        })
        .unwrap();
    assert_eq!(got.content, "first\nsecond\n");
}

#[test]
fn list_filters_by_tag_and_query() {
    let (svc, _dir) = temp_service();
    svc.save(SaveReq {
        tags: Some(vec!["recipe".to_string()]),
        ..save_req("pasta", "boil water", None, Format::Text)
    })
    .unwrap();
    svc.save(SaveReq {
        tags: Some(vec!["letter".to_string()]),
        ..save_req("memo", "dear sir", None, Format::Text)
    })
    .unwrap();

    let by_tag = svc
        .list(ListReq {
            project: Some(project("proj")),
            tags: vec!["recipe".to_string()],
            query: None,
        })
        .unwrap();
    assert_eq!(by_tag.len(), 1);
    assert_eq!(by_tag[0].name, "pasta");

    // FTS covers name/summary/tags (not content, per ADR-0004): "letter" is the memo's tag.
    let by_query = svc
        .list(ListReq {
            project: None,
            tags: vec![],
            query: Some("letter".to_string()),
        })
        .unwrap();
    assert_eq!(by_query.len(), 1);
    assert_eq!(by_query[0].name, "memo");
}

#[test]
fn archive_hides_from_list_restore_brings_back() {
    let (svc, _dir) = temp_service();
    svc.save(save_req("note", "x", None, Format::Text)).unwrap();

    svc.archive(NameRef {
        project: project("proj"),
        name: file_name("note"),
    })
    .unwrap();
    assert!(svc.list(ListReq::default()).unwrap().is_empty());

    // Writing to an archived file is rejected.
    let err = svc
        .append(AppendReq {
            project: project("proj"),
            name: file_name("note"),
            content: "y".to_string(),
            base_version: 1,
        })
        .unwrap_err();
    assert!(matches!(
        err.downcast_ref::<VaultError>(),
        Some(VaultError::Archived { .. })
    ));

    svc.restore(NameRef {
        project: project("proj"),
        name: file_name("note"),
    })
    .unwrap();
    assert_eq!(svc.list(ListReq::default()).unwrap().len(), 1);
}

#[test]
fn purge_requires_confirmation_then_deletes() {
    let (svc, _dir) = temp_service();
    svc.save(save_req("note", "x", None, Format::Text)).unwrap();

    let err = svc
        .purge(PurgeReq {
            project: project("proj"),
            name: file_name("note"),
            confirm: false,
        })
        .unwrap_err();
    assert!(matches!(
        err.downcast_ref::<VaultError>(),
        Some(VaultError::ConfirmationRequired)
    ));
    // Still present.
    assert_eq!(svc.list(ListReq::default()).unwrap().len(), 1);

    svc.purge(PurgeReq {
        project: project("proj"),
        name: file_name("note"),
        confirm: true,
    })
    .unwrap();
    let err = svc
        .get(GetReq {
            project: project("proj"),
            name: file_name("note"),
            version: None,
        })
        .unwrap_err();
    assert!(matches!(
        err.downcast_ref::<VaultError>(),
        Some(VaultError::NotFound { .. })
    ));
}

/// Snapshot filenames present in `files/proj/<name>/`, or an empty vec if the directory is gone.
fn snapshot_names(dir: &std::path::Path, name: &str) -> Vec<String> {
    let note_dir = dir.join("files").join("proj").join(name);
    let Ok(entries) = std::fs::read_dir(note_dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn purge_retains_snapshots_with_deleted_prefix_by_default() {
    let (svc, dir) = temp_service(); // default: purge_delete_files = false
    svc.save(save_req("note", "x", None, Format::Text)).unwrap();
    svc.save(save_req("note", "y", Some(1), Format::Text))
        .unwrap();

    let before = snapshot_names(dir.path(), "note");
    assert_eq!(before.len(), 2, "two versions on disk before purge");
    assert!(before.iter().all(|n| !n.starts_with("DELETED_")));

    svc.purge(PurgeReq {
        project: project("proj"),
        name: file_name("note"),
        confirm: true,
    })
    .unwrap();

    // The bytes are kept, every snapshot renamed with a DELETED_ prefix.
    let after = snapshot_names(dir.path(), "note");
    assert_eq!(after.len(), 2, "snapshots are retained, not removed");
    assert!(
        after.iter().all(|n| n.starts_with("DELETED_")),
        "retained snapshots carry the DELETED_ prefix: {after:?}"
    );
}

#[test]
fn purge_deletes_snapshots_when_enabled() {
    let (svc, dir) = temp_service_with(|cfg| cfg.purge_delete_files = true);
    svc.save(save_req("note", "x", None, Format::Text)).unwrap();

    svc.purge(PurgeReq {
        project: project("proj"),
        name: file_name("note"),
        confirm: true,
    })
    .unwrap();

    assert!(
        snapshot_names(dir.path(), "note").is_empty(),
        "snapshots are deleted from disk when purge_delete_files is on"
    );
}

#[test]
fn edit_section_updates_one_section_only() {
    let (svc, _dir) = temp_service();
    let md = "# Title\n\nintro\n\n## Install\n\nold steps\n\n## Usage\n\nrun it\n";
    svc.save(save_req("readme", md, None, Format::Markdown))
        .unwrap();

    svc.edit_section(EditSectionReq {
        project: project("proj"),
        name: file_name("readme"),
        heading: "Install".to_string(),
        content: "new steps".to_string(),
        base_version: 1,
    })
    .unwrap();

    let got = svc
        .get(GetReq {
            project: project("proj"),
            name: file_name("readme"),
            version: None,
        })
        .unwrap();
    assert!(got.content.contains("new steps"));
    assert!(!got.content.contains("old steps"));
    // Untouched sections preserved verbatim.
    assert!(got.content.contains("# Title\n\nintro\n"));
    assert!(got.content.contains("## Usage\n\nrun it\n"));
}

#[test]
fn edit_key_sets_json_value_and_rejects_wrong_format() {
    let (svc, _dir) = temp_service();
    svc.save(save_req(
        "config",
        r#"{"server":{"port":80}}"#,
        None,
        Format::Json,
    ))
    .unwrap();

    svc.edit_key(EditKeyReq {
        project: project("proj"),
        name: file_name("config"),
        key_path: "server.port".to_string(),
        value: json!(443),
        base_version: 1,
    })
    .unwrap();

    let got = svc
        .get(GetReq {
            project: project("proj"),
            name: file_name("config"),
            version: None,
        })
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&got.content).unwrap();
    assert_eq!(parsed["server"]["port"], json!(443));

    // edit_key on a text file is rejected.
    svc.save(save_req("plain", "hello", None, Format::Text))
        .unwrap();
    let err = svc
        .edit_key(EditKeyReq {
            project: project("proj"),
            name: file_name("plain"),
            key_path: "a".to_string(),
            value: json!(1),
            base_version: 1,
        })
        .unwrap_err();
    assert!(matches!(
        err.downcast_ref::<VaultError>(),
        Some(VaultError::InvalidFormat(_))
    ));
}

#[test]
fn oversize_content_is_rejected_before_write() {
    let (svc, _dir) = temp_service_with(|cfg| cfg.max_content_bytes = 16);
    let err = svc
        .save(save_req(
            "big",
            "this content is definitely longer than sixteen bytes",
            None,
            Format::Text,
        ))
        .unwrap_err();
    assert!(matches!(
        err.downcast_ref::<VaultError>(),
        Some(VaultError::TooLarge { limit: 16, .. })
    ));
}
