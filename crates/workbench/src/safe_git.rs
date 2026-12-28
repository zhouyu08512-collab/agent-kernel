use crate::git_undo::{count_git_call, GitUndoError};
use crate::repo_identity::{self, Doubt, Identity};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::{self, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;
use studio_glacier::process_supervisor::kill_process_group_graceful;

// Security invariant: Studio runs Git outside every vendor sandbox, and a model can write any project file. Git would run what those files name: hooks when core.hooksPath points into the project, the fsmonitor and filters of a submodule, an `ext::` address during a lazy fetch, and all of that again from files laid out like a bare repository in a workspace that is a subfolder. Command-line values win over every configuration file and are handed on to the Git processes started for submodules.
const GUARDS: [&str; 13] = [
    "--no-pager",
    "-c",
    "core.quotepath=false",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "protocol.ext.allow=never",
    "-c",
    "safe.bareRepository=explicit",
    "-c",
    "submodule.recurse=false",
];
const GITLINK: &str = "160000";
const REFUSED: &str = "--studio-does-not-run";
const LIMIT: Duration = Duration::from_secs(120);
// RATIONALE: turning one stored file into what the user sees may have to download it first.
const CONTENT_LIMIT: Duration = Duration::from_secs(600);
// RATIONALE: filling a new worktree may fetch every large file of the project, one after another.
const CHECKOUT_LIMIT: Duration = Duration::from_secs(1800);
const LAST_WORDS_MS: u64 = 500;

// Security invariant: only commands listed here run. `--ignore-submodules` is a switch because .gitmodules, a project file, overrides the setting of the same name. Before adding one, check whether it enters submodules or starts a program named in configuration. `add` does enter submodules, so it only runs through `stage`.
fn switches(subcommand: &str) -> Option<&'static [&'static str]> {
    Some(match subcommand {
        "status" => &["--ignore-submodules=dirty"],
        "diff" | "diff-index" | "diff-tree" => &[
            "--ignore-submodules=dirty",
            "--no-ext-diff",
            "--no-textconv",
        ],
        "apply" | "cat-file" | "check-ignore" | "clean" | "config" | "for-each-ref"
        | "hash-object" | "init" | "ls-files" | "ls-tree" | "merge-base" | "merge-tree"
        | "reset" | "rev-list" | "rev-parse" | "symbolic-ref" | "update-index" | "update-ref"
        | "worktree" | "write-tree" => &[],
        _ => return None,
    })
}

// CONCURRENCY: Git starts filters the user configured, and one that hangs would hold the checkpoint lock for ever, so there is no way to start Git from here without a time limit.
#[derive(Debug)]
pub struct Git {
    cmd: Command,
    dir: PathBuf,
    limit: Duration,
}

impl Git {
    pub fn arg(&mut self, arg: impl AsRef<OsStr>) -> &mut Self {
        self.cmd.arg(arg);
        self
    }

