//! Phase 1 acceptance: storage durability and concurrency. Exercises WAL + OCC across many threads
//! and across two independent services sharing one on-disk store (an in-process stand-in for the
//! multi-process deployment model).

mod common;

use std::sync::Arc;

use common::{file_name, project, reopen_service, temp_service};
use vault_mcp::domain::Format;
use vault_mcp::error::VaultError;
use vault_mcp::service::{GetReq, SaveReq, VaultService};

fn is_conflict(err: &anyhow::Error) -> bool {
    matches!(
        err.downcast_ref::<VaultError>(),
        Some(VaultError::Conflict { .. })
    )
}

/// Read-modify-write a unique line onto the file, retrying on conflict until it lands.
fn append_line(svc: &VaultService, line: &str) {
    loop {
        let got = svc
            .get(GetReq {
                project: project("proj"),
                name: file_name("log"),
                version: None,
            })
            .expect("get");
        let mut content = got.content;
        content.push_str(line);

        let result = svc.save(SaveReq {
            project: project("proj"),
            name: file_name("log"),
            content,
            summary: "concurrent append".to_string(),
            base_version: Some(got.current_version),
            tags: None,
            format: Format::Text,
        });
        match result {
            Ok(_) => return,
            Err(e) if is_conflict(&e) => continue,
            Err(e) => panic!("unexpected error: {e:#}"),
        }
    }
}

#[test]
fn immutable_snapshots_preserve_old_versions() {
    let (svc, _dir) = temp_service();
    svc.save(SaveReq {
        project: project("proj"),
        name: file_name("doc"),
        content: "original".to_string(),
        summary: "v1".to_string(),
        base_version: None,
        tags: None,
        format: Format::Text,
    })
    .unwrap();
    svc.save(SaveReq {
        project: project("proj"),
        name: file_name("doc"),
        content: "rewritten".to_string(),
        summary: "v2".to_string(),
        base_version: Some(1),
        tags: None,
        format: Format::Text,
    })
    .unwrap();

    let v1 = svc
        .get(GetReq {
            project: project("proj"),
            name: file_name("doc"),
            version: Some(1),
        })
        .unwrap();
    assert_eq!(v1.content, "original", "old version must stay immutable");
    assert_eq!(v1.current_version, 2, "token still reports current version");
}

#[test]
fn reopening_the_store_is_idempotent() {
    let (svc, dir) = temp_service();
    svc.save(SaveReq {
        project: project("proj"),
        name: file_name("doc"),
        content: "hi".to_string(),
        summary: "s".to_string(),
        base_version: None,
        tags: None,
        format: Format::Text,
    })
    .unwrap();

    // A second open (fresh pool, re-run migrations) must see the data and not error.
    let svc2 = reopen_service(&dir);
    let got = svc2
        .get(GetReq {
            project: project("proj"),
            name: file_name("doc"),
            version: None,
        })
        .unwrap();
    assert_eq!(got.content, "hi");
}

#[test]
fn concurrent_writers_never_lose_updates() {
    const WRITERS: usize = 16;

    let (svc_a, dir) = temp_service();
    svc_a
        .save(SaveReq {
            project: project("proj"),
            name: file_name("log"),
            content: String::new(),
            summary: "seed".to_string(),
            base_version: None,
            tags: None,
            format: Format::Text,
        })
        .unwrap();

    // A second service over the same store stands in for a separate process.
    let svc_b = Arc::new(reopen_service(&dir));
    let svc_a = Arc::new(svc_a);

    std::thread::scope(|scope| {
        for i in 0..WRITERS {
            let svc = if i % 2 == 0 {
                Arc::clone(&svc_a)
            } else {
                Arc::clone(&svc_b)
            };
            scope.spawn(move || {
                append_line(&svc, &format!("line-{i}\n"));
            });
        }
    });

    let final_doc = svc_a
        .get(GetReq {
            project: project("proj"),
            name: file_name("log"),
            version: None,
        })
        .unwrap();

    // Every writer's line survived (no lost updates) ...
    for i in 0..WRITERS {
        assert!(
            final_doc.content.contains(&format!("line-{i}\n")),
            "missing line-{i}; content was:\n{}",
            final_doc.content
        );
    }
    // ... and versions advanced monotonically: seed (v1) + WRITERS successful writes.
    assert_eq!(final_doc.current_version, (WRITERS + 1) as u32);
}
