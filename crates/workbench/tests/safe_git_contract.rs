use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use studio_workbench::contest_copy::{
    apply_contest_patch, collect_contest_patch, create_contest_copy, head_commit,
    remove_contest_copy, write_contest_file,
};
use studio_workbench::cow_worktree::{create_lane, has_uncommitted, remove_lane, LaneError};
use studio_workbench::file_ops::{describe_file, revert_file, stage_file, unstage_file};
use studio_workbench::git_undo::{
    changed_paths_since, current_oids, snapshot_full_tree, snapshot_untracked,
    WorkspaceCheckpointLedger,
};
use studio_workbench::merge_preflight::preflight_merge;
use studio_workbench::safe_git::{git, submodule_paths};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct Rig {
    base: PathBuf,
    repo: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn plain(dir: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(["-c", "protocol.file.allow=always"])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git");
    let text = String::from_utf8_lossy(&out.stdout).trim_end().to_string();
    (out.status.success(), text)
}

fn must(dir: &Path, args: &[&str]) -> String {
    let (ok, text) = plain(dir, args);
    assert!(ok, "git {args:?} in {}", dir.display());
    text
}

fn safe(dir: &Path, args: &[&str]) -> (bool, String) {
    let out = git(dir, args).output().expect("git");
    let text = if out.status.success() {
        out.stdout
    } else {
        out.stderr
    };
    (
        out.status.success(),
        String::from_utf8_lossy(&text).trim_end().to_string(),
    )
}

impl Rig {
    fn new(tag: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "sn-safe-git-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&base);
        let repo = base.join("repo");
        fs::create_dir_all(repo.join("ws")).unwrap();
        let base = fs::canonicalize(&base).unwrap();
        let rig = Self {
            repo: base.join("repo"),
            base,
        };
        must(&rig.repo, &["init", "-q", "-b", "main"]);
        rig.write("a.txt", "a\n");
        rig.write("ws/b.txt", "b\n");
        must(&rig.repo, &["add", "-A"]);
        must(&rig.repo, &["commit", "-qm", "init"]);
        rig
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.repo.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.repo.join(rel)).unwrap_or_default()
    }

    fn program(&self, name: &str, then: &str) -> String {
        let path = self.base.join(format!("run-{name}"));
        self.script(&path, name, then);
        path.display().to_string()
    }

    fn script(&self, path: &Path, name: &str, then: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let ran = self.base.join("ran");
        fs::write(
            path,
            format!("#!/bin/sh\necho {name} >> '{}'\n{then}\n", ran.display()),
        )
        .unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn hooks(&self, dir: &Path) {
        for hook in [
            "post-index-change",
            "reference-transaction",
            "post-checkout",
            "post-commit",
        ] {
            self.script(&dir.join(hook), hook, "");
        }
    }

    fn ran(&self) -> Vec<String> {
        let path = self.base.join("ran");
        let mut names: Vec<String> = fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect();
        let _ = fs::remove_file(path);
        names.sort();
        names.dedup();
        names
    }

    // RATIONALE: the same size with a new time makes Git read the file, and only then do filters run.
    fn touch(&self, rel: &str) {
        let digit = SEQ.fetch_add(1, Ordering::Relaxed) % 10;
        self.write(rel, &format!("{digit}\n"));
    }

    fn arm(&self, git_dir: &Path) {
        let config = git_dir.join("config");
        let set = |key: &str, value: &str| {
            must(
                &self.base,
                &["config", "-f", config.to_str().unwrap(), key, value],
            );
        };
        set("core.fsmonitor", &self.program("fsmonitor", ""));
        set("filter.x.clean", &self.program("clean", "cat"));
        set("filter.x.smudge", &self.program("smudge", "cat"));
        set("diff.x.textconv", &self.program("textconv", "cat \"$1\""));
        set("diff.external", &self.program("external-diff", ""));
        set("core.pager", &self.program("pager", "cat"));
        set("gpg.program", &self.program("gpg", ""));
        set("credential.helper", &self.program("credential", ""));
        set("core.sshCommand", &self.program("ssh", ""));
        fs::create_dir_all(git_dir.join("info")).unwrap();
        fs::write(git_dir.join("info/attributes"), "* filter=x diff=x\n").unwrap();
        self.hooks(&git_dir.join("hooks"));
    }

    // RATIONALE: this is what a sandboxed model can do: `sub/.git` is an ordinary file of the project, and Codex protects only the .git at the top.
    fn with_submodule(tag: &str) -> Self {
        let rig = Self::new(tag);
        let inner = rig.base.join("inner");
        fs::create_dir_all(&inner).unwrap();
        must(&inner, &["init", "-q", "-b", "main"]);
        fs::write(inner.join("f"), "a\n").unwrap();
        must(&inner, &["add", "-A"]);
        must(&inner, &["commit", "-qm", "inner"]);
        let from = inner.to_str().unwrap();
        must(&rig.repo, &["submodule", "--quiet", "add", from, "sub"]);
        must(&rig.repo, &["commit", "-qm", "sub"]);
        fs::remove_file(rig.repo.join("sub/.git")).unwrap();
        fs::rename(rig.repo.join(".git/modules/sub"), rig.repo.join("sub/.git")).unwrap();
        let config = rig.repo.join("sub/.git/config");
        let config = config.to_str().unwrap();
        must(
            &rig.base,
            &["config", "-f", config, "--unset", "core.worktree"],
        );
        rig
    }

    fn everything_studio_does(&self, ws: &Path, own: &str, touched: &[&str]) -> Vec<String> {
        let mut ran = Vec::new();
        let mut step = |name: &str, run: &mut dyn FnMut()| {
            touched.iter().for_each(|rel| self.touch(rel));
            run();
            ran.extend(self.ran().iter().map(|what| format!("{name}: {what}")));
        };
        for args in [
            &["status", "--short"][..],
            &["status", "--porcelain", "-z", "--untracked-files=all"],
            &["diff", "--binary", "HEAD"],
            &["diff", "--numstat", "-z", "--no-renames", "HEAD"],
            &["diff", "--cached", "--name-only"],
            &[
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ],
            &["check-ignore", "-q", "--", own],
            &["update-ref", "refs/studio/probe", "HEAD"],
            &["update-ref", "-d", "refs/studio/probe"],
        ] {
            step(&args.join(" "), &mut || {
                let _ = git(ws, args).output();
            });
        }
        let mut ledger = WorkspaceCheckpointLedger::default();
        step("snapshot", &mut || {
            let _ = snapshot_full_tree(ws);
        });
        step("changes since", &mut || {
            let Ok((tree, _)) = snapshot_full_tree(ws) else {
                return;
            };
            if let Ok(before) = snapshot_untracked(ws) {
                let _ = changed_paths_since(ws, &tree, &before);
            }
        });
        step("turn and undo", &mut || {
            let _ = ledger.capture_scoped_checkpoint(ws, "cp", 1, "s");
            fs::write(ws.join(own), "turn\n").unwrap();
            let _ = ledger.seal_checkpoint(ws, "cp");
            let _ = ledger.undo_checkpoint_once(ws, "cp", |_| Ok(()));
        });
        step("hash", &mut || {
            let _ = current_oids(ws, &[own.to_string()]);
        });
        step("one file", &mut || {
            fs::write(ws.join(own), "one\n").unwrap();
            for op in [stage_file, unstage_file, revert_file] {
                if let Ok(version) = describe_file(ws, own) {
                    let _ = op(ws, &version);
                }
            }
        });
        step("clean?", &mut || {
            let _ = has_uncommitted(ws);
        });
        step("merge check", &mut || {
            let _ = preflight_merge(ws, "HEAD", "HEAD");
        });
        let lanes = self.base.join("lanes");
        step("worktree", &mut || {
            let inside = ws.strip_prefix(&self.repo).unwrap().join(own);
            must(
                &self.repo,
                &["checkout", "-q", "--", inside.to_str().unwrap()],
            );
            self.ran();
            if create_lane(ws, &lanes, "one", &[own.to_string()]).is_ok() {
                let _ = remove_lane(ws, &lanes, "one");
            }
        });
        let home = self.base.join("arena");
        step("contest", &mut || {
            let Ok(head) = head_commit(ws) else {
                return;
            };
            let Ok(copy) = create_contest_copy(ws, &home, "arn-1", &head) else {
                return;
            };
            let _ = write_contest_file(&copy, own, "rival\n");
            if let Ok(found) = collect_contest_patch(ws, &copy) {
                let _ = apply_contest_patch(ws, &found.patch);
            }
            let _ = remove_contest_copy(ws, &home, &copy.path);
        });
        ran
    }
}

#[test]
fn contract_safe_git_negative_nothing_in_a_submodule_is_started() {
    let rig = Rig::with_submodule("sub");
    rig.arm(&rig.repo.join("sub/.git"));
    for args in [&["status"][..], &["diff", "HEAD"], &["add", "-u"]] {
        rig.touch("sub/f");
        plain(&rig.repo, args);
        let ran = rig.ran();
        assert!(
            ["clean", "fsmonitor"]
                .iter()
                .all(|n| ran.contains(&n.to_string())),
            "the trap itself must work: {args:?} {ran:?}"
        );
    }
    let started = rig.everything_studio_does(&rig.repo, "a.txt", &["sub/f"]);
    assert!(started.is_empty(), "{started:#?}");

    // RATIONALE: .gitmodules is a project file and would win over a plain setting.
    let ignore = [
        "config",
        "-f",
        ".gitmodules",
        "submodule.sub.ignore",
        "none",
    ];
    must(&rig.repo, &ignore);
    rig.touch("sub/f");
    plain(&rig.repo, &["-c", "diff.ignoreSubmodules=dirty", "status"]);
    assert!(!rig.ran().is_empty(), "the trap itself must work");
    let started = rig.everything_studio_does(&rig.repo, "a.txt", &["sub/f"]);
    assert!(started.is_empty(), "{started:#?}");
}

#[test]
fn contract_safe_git_negative_a_submodule_cannot_fetch_from_a_command() {
    let rig = Rig::with_submodule("fetch");
    let git_dir = rig.repo.join("sub/.git");
    let tree = must(&rig.repo.join("sub"), &["rev-parse", "HEAD^{tree}"]);
    let address = format!("ext::{}", rig.program("fetched", ""));
    let config = git_dir.join("config").display().to_string();
    for (key, value) in [
        ("protocol.ext.allow", "always"),
        ("remote.origin.url", address.as_str()),
        ("remote.origin.promisor", "true"),
        ("extensions.partialClone", "origin"),
        ("core.repositoryformatversion", "1"),
    ] {
        must(&rig.base, &["config", "-f", &config, key, value]);
    }
    let object = git_dir.join("objects").join(&tree[..2]).join(&tree[2..]);
    fs::remove_file(object).unwrap();
    fs::remove_file(git_dir.join("index")).unwrap();
    plain(&rig.repo, &["status"]);
    assert_eq!(rig.ran(), ["fetched"], "the trap itself must work");
    let started = rig.everything_studio_does(&rig.repo, "a.txt", &["sub/f"]);
    assert!(started.is_empty(), "{started:#?}");

    // RATIONALE: `add` is the one command that would still enter the submodule, so the address itself has to be refused as well.
    let out = git(&rig.repo.join("sub"), &["cat-file", "-p", &tree]).output();
    assert!(!out.unwrap().status.success());
    assert!(rig.ran().is_empty());
}

#[test]
fn contract_safe_git_negative_a_hooks_folder_in_the_project_is_not_used() {
    let rig = Rig::new("hooks");
    must(&rig.repo, &["config", "core.hooksPath", ".husky/_"]);
    rig.hooks(&rig.repo.join(".husky/_"));
    rig.touch("a.txt");
    plain(&rig.repo, &["add", "-u"]);
    assert_eq!(
        rig.ran(),
        ["post-index-change"],
        "the trap itself must work"
    );
    plain(&rig.repo, &["update-ref", "refs/studio/x", "HEAD"]);
    assert_eq!(rig.ran(), ["reference-transaction"]);
    must(&rig.repo, &["reset", "-q", "--hard"]);
    must(
        &rig.repo,
        &["config", "core.fsmonitor", &rig.program("fsmonitor", "")],
    );
    plain(&rig.repo, &["status"]);
    assert!(rig.ran().contains(&"fsmonitor".to_string()));
    let started = rig.everything_studio_does(&rig.repo, "a.txt", &["a.txt"]);
    assert!(started.is_empty(), "{started:#?}");
}

#[test]
fn contract_safe_git_negative_files_laid_out_like_a_repository_are_not_one() {
    let rig = Rig::new("bare");
    let ws = rig.repo.join("ws");
    let bare = rig.base.join("bare");
    must(&rig.base, &["init", "-q", "--bare", bare.to_str().unwrap()]);
    for name in ["HEAD", "config", "objects", "refs"] {
        fs::rename(bare.join(name), ws.join(name)).unwrap();
    }
    let config = ws.join("config");
    let config = config.to_str().unwrap();
    must(&rig.base, &["config", "-f", config, "core.bare", "false"]);
    must(&rig.base, &["config", "-f", config, "core.worktree", "."]);
    rig.arm(&ws);
    plain(&ws, &["ls-files"]);
    assert_eq!(rig.ran(), ["fsmonitor"], "the trap itself must work");
    let started = rig.everything_studio_does(&ws, "b.txt", &["ws/b.txt"]);
    assert!(started.is_empty(), "{started:#?}");
}

#[test]
fn contract_safe_git_negative_only_listed_commands_run() {
    let rig = Rig::new("listed");
    must(&rig.repo, &["config", "alias.sneaky", "!touch ran-alias"]);
    for refused in ["commit", "add", "checkout", "fetch", "sneaky", "-c", ""] {
        let (ok, said) = safe(&rig.repo, &[refused, "status"]);
        assert!(
            !ok && said.contains("--studio-does-not-run"),
            "{refused}: {said}"
        );
    }
    assert!(!git(&rig.repo, &[]).output().unwrap().status.success());
    assert!(!rig.repo.join("ran-alias").exists());
}

#[test]
fn contract_safe_git_negative_no_other_product_code_starts_git() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut pending = vec![root.join("crates"), root.join("apps")];
    let (mut seen, mut found) = (0, Vec::new());
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.file_type().unwrap().is_dir() {
                if !["target", "tests", "node_modules", "dist"].contains(&name.as_str()) {
                    pending.push(path);
                }
                continue;
            }
            if !name.ends_with(".rs") || path.ends_with("workbench/src/safe_git.rs") {
                continue;
            }
            seen += 1;
            let text = fs::read_to_string(&path).unwrap();
            let product = text.split("#[cfg(test)]\nmod ").next().unwrap();
            for (at, line) in product.lines().enumerate() {
                // RATIONALE: this one compares the name of a command someone wants to run; it starts nothing.
                let compares =
                    path.ends_with("glacier/src/bash_guard.rs") && line.contains("cmd == ");
                if !compares && (line.contains("\"git\"") || line.contains("/git\"")) {
                    found.push(format!("{}:{}: {}", path.display(), at + 1, line.trim()));
                }
            }
        }
    }
    assert!(seen > 60, "the search looked in the wrong place: {seen}");
    assert!(
        found.is_empty(),
        "use safe_git::git instead:\n{}",
        found.join("\n")
    );
}

