use rusqlite::Connection;
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Barrier};
use std::thread;
use studio_memory::memory_pages::{sync_memory_pages, MEMORY_PAGES_DIR};
use studio_memory::memory_store::MemoryStore;
use studio_seams::{MemoryItemInput, MemoryRecallHit, MemoryRecordKind, RepoTrustState};

const REPO: &str = "repo";

fn tmp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sn-memdur-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn open(path: &Path) -> MemoryStore {
    let mut store = MemoryStore::open(path).unwrap();
    store
        .set_repo_trust(REPO, RepoTrustState::ReadWrite)
        .unwrap();
    store
}

fn item(id: &str, body: &str, supersedes: Option<&str>) -> MemoryItemInput {
    MemoryItemInput {
        item_id: id.to_string(),
        repo_id: REPO.to_string(),
        kind: MemoryRecordKind::VerifiedFact,
        entity_key: format!("key-{id}"),
        body: body.to_string(),
        source_ref: "test".to_string(),
        expires_at_ms: None,
        supersedes_item_id: supersedes.map(str::to_string),
    }
}

fn found_in_files(dir: &Path, needle: &str) -> Vec<String> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let bytes = fs::read(entry.path()).unwrap_or_default();
        if bytes.windows(needle.len()).any(|w| w == needle.as_bytes()) {
            out.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    out
}

