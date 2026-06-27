//! Phase 2 (v1.1.0) acceptance: metadata-only updates (`set_meta`, ADR-0009) and the single-parent
//! hierarchy (ADR-0010), exercised against the domain service over a temp store.

mod common;

use common::{file_name, project, temp_service};
use vault_mcp::domain::Format;
use vault_mcp::error::VaultError;
use vault_mcp::service::{
    GetReq, HistoryReq, ListReq, NameRef, ParentUpdate, PurgeReq, SaveReq, SetMetaReq, VaultService,
};

/// Save a brand-new note (version 1) under project `proj`.
fn seed(svc: &VaultService, name: &str) {
    svc.save(SaveReq {
        project: project("proj"),
        name: file_name(name),
        content: format!("content of {name}"),
        summary: format!("summary for {name}"),
        base_version: None,
        tags: Some(vec!["draft".to_string()]),
        format: Format::Text,
        parent: ParentUpdate::Leave,
    })
    .unwrap();
}

/// Save a new note already linked under `parent`.
fn seed_child(svc: &VaultService, name: &str, parent: &str) {
    svc.save(SaveReq {
        project: project("proj"),
        name: file_name(name),
        content: format!("content of {name}"),
        summary: format!("summary for {name}"),
        base_version: None,
        tags: None,
        format: Format::Text,
        parent: ParentUpdate::Set(parent.to_string()),
    })
    .unwrap();
}

fn get(svc: &VaultService, name: &str) -> vault_mcp::service::GetResp {
    svc.get(GetReq {
        project: project("proj"),
        name: file_name(name),
        version: None,
    })
    .unwrap()
}

fn set_meta(
    svc: &VaultService,
    name: &str,
    summary: Option<&str>,
    tags: Option<Vec<String>>,
    parent: ParentUpdate,
) -> anyhow::Result<u32> {
    svc.set_meta(SetMetaReq {
        project: project("proj"),
        name: file_name(name),
        summary: summary.map(str::to_string),
        tags,
        parent,
        base_version: None,
    })
}

// ---- Change 1: metadata-only updates ---------------------------------------

#[test]
fn set_meta_updates_summary_without_creating_a_version() {
    let (svc, _dir) = temp_service();
    seed(&svc, "note");
    let before = get(&svc, "note");

    let returned = set_meta(
        &svc,
        "note",
        Some("refreshed: 129 tests pass"),
        None,
        ParentUpdate::Leave,
    )
    .unwrap();

    let after = get(&svc, "note");
    assert_eq!(after.summary, "refreshed: 129 tests pass");
    // No new version: current_version is unchanged and reported back by set_meta.
    assert_eq!(returned, before.current_version);
    assert_eq!(after.current_version, before.current_version);
    // Content and its hash are untouched — set_meta never rewrites a snapshot.
    assert_eq!(after.content, before.content);
    assert_eq!(after.content_hash, before.content_hash);
    // History did not grow.
    let history = svc
        .history(HistoryReq {
            project: project("proj"),
            name: file_name("note"),
        })
        .unwrap();
    assert_eq!(history.len(), 1);
}

#[test]
fn historical_versions_keep_their_own_summary_after_set_meta() {
    let (svc, _dir) = temp_service();
    // Two content versions, each written with its own summary.
    for (content, summary, base) in [("a", "summary A", None), ("ab", "summary B", Some(1))] {
        svc.save(SaveReq {
            project: project("proj"),
            name: file_name("note"),
            content: content.to_string(),
            summary: summary.to_string(),
            base_version: base,
            tags: None,
            format: Format::Text,
            parent: ParentUpdate::Leave,
        })
        .unwrap();
    }

    set_meta(&svc, "note", Some("summary C"), None, ParentUpdate::Leave).unwrap();

    // The current read reflects the live (set_meta) summary ...
    assert_eq!(get(&svc, "note").summary, "summary C");
    // ... while each historical version keeps the summary captured when it was written.
    let v1 = svc
        .get(GetReq {
            project: project("proj"),
            name: file_name("note"),
            version: Some(1),
        })
        .unwrap();
    assert_eq!(v1.summary, "summary A");
    let v2 = svc
        .get(GetReq {
            project: project("proj"),
            name: file_name("note"),
            version: Some(2),
        })
        .unwrap();
    assert_eq!(v2.summary, "summary B");
}