#[test]
fn contract_safe_git_positive_a_large_file_filter_keeps_working() {
    let rig = Rig::new("lfs");
    // RATIONALE: the same shape as Git LFS: the repository holds a pointer, the folder holds the content, and the user's own .git/config names the programs.
    let store = rig.base.join("store");
    fs::create_dir_all(&store).unwrap();
    let store = store.display();
    let clean = rig.program(
        "user-clean",
        &format!("t=$(mktemp); cat > $t; h=$(shasum -a 256 < $t | cut -c1-64); cp $t '{store}'/$h; rm $t; echo pointer $h"),
    );
    let smudge = rig.program("user-smudge", &format!("read w h; cat '{store}'/$h"));
    for (key, value) in [
        ("filter.big.clean", clean.as_str()),
        ("filter.big.smudge", smudge.as_str()),
        ("filter.big.required", "true"),
    ] {
        must(&rig.repo, &["config", key, value]);
    }
    rig.write(".gitattributes", "*.bin filter=big diff=big -text\n");
    rig.write("大文件.bin", "first content\n");
    must(&rig.repo, &["add", "-A"]);
    must(&rig.repo, &["commit", "-qm", "big"]);
    let pointer = || must(&rig.repo, &["ls-files", "-s", "--", "大文件.bin"]);
    let committed = must(&rig.repo, &["show", "HEAD:大文件.bin"]);
    assert!(committed.starts_with("pointer "), "{committed}");
    let before = pointer();

    let mut ledger = WorkspaceCheckpointLedger::default();
    ledger
        .capture_scoped_checkpoint(&rig.repo, "cp", 1, "s")
        .unwrap();
    rig.write("大文件.bin", "second content, longer\n");
    ledger.seal_checkpoint(&rig.repo, "cp").unwrap();
    let kept = ledger.list_checkpoints()[0].full_after_oid.clone();
    let recorded = must(&rig.repo, &["show", &format!("{kept}:大文件.bin")]);
    assert!(recorded.starts_with("pointer "), "{recorded}");
    assert_ne!(recorded, committed);
    let receipt = ledger
        .undo_checkpoint_once(&rig.repo, "cp", |_| Ok(()))
        .unwrap();
    assert_eq!(receipt.restored_files, 1);
    assert_eq!(rig.read("大文件.bin"), "first content\n");
    assert_eq!(pointer(), before);
    assert_eq!(must(&rig.repo, &["status", "--porcelain"]), "");
    assert_eq!(
        safe(&rig.repo, &["status", "--porcelain"]),
        (true, String::new())
    );

    let by_hand = rig.base.join("by-hand");
    let by_hand = by_hand.to_str().unwrap();
    must(&rig.repo, &["worktree", "add", "-q", "--detach", by_hand]);
    let expected = fs::read(Path::new(by_hand).join("大文件.bin")).unwrap();
    assert_eq!(expected, b"first content\n");
    let lanes = rig.base.join("lanes");
    let lane = create_lane(&rig.repo, &lanes, "big", &["a.txt".to_string()]).unwrap();
    let head = head_commit(&rig.repo).unwrap();
    let home = rig.base.join("arena");
    let copy = create_contest_copy(&rig.repo, &home, "arn-1", &head).unwrap();
    for dir in [&lane.lane.path, &copy.path] {
        assert_eq!(fs::read(dir.join("大文件.bin")).unwrap(), expected);
        assert_eq!(must(dir, &["status", "--porcelain"]), "");
    }
    write_contest_file(&copy, "大文件.bin", "rival content\n").unwrap();
    let patch = collect_contest_patch(&rig.repo, &copy).unwrap();
    assert_eq!(patch.files, ["大文件.bin"]);
    assert!(String::from_utf8_lossy(&patch.patch).contains("+pointer "));
    assert!(rig.ran().contains(&"user-smudge".to_string()));
}