#[test]
fn contract_memory_store_negative_deleted_text_is_gone_from_the_files() {
    let dir = tmp("wipe");
    let path = dir.join("memory.sqlite");
    let mut store = open(&path);
    let secret = "zebrafinchqualmish oatmilk燕麦奶";
    store
        .write_item(&item("a", secret, None), &BTreeMap::new(), 1)
        .unwrap();
    for i in 0..40 {
        let filler = item(&format!("f{i}"), &format!("ordinary text {i}"), None);
        store.write_item(&filler, &BTreeMap::new(), 2).unwrap();
    }
    assert_ne!(found_in_files(&dir, "zebrafinchqualmish"), [""; 0]);
    store.unsay_or_delete(REPO, "a", "user", 3).unwrap();
    for word in ["zebrafinchqualmish", "燕麦奶", "燕麦"] {
        assert_eq!(
            found_in_files(&dir, word),
            [""; 0],
            "{word} is still on disk"
        );
    }
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn contract_memory_store_negative_text_deleted_by_an_older_version_is_erased_once() {
    let dir = tmp("old");
    let path = dir.join("memory.sqlite");
    let mut store = open(&path);
    store
        .write_item(&item("old", "quokkajumble", None), &BTreeMap::new(), 1)
        .unwrap();
    store
        .write_item(&item("kept", "wombatledger", None), &BTreeMap::new(), 1)
        .unwrap();
    drop(store);
    let old_version = Connection::open(&path).unwrap();
    old_version
        .execute_batch(
            "PRAGMA secure_delete = OFF;
             INSERT INTO memory_fts (memory_fts, rank) VALUES ('secure-delete', 0);
             DELETE FROM memory_meta WHERE key = 'erasure';
             DELETE FROM memory_items WHERE item_id = 'old';
             DELETE FROM memory_fts WHERE item_id = 'old';",
        )
        .unwrap();
    drop(old_version);
    assert_ne!(found_in_files(&dir, "quokkajumble"), [""; 0]);

    let mut store = open(&path);
    assert_eq!(found_in_files(&dir, "quokkajumble"), [""; 0]);
    assert_eq!(recalled(&mut store, "wombatledger"), ["kept"]);
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

fn recalled(store: &mut MemoryStore, words: &str) -> Vec<String> {
    let found = store.recall_relevant(REPO, words, 5).unwrap();
    found.matched_facts.into_iter().map(|h| h.item_id).collect()
}

fn assert_sound(path: &Path) {
    let conn = Connection::open(path).unwrap();
    let verdict: String = conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(verdict, "ok");
    conn.execute(
        "INSERT INTO memory_fts (memory_fts, rank) VALUES ('integrity-check', 1)",
        [],
    )
    .unwrap();
    let astray: i64 = conn
        .query_row(
            "SELECT (SELECT count(*) FROM memory_items m WHERE superseded_by IS NULL
                       AND (SELECT count(*) FROM memory_fts f WHERE f.item_id = m.item_id) != 1)
                  + (SELECT count(*) FROM memory_fts f WHERE f.item_id NOT IN
                       (SELECT item_id FROM memory_items WHERE superseded_by IS NULL))",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(astray, 0, "the word index and the items disagree");
}

#[test]
fn contract_memory_store_positive_concurrent_writers_lose_nothing() {
    const WRITERS: usize = 4;
    const EACH: usize = 40;
    let dir = tmp("many");
    let path = dir.join("memory.sqlite");
    drop(open(&path));
    let start = Arc::new(Barrier::new(WRITERS));
    let writers: Vec<_> = (0..WRITERS)
        .map(|w| {
            let (path, start) = (path.clone(), Arc::clone(&start));
            thread::spawn(move || {
                let mut store = MemoryStore::open(&path).unwrap();
                start.wait();
                for i in 0..EACH {
                    let (old, new) = (format!("w{w}-{i}"), format!("w{w}-{i}-new"));
                    let env = BTreeMap::new();
                    store
                        .write_item(&item(&old, "first", None), &env, 1)
                        .unwrap();
                    store
                        .write_item(&item(&new, "second", Some(&old)), &env, 2)
                        .unwrap();
                    if i % 4 == 0 {
                        store.unsay_or_delete(REPO, &new, "test", 3).unwrap();
                    }
                }
            })
        })
        .collect();
    for writer in writers {
        writer.join().unwrap();
    }
    assert_sound(&path);
    let store = MemoryStore::open(&path).unwrap();
    let left = store.list_active_items_for_repo(REPO, 5).unwrap();
    assert_eq!(left.len(), WRITERS * EACH * 3 / 4);
    assert_eq!(store.deletion_audits().unwrap().len(), WRITERS * EACH / 4);
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

const CHILD: &str = "SN_MEMORY_CHILD_DIR";

fn mirror(dir: &Path, store: &MemoryStore, stamp: u64) -> Vec<String> {
    let items: Vec<MemoryRecallHit> = store.list_active_items_for_repo(REPO, 5).unwrap();
    sync_memory_pages(dir, REPO, &items, stamp, &|_| Ok(()))
        .unwrap()
        .preserved_user_edits
}

// RATIONALE: does nothing in a normal run; the next test starts this same program again and ends it with SIGKILL.
#[test]
fn contract_memory_store_positive_child_that_writes_until_it_is_killed() {
    let Some(dir) = std::env::var_os(CHILD).map(PathBuf::from) else {
        return;
    };
    let mut store = open(&dir.join("memory.sqlite"));
    let mut out = std::io::stdout();
    let round = std::env::var("SN_MEMORY_ROUND").unwrap();
    for i in 0..u64::MAX {
        let (old, new, gone) = (
            format!("r{round}-{i}-old"),
            format!("r{round}-{i}-new"),
            format!("r{round}-{i}-gone"),
        );
        let env = BTreeMap::new();
        store
            .write_item(&item(&old, "alpha", None), &env, 1)
            .unwrap();
        store
            .write_item(&item(&new, "beta", Some(&old)), &env, 2)
            .unwrap();
        store
            .write_item(&item(&gone, "gamma", None), &env, 2)
            .unwrap();
        store.unsay_or_delete(REPO, &gone, "test", 3).unwrap();
        mirror(&dir, &store, i);
        writeln!(out, "\nDONE {new} {old} {gone}").unwrap();
        out.flush().unwrap();
    }
}

#[test]
fn contract_memory_store_negative_a_killed_process_leaves_a_sound_store_and_no_revived_text() {
    let dir = tmp("kill");
    let mut done: Vec<[String; 3]> = Vec::new();
    for round in 0..6 {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "contract_memory_store_positive_child_that_writes_until_it_is_killed",
                "--nocapture",
            ])
            .env(CHILD, &dir)
            .env("SN_MEMORY_ROUND", round.to_string())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut seen = 0;
        while seen < 5 + round {
            let line = lines.next().expect("the child stopped early").unwrap();
            if let Some(rest) = line.strip_prefix("DONE ") {
                let ids: Vec<String> = rest.split(' ').map(str::to_string).collect();
                done.push(ids.try_into().unwrap());
                seen += 1;
            }
        }
        thread::sleep(std::time::Duration::from_micros(700 * round));
        child.kill().unwrap();
        child.wait().unwrap();
        for line in lines.map_while(Result::ok) {
            if let Some(rest) = line.strip_prefix("DONE ") {
                let ids: Vec<String> = rest.split(' ').map(str::to_string).collect();
                done.push(ids.try_into().unwrap());
            }
        }

        assert_sound(&dir.join("memory.sqlite"));
        let mut store = MemoryStore::open(&dir.join("memory.sqlite")).unwrap();
        let active = store.list_active_items_for_repo(REPO, 5).unwrap();
        let is_active = |id: &str| active.iter().any(|h| h.item_id == id);
        for [new, old, gone] in &done {
            assert!(is_active(new), "{new} was saved and is gone");
            assert!(!is_active(old), "{old} was replaced and is back");
            assert!(!is_active(gone), "{gone} was deleted and is back");
            assert_eq!(store.raw_fts_count_for_item(gone).unwrap(), 0);
        }
        // RATIONALE: the round that was cut short may rightly end with its first item still in use, so only finished rounds are judged.
        let found = recalled(&mut store, "alpha");
        assert!(done.iter().all(|[_, old, _]| !found.contains(old)));
        // RATIONALE: the stamp lies a minute past everything the child used, so its unfinished folders count as abandoned.
        mirror(&dir, &store, 10_000_000);
        let left: Vec<String> = fs::read_dir(dir.join(".studio"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(left, ["memory-pages"], "unfinished folders stay behind");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn contract_memory_pages_negative_an_interrupted_sync_keeps_the_edits_and_drops_deleted_text() {
    let dir = tmp("cut");
    let mut store = open(&dir.join("memory.sqlite"));
    for (id, body) in [("kept", "page text"), ("gone", "deleted text")] {
        store
            .write_item(&item(id, body, None), &BTreeMap::new(), 1)
            .unwrap();
    }
    mirror(&dir, &store, 1);
    let studio = dir.join(".studio");
    let live = dir.join(MEMORY_PAGES_DIR);
    fs::write(live.join("mine.md"), "typed by the person").unwrap();
    // RATIONALE: pid 1 is never this test, and the folder name is what a killed Studio leaves after its first rename.
    let retired = studio.join(".memory-pages.retired-1-1000");
    fs::rename(&live, &retired).unwrap();
    fs::create_dir(studio.join(".memory-pages.staging-1-1000")).unwrap();
    store.unsay_or_delete(REPO, "gone", "test", 3).unwrap();

    assert_eq!(mirror(&dir, &store, 60_999), [""; 0]);
    assert!(
        retired.exists(),
        "another Studio may still be working on it"
    );
    assert_eq!(mirror(&dir, &store, 61_000), ["mine.md"]);
    let mut left: Vec<String> = fs::read_dir(&studio)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(left, ["memory-pages", "memory-pages.user-edits"]);
    let saved = studio.join("memory-pages.user-edits/1000-mine.md");
    assert_eq!(fs::read_to_string(saved).unwrap(), "typed by the person");
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn contract_memory_store_negative_replaced_and_vetoed_items_stay_away_after_reopening() {
    let dir = tmp("reopen");
    let path = dir.join("memory.sqlite");
    let env = BTreeMap::new();
    let mut store = open(&path);
    store
        .write_item(&item("a", "narwhal one", None), &env, 1)
        .unwrap();
    store
        .write_item(&item("b", "narwhal two", Some("a")), &env, 2)
        .unwrap();
    store
        .write_item(&item("c", "narwhal three", None), &env, 2)
        .unwrap();
    let mut veto = item("v", "never use c", None);
    veto.kind = MemoryRecordKind::HardVeto;
    veto.entity_key = "key-c".to_string();
    store.write_item(&veto, &env, 3).unwrap();
    for _ in 0..2 {
        drop(store);
        store = MemoryStore::open(&path).unwrap();
        assert_eq!(recalled(&mut store, "narwhal"), ["b"]);
        let vetoes = store
            .recall_relevant(REPO, "narwhal", 5)
            .unwrap()
            .hard_vetoes;
        assert_eq!(vetoes.len(), 1);
    }
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn contract_memory_store_negative_a_write_that_fails_halfway_changes_nothing() {
    let dir = tmp("half");
    let path = dir.join("memory.sqlite");
    let env = BTreeMap::new();
    let mut store = open(&path);
    store
        .write_item(&item("kept", "narwhal", None), &env, 1)
        .unwrap();
    let other = Connection::open(&path).unwrap();
    for table in ["memory_items", "deletion_audit"] {
        other
            .execute_batch(&format!(
                "CREATE TRIGGER stop_{table} BEFORE INSERT ON {table} BEGIN SELECT RAISE(ABORT, 'stop'); END;"
            ))
            .unwrap();
    }
    assert!(store
        .write_item(&item("new", "walrus", Some("kept")), &env, 2)
        .is_err());
    assert!(store.unsay_or_delete(REPO, "kept", "test", 3).is_err());
    assert_eq!(recalled(&mut store, "narwhal"), ["kept"]);
    drop((store, other));
    assert_sound(&path);
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(target_os = "macos")]
struct SmallDisk(PathBuf);

#[cfg(target_os = "macos")]
impl SmallDisk {
    fn new(dir: &Path) -> Self {
        let (image, at) = (dir.join("small.dmg"), dir.join("small"));
        let run = |args: &[&str]| {
            let out = Command::new("/usr/bin/hdiutil")
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        let (image, mount) = (image.to_str().unwrap(), at.to_str().unwrap());
        run(&[
            "create", "-quiet", "-size", "4m", "-fs", "HFS+", "-volname", "sn-small", image,
        ]);
        run(&[
            "attach",
            "-quiet",
            "-nobrowse",
            "-noautoopen",
            "-mountpoint",
            mount,
            image,
        ]);
        Self(at)
    }
}

#[cfg(target_os = "macos")]
impl Drop for SmallDisk {
    fn drop(&mut self) {
        let _ = Command::new("/usr/bin/hdiutil")
            .args(["detach", "-quiet", "-force"])
            .arg(&self.0)
            .status();
    }
}

#[cfg(target_os = "macos")]
#[test]
fn contract_memory_store_negative_a_full_disk_refuses_the_write_and_harms_nothing() {
    let dir = tmp("full");
    let disk = SmallDisk::new(&dir);
    let path = disk.0.join("memory.sqlite");
    let env = BTreeMap::new();
    let mut store = open(&path);
    store
        .write_item(&item("kept", "narwhal", None), &env, 1)
        .unwrap();
    mirror(&disk.0, &store, 1);
    let live = disk.0.join(MEMORY_PAGES_DIR);
    let index = fs::read(live.join("index.md")).unwrap();

    let filler = disk.0.join("filler");
    let mut file = fs::File::create(&filler).unwrap();
    for size in [65_536, 4096, 512] {
        while file
            .write_all(&vec![7; size])
            .and_then(|()| file.sync_all())
            .is_ok()
        {}
    }
    let long = "narwhal ".repeat(8000);
    let mut saved = 0;
    let refused = (0..20).find_map(|i| {
        let result = store.write_item(&item(&format!("n{i}"), &long, Some("kept")), &env, 2);
        saved += usize::from(result.is_ok());
        result.err()
    });
    assert!(refused.is_some(), "the disk was never full");
    let items = store.list_active_items_for_repo(REPO, 5).unwrap();
    assert_eq!(items.len(), 1, "a refused write replaced nothing");
    // RATIONALE: enough room again to start a mirror, not enough to finish it.
    let len = file.metadata().unwrap().len();
    file.set_len(len - 262_144).unwrap();
    file.sync_all().unwrap();
    let big = MemoryRecallHit {
        body: long.repeat(16),
        ..items[0].clone()
    };
    assert!(sync_memory_pages(&disk.0, REPO, &[big], 2, &|_| Ok(())).is_err());
    assert_eq!(fs::read(live.join("index.md")).unwrap(), index);
    let left = fs::read_dir(disk.0.join(".studio")).unwrap().count();
    assert_eq!(left, 1, "a failed sync takes its half-made folder with it");

    drop(file);
    fs::remove_file(&filler).unwrap();
    store
        .write_item(&item("after", "narwhal", None), &env, 3)
        .unwrap();
    drop(store);
    assert_sound(&path);
    let store = MemoryStore::open(&path).unwrap();
    assert_eq!(
        store.list_active_items_for_repo(REPO, 5).unwrap().len(),
        2 + saved.saturating_sub(1)
    );
    drop(store);
    drop(disk);
    fs::remove_dir_all(dir).unwrap();
}