#[test]
fn set_meta_replaces_tags_and_reindexes_search() {
    let (svc, _dir) = temp_service();
    seed(&svc, "note"); // seeded with tag "draft"

    set_meta(
        &svc,
        "note",
        None,
        Some(vec!["alpha".to_string()]),
        ParentUpdate::Leave,
    )
    .unwrap();

    // The exact-tag filter sees the new tag, not the old one.
    let by_new = svc
        .list(ListReq {
            project: Some(project("proj")),
            tags: vec!["alpha".to_string()],
            query: None,
        })
        .unwrap();
    assert_eq!(by_new.len(), 1);
    let by_old = svc
        .list(ListReq {
            project: Some(project("proj")),
            tags: vec!["draft".to_string()],
            query: None,
        })
        .unwrap();
    assert!(by_old.is_empty());

    // FTS over tags is reindexed too.
    let by_query = svc
        .list(ListReq {
            project: None,
            tags: vec![],
            query: Some("alpha".to_string()),
        })
        .unwrap();
    assert_eq!(by_query.len(), 1);
}

#[test]
fn set_meta_on_missing_file_is_not_found() {
    let (svc, _dir) = temp_service();
    let err = set_meta(&svc, "ghost", Some("x"), None, ParentUpdate::Leave).unwrap_err();
    assert!(matches!(
        err.downcast_ref::<VaultError>(),
        Some(VaultError::NotFound { .. })
    ));
}

#[test]
fn set_meta_on_archived_file_is_rejected() {
    let (svc, _dir) = temp_service();
    seed(&svc, "note");
    svc.archive(NameRef {
        project: project("proj"),
        name: file_name("note"),
    })
    .unwrap();

    let err = set_meta(&svc, "note", Some("x"), None, ParentUpdate::Leave).unwrap_err();
    assert!(matches!(
        err.downcast_ref::<VaultError>(),
        Some(VaultError::Archived { .. })
    ));
}

#[test]
fn set_meta_with_no_fields_is_nothing_to_update() {
    let (svc, _dir) = temp_service();
    seed(&svc, "note");
    let err = set_meta(&svc, "note", None, None, ParentUpdate::Leave).unwrap_err();
    assert!(matches!(
        err.downcast_ref::<VaultError>(),
        Some(VaultError::NothingToUpdate)
    ));
}

#[test]
fn set_meta_optional_base_version_guards_against_stale_writes() {
    let (svc, _dir) = temp_service();
    seed(&svc, "note"); // current_version = 1

    // A stale guard is rejected as a conflict (no version bump happens).
    let stale = svc
        .set_meta(SetMetaReq {
            project: project("proj"),
            name: file_name("note"),
            summary: Some("x".to_string()),
            tags: None,
            parent: ParentUpdate::Leave,
            base_version: Some(99),
        })
        .unwrap_err();
    assert!(matches!(
        stale.downcast_ref::<VaultError>(),
        Some(VaultError::Conflict { .. })
    ));

    // The correct guard succeeds and still does not bump the version.
    let v = svc
        .set_meta(SetMetaReq {
            project: project("proj"),
            name: file_name("note"),
            summary: Some("ok".to_string()),
            tags: None,
            parent: ParentUpdate::Leave,
            base_version: Some(1),
        })
        .unwrap();
    assert_eq!(v, 1);
    assert_eq!(get(&svc, "note").current_version, 1);
}

// ---- Change 2: single-parent hierarchy -------------------------------------

#[test]
fn save_with_parent_links_child_both_directions() {
    let (svc, _dir) = temp_service();
    seed(&svc, "main");
    seed_child(&svc, "detail", "main");

    let main = get(&svc, "main");
    assert_eq!(main.parent, None);
    let child_names: Vec<&str> = main.children.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(child_names, vec!["detail"]);
    assert_eq!(main.children[0].summary, "summary for detail");

    let child = get(&svc, "detail");
    assert_eq!(child.parent.as_deref(), Some("main"));
}

