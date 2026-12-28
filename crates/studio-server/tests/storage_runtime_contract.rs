use rusqlite::Connection;
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Instant;
use studio_server::storage_runtime::{
    collect_references, extract_names, plan_cleanup, remove_entry, scan, storage_root, StorageKind,
    StoredEntry, IN_USE_GRACE_MS,
};

const NOW: u64 = 10 * IN_USE_GRACE_MS;
const ATT_A: &str = "att-0123456789abcdef0123456789abcdef";
const ATT_B: &str = "att-fedcba9876543210fedcba9876543210";
const VT: &str = "vt-1798154832509";

fn entry(name: &str, bytes: u64, age_ms: u64) -> StoredEntry {
    StoredEntry {
        name: name.to_string(),
        bytes,
        modified_ms: NOW - age_ms,
    }
}

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "storage-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&d).unwrap();
    d
}

fn db_with(dir: &Path, file: &str, table: &str, text: &str) {
    let c = Connection::open(dir.join(file)).unwrap();
    c.execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS {table} (v TEXT, b BLOB)"
    ))
    .unwrap();
    c.execute(&format!("INSERT INTO {table} VALUES (?1, NULL)"), (text,))
        .unwrap();
}

type Source = Box<dyn Fn(&Path, &str)>;

fn none() -> BTreeSet<String> {
    BTreeSet::new()
}

#[test]
fn contract_storage_runtime_positive_old_unreferenced_entries_are_offered() {
    let entries = [
        entry(ATT_A, 100, 2 * IN_USE_GRACE_MS),
        entry(ATT_B, 50, 3 * IN_USE_GRACE_MS),
    ];
    let plan = plan_cleanup(StorageKind::Attachments, &entries, &none(), &none(), NOW);
    assert_eq!(plan.deletable, vec![ATT_A.to_string(), ATT_B.to_string()]);
    assert_eq!(plan.deletable_bytes, 150);
    let ev = [entry(VT, 7, 2 * IN_USE_GRACE_MS)];
    let plan = plan_cleanup(StorageKind::VisualEvidence, &ev, &none(), &none(), NOW);
    assert_eq!(plan.deletable, vec![VT.to_string()]);
}

#[test]
fn contract_storage_runtime_positive_names_are_pulled_out_in_one_pass() {
    let mut out = BTreeSet::new();
    extract_names(
        format!("x{ATT_A}y \"/data/visual-evidence/{VT}/f\" att-zz vt- att-0123").as_bytes(),
        &mut out,
    );
    assert_eq!(
        out,
        [ATT_A.to_string(), VT.to_string()].into_iter().collect()
    );
}

#[test]
fn contract_storage_runtime_positive_every_data_store_counts_as_a_reference() {
    // One test per source the coordinator listed: memory, MCP gateway, review ledger, auto review, arena run.json and arena receipts.
    let sources: [(&str, Source); 6] = [
        (
            "memory.sqlite",
            Box::new(|d, n| db_with(d, "memory.sqlite", "memories", n)),
        ),
        (
            "mcp_gateway.sqlite",
            Box::new(|d, n| db_with(d, "mcp_gateway.sqlite", "proposals", n)),
        ),
        (
            "review_ledger.sqlite",
            Box::new(|d, n| db_with(d, "review_ledger.sqlite", "runs", n)),
        ),
        (
            "auto_review.sqlite",
            Box::new(|d, n| db_with(d, "auto_review.sqlite", "events", n)),
        ),
        (
            "arena run.json",
            Box::new(|d, n| {
                fs::create_dir_all(d.join("arena/ar-1")).unwrap();
                fs::write(
                    d.join("arena/ar-1/run.json"),
                    format!("{{\"task\":\"see {n}\"}}"),
                )
                .unwrap();
            }),
        ),
        (
            "arena receipt",
            Box::new(|d, n| {
                fs::create_dir_all(d.join("arena/ar-2/evidence/A")).unwrap();
                fs::write(
                    d.join("arena/ar-2/evidence/A/receipt.json"),
                    format!("[\"{n}\"]"),
                )
                .unwrap();
            }),
        ),
    ];
    for (label, put) in sources {
        let d = tmp("src");
        put(&d, ATT_A);
        let refs = collect_references(&d, StorageKind::Attachments).unwrap();
        assert!(refs.contains(ATT_A), "{label} must keep the attachment");
        assert!(!refs.contains(ATT_B), "{label}");
        let _ = fs::remove_dir_all(&d);
    }
}

