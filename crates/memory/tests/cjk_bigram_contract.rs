use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use studio_memory::memory_store::MemoryStore;
use studio_seams::{MemoryItemInput, MemoryRecordKind, RepoTrustState};

fn db(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "sn-mem-cjk-{tag}-{}-{nanos}.sqlite",
        std::process::id()
    ))
}

fn open(path: &std::path::Path) -> MemoryStore {
    let mut s = MemoryStore::open(path).unwrap();
    s.set_repo_trust("repo", RepoTrustState::ReadWrite).unwrap();
    s
}

fn fact(id: &str, body: &str) -> MemoryItemInput {
    MemoryItemInput {
        item_id: id.to_string(),
        repo_id: "repo".to_string(),
        kind: MemoryRecordKind::VerifiedFact,
        entity_key: id.to_string(),
        body: body.to_string(),
        source_ref: "test".to_string(),
        expires_at_ms: None,
        supersedes_item_id: None,
    }
}

fn ids(s: &mut MemoryStore, q: &str, any: bool) -> Vec<String> {
    let out = if any {
        s.recall_relevant("repo", q, 10)
    } else {
        s.recall("repo", q, 10)
    }
    .unwrap();
    out.matched_facts.into_iter().map(|h| h.item_id).collect()
}

fn cleanup(p: &std::path::Path) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", p.display()));
    }
}

#[test]
fn contract_memory_store_positive_cjk_bigram_matches_inner_words() {
    let p = db("pos");
    let mut s = open(&p);
    let env = BTreeMap::new();
    s.write_item(&fact("db", "数据库连接池配置在 config/db.toml 里"), &env, 1)
        .unwrap();
    s.write_item(&fact("mix", "Rust记忆检索用 FTS5"), &env, 2)
        .unwrap();
    s.write_item(&fact("jp", "メモリ検索の設定"), &env, 3)
        .unwrap();
    s.write_item(&fact("en", "the walrus prefers cold water"), &env, 4)
        .unwrap();
    for (q, want) in [
        ("连接池", "db"),
        ("配置", "db"),
        ("池", "db"),
        ("记忆", "mix"),
        ("检索", "mix"),
        ("Rust", "mix"),
        ("検索", "jp"),
        ("walrus", "en"),
    ] {
        assert_eq!(ids(&mut s, q, false), vec![want.to_string()], "query {q}");
    }
    assert_eq!(
        ids(&mut s, "请帮我看看连接池为什么报错", true),
        vec!["db".to_string()]
    );
    assert!(ids(&mut s, "数据库 db.toml", false).contains(&"db".to_string()));
    cleanup(&p);
}

#[test]
fn contract_memory_store_negative_cjk_bigram_rejects_non_adjacent_and_old_index_is_migrated() {
    let p = db("neg");
    let env = BTreeMap::new();
    {
        let mut s = open(&p);
        s.write_item(&fact("db", "数据库连接池配置"), &env, 1)
            .unwrap();
        for q in ["连池", "池连", "数据仓库", "\" OR body:*", "NEAR(连接"] {
            assert!(ids(&mut s, q, false).is_empty(), "query {q} must not match");
        }
        s.unsay_or_delete("repo", "db", "user", 2).unwrap();
        assert!(
            ids(&mut s, "连接池", false).is_empty(),
            "deleted memory must not come back"
        );
        s.write_item(&fact("old", "旧索引里的整段中文"), &env, 3)
            .unwrap();
    }
    {
        let conn = rusqlite::Connection::open(&p).unwrap();
        conn.execute(
            "UPDATE memory_fts SET body = '旧索引里的整段中文' WHERE item_id = 'old'",
            [],
        )
        .unwrap();
        conn.execute("DELETE FROM memory_meta WHERE key = 'fts_tokenization'", [])
            .unwrap();
    }
    let mut s = open(&p);
    assert_eq!(
        ids(&mut s, "整段", false),
        vec!["old".to_string()],
        "reopen must rebuild a pre-bigram index once"
    );
    assert!(
        ids(&mut s, "连接池", false).is_empty(),
        "migration must not revive deleted memory"
    );
    cleanup(&p);
}