    pub fn args(&mut self, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> &mut Self {
        self.cmd.args(args);
        self
    }

    pub fn env(&mut self, name: &str, value: impl AsRef<OsStr>) -> &mut Self {
        self.cmd.env(name, value);
        self
    }

    pub fn env_remove(&mut self, name: &str) -> &mut Self {
        self.cmd.env_remove(name);
        self
    }

    pub fn within(&mut self, limit: Duration) -> &mut Self {
        self.limit = limit;
        self
    }

    // RATIONALE: the repository is still the one of the folder this was made for.
    fn run_in(&mut self, folder: &Path) -> &mut Self {
        self.cmd.current_dir(folder);
        self
    }

    pub fn limit(&self) -> Duration {
        self.limit
    }

    pub fn status(&mut self) -> io::Result<ExitStatus> {
        self.output().map(|out| out.status)
    }

    pub fn output(&mut self) -> io::Result<Output> {
        self.run(None)
    }

    pub fn output_for(&mut self, input: &[u8]) -> io::Result<Output> {
        self.run(Some(input))
    }

    // Security invariant: a repository that appeared or was exchanged after the folder was first used brings its own settings, and those name programs. Callers that set GIT_DIR have already said which repository they mean.
    fn stay_in_known_repository(&mut self) -> io::Result<()> {
        let named = |(name, value): (&OsStr, Option<&OsStr>)| name == "GIT_DIR" && value.is_some();
        if self.cmd.get_envs().any(named) {
            return Ok(());
        }
        if let Some(identity) = repo_identity::settle(&self.dir).map_err(io::Error::other)? {
            self.pin(&identity);
        }
        Ok(())
    }

    fn pin(&mut self, identity: &Identity) {
        let dir = std::fs::canonicalize(&self.dir).unwrap_or_else(|_| self.dir.clone());
        let reads_settings = self.cmd.get_args().any(|arg| arg == "config");
        // OS-INVARIANT: `git config` also answers outside a repository, but not when it is given one that does not exist.
        if reads_settings && identity.git_dir().is_none() {
            return;
        }
        for (name, value) in identity.pins(&dir) {
            self.cmd.env(name, value);
        }
    }

    fn run(&mut self, input: Option<&[u8]>) -> io::Result<Output> {
        self.stay_in_known_repository()?;
        self.start(input)
    }

    fn start(&mut self, input: Option<&[u8]>) -> io::Result<Output> {
        // OS-INVARIANT: Git and the filters it starts share one process group, so ending the group leaves none of them behind.
        let mut child = self
            .cmd
            .process_group(0)
            .stdin(input.map_or_else(Stdio::null, |_| Stdio::piped()))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let group = child.id();
        let limit = self.limit;
        let expired = AtomicBool::new(false);
        let (done, waiting) = mpsc::channel::<()>();
        let (fed, out) = std::thread::scope(|scope| {
            let expired = &expired;
            scope.spawn(move || {
                if waiting.recv_timeout(limit) == Err(RecvTimeoutError::Timeout) {
                    expired.store(true, Ordering::SeqCst);
                    kill_process_group_graceful(group, LAST_WORDS_MS);
                }
            });
            let pipe = child.stdin.take();
            let feeder = scope.spawn(move || match (pipe, input) {
                (Some(mut pipe), Some(bytes)) => pipe.write_all(bytes),
                _ => Ok(()),
            });
            let out = child.wait_with_output();
            drop(done);
            (feeder.join().unwrap_or(Ok(())), out)
        });
        if expired.load(Ordering::SeqCst) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("git did not finish within {} s", limit.as_secs()),
            ));
        }
        let out = out?;
        if out.status.success() {
            fed?;
        }
        Ok(out)
    }

    pub(crate) fn finish(
        &mut self,
        env: &[(String, String)],
        input: Option<&[u8]>,
    ) -> Result<Vec<u8>, GitUndoError> {
        for (name, value) in env {
            self.cmd.env(name, value);
        }
        answer(self.run(input))
    }
}

pub fn failure(err: &io::Error) -> GitUndoError {
    if let Some(doubt) = err.get_ref().and_then(|e| e.downcast_ref::<Doubt>()) {
        return GitUndoError::RepositoryInDoubt(*doubt);
    }
    match err.kind() {
        io::ErrorKind::TimedOut => GitUndoError::GitTimedOut(err.to_string()),
        _ => GitUndoError::GitCommandFailed(err.to_string()),
    }
}

fn answer(done: io::Result<Output>) -> Result<Vec<u8>, GitUndoError> {
    let out = done.map_err(|err| failure(&err))?;
    if out.status.success() {
        return Ok(out.stdout);
    }
    Err(GitUndoError::GitCommandFailed(
        String::from_utf8_lossy(&out.stderr).trim().to_string(),
    ))
}

// Security invariant: only for `rev-parse`, which starts no program whatever the repository says.
pub(crate) fn ask_unpinned(dir: &Path, args: &[&str]) -> Result<String, GitUndoError> {
    let raw = answer(assemble(dir, &[], args).start(None))?;
    Ok(String::from_utf8_lossy(&raw)
        .trim_end_matches('\n')
        .to_string())
}

// RATIONALE: shows the user what the settings of a repository name before that repository is accepted. `git config` reads them and starts nothing.
pub fn settings_of(dir: &Path, identity: &Identity, pattern: &str) -> io::Result<Output> {
    let ask = ["config", "-z", "--show-scope", "--get-regexp", pattern];
    let mut git = assemble(dir, &[], &ask);
    git.pin(identity);
    git.start(None)
}