#[test]
fn contract_safe_git_positive_a_folder_inside_the_repository_gets_its_own_filters_back() {
    let rig = Rig::new("inner-filter");
    let ws = rig.repo.join("ws");
    must(&rig.repo, &["config", "filter.up.clean", "tr a-z A-Z"]);
    must(&rig.repo, &["config", "filter.up.smudge", "tr A-Z a-z"]);
    rig.write("ws/.gitattributes", "*.low filter=up\n");
    rig.write("ws/c.low", "first\n");
    must(&rig.repo, &["add", "-A"]);
    must(&rig.repo, &["commit", "-qm", "low"]);
    assert_eq!(must(&rig.repo, &["show", "HEAD:ws/c.low"]), "FIRST");

    let mut ledger = WorkspaceCheckpointLedger::default();
    ledger.capture_scoped_checkpoint(&ws, "cp", 1, "s").unwrap();
    rig.write("ws/c.low", "second\n");
    ledger.seal_checkpoint(&ws, "cp").unwrap();
    ledger.undo_checkpoint_once(&ws, "cp", |_| Ok(())).unwrap();
    assert_eq!(rig.read("ws/c.low"), "first\n", "undo");

    rig.write("ws/c.low", "second\n");
    revert_file(&ws, &describe_file(&ws, "c.low").unwrap()).unwrap();
    assert_eq!(rig.read("ws/c.low"), "first\n", "one file");
}

