use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use studio_memory::memory_store::{MemoryStore, MemoryStoreError};
use studio_memory::portable_export::{
    export_portable_bundle, import_portable_bundle_offline, ExportRequest, PortableExportError,
};
use studio_seams::{
    DecisiveQuestion, ExportShareScope, MemoryItemInput, MemoryRecordKind, MethodPackProvenance,
    MethodPackV1, RepoTrustState, TerminologyMapping,
};

fn unique_path(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("studio-next-mem-{tag}-{nanos}"))
}

fn sample_method_pack() -> MethodPackV1 {
    MethodPackV1 {
        schema_version: 1,
        id: "rust_verify_loop_v1".to_string(),
        domain: "engineering".to_string(),
        version: "1.0.0".to_string(),
        license: "MIT".to_string(),
        provenance: MethodPackProvenance {
            source_name: "Studio Verified Playbook".to_string(),
            url_or_ref: "docs/STUDIO_MASTER_HUB.md".to_string(),
            verified_at: "2026-12-23".to_string(),
        },
        applicability_conditions: vec!["Rust workspace projects".to_string()],
        terminology_map: vec![TerminologyMapping {
            layperson_phrase: "自动检查".to_string(),
            domain_term: "CI Contract Gate".to_string(),
            plain_explanation: "每次提交前自动跑正反例测试".to_string(),
        }],
        decisive_questions: vec![DecisiveQuestion {
            question: "是否允许修改外部路径？".to_string(),
            impact: "决定沙箱边界".to_string(),
            default_if_skipped: "默认仅限项目内".to_string(),
        }],
        workflow_steps: vec!["cargo fmt -> clippy -> test".to_string()],
        pitfalls_counterexamples: vec!["跳过反例测试放行假绿灯".to_string()],
        verification_checks: vec!["tests_ran > 0".to_string()],
        requires_user_approval_before_side_effect: true,
    }
}

#[test]
fn contract_memory_store_positive_fts5_supersedes_cross_repo_whitelist_and_owner_card() {
    let db = unique_path("pos.db");
    let mut store = MemoryStore::open(&db).unwrap();
    store
        .set_repo_trust("repo-a", RepoTrustState::ReadWrite)
        .unwrap();
    store
        .set_repo_trust("repo-b", RepoTrustState::ReadOnly)
        .unwrap();
    store.allow_cross_repo_read("repo-a", "repo-b").unwrap();

    let env = BTreeMap::new();
    store
        .write_item(
            &MemoryItemInput {
                item_id: "card-1".to_string(),
                repo_id: "repo-a".to_string(),
                kind: MemoryRecordKind::OwnerCard,
                entity_key: "owner_profile".to_string(),
                body: "line1\nline2\nline3".to_string(),
                source_ref: "user:setup".to_string(),
                expires_at_ms: None,
                supersedes_item_id: None,
            },
            &env,
            1_000,
        )
        .unwrap();

    store
        .write_item(
            &MemoryItemInput {
                item_id: "fact-old".to_string(),
                repo_id: "repo-a".to_string(),
                kind: MemoryRecordKind::VerifiedFact,
                entity_key: "video_aspect".to_string(),
                body: "project video_aspect uses vertical 9x16 layout".to_string(),
                source_ref: "turn:1".to_string(),
                expires_at_ms: None,
                supersedes_item_id: None,
            },
            &env,
            1_100,
        )
        .unwrap();

    store
        .write_item(
            &MemoryItemInput {
                item_id: "fact-new".to_string(),
                repo_id: "repo-a".to_string(),
                kind: MemoryRecordKind::VerifiedFact,
                entity_key: "video_aspect".to_string(),
                body: "project video_aspect switched to horizontal 16x9 layout".to_string(),
                source_ref: "turn:2".to_string(),
                expires_at_ms: None,
                supersedes_item_id: Some("fact-old".to_string()),
            },
            &env,
            1_200,
        )
        .unwrap();

    let recall = store.recall("repo-a", "video_aspect", 2_000).unwrap();
    assert_eq!(recall.matched_facts.len(), 1);
    assert_eq!(recall.matched_facts[0].item_id, "fact-new");
    assert_eq!(store.raw_fts_count_for_item("fact-old").unwrap(), 0);

    let _ = fs::remove_file(&db);
    let _ = fs::remove_file(format!("{}-wal", db.display()));
    let _ = fs::remove_file(format!("{}-shm", db.display()));
}