fn limit_for(args: &[&str]) -> Duration {
    match args.first().copied().unwrap_or_default() {
        "reset" => CHECKOUT_LIMIT,
        _ if args.contains(&"--filters") => CONTENT_LIMIT,
        _ => LIMIT,
    }
}

fn guarded(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.args(GUARDS)
        .current_dir(dir)
        .env("LC_ALL", "C")
        .env("LANGUAGE", "C")
        .env("GIT_LITERAL_PATHSPECS", "1")
        .env("GIT_OPTIONAL_LOCKS", "0");
    for inherited in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_PREFIX"] {
        cmd.env_remove(inherited);
    }
    cmd
}

// RATIONALE: the subcommand comes first in `args`; one that is not listed becomes an option Git does not know, so the call fails like any other Git error and names what was refused.
pub fn git(dir: &Path, args: &[&str]) -> Git {
    git_with(dir, &[], args)
}

pub(crate) fn git_with(dir: &Path, settings: &[&str], args: &[&str]) -> Git {
    count_git_call();
    assemble(dir, settings, args)
}

fn assemble(dir: &Path, settings: &[&str], args: &[&str]) -> Git {
    let mut cmd = guarded(dir);
    for setting in settings {
        cmd.args(["-c", setting]);
    }
    let subcommand = args.first().copied().unwrap_or_default();
    match switches(subcommand) {
        Some(extra) => cmd.arg(subcommand).args(extra).args(&args[1..]),
        None => cmd.arg(format!("{REFUSED}={subcommand}")),
    };
    // OS-INVARIANT: `check-ignore` fails outright when paths are declared literal. Callers give it absolute paths, which never start with the `:` of a pattern.
    if subcommand == "check-ignore" {
        cmd.env_remove("GIT_LITERAL_PATHSPECS");
    }
    Git {
        cmd,
        dir: dir.to_path_buf(),
        limit: limit_for(args),
    }
}

pub(crate) fn submodules(
    dir: &Path,
    env: &[(String, String)],
) -> Result<BTreeMap<Vec<u8>, String>, GitUndoError> {
    submodules_below(dir, dir, env)
}

fn submodules_below(
    dir: &Path,
    top: &Path,
    env: &[(String, String)],
) -> Result<BTreeMap<Vec<u8>, String>, GitUndoError> {
    let raw = git(dir, &["ls-files", "-s", "-z"])
        .run_in(top)
        .finish(env, None)?;
    let mut found = BTreeMap::new();
    for record in raw.split(|b| *b == 0) {
        let Some(tab) = record.iter().position(|b| *b == b'\t') else {
            continue;
        };
        let head = String::from_utf8_lossy(&record[..tab]);
        let mut fields = head.split(' ');
        if fields.next() != Some(GITLINK) {
            continue;
        }
        let (Some(oid), stage) = (fields.next(), fields.next()) else {
            continue;
        };
        // RATIONALE: during a conflict one path has several entries; stage 2 is the side the user is on.
        if stage == Some("2") || !found.contains_key(&record[tab + 1..]) {
            found.insert(record[tab + 1..].to_vec(), oid.to_string());
        }
    }
    Ok(found)
}

// RATIONALE: what is inside a submodule is neither compared nor recorded, so callers list these folders to the user instead of reporting that nothing changed there.
pub fn submodule_paths(dir: &Path) -> Vec<String> {
    submodules(dir, &[]).map_or_else(
        |_| Vec::new(),
        |found| {
            found
                .keys()
                .map(|path| String::from_utf8_lossy(path).into_owned())
                .collect()
        },
    )
}

