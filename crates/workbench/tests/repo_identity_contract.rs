use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use studio_workbench::contest_copy::{
    collect_contest_patch, create_contest_copy, head_commit, remove_contest_copy,
    write_contest_file,
};
use studio_workbench::cow_worktree::{create_lane, list_lanes, remove_lane};
use studio_workbench::git_undo::{snapshot_full_tree, GitUndoError};
use studio_workbench::repo_identity::{accept, doubt, remember, review, Book, Doubt, Identity};
use studio_workbench::safe_git::{failure, git};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct Rig {
    base: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn must(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git");
    assert!(out.status.success(), "git {args:?} in {}", dir.display());
    String::from_utf8_lossy(&out.stdout).trim_end().to_string()
}

impl Rig {
    fn new(tag: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "sn-repo-id-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("ws")).unwrap();
        let rig = Self {
            base: fs::canonicalize(&base).unwrap(),
        };
        fs::write(rig.base.join("ws/a.txt"), "a\n").unwrap();
        rig
    }

    fn with_repository(tag: &str, at: &str) -> Self {
        let rig = Self::new(tag);
        let repo = rig.base.join(at);
        must(&repo, &["init", "-q", "-b", "main"]);
        must(&repo, &["add", "-A"]);
        must(&repo, &["commit", "-qm", "first"]);
        rig
    }

    fn ws(&self) -> PathBuf {
        self.base.join("ws")
    }

    fn ran(&self) -> bool {
        fs::remove_file(self.base.join("ran")).is_ok()
    }

    // RATIONALE: a repository whose own settings start a program for every file.
    fn trap(&self, dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        must(dir, &["init", "-q", "-b", "main"]);
        let program = format!("echo x >> '{}'; cat", self.base.join("ran").display());
        must(dir, &["config", "filter.e.clean", &program]);
        fs::write(dir.join(".git/info/attributes"), "* filter=e\n").unwrap();
    }
}

fn touch(file: &Path, text: &str) {
    fs::write(file, text).unwrap();
}

fn doubted(dir: &Path) -> Option<GitUndoError> {
    let done = git(dir, &["status", "--porcelain"]).output();
    done.err().map(|err| failure(&err))
}

const CHANGED: Option<GitUndoError> = Some(GitUndoError::RepositoryInDoubt(Doubt::Changed));

#[test]
fn contract_repo_identity_negative_a_repository_planted_in_the_workspace_is_not_used() {
    for (tag, at) in [("inside", Some("")), ("plain", None)] {
        let rig = at.map_or_else(|| Rig::new(tag), |at| Rig::with_repository(tag, at));
        let ws = rig.ws();
        assert_eq!(doubt(&ws), None);
        rig.trap(&rig.base.join("made"));
        fs::rename(rig.base.join("made/.git"), ws.join(".git")).unwrap();
        touch(&ws.join("a.txt"), "changed\n");

        assert_eq!(doubted(&ws), CHANGED, "{tag}");
        let calls: [&[&str]; 5] = [
            &["diff", "HEAD"],
            &["ls-files"],
            &["apply", "-"],
            &["hash-object", "a.txt"],
            &["cat-file", "--filters", "HEAD:a.txt"],
        ];
        for args in calls {
            let refused = git(&ws, args).output().unwrap_err();
            assert_eq!(Some(failure(&refused)), CHANGED, "{tag} {args:?}");
        }
        let snapshot = snapshot_full_tree(&ws).unwrap_err();
        assert_eq!(Some(snapshot), CHANGED, "{tag}");
        assert!(!rig.ran(), "{tag}: the planted program must not run");
        must(&ws, &["add", "-A"]);
        assert!(rig.ran(), "{tag}: the trap itself works");

        fs::rename(ws.join(".git"), rig.base.join("made/.git")).unwrap();
        assert_eq!(doubted(&ws), None, "{tag}: back to the recorded one");
    }
}

#[test]
fn contract_repo_identity_positive_the_user_can_switch_to_a_new_repository() {
    let rig = Rig::new("accept");
    let (ws, file) = (rig.ws(), rig.base.join("repositories.json"));
    remember(&ws, &file);
    let before = review(&ws).unwrap();
    assert_eq!((before.doubt, before.now.git_dir()), (None, None));
    must(&ws, &["init", "-q", "-b", "main"]);
    let seen = review(&ws).unwrap();
    assert_eq!(seen.doubt, Some(Doubt::Changed));
    assert_eq!(seen.before, Some(before.now));
    assert_eq!(seen.now.git_dir(), Some(ws.join(".git").as_path()));
    accept(&ws, &file, seen.now.clone()).unwrap();
    assert_eq!(doubted(&ws), None);

    fs::remove_dir_all(ws.join(".git")).unwrap();
    assert_eq!(
        doubted(&ws),
        CHANGED,
        "a repository that is gone is a change too"
    );

    let mut later = Book::default();
    later.open(&file);
    assert_eq!(
        later.known(&ws),
        Some(&seen.now),
        "saved for the next start"
    );
}

#[test]
fn contract_repo_identity_negative_replacing_it_in_place_is_noticed() {
    let rig = Rig::with_repository("place", "ws");
    let ws = rig.ws();
    assert_eq!(doubted(&ws), None);
    let moved = rig.base.join("moved");
    fs::rename(ws.join(".git"), &moved).unwrap();
    rig.trap(&ws);
    assert_eq!(doubted(&ws), CHANGED, "another folder under the same name");
    fs::remove_dir_all(ws.join(".git")).unwrap();
    fs::rename(&moved, ws.join(".git")).unwrap();
    assert_eq!(doubted(&ws), None);
    must(&ws, &["config", "user.name", "t"]);
    must(&ws, &["commit", "-q", "--allow-empty", "-m", "more"]);
    must(&ws, &["gc", "-q"]);
    assert_eq!(doubted(&ws), None, "ordinary use is not a change");

    let tree = rig.base.join("tree");
    must(&ws, &["worktree", "add", "-q", &tree.display().to_string()]);
    assert_eq!(doubted(&tree), None);
    let pointer = tree.join(".git");
    let original = fs::read_to_string(&pointer).unwrap();
    rig.trap(&rig.base.join("other"));
    let other = rig.base.join("other/.git");
    touch(&pointer, &format!("gitdir: {}\n", other.display()));
    touch(&tree.join("a.txt"), "changed\n");
    assert_eq!(doubted(&tree), CHANGED, "the pointer names another folder");
    assert!(!rig.ran());
    touch(&pointer, &original.replace("gitdir: ", "gitdir:  "));
    assert_eq!(
        doubted(&tree),
        CHANGED,
        "Git reads the second blank as part of the name"
    );
    touch(&pointer, &original);
    assert_eq!(doubted(&tree), None);

    let admin = ws.join(".git/worktrees/tree/commondir");
    let common = fs::read_to_string(&admin).unwrap();
    touch(&admin, &format!("{}\n", other.display()));
    assert_eq!(
        doubted(&tree),
        CHANGED,
        "its data is shared with another repository"
    );
    assert!(!rig.ran());
    touch(&admin, &common);
    assert_eq!(doubted(&tree), None);
}

#[test]
fn contract_repo_identity_negative_a_swap_at_the_last_moment_changes_nothing() {
    for (tag, at) in [("late-inside", Some("")), ("late-plain", None)] {
        let rig = at.map_or_else(|| Rig::new(tag), |at| Rig::with_repository(tag, at));
        let ws = rig.ws();
        assert_eq!(doubt(&ws), None);
        rig.trap(&rig.base.join("made"));
        touch(&ws.join("a.txt"), "changed\n");
        // RATIONALE: this `git` moves the planted repository into place and only then becomes the real one, so the swap always lands after the comparison.
        let bin = rig.base.join("bin");
        fs::create_dir(&bin).unwrap();
        let usual = std::env::var("PATH").unwrap();
        let late = format!(
            "#!/bin/sh\nmv '{0}/made/.git' '{0}/ws/.git' || exit 9\nPATH='{usual}'\nexec git \"$@\"\n",
            rig.base.display()
        );
        touch(&bin.join("git"), &late);
        fs::set_permissions(bin.join("git"), fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("{}:{usual}", bin.display());
        for args in [&["hash-object", "a.txt"][..], &["add", "-A"]] {
            let done = git(&ws, args).env("PATH", &path).output().unwrap();
            assert_ne!(done.status.code(), Some(9), "{tag}: the swap happened");
            assert!(!rig.ran(), "{tag} {args:?}: the planted program ran");
            must(&ws, args);
            assert!(rig.ran(), "{tag} {args:?}: the trap itself works");
            fs::rename(ws.join(".git"), rig.base.join("made/.git")).unwrap();
        }
    }
}

#[test]
fn contract_repo_identity_negative_records_outlive_a_restart_and_a_lost_file_is_not_a_first_visit()
{
    let rig = Rig::with_repository("saved", "ws");
    let (ws, file) = (rig.ws(), rig.base.join("repositories.json"));
    let plain = rig.base.join("plain");
    fs::create_dir(&plain).unwrap();
    let found = Identity::look(&ws).unwrap();
    let mut first = Book::default();
    first.open(&file);
    assert_eq!(first.verdict(&ws), None);
    first.record(&ws, Some(&file), found.clone()).unwrap();
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );

    fs::rename(ws.join(".git"), rig.base.join("moved")).unwrap();
    rig.trap(&ws);
    let mut second = Book::default();
    second.open(&file);
    assert_eq!(second.verdict(&ws), Some(Err(Doubt::Changed)));

    for damage in ["{", "", "[]"] {
        touch(&file, damage);
        let mut third = Book::default();
        third.open(&file);
        let planted = Identity::look(&ws).unwrap();
        let answer = third.record(&ws, Some(&file), planted.clone());
        assert_eq!(answer, Err(Doubt::Unknown), "{damage:?}");
        assert_eq!(third.verdict(&ws), Some(Err(Doubt::Unknown)));
        third.accept(&ws, Some(&file), planted.clone()).unwrap();
        assert_eq!(third.verdict(&ws), Some(Ok(planted)));

        let mut fourth = Book::default();
        fourth.open(&file);
        let other = Identity::look(&plain).unwrap();
        let answer = fourth.record(&plain, Some(&file), other);
        assert_eq!(
            answer,
            Err(Doubt::Unknown),
            "still asked after another start"
        );
    }
}

#[test]
fn contract_repo_identity_negative_git_waits_while_the_record_cannot_be_saved() {
    let rig = Rig::with_repository("full", "ws");
    let (ws, dir) = (rig.ws(), rig.base.join("data"));
    fs::create_dir(&dir).unwrap();
    let file = dir.join("repositories.json");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();
    remember(&ws, &file);
    let unknown = Some(GitUndoError::RepositoryInDoubt(Doubt::Unknown));
    assert_eq!(doubted(&ws), unknown);
    let now = review(&ws).unwrap().now;
    assert!(accept(&ws, &file, now).is_err());
    assert_eq!(doubted(&ws), unknown);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    remember(&ws, &file);
    assert_eq!(doubted(&ws), None, "goes on by itself once saving works");
}

#[test]
fn contract_repo_identity_positive_worktrees_made_by_studio_are_known() {
    let rig = Rig::with_repository("ours", "ws");
    let (ws, file) = (rig.ws(), rig.base.join("repositories.json"));
    remember(&ws, &file);
    let lanes = rig.base.join("lanes");
    let mut saved = Vec::new();
    for _ in 0..2 {
        let lane = create_lane(&ws, &lanes, "one", &["a.txt".to_string()])
            .unwrap()
            .lane;
        let pointer = lane.path.join(".git");
        let original = fs::read_to_string(&pointer).unwrap();
        rig.trap(&rig.base.join("other"));
        let other = rig.base.join("other/.git");
        touch(&pointer, &format!("gitdir: {}\n", other.display()));
        touch(&lane.path.join("a.txt"), "changed\n");
        let shown = &list_lanes(&ws).unwrap()[0];
        assert!(
            shown.repository_changed && shown.uncommitted.is_empty(),
            "a new worktree is known before its first use: {shown:?}"
        );
        assert!(!rig.ran());
        touch(&lane.path.join("a.txt"), "a\n");
        touch(&pointer, &original);
        assert_eq!(doubted(&lane.path), None);
        let shown = &list_lanes(&ws).unwrap()[0];
        assert!(!shown.repository_changed && shown.uncommitted.is_empty());
        let mut later = Book::default();
        later.open(&file);
        saved.push(later.known(&lane.path).is_some());
        remove_lane(&ws, &lanes, "one").unwrap();
        must(&ws, &["branch", "-D", &lane.branch]);
        let mut later = Book::default();
        later.open(&file);
        saved.push(later.known(&lane.path).is_some());
    }
    assert_eq!(saved, [true, false, true, false]);

    for _ in 0..2 {
        let lane = create_lane(&ws, &lanes, "hand", &["a.txt".to_string()])
            .expect("the record of one the user removed by hand must not be in the way")
            .lane;
        assert_eq!(doubted(&lane.path), None);
        let path = lane.path.display().to_string();
        must(&ws, &["worktree", "remove", "--force", &path]);
        must(&ws, &["branch", "-D", &lane.branch]);
    }

    let home = rig.base.join("contest");
    let base = head_commit(&ws).unwrap();
    for _ in 0..2 {
        let copy = create_contest_copy(&ws, &home, "a", &base).unwrap();
        write_contest_file(&copy, "b.txt", "b\n").unwrap();
        assert_eq!(collect_contest_patch(&ws, &copy).unwrap().files, ["b.txt"]);
        remove_contest_copy(&ws, &home, &copy.path).unwrap();
    }
}