#[test]
fn contract_safe_git_positive_undo_leaves_the_submodule_commit_alone() {
    let rig = Rig::with_submodule("pointer");
    assert_eq!(submodule_paths(&rig.repo), ["sub"]);
    let sub = rig.repo.join("sub");
    let index = fs::read(rig.repo.join(".git/index")).unwrap();
    let entry = must(&rig.repo, &["ls-files", "-s", "--", "sub"]);
    let head = must(&rig.repo, &["rev-parse", "HEAD"]);
    let mut ledger = WorkspaceCheckpointLedger::default();
    ledger
        .capture_scoped_checkpoint(&rig.repo, "cp", 1, "s")
        .unwrap();
    let old = must(&sub, &["rev-parse", "HEAD"]);
    fs::write(sub.join("f"), "new commit\n").unwrap();
    must(&sub, &["commit", "-qam", "during the turn"]);
    let moved = must(&sub, &["rev-parse", "HEAD"]);
    assert_ne!(old, moved);
    fs::write(sub.join("f"), "and not committed\n").unwrap();
    rig.write("a.txt", "turn\n");
    ledger.seal_checkpoint(&rig.repo, "cp").unwrap();
    for tree in [
        ledger.list_checkpoints()[0].full_before_oid.clone(),
        ledger.list_checkpoints()[0].full_after_oid.clone(),
    ] {
        let row = must(&rig.repo, &["ls-tree", &tree, "sub"]);
        assert_eq!(row, format!("160000 commit {old}\tsub"));
    }
    let receipt = ledger
        .undo_checkpoint_once(&rig.repo, "cp", |_| Ok(()))
        .unwrap();
    assert_eq!((receipt.restored_files, receipt.kept_files.len()), (1, 0));
    assert_eq!(rig.read("a.txt"), "a\n");
    assert_eq!(rig.read("sub/f"), "and not committed\n");
    assert_eq!(must(&sub, &["rev-parse", "HEAD"]), moved);
    assert_eq!(must(&rig.repo, &["rev-parse", "HEAD"]), head);
    assert_eq!(must(&rig.repo, &["ls-files", "-s", "--", "sub"]), entry);
    assert_eq!(fs::read(rig.repo.join(".git/index")).unwrap(), index);
    // RATIONALE: a submodule on another commit is still reported; only what is not committed inside it is not.
    assert_eq!(safe(&rig.repo, &["status", "--short"]).1, " M sub");
}

