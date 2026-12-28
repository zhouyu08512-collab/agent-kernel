use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use studio_workbench::cow_worktree::{
    covers, create_lane, list_lanes, remove_lane, CopyStrategy, LaneError,
};
use studio_workbench::git_undo::GitUndoError;
use studio_workbench::merge_preflight::preflight_merge;

static SEQ: AtomicU64 = AtomicU64::new(0);

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

struct Fixture {
    base: PathBuf,
    repo: PathBuf,
    lanes: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "sn-lane-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&base);
        let repo = base.join("repo");
        fs::create_dir_all(repo.join("src/深")).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.email", "t@studio-next.local"]);
        git(&repo, &["config", "user.name", "T"]);
        for i in 0..200 {
            fs::write(repo.join(format!("src/f{i}.txt")), format!("file {i}\n")).unwrap();
        }
        fs::write(repo.join("src/深/主.rs"), "fn a() {}\n").unwrap();
        fs::write(repo.join("run.sh"), "#!/bin/sh\n").unwrap();
        fs::set_permissions(repo.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
        symlink("src/f1.txt", repo.join("link")).unwrap();
        fs::write(repo.join(".gitignore"), "node_modules/\n.lanes/\n").unwrap();
        fs::create_dir_all(repo.join("node_modules/pkg")).unwrap();
        fs::write(repo.join("node_modules/pkg/index.js"), "x\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        git(&repo, &["update-index", "-q", "--force-write-index"]);
        Self {
            lanes: base.join("lanes"),
            base,
            repo,
        }
    }

    fn lane(&self, id: &str, planned: &[&str]) -> Result<PathBuf, LaneError> {
        let planned: Vec<String> = planned.iter().map(|p| (*p).to_string()).collect();
        create_lane(&self.repo, &self.lanes, id, &planned).map(|r| r.lane.path)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

#[test]
fn contract_cow_worktree_positive_starts_clean_at_head_with_dependencies_and_isolated_writes() {
    let f = Fixture::new("pos");
    for version in ["2", "4"] {
        git(&f.repo, &["update-index", "--index-version", version]);
        let before = fs::read(f.repo.join(".git/index")).unwrap();
        let id = format!("lane-v{version}");
        let r = create_lane(&f.repo, &f.lanes, &id, &[format!("area{version}")]).unwrap();
        assert_eq!(r.index_entries, 204);
        if cfg!(target_vendor = "apple") {
            assert_eq!(r.strategy, CopyStrategy::ApfsClone);
            assert_eq!(
                r.patched_entries, 203,
                "all but the recreated top-level symlink"
            );
        }
        let lane = r.lane.path;
        assert_eq!(git(&lane, &["status", "--porcelain"]), "");
        git(&lane, &["fsck", "--no-dangling"]);
        assert!(lane.join("node_modules/pkg/index.js").is_file());
        assert_eq!(
            fs::read_link(lane.join("link")).unwrap(),
            Path::new("src/f1.txt")
        );
        fs::write(lane.join("src/f1.txt"), "lane only\n").unwrap();
        assert_eq!(
            fs::read_to_string(f.repo.join("src/f1.txt")).unwrap(),
            "file 1\n"
        );
        assert_eq!(git(&lane, &["status", "--porcelain"]), "M src/f1.txt");
        assert_eq!(fs::read(f.repo.join(".git/index")).unwrap(), before);
    }
    assert_eq!(list_lanes(&f.repo).unwrap().len(), 2);
}

#[test]
fn contract_cow_worktree_positive_leaves_uncommitted_and_hidden_edits_out_of_the_lane() {
    let f = Fixture::new("dirty");
    fs::write(f.repo.join("src/f2.txt"), "edited\n").unwrap();
    fs::write(f.repo.join("src/f3.txt"), "staged\n").unwrap();
    git(&f.repo, &["add", "src/f3.txt"]);
    fs::write(f.repo.join("scratch.txt"), "untracked\n").unwrap();
    git(
        &f.repo,
        &["update-index", "--assume-unchanged", "src/f4.txt"],
    );
    fs::write(f.repo.join("src/f4.txt"), "hidden\n").unwrap();
    git(&f.repo, &["update-index", "--skip-worktree", "src/f5.txt"]);
    fs::write(f.repo.join("src/f5.txt"), "hidden\n").unwrap();

    let r = create_lane(&f.repo, &f.lanes, "clean", &["src".to_string()]).unwrap();
    assert_eq!(
        r.skipped_uncommitted,
        ["src/f2.txt", "src/f3.txt", "scratch.txt"]
    );
    for i in 2..=5 {
        assert_eq!(
            fs::read_to_string(r.lane.path.join(format!("src/f{i}.txt"))).unwrap(),
            format!("file {i}\n")
        );
    }
    assert!(!r.lane.path.join("scratch.txt").exists());
    assert_eq!(
        fs::read_to_string(f.repo.join("src/f2.txt")).unwrap(),
        "edited\n"
    );
    assert!(f.repo.join("scratch.txt").is_file());
}

#[test]
fn contract_cow_worktree_negative_blocks_overlap_bad_input_and_unsupported_sources() {
    let f = Fixture::new("neg");
    f.lane("one", &["./src/深"]).unwrap();
    for planned in ["src", "src/深/主.rs", "SRC/深", "."] {
        assert!(
            matches!(
                f.lane("two", &[planned]),
                Err(LaneError::Git(
                    GitUndoError::ConcurrentLanePathOverlap { .. }
                ))
            ),
            "{planned}"
        );
    }
    f.lane("two", &["src/深2"]).expect("sibling prefix is free");
    for bad in ["../x", "/etc"] {
        assert!(matches!(
            f.lane("three", &[bad]),
            Err(LaneError::InvalidLane(_))
        ));
    }
    for bad in ["", "-x", "A", "a/b", "a..b"] {
        assert!(matches!(
            f.lane(bad, &["z"]),
            Err(LaneError::InvalidLane(_))
        ));
    }
    assert!(matches!(
        f.lane("three", &[]),
        Err(LaneError::InvalidLane(_))
    ));
    git(&f.repo, &["branch", "studio/taken"]);
    assert!(matches!(
        f.lane("taken", &["z"]),
        Err(LaneError::AlreadyExists(_))
    ));

    let head = git(&f.repo, &["rev-parse", "HEAD"]);
    let info = format!("160000,{head},vendor/sub");
    git(&f.repo, &["update-index", "--add", "--cacheinfo", &info]);
    git(&f.repo, &["commit", "-q", "-m", "sub"]);

    // Repos containing Git submodules (160000 entries) are supported in CoW lanes and noted in status.
    let receipt = create_lane(&f.repo, &f.lanes, "three", &["z".to_string()])
        .expect("lane creation succeeds on repo with submodules");
    assert_eq!(receipt.submodules, vec!["vendor/sub".to_string()]);
    let status = list_lanes(&f.repo)
        .unwrap()
        .into_iter()
        .find(|s| s.lane.lane_id == "three")
        .expect("listed lane");
    assert_eq!(status.submodules, vec!["vendor/sub".to_string()]);
    assert!(status.uncommitted.is_empty());

    // Loose unsaved files placed inside the submodule dir are still protected from silent deletion.
    fs::create_dir_all(receipt.lane.path.join("vendor/sub")).unwrap();
    fs::write(receipt.lane.path.join("vendor/sub/unsaved.txt"), "keep\n").unwrap();
    assert_eq!(
        remove_lane(&f.repo, &f.lanes, "three"),
        Err(LaneError::Uncommitted(vec![
            "vendor/sub/unsaved.txt".to_string()
        ]))
    );
    fs::remove_file(receipt.lane.path.join("vendor/sub/unsaved.txt")).unwrap();

    // Once clean, removing a lane on a repo with submodules succeeds cleanly.
    remove_lane(&f.repo, &f.lanes, "three").expect("clean submodule lane removes cleanly");
}

#[test]
fn contract_cow_worktree_negative_removal_keeps_unsaved_work_and_foreign_directories() {
    let f = Fixture::new("rm");
    let path = f.lane("work", &["src"]).unwrap();
    fs::write(path.join("note.txt"), "unsaved\n").unwrap();
    assert_eq!(
        remove_lane(&f.repo, &f.lanes, "work"),
        Err(LaneError::Uncommitted(vec!["note.txt".to_string()]))
    );
    assert!(path.join("note.txt").is_file());
    git(&path, &["add", "."]);
    git(&path, &["commit", "-q", "-m", "work"]);
    let tip = git(&path, &["rev-parse", "HEAD"]);

    let admin = PathBuf::from(git(&path, &["rev-parse", "--absolute-git-dir"]));
    fs::write(admin.join("index.lock"), "").unwrap();
    assert!(matches!(
        remove_lane(&f.repo, &f.lanes, "work"),
        Err(LaneError::Git(GitUndoError::ForeignGitLockPresent(_)))
    ));
    assert!(admin.join("index.lock").exists());
    fs::remove_file(admin.join("index.lock")).unwrap();

    let own = f.base.join("own");
    git(
        &f.repo,
        &["worktree", "add", "-q", "-b", "own", own.to_str().unwrap()],
    );
    assert!(matches!(
        remove_lane(&f.repo, &f.lanes, "own"),
        Err(LaneError::NotManaged(_))
    ));
    assert!(matches!(
        remove_lane(&f.repo, &f.base.join("repo"), "work"),
        Err(LaneError::NotManaged(_))
    ));
    assert_eq!(
        remove_lane(&path, &f.lanes, "work"),
        Err(LaneError::Unsupported("lane_is_active_workspace"))
    );

    remove_lane(&f.repo, &f.lanes, "work").unwrap();
    assert!(!path.exists());

    let lost = f.lane("lost", &["src"]).unwrap();
    fs::remove_dir_all(&lost).unwrap();
    assert!(!list_lanes(&f.repo).unwrap()[0].present);
    remove_lane(&f.repo, &f.lanes, "lost").expect("a vanished lane must free its paths");
    assert!(git(&f.repo, &["branch", "--list", "studio/lost"]).contains("lost"));
    assert!(own.join("run.sh").is_file());
    assert_eq!(git(&f.repo, &["rev-parse", "studio/work"]), tip);
    assert!(list_lanes(&f.repo).unwrap().is_empty());
}

#[test]
fn contract_cow_worktree_positive_never_copies_a_nested_linked_worktree() {
    let f = Fixture::new("nested");
    fs::create_dir_all(f.repo.join(".lanes")).unwrap();
    let first = create_lane(&f.repo, &f.repo.join(".lanes"), "a", &["a".into()]).unwrap();
    let second = create_lane(&f.repo, &f.repo.join(".lanes"), "b", &["b".into()]).unwrap();
    assert!(!second.lane.path.join(".lanes").exists());
    assert_eq!(git(&first.lane.path, &["status", "--porcelain"]), "");
}

#[test]
fn contract_merge_preflight_positive_reports_files_lines_and_blocking_edits() {
    let f = Fixture::new("merge");
    let lane = f.lane("feature", &["src"]).unwrap();
    fs::write(lane.join("src/f1.txt"), "from lane\n").unwrap();
    fs::write(lane.join("src/f9.txt"), "clean change\n").unwrap();
    git(&lane, &["commit", "-q", "-am", "lane"]);

    let ok = preflight_merge(&f.repo, "HEAD", "studio/feature").unwrap();
    assert!(ok.clean && ok.conflicts.is_empty());
    assert_eq!(ok.changed_files, ["src/f1.txt", "src/f9.txt"]);

    fs::write(f.repo.join("src/f1.txt"), "from main\n").unwrap();
    git(&f.repo, &["commit", "-q", "-am", "main"]);
    fs::write(f.repo.join("src/f9.txt"), "local edit\n").unwrap();
    let index = fs::read(f.repo.join(".git/index")).unwrap();
    let objects = git(&f.repo, &["count-objects", "-v"]);
    let found = preflight_merge(&f.repo, "HEAD", "studio/feature").unwrap();
    assert!(!found.clean);
    assert_eq!(found.conflicts.len(), 1);
    assert_eq!(found.conflicts[0].path, "src/f1.txt");
    assert_eq!(found.conflicts[0].line_ranges, [(1, 5)]);
    assert!(found.messages.iter().any(|m| m.contains("CONFLICT")));
    assert_eq!(found.blocked_by_uncommitted, ["src/f9.txt"]);
    assert_eq!(fs::read(f.repo.join(".git/index")).unwrap(), index);
    assert_eq!(git(&f.repo, &["count-objects", "-v"]), objects);
    assert!(covers(&["src".to_string()], "SRC/f1.txt"));
    assert!(!covers(&["src".to_string()], "src2/f1.txt"));
}

#[test]
fn contract_merge_preflight_negative_ignores_malicious_drivers_and_rejects_bad_revisions() {
    let f = Fixture::new("driver");
    let marker = f.base.join("driver-ran");
    git(
        &f.repo,
        &[
            "config",
            "merge.evil.driver",
            &format!("touch '{}'; exit 0", marker.display()),
        ],
    );
    fs::write(f.repo.join(".gitattributes"), "*.txt merge=evil\n").unwrap();
    git(&f.repo, &["add", "."]);
    git(&f.repo, &["commit", "-q", "-m", "attrs"]);
    git(&f.repo, &["checkout", "-q", "-b", "side"]);
    fs::write(f.repo.join("src/f1.txt"), "side\n").unwrap();
    git(&f.repo, &["commit", "-q", "-am", "side"]);
    git(&f.repo, &["checkout", "-q", "main"]);
    fs::write(f.repo.join("src/f1.txt"), "main\n").unwrap();
    git(&f.repo, &["commit", "-q", "-am", "main"]);

    let found = preflight_merge(&f.repo, "main", "side").unwrap();
    assert!(!found.clean, "an attribute must not hide the conflict");
    assert!(!marker.exists());
    git(&f.repo, &["merge-tree", "--write-tree", "main", "side"]);
    assert!(marker.exists(), "the driver is live outside the sandbox");
    for bad in ["nope", "--help", ""] {
        assert!(preflight_merge(&f.repo, "main", bad).is_err(), "{bad}");
    }
}