#[test]
fn contract_memory_store_negative_enforces_a07_unsay_hard_veto_ttl_trust_and_10_line_card() {
    let db = unique_path("neg.db");
    let mut store = MemoryStore::open(&db).unwrap();
    store
        .set_repo_trust("repo-a", RepoTrustState::ReadWrite)
        .unwrap();
    store
        .set_repo_trust("repo-ro", RepoTrustState::ReadOnly)
        .unwrap();
    store
        .set_repo_trust("repo-deny", RepoTrustState::Deny)
        .unwrap();

    let env = BTreeMap::new();
    let too_long_card = (1..=11)
        .map(|i| format!("line{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(matches!(
        store.write_item(
            &MemoryItemInput {
                item_id: "bad-card".to_string(),
                repo_id: "repo-a".to_string(),
                kind: MemoryRecordKind::OwnerCard,
                entity_key: "owner".to_string(),
                body: too_long_card,
                source_ref: "u".to_string(),
                expires_at_ms: None,
                supersedes_item_id: None,
            },
            &env,
            1_000
        ),
        Err(MemoryStoreError::OwnerCardExceeds10Lines { lines: 11 })
    ));

    assert!(matches!(
        store.write_item(
            &MemoryItemInput {
                item_id: "ro-write".to_string(),
                repo_id: "repo-ro".to_string(),
                kind: MemoryRecordKind::VerifiedFact,
                entity_key: "x".to_string(),
                body: "cannot write".to_string(),
                source_ref: "u".to_string(),
                expires_at_ms: None,
                supersedes_item_id: None,
            },
            &env,
            1_000
        ),
        Err(MemoryStoreError::RepoReadOnly(_))
    ));

    assert!(matches!(
        store.recall("repo-deny", "anything", 1_000),
        Err(MemoryStoreError::RepoAccessDenied(_))
    ));

    store
        .write_item(
            &MemoryItemInput {
                item_id: "secret-pref".to_string(),
                repo_id: "repo-a".to_string(),
                kind: MemoryRecordKind::Preference,
                entity_key: "coffee_order".to_string(),
                body: "user likes oatmilk latte every morning".to_string(),
                source_ref: "chat:9".to_string(),
                expires_at_ms: None,
                supersedes_item_id: None,
            },
            &env,
            1_000,
        )
        .unwrap();

    let before_unsay = store.recall("repo-a", "oatmilk", 1_500).unwrap();
    assert_eq!(before_unsay.matched_facts.len(), 1);

    let audit = store
        .unsay_or_delete("repo-a", "secret-pref", "user_requested_forget", 2_000)
        .unwrap();
    assert_eq!(audit.item_id, "secret-pref");
    assert_eq!(store.raw_fts_count_for_item("secret-pref").unwrap(), 0);
    let after_unsay = store.recall("repo-a", "oatmilk", 1_500).unwrap();
    assert!(after_unsay.matched_facts.is_empty());
    let audits = store.deletion_audits().unwrap();
    assert_eq!(audits.len(), 1);
    assert!(!audits[0].reason.contains("oatmilk"));

    store
        .write_item(
            &MemoryItemInput {
                item_id: "fact-cloud".to_string(),
                repo_id: "repo-a".to_string(),
                kind: MemoryRecordKind::VerifiedFact,
                entity_key: "cloud_upload".to_string(),
                body: "cloud_upload endpoint draft".to_string(),
                source_ref: "t1".to_string(),
                expires_at_ms: None,
                supersedes_item_id: None,
            },
            &env,
            2_100,
        )
        .unwrap();
    store
        .write_item(
            &MemoryItemInput {
                item_id: "veto-cloud".to_string(),
                repo_id: "repo-a".to_string(),
                kind: MemoryRecordKind::HardVeto,
                entity_key: "cloud_upload".to_string(),
                body: "NEVER upload local project files to cloud".to_string(),
                source_ref: "user:veto".to_string(),
                expires_at_ms: None,
                supersedes_item_id: None,
            },
            &env,
            2_200,
        )
        .unwrap();
    let veto_recall = store.recall("repo-a", "cloud_upload", 2_500).unwrap();
    assert_eq!(veto_recall.hard_vetoes.len(), 1);
    assert!(veto_recall.matched_facts.is_empty());

    store
        .write_item(
            &MemoryItemInput {
                item_id: "temp-ttl".to_string(),
                repo_id: "repo-a".to_string(),
                kind: MemoryRecordKind::VerifiedFact,
                entity_key: "ephemeral_note".to_string(),
                body: "ephemeral_note valid until 3000".to_string(),
                source_ref: "t2".to_string(),
                expires_at_ms: Some(3_000),
                supersedes_item_id: None,
            },
            &env,
            2_600,
        )
        .unwrap();
    assert!(store
        .recall("repo-a", "ephemeral_note", 4_000)
        .unwrap()
        .matched_facts
        .is_empty());

    let _ = fs::remove_file(&db);
    let _ = fs::remove_file(format!("{}-wal", db.display()));
    let _ = fs::remove_file(format!("{}-shm", db.display()));
}