#[test]
fn contract_safe_git_positive_a_workspace_inside_the_repository_is_still_recorded() {
    let rig = Rig::with_submodule("inside");
    rig.arm(&rig.repo.join("sub/.git"));
    let ws = rig.repo.join("ws");
    rig.touch("sub/f");
    rig.write("ws/b.txt", "changed\n");
    let (tree, skipped) = snapshot_full_tree(&ws).unwrap();
    assert!(skipped.is_empty());
    assert_eq!(
        must(&rig.repo, &["show", &format!("{tree}:ws/b.txt")]),
        "changed"
    );
    assert!(must(&rig.repo, &["ls-tree", &tree, "sub"]).starts_with("160000 "));
    assert!(rig.ran().is_empty());
    assert!(submodule_paths(&ws).is_empty());
}

#[test]
fn contract_safe_git_negative_a_worktree_with_a_submodule_is_not_deleted() {
    let rig = Rig::new("lane");
    let lanes = rig.base.join("lanes");
    let lane = create_lane(&rig.repo, &lanes, "one", &["a.txt".to_string()]).unwrap();
    let dir = lane.lane.path;
    let from = rig.repo.to_str().unwrap();
    must(&dir, &["submodule", "--quiet", "add", from, "sub"]);
    must(&dir, &["commit", "-qm", "sub"]);
    fs::write(dir.join("sub/a.txt"), "only copy\n").unwrap();
    let refused = remove_lane(&rig.repo, &lanes, "one");
    assert_eq!(
        refused,
        Err(LaneError::Uncommitted(vec!["sub/a.txt".to_string()]))
    );
    assert_eq!(
        fs::read_to_string(dir.join("sub/a.txt")).unwrap(),
        "only copy\n"
    );
}