// Security invariant: `git add` asks every submodule in the index whether it changed, and that runs the filters in the submodule's own configuration, which no switch turns off. Their entries leave the private index first and come back with the commit they had, so no Git process ever starts inside a submodule.
pub(crate) fn stage(
    dir: &Path,
    env: &[(String, String)],
    adds: &[(&[&str], Option<&[u8]>)],
) -> Result<(), GitUndoError> {
    if !env.iter().any(|(name, _)| name == "GIT_INDEX_FILE") {
        return Err(GitUndoError::GitCommandFailed(
            "stage needs a private index".to_string(),
        ));
    }
    let up = git(dir, &["rev-parse", "--show-cdup"]).finish(env, None)?;
    // RATIONALE: `add -u` covers the whole repository even when the workspace is a folder inside it.
    let top = dir.join(String::from_utf8_lossy(&up).trim_end_matches('\n'));
    let mut links = BTreeMap::new();
    for (args, input) in adds {
        // Security invariant: an `add` records a repository it meets as a new submodule entry, and the next `add` would look inside it, so the entries leave again before each one.
        let found = submodules_below(dir, &top, env)?;
        if !found.is_empty() {
            let mut paths = found.keys().cloned().collect::<Vec<_>>().join(&0);
            paths.push(0);
            let drop = ["update-index", "-z", "--force-remove", "--stdin"];
            git(dir, &drop).run_in(&top).finish(env, Some(&paths))?;
        }
        for (path, oid) in found {
            links.entry(path).or_insert(oid);
        }
        let mut cmd = guarded(dir);
        cmd.arg("add").args(*args);
        count_git_call();
        Git {
            cmd,
            dir: dir.to_path_buf(),
            limit: LIMIT,
        }
        .finish(env, *input)?;
    }
    if !links.is_empty() {
        let mut records = Vec::new();
        for (path, oid) in &links {
            records.extend_from_slice(format!("{GITLINK} {oid} 0\t").as_bytes());
            records.extend_from_slice(path);
            records.push(0);
        }
        let back = ["update-index", "-z", "--index-info"];
        git(dir, &back).run_in(&top).finish(env, Some(&records))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn contract_safe_git_negative_a_repository_added_on_the_way_is_not_entered() {
        let base = std::env::temp_dir().join(format!("sn-stage-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let (nest, old) = (base.join("nest"), base.join("old"));
        fs::create_dir_all(&nest).unwrap();
        fs::create_dir_all(&old).unwrap();
        let plain = |dir: &Path, args: &[&str]| {
            let who = ["-c", "user.name=t", "-c", "user.email=t@t"];
            let done = Command::new("git")
                .args(who)
                .args(args)
                .current_dir(dir)
                .status();
            assert!(done.unwrap().success(), "{args:?}");
        };
        for dir in [&nest, &old, &base] {
            plain(dir, &["init", "-q"]);
            fs::write(dir.join("f"), "a\n").unwrap();
            plain(dir, &["add", "f"]);
            plain(dir, &["commit", "-qm", "x"]);
        }
        plain(&base, &["-c", "advice.addEmbeddedRepo=false", "add", "old"]);
        let ran = base.join(".git/ran");
        let program = format!("echo x >> '{}'; cat", ran.display());
        plain(&nest, &["config", "filter.e.clean", &program]);
        fs::write(nest.join(".git/info/attributes"), "* filter=e\n").unwrap();
        fs::write(nest.join("f"), "b\n").unwrap();
        let index = base.join(".git/private");
        fs::copy(base.join(".git/index"), &index).unwrap();
        let env = [("GIT_INDEX_FILE".to_string(), index.display().to_string())];
        let adds: [(&[&str], Option<&[u8]>); 3] =
            [(&["-u"], None), (&["nest"], None), (&["-u"], None)];
        stage(&base, &env, &adds).unwrap();
        assert!(!ran.exists(), "a program of the inner repository ran");
        assert_eq!(submodules(&base, &env).unwrap().len(), 2);
        let private = [("GIT_INDEX_FILE", index.display().to_string())];
        let _ = Command::new("git")
            .args(["add", "-u"])
            .envs(private)
            .current_dir(&base)
            .status();
        assert!(ran.exists(), "the trap itself works");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn contract_safe_git_negative_staging_needs_a_private_index() {
        let refused = stage(&std::env::temp_dir(), &[], &[]).unwrap_err();
        assert!(
            matches!(refused, GitUndoError::GitCommandFailed(said) if said.contains("private"))
        );
    }
}
