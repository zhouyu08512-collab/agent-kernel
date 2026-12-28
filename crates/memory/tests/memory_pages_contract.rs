use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use studio_memory::memory_pages::{page_slug, sync_memory_pages, MemoryPagesError};
use studio_seams::{MemoryRecallHit, MemoryRecordKind};

fn tmp(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let d = std::env::temp_dir().join(format!("sn-pages-{tag}-{nanos}"));
    fs::create_dir_all(&d).unwrap();
    d
}

fn hit(id: &str, kind: MemoryRecordKind, body: &str) -> MemoryRecallHit {
    MemoryRecallHit {
        item_id: id.to_string(),
        repo_id: "repo".to_string(),
        kind,
        entity_key: id.to_string(),
        body: body.to_string(),
        source_ref: "test".to_string(),
    }
}

fn allow(_: &Path) -> Result<(), String> {
    Ok(())
}

#[test]
fn contract_memory_pages_positive_atomic_0444_rebuild_and_distinct_slugs() {
    let ws = tmp("pos");
    let items = vec![
        hit("a/b", MemoryRecordKind::VerifiedFact, "first"),
        hit("a?b", MemoryRecordKind::VerifiedFact, "second"),
        hit("rule", MemoryRecordKind::UserRule, "line one\nline two"),
    ];
    assert_ne!(page_slug("a/b"), page_slug("a?b"));
    let report = sync_memory_pages(&ws, "repo", &items, 1, &allow).unwrap();
    assert_eq!(report.pages, 3);
    let root = ws.join(".studio/memory-pages");
    let page = root.join(format!("verified_fact/{}.md", page_slug("a/b")));
    assert_eq!(
        fs::metadata(&page).unwrap().permissions().mode() & 0o777,
        0o444
    );
    assert!(fs::read_to_string(&page).unwrap().contains("first"));
    sync_memory_pages(&ws, "repo", &items[2..], 2, &allow).unwrap();
    assert!(!page.exists(), "a rebuild drops pages of removed items");
    assert!(fs::read_to_string(root.join("index.md"))
        .unwrap()
        .contains("条目：1"));
}

#[test]
fn contract_memory_pages_negative_symlinks_and_boundary_refusals_write_nothing() {
    let ws = tmp("neg");
    let outside = tmp("neg-outside");
    fs::create_dir_all(ws.join(".studio")).unwrap();
    symlink(&outside, ws.join(".studio/memory-pages")).unwrap();
    let items = vec![hit("x", MemoryRecordKind::VerifiedFact, "x")];
    assert!(matches!(
        sync_memory_pages(&ws, "repo", &items, 1, &allow),
        Err(MemoryPagesError::UnsafePath(_))
    ));
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);

    let ws2 = tmp("neg-frozen");
    let deny = |_: &Path| Err("frozen".to_string());
    assert!(matches!(
        sync_memory_pages(&ws2, "repo", &items, 1, &deny),
        Err(MemoryPagesError::UnsafePath(_))
    ));
    assert!(
        !ws2.join(".studio").exists(),
        "a frozen project gets no directory at all"
    );
}

#[test]
fn contract_memory_pages_negative_review_r1_user_added_files_survive_resync() {
    let ws = tmp("user-added");
    let items = vec![hit("v", MemoryRecordKind::HardVeto, "a")];
    sync_memory_pages(&ws, "repo", &items, 1, &allow).unwrap();
    fs::write(ws.join(".studio/memory-pages/my-notes.md"), "my notes").unwrap();
    let report = sync_memory_pages(&ws, "repo", &items, 2, &allow).unwrap();
    assert_eq!(report.preserved_user_edits, vec!["my-notes.md".to_string()]);
    let kept =
        fs::read_to_string(ws.join(".studio/memory-pages.user-edits/2-my-notes.md")).unwrap();
    assert_eq!(kept, "my notes");
    assert_eq!(
        fs::read_to_string(ws.join(".studio/memory-pages/.gitignore")).unwrap(),
        "*\n"
    );
}