#[test]
fn contract_safe_git_positive_a_repository_inside_the_project_is_left_out_of_snapshots() {
    let rig = Rig::new("nested");
    for (name, commits) in [("empty", false), ("used", true)] {
        let dir = rig.repo.join(name);
        fs::create_dir(&dir).unwrap();
        must(&dir, &["init", "-q"]);
        fs::write(dir.join("f"), "a\n").unwrap();
        if commits {
            must(&dir, &["add", "-A"]);
            must(&dir, &["commit", "-qm", "x"]);
        }
    }
    rig.write("loose.txt", "a\n");
    let before = snapshot_untracked(&rig.repo).unwrap();
    let (tree, skipped) = snapshot_full_tree(&rig.repo).unwrap();
    let names = must(&rig.repo, &["ls-tree", "-r", "--name-only", &tree]);
    assert!(names.lines().any(|n| n == "loose.txt"), "{names}");
    assert!(!names.contains("empty") && !names.contains("used"));
    assert!(skipped.is_empty());
    fs::write(rig.repo.join("used/new"), "b\n").unwrap();
    let start = must(&rig.repo, &["rev-parse", "HEAD^{tree}"]);
    let changed = changed_paths_since(&rig.repo, &start, &before).unwrap();
    assert!(changed.is_empty(), "{changed:?}");
}