#[test]
fn contract_storage_runtime_positive_event_stream_only_counts_for_evidence() {
    let d = tmp("events");
    db_with(
        &d,
        "kernel.sqlite",
        "studio_events",
        &format!("{{\"att\":\"{ATT_A}\",\"evidence_dir\":\"/x/{VT}\"}}"),
    );
    db_with(&d, "kernel.sqlite", "events", ATT_A);
    let att = collect_references(&d, StorageKind::Attachments).unwrap();
    assert!(
        !att.contains(ATT_A),
        "an event log line alone does not keep an attachment"
    );
    let ev = collect_references(&d, StorageKind::VisualEvidence).unwrap();
    assert!(
        ev.contains(VT),
        "desktop evidence stays while its task record exists"
    );
    db_with(&d, "kernel.sqlite", "messages", ATT_A);
    assert!(collect_references(&d, StorageKind::Attachments)
        .unwrap()
        .contains(ATT_A));
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn contract_storage_runtime_negative_unreadable_source_blocks_cleanup() {
    let d = tmp("bad-db");
    fs::write(
        d.join("memory.sqlite"),
        b"this is not a database at all, just junk bytes",
    )
    .unwrap();
    assert!(
        collect_references(&d, StorageKind::Attachments).is_err(),
        "a broken database is not 'no reference'"
    );
    let _ = fs::remove_dir_all(&d);

    let d = tmp("bad-arena");
    fs::create_dir_all(d.join("arena/ar-1")).unwrap();
    let f = d.join("arena/ar-1/run.json");
    fs::write(&f, "{}").unwrap();
    fs::set_permissions(&f, fs::Permissions::from_mode(0o000)).unwrap();
    let unreadable = fs::read(&f).is_err();
    let got = collect_references(&d, StorageKind::Attachments);
    fs::set_permissions(&f, fs::Permissions::from_mode(0o600)).unwrap();
    if unreadable {
        assert!(got.is_err(), "an unreadable arena record blocks cleanup");
    }
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn contract_storage_runtime_negative_referenced_recent_draft_and_foreign_are_kept() {
    let entries = [
        entry(ATT_A, 100, 2 * IN_USE_GRACE_MS),
        entry(ATT_B, 50, 60_000),
        entry(
            "att-11111111111111111111111111111111",
            5,
            9 * IN_USE_GRACE_MS,
        ),
        entry("notes.txt", 9, 5 * IN_USE_GRACE_MS),
        entry("att-zz", 9, 5 * IN_USE_GRACE_MS),
    ];
    let referenced: BTreeSet<String> = [ATT_A.to_string()].into_iter().collect();
    let draft: BTreeSet<String> = ["att-11111111111111111111111111111111".to_string()]
        .into_iter()
        .collect();
    let plan = plan_cleanup(StorageKind::Attachments, &entries, &referenced, &draft, NOW);
    assert!(plan.deletable.is_empty(), "{:?}", plan.deletable);
    let reason = |n: &str| plan.kept.iter().find(|k| k.name == n).unwrap().reason;
    assert_eq!(reason(ATT_A), "referenced");
    assert_eq!(reason(ATT_B), "recent");
    assert_eq!(reason("att-11111111111111111111111111111111"), "in_draft");
    assert_eq!(reason("notes.txt"), "not_ours");
    assert_eq!(reason("att-zz"), "not_ours");
    assert!(StorageKind::parse("../attachments").is_none());
}

#[test]
fn contract_storage_runtime_positive_scan_measures_without_following_links() {
    let dir = tmp("scan");
    fs::create_dir_all(dir.join(ATT_A)).unwrap();
    fs::write(dir.join(ATT_A).join("blob.png"), vec![0u8; 1000]).unwrap();
    let outside = tmp("outside");
    fs::write(outside.join("big"), vec![0u8; 5000]).unwrap();
    symlink(outside.join("big"), dir.join(ATT_A).join("link")).unwrap();
    let found = scan(&dir);
    assert_eq!(found.len(), 1);
    assert!(
        found[0].bytes >= 1000 && found[0].bytes < 5000,
        "{}",
        found[0].bytes
    );
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&outside);
}

#[test]
fn contract_storage_runtime_negative_delete_never_follows_links() {
    let base = tmp("del");
    let dir = base.join("attachments");
    let keep = base.join("outside");
    fs::create_dir_all(&keep).unwrap();
    fs::write(keep.join("precious.txt"), b"keep me").unwrap();
    fs::create_dir_all(dir.join(ATT_A)).unwrap();
    symlink(&keep, dir.join(ATT_A).join("inner-link")).unwrap();
    symlink(&keep, dir.join(ATT_B)).unwrap();
    remove_entry(StorageKind::Attachments, &dir, ATT_A).unwrap();
    remove_entry(StorageKind::Attachments, &dir, ATT_B).unwrap();
    assert!(!dir.join(ATT_A).exists() && fs::symlink_metadata(dir.join(ATT_B)).is_err());
    assert_eq!(fs::read(keep.join("precious.txt")).unwrap(), b"keep me");
    assert!(remove_entry(StorageKind::Attachments, &base, "outside").is_err());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn contract_storage_runtime_negative_linked_storage_folder_is_refused() {
    let base = tmp("rootlink");
    let elsewhere = tmp("rootlink-target");
    fs::create_dir_all(elsewhere.join(ATT_A)).unwrap();
    symlink(&elsewhere, base.join("attachments")).unwrap();
    assert_eq!(
        storage_root(&base, StorageKind::Attachments),
        Err("storage_root_is_link".to_string())
    );
    assert_eq!(storage_root(&base, StorageKind::VisualEvidence), Ok(None));
    fs::create_dir_all(base.join("visual-evidence")).unwrap();
    assert!(storage_root(&base, StorageKind::VisualEvidence)
        .unwrap()
        .is_some());
    assert!(elsewhere.join(ATT_A).exists());
    let _ = fs::remove_dir_all(&base);
    let _ = fs::remove_dir_all(&elsewhere);
}

#[test]
fn contract_storage_runtime_positive_large_store_scan_stays_quick() {
    // RATIONALE: the coordinator asked for a rough figure: 5000 attachments referenced from 100,000 message rows.
    let d = tmp("perf");
    let c = Connection::open(d.join("kernel.sqlite")).unwrap();
    c.execute_batch("CREATE TABLE messages (content TEXT, attachments_json TEXT); BEGIN;")
        .unwrap();
    {
        let mut ins = c.prepare("INSERT INTO messages VALUES (?1, ?2)").unwrap();
        for i in 0..100_000u32 {
            let att = if i % 20 == 0 {
                format!("[{{\"attachment_id\":\"att-{:032x}\"}}]", i / 20)
            } else {
                "[]".to_string()
            };
            ins.execute((
                format!("消息 {i}：这是一段普通的对话内容，用来模拟真实长度。").repeat(3),
                att,
            ))
            .unwrap();
        }
    }
    c.execute_batch("COMMIT;").unwrap();
    drop(c);
    let start = Instant::now();
    let refs = collect_references(&d, StorageKind::Attachments).unwrap();
    let took = start.elapsed();
    println!(
        "storage reference scan: 100000 rows, {} names, {:?}",
        refs.len(),
        took
    );
    assert_eq!(refs.len(), 5000);
    assert!(took.as_secs() < 10, "{took:?}");
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn contract_storage_runtime_positive_running_arena_copies_do_not_block_or_count() {
    let d = tmp("copies");
    let run = d.join("arena/arena-1");
    let copy = run.join("copies/A");
    fs::create_dir_all(&copy).unwrap();
    fs::write(run.join("run.json"), format!("{{\"x\":\"{ATT_A}\"}}")).unwrap();
    fs::write(copy.join("notes.md"), ATT_B).unwrap();
    fs::File::create(copy.join("video.bin"))
        .unwrap()
        .set_len(64 * 1024 * 1024)
        .unwrap();
    let found = collect_references(&d, StorageKind::Attachments).unwrap();
    assert!(found.contains(ATT_A) && !found.contains(ATT_B), "{found:?}");

    fs::File::create(run.join("huge.json"))
        .unwrap()
        .set_len(64 * 1024 * 1024)
        .unwrap();
    assert!(
        collect_references(&d, StorageKind::Attachments).is_err(),
        "a record too large to check blocks cleanup"
    );
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn contract_storage_runtime_positive_saved_checkpoints_count_as_references() {
    use studio_workbench::git_undo::{CheckpointHandle, CheckpointStore};
    let d = tmp("checkpoint-refs");
    let store = studio_server::workbench_runtime::KernelCheckpointStore::open(&d).unwrap();
    let handle: CheckpointHandle = serde_json::from_value(serde_json::json!({
        "checkpoint_id": "cp-1",
        "tree_oid": "t",
        "base_head_oid": "h",
        "tracked_paths": [format!("uploads/{ATT_A}.png")],
        "dialogue_seq_at_capture": 1,
        "consumed": true,
    }))
    .unwrap();
    store.save(&handle).unwrap();
    drop(store);
    let refs = collect_references(&d, StorageKind::Attachments).unwrap();
    assert!(
        refs.contains(ATT_A),
        "a saved checkpoint must keep its attachment: {refs:?}"
    );
}
