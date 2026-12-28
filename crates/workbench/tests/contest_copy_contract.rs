use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use studio_workbench::contest_copy::{
    apply_contest_patch, check_contest_patch, collect_contest_patch, create_contest_copy,
    head_commit, remove_contest_copy, write_contest_file, ContestCopy,
};
use studio_workbench::cow_worktree::{list_lanes, LaneError};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

struct Rig {
    base: PathBuf,
    repo: PathBuf,
    home: PathBuf,
    head: String,
}

impl Rig {
    fn new(tag: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "sn-contest-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&base);
        let repo = base.join("repo");
        fs::create_dir_all(repo.join("src")).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.email", "t@studio-next.local"]);
        git(&repo, &["config", "user.name", "T"]);
        fs::write(
            repo.join("src/加法.py"),
            "def add(a, b):\n    return a - b\n",
        )
        .unwrap();
        fs::write(repo.join("old.txt"), "old\n").unwrap();
        fs::write(repo.join(".gitignore"), "deps/\n").unwrap();
        fs::create_dir_all(repo.join("deps")).unwrap();
        fs::write(repo.join("deps/lib.py"), "x = 1\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        let head = head_commit(&repo).unwrap();
        let home = base.join("arena");
        Self {
            base,
            repo,
            home,
            head,
        }
    }

    fn copy(&self, name: &str) -> ContestCopy {
        create_contest_copy(&self.repo, &self.home, name, &self.head).unwrap()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

#[test]
fn contract_contest_copy_positive_rivals_edit_the_same_file_and_the_winner_applies() {
    let rig = Rig::new("ok");
    let (a, b) = (rig.copy("a"), rig.copy("b"));
    assert_eq!(
        fs::read_to_string(a.path.join("deps/lib.py")).ok(),
        Some("x = 1\n".to_string()),
        "ignored dependencies come along, so tests can run"
    );
    let fixed = "def add(a, b):\n    return a + b\n";
    write_contest_file(&a, "src/加法.py", fixed).unwrap();
    write_contest_file(&a, "新目录/说明.md", "修好了\n").unwrap();
    fs::remove_file(a.path.join("old.txt")).unwrap();
    write_contest_file(&b, "src/加法.py", "def add(a, b):\n    return b + a\n").unwrap();

    let won = collect_contest_patch(&rig.repo, &a).unwrap();
    assert_eq!(won.files, ["old.txt", "src/加法.py", "新目录/说明.md"]);
    assert_eq!(
        collect_contest_patch(&rig.repo, &b).unwrap().files,
        ["src/加法.py"]
    );
    assert_eq!(git(&rig.repo, &["status", "--porcelain"]), "");
    assert!(list_lanes(&rig.repo).unwrap().is_empty());

    check_contest_patch(&rig.repo, &won.patch).unwrap();
    assert_eq!(git(&rig.repo, &["status", "--porcelain"]), "");
    apply_contest_patch(&rig.repo, &won.patch).unwrap();
    assert_eq!(
        fs::read_to_string(rig.repo.join("src/加法.py")).unwrap(),
        fixed
    );
    assert!(rig.repo.join("新目录/说明.md").is_file() && !rig.repo.join("old.txt").exists());

    for copy in [&a, &b] {
        remove_contest_copy(&rig.repo, &rig.home, &copy.path).unwrap();
        assert!(!copy.path.exists());
    }
    assert_eq!(git(&rig.repo, &["worktree", "list"]).lines().count(), 1);
}

#[test]
fn contract_contest_copy_negative_escapes_links_stale_bases_and_conflicts_are_refused() {
    let rig = Rig::new("bad");
    let a = rig.copy("a");
    for bad in [
        "../x",
        "/tmp/x",
        ".git",
        ".GIT/config",
        "src/../../x",
        "",
        "src/.git/hooks/x",
    ] {
        assert!(write_contest_file(&a, bad, "x").is_err(), "{bad:?}");
    }
    std::os::unix::fs::symlink(&rig.base, a.path.join("out")).unwrap();
    assert!(write_contest_file(&a, "out/x", "x").is_err());
    assert_eq!(
        collect_contest_patch(&rig.repo, &a),
        Err(LaneError::Unsupported("link_or_nested_repo_change"))
    );
    fs::remove_file(a.path.join("out")).unwrap();

    fs::write(
        a.path.join(".git"),
        format!("gitdir: {}/.git", rig.repo.display()),
    )
    .unwrap();
    write_contest_file(&a, "old.txt", "rival\n").unwrap();
    let patch = collect_contest_patch(&rig.repo, &a).unwrap();
    assert_eq!(patch.files, ["old.txt"]);
    assert_eq!(git(&rig.repo, &["status", "--porcelain"]), "");

    fs::write(rig.repo.join("old.txt"), "mine\n").unwrap();
    assert!(check_contest_patch(&rig.repo, &patch.patch).is_err());
    assert!(apply_contest_patch(&rig.repo, &patch.patch).is_err());
    assert_eq!(
        fs::read_to_string(rig.repo.join("old.txt")).unwrap(),
        "mine\n"
    );
    assert!(apply_contest_patch(&rig.repo, b"").is_err());

    git(&rig.repo, &["commit", "-qam", "moved"]);
    assert_eq!(
        create_contest_copy(&rig.repo, &rig.home, "late", &rig.head),
        Err(LaneError::Unsupported("base_commit_moved"))
    );
    assert!(create_contest_copy(&rig.repo, &rig.home, "../x", &rig.head).is_err());
    assert!(remove_contest_copy(&rig.repo, &rig.home, &rig.repo).is_err());
    assert!(rig.repo.is_dir());
}