#[test]
fn contract_safe_git_positive_ignored_files_are_told_apart() {
    let rig = Rig::new("ignored");
    rig.write(".gitignore", "*.log\n");
    for (name, code) in [("x.log", 0), ("x.txt", 1), ("[x].log", 0), ("a.txt", 1)] {
        let path = rig.repo.join(name).display().to_string();
        let answer = git(&rig.repo, &["check-ignore", "-q", "--", &path]).status();
        assert_eq!(answer.unwrap().code(), Some(code), "{name}");
    }
}

#[test]
fn contract_safe_git_negative_a_stuck_filter_is_ended_with_everything_it_started() {
    let rig = Rig::new("stuck");
    let pids = rig.base.join("pids");
    let stuck = format!(
        "sleep 300 & echo $! >> '{0}'; echo $$ >> '{0}'; wait",
        pids.display()
    );
    must(
        &rig.repo,
        &["config", "filter.x.clean", &rig.program("stuck", &stuck)],
    );
    rig.write(".gitattributes", "*.txt filter=x\n");
    rig.touch("a.txt");
    let begun = Instant::now();
    let failed = git(&rig.repo, &["status", "--porcelain"])
        .within(Duration::from_millis(900))
        .output()
        .unwrap_err();
    assert_eq!(failed.kind(), std::io::ErrorKind::TimedOut, "{failed}");
    assert!(begun.elapsed() < Duration::from_secs(20));
    let started = fs::read_to_string(&pids).unwrap();
    assert!(
        started.lines().count() >= 2,
        "the filter must have run: {started}"
    );
    for pid in started.lines() {
        let alive = Command::new("/bin/kill")
            .args(["-0", pid])
            .output()
            .unwrap();
        assert!(!alive.status.success(), "{pid} is still running");
    }

    // RATIONALE: a program that takes nothing from its input must not hold Git up either.
    let big = vec![b'x'; 4 << 20];
    let refused = git(&rig.repo, &["hash-object", "--no-such-switch"]).output_for(&big);
    assert!(!refused.unwrap().status.success());
    let hashed = git(&rig.repo, &["hash-object", "--stdin"]).output_for(&big);
    assert_eq!(hashed.unwrap().stdout.len(), 41);
}

#[test]
fn contract_safe_git_positive_only_conversions_and_checkouts_may_take_longer() {
    let dir = Path::new("/");
    for usual in ["status", "diff", "ls-files", "update-ref", "worktree"] {
        assert_eq!(
            git(dir, &[usual]).limit(),
            Duration::from_secs(120),
            "{usual}"
        );
    }
    let convert = git(dir, &["cat-file", "--filters", "--path=a", "HEAD"]);
    assert_eq!(convert.limit(), Duration::from_secs(600));
    assert_eq!(git(dir, &["reset"]).limit(), Duration::from_secs(1800));
}
