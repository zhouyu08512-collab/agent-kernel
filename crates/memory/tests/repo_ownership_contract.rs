use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use studio_memory::memory_store::{MemoryStore, MemoryStoreError};
use studio_seams::{MemoryItemInput, MemoryRecordKind, RepoTrustState};

fn store(tag: &str) -> MemoryStore {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path: PathBuf = std::env::temp_dir().join(format!("sn-mem-own-{tag}-{nanos}.sqlite"));
    let mut s = MemoryStore::open(&path).unwrap();
    s.set_repo_trust("repo-a", RepoTrustState::ReadWrite)
        .unwrap();
    s.set_repo_trust("repo-b", RepoTrustState::ReadWrite)
        .unwrap();
    s
}

fn item(repo: &str, id: &str, body: &str, supersedes: Option<&str>) -> MemoryItemInput {
    MemoryItemInput {
        item_id: id.to_string(),
        repo_id: repo.to_string(),
        kind: MemoryRecordKind::VerifiedFact,
        entity_key: id.to_string(),
        body: body.to_string(),
        source_ref: "test".to_string(),
        expires_at_ms: None,
        supersedes_item_id: supersedes.map(str::to_string),
    }
}

#[test]
fn contract_memory_store_positive_ownership_owner_writes_supersedes_and_deletes() {
    let mut s = store("pos");
    let env = BTreeMap::new();
    s.write_item(&item("repo-a", "a1", "alpha walrus", None), &env, 1)
        .unwrap();
    s.write_item(&item("repo-a", "a1", "alpha walrus v2", None), &env, 2)
        .unwrap();
    s.write_item(&item("repo-a", "a2", "alpha narwhal", Some("a1")), &env, 3)
        .unwrap();
    assert_eq!(s.raw_fts_count_for_item("a1").unwrap(), 0);
    let audit = s.unsay_or_delete("repo-a", "a2", "user", 4).unwrap();
    assert_eq!(audit.repo_id, "repo-a");
    assert_eq!(s.raw_fts_count_for_item("a2").unwrap(), 0);
}

#[test]
fn contract_memory_store_negative_ownership_other_repo_cannot_overwrite_supersede_or_delete() {
    let mut s = store("neg");
    let env = BTreeMap::new();
    s.write_item(&item("repo-a", "a1", "alpha walrus", None), &env, 1)
        .unwrap();

    let overwrite = s.write_item(&item("repo-b", "a1", "hijacked", None), &env, 2);
    assert!(matches!(
        overwrite,
        Err(MemoryStoreError::ItemIdOwnedByAnotherRepo(_))
    ));

    s.write_item(&item("repo-b", "b1", "beta", Some("a1")), &env, 3)
        .unwrap();
    assert_eq!(s.raw_fts_count_for_item("a1").unwrap(), 1);

    let delete = s.unsay_or_delete("repo-b", "a1", "cross", 4);
    assert!(matches!(delete, Err(MemoryStoreError::ItemNotFound(_))));

    let hits = s.recall("repo-a", "walrus", 5).unwrap().matched_facts;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].body, "alpha walrus");
    assert!(s.deletion_audits().unwrap().is_empty());

    s.set_repo_trust("repo-a", RepoTrustState::ReadOnly)
        .unwrap();
    assert!(matches!(
        s.unsay_or_delete("repo-a", "a1", "ro", 6),
        Err(MemoryStoreError::RepoReadOnly(_))
    ));
}