#[test]
fn set_meta_can_link_then_clear_a_parent() {
    let (svc, _dir) = temp_service();
    seed(&svc, "main");
    seed(&svc, "detail");

    set_meta(
        &svc,
        "detail",
        None,
        None,
        ParentUpdate::Set("main".to_string()),
    )
    .unwrap();
    assert_eq!(get(&svc, "detail").parent.as_deref(), Some("main"));

    set_meta(&svc, "detail", None, None, ParentUpdate::Clear).unwrap();
    assert_eq!(get(&svc, "detail").parent, None);
    assert!(get(&svc, "main").children.is_empty());
}

#[test]
fn parent_not_found_including_cross_project() {
    let (svc, _dir) = temp_service();
    seed(&svc, "detail");
    // No such parent in this project.
    let err = set_meta(
        &svc,
        "detail",
        None,
        None,
        ParentUpdate::Set("nope".to_string()),
    )
    .unwrap_err();
    assert!(matches!(
        err.downcast_ref::<VaultError>(),
        Some(VaultError::ParentNotFound { .. })
    ));

    // A file with that name in another project does not satisfy a same-project parent link.
    svc.save(SaveReq {
        project: project("other"),
        name: file_name("main"),
        content: "x".to_string(),
        summary: "s".to_string(),
        base_version: None,
        tags: None,
        format: Format::Text,
        parent: ParentUpdate::Leave,
    })
    .unwrap();
    let err = set_meta(
        &svc,
        "detail",
        None,
        None,
        ParentUpdate::Set("main".to_string()),
    )
    .unwrap_err();
    assert!(matches!(
        err.downcast_ref::<VaultError>(),
        Some(VaultError::ParentNotFound { .. })
    ));
}

#[test]
fn self_parent_and_cycles_are_rejected() {
    let (svc, _dir) = temp_service();
    seed(&svc, "a");
    seed(&svc, "b");
    seed(&svc, "c");

    // Self-reference.
    let err = set_meta(&svc, "a", None, None, ParentUpdate::Set("a".to_string())).unwrap_err();
    assert!(matches!(
        err.downcast_ref::<VaultError>(),
        Some(VaultError::InvalidParent { .. })
    ));

    // Direct cycle: a -> b, then b -> a.
    set_meta(&svc, "a", None, None, ParentUpdate::Set("b".to_string())).unwrap();
    let err = set_meta(&svc, "b", None, None, ParentUpdate::Set("a".to_string())).unwrap_err();
    assert!(matches!(
        err.downcast_ref::<VaultError>(),
        Some(VaultError::InvalidParent { .. })
    ));

    // Deeper cycle: a -> b -> c, then c -> a (a's ancestor chain is b, c).
    set_meta(&svc, "b", None, None, ParentUpdate::Set("c".to_string())).unwrap();
    let err = set_meta(&svc, "c", None, None, ParentUpdate::Set("a".to_string())).unwrap_err();
    assert!(matches!(
        err.downcast_ref::<VaultError>(),
        Some(VaultError::InvalidParent { .. })
    ));
}

#[test]
fn purging_a_parent_orphans_its_children() {
    let (svc, _dir) = temp_service();
    seed(&svc, "main");
    seed_child(&svc, "detail", "main");

    svc.purge(PurgeReq {
        project: project("proj"),
        name: file_name("main"),
        confirm: true,
    })
    .unwrap();

    // The child survives and is detached (ON DELETE SET NULL), not deleted.
    let child = get(&svc, "detail");
    assert_eq!(child.parent, None);
}

#[test]
fn children_listing_excludes_archived_children() {
    let (svc, _dir) = temp_service();
    seed(&svc, "main");
    seed_child(&svc, "alive", "main");
    seed_child(&svc, "gone", "main");

    svc.archive(NameRef {
        project: project("proj"),
        name: file_name("gone"),
    })
    .unwrap();

    let main = get(&svc, "main");
    let names: Vec<&str> = main.children.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["alive"]);
}

#[test]
fn list_rows_carry_the_parent_name() {
    let (svc, _dir) = temp_service();
    seed(&svc, "main");
    seed_child(&svc, "detail", "main");

    let rows = svc
        .list(ListReq {
            project: Some(project("proj")),
            tags: vec![],
            query: None,
        })
        .unwrap();
    let detail = rows.iter().find(|r| r.name == "detail").unwrap();
    assert_eq!(detail.parent.as_deref(), Some("main"));
    let main = rows.iter().find(|r| r.name == "main").unwrap();
    assert_eq!(main.parent, None);
}