#[test]
fn contract_portable_export_positive_exports_verifies_offline_and_locks_0444_mirror() {
    let db = unique_path("exp-pos.db");
    let export_dir = unique_path("exp-dir");
    let mut store = MemoryStore::open(&db).unwrap();
    store
        .set_repo_trust("repo-p", RepoTrustState::ReadWrite)
        .unwrap();
    let env = BTreeMap::new();
    store
        .write_item(
            &MemoryItemInput {
                item_id: "f1".to_string(),
                repo_id: "repo-p".to_string(),
                kind: MemoryRecordKind::VerifiedFact,
                entity_key: "build".to_string(),
                body: "use cargo clippy -D warnings".to_string(),
                source_ref: "docs".to_string(),
                expires_at_ms: None,
                supersedes_item_id: None,
            },
            &env,
            1_000,
        )
        .unwrap();

    let manifest = export_portable_bundle(
        &store,
        ExportRequest {
            repo_id: "repo-p",
            active_decisions: vec!["dec-1: keep zero-lockin export".to_string()],
            method_packs: vec![sample_method_pack()],
            share_scope: ExportShareScope::CrossPlatformPortable,
            env_vars: &env,
            dest_dir: &export_dir,
            now_ms: 2_000,
        },
    )
    .unwrap();
    assert_eq!(manifest.verified_facts_count, 1);
    assert_eq!(manifest.verified_methods_count, 1);

    let mirror_mode = fs::metadata(export_dir.join("memory_readonly_mirror.md"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mirror_mode, 0o444);

    let (re_manifest, re_bundle) = import_portable_bundle_offline(&export_dir).unwrap();
    assert_eq!(re_manifest, manifest);
    assert_eq!(re_bundle.items.len(), 1);
    assert_eq!(re_bundle.method_packs.len(), 1);

    let _ = fs::set_permissions(
        export_dir.join("memory_readonly_mirror.md"),
        fs::Permissions::from_mode(0o600),
    );
    let _ = fs::remove_dir_all(&export_dir);
    let _ = fs::remove_file(&db);
    let _ = fs::remove_file(format!("{}-wal", db.display()));
    let _ = fs::remove_file(format!("{}-shm", db.display()));
}

#[test]
fn contract_portable_export_negative_blocks_secret_leak_agpl_method_and_tampered_bundle_digest() {
    let db = unique_path("exp-neg.db");
    let export_dir = unique_path("exp-neg-dir");
    let mut store = MemoryStore::open(&db).unwrap();
    store
        .set_repo_trust("repo-n", RepoTrustState::ReadWrite)
        .unwrap();

    let mut env = BTreeMap::new();
    env.insert(
        "OPENAI_API_KEY".to_string(),
        "SuperSecretExportToken_123456".to_string(),
    );

    let leak_err = export_portable_bundle(
        &store,
        ExportRequest {
            repo_id: "repo-n",
            active_decisions: vec!["accidental leak: SuperSecretExportToken_123456".to_string()],
            method_packs: vec![],
            share_scope: ExportShareScope::PrivateLocalBackup,
            env_vars: &env,
            dest_dir: &export_dir,
            now_ms: 1_000,
        },
    )
    .unwrap_err();
    assert!(matches!(
        leak_err,
        PortableExportError::SecretLeakBlocked(_)
    ));

    let mut bad_pack = sample_method_pack();
    bad_pack.license = "AGPL-3.0".to_string();
    let lic_err = export_portable_bundle(
        &store,
        ExportRequest {
            repo_id: "repo-n",
            active_decisions: vec!["clean decision".to_string()],
            method_packs: vec![bad_pack],
            share_scope: ExportShareScope::PublicContributionOptIn,
            env_vars: &env,
            dest_dir: &export_dir,
            now_ms: 1_000,
        },
    )
    .unwrap_err();
    assert_eq!(
        lic_err,
        PortableExportError::InvalidMethodPack("disallowed_method_pack_license")
    );

    export_portable_bundle(
        &store,
        ExportRequest {
            repo_id: "repo-n",
            active_decisions: vec!["clean decision".to_string()],
            method_packs: vec![sample_method_pack()],
            share_scope: ExportShareScope::PrivateLocalBackup,
            env_vars: &env,
            dest_dir: &export_dir,
            now_ms: 2_000,
        },
    )
    .unwrap();
    fs::write(
        export_dir.join("portable_bundle.json"),
        "{\"tampered\":true}",
    )
    .unwrap();
    assert!(matches!(
        import_portable_bundle_offline(&export_dir),
        Err(PortableExportError::DigestMismatch { .. })
    ));

    let _ = fs::set_permissions(
        export_dir.join("memory_readonly_mirror.md"),
        fs::Permissions::from_mode(0o600),
    );
    let _ = fs::remove_dir_all(&export_dir);
    let _ = fs::remove_file(&db);
    let _ = fs::remove_file(format!("{}-wal", db.display()));
    let _ = fs::remove_file(format!("{}-shm", db.display()));
}
