use crate::auto_quit::{self, InstallingAnswer, QuitRefusal};
use crate::bundle_verifier::{
    candidate_app, compute_bundle_hashes, compute_directory_inventory, compute_tree_inventory,
    copy_tree, copy_tree_exact, verify_candidate_bundle_on_disk, BundleError, TreeRules,
};
use crate::release_gate::{
    evaluate_local_signed_install_gate, evaluate_option_a_gate, LocalInstallGateInput,
};
use rustix::fs::{renameat_with, RenameFlags, CWD};
use rustix::process::{kill_process_group, Pid, Signal};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use studio_seams::{
    ArtifactBundleHashes, DirectoryInventory, ReleaseDecision, ReleaseGateInput, RollbackPhase,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FaultInjection {
    None,
    PostInstallLaunchFailure,
    SchemaMigrationFailure,
}

// RATIONALE: the points at which an install can be cut off. Tests stop a child process at each one and kill it with SIGKILL; the next run must leave either the complete old app or the complete new app in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallStep {
    JournalWritten,
    CandidateStaged,
    UserDataBackedUp,
    Swapped,
    UserDataMigrated,
    Probed,
    Committed,
    RollingBack,
    UserDataSetAside,
    UserDataPutBack,
}

pub const ALL_STEPS: [InstallStep; 8] = [
    InstallStep::JournalWritten,
    InstallStep::CandidateStaged,
    InstallStep::UserDataBackedUp,
    InstallStep::Swapped,
    InstallStep::UserDataMigrated,
    InstallStep::Probed,
    InstallStep::Committed,
    InstallStep::RollingBack,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallerError {
    SystemApplicationsWriteBlocked(String),
    CandidateVerificationFailed(String),
    CandidateToctouMismatch(String),
    AppStillRunning(String),
    AppQuitDeclined(String),
    AppDidNotQuit {
        pid: u32,
        waited_secs: u64,
    },
    AnotherInstallerRunning(String),
    AtomicSwapUnsupported(String),
    RollbackVerificationMismatch {
        component: String,
        expected: Option<String>,
        actual: Option<String>,
    },
    AppStateUnrecognized {
        target: String,
        staged: String,
    },
    Io(String),
}

impl InstallerError {
    // RATIONALE: an unrecognized state stops every later install until the user acts, so the message says where both copies are, that nothing was deleted, and exactly what to do.
    pub fn user_message(&self) -> Option<String> {
        match self {
            InstallerError::AppStateUnrecognized { target, staged } => Some(format!(
                "安装器停下了：应用位置 {target} 和备用位置 {staged}（隐藏文件夹，可在访达中按 ⇧⌘. 显示）里的内容都对不上安装记录，没有删除任何东西。请确认哪一份 AK Studio Next 能正常使用，把另一份移到别处（例如废纸篓），然后再运行一次安装器；它会保留你留下的那一份并继续。\nThe installer stopped: neither {target} nor {staged} (a hidden folder; press ⇧⌘. in Finder to show it) matches the install record, and nothing was deleted. Check which copy of AK Studio Next works, move the other one somewhere else (for example the Trash), then run the installer again; it keeps the copy you left and continues."
            )),
            InstallerError::AppStillRunning(msg) => Some(msg.clone()),
            InstallerError::AppQuitDeclined(reason) => Some(declined_message(reason)),
            InstallerError::AppDidNotQuit { pid, waited_secs } => Some(format!(
                "已请 AK Studio Next（进程 {pid}）退出，但 {waited_secs} 秒内它没有结束。没有强制结束任何程序，也没有安装。请用 ⌘Q 退出它，再运行一次安装器。/ AK Studio Next (process {pid}) was asked to quit but had not ended after {waited_secs} seconds. Nothing was forced to stop and nothing was installed. Quit it with ⌘Q, then run the installer again."
            )),
            _ => None,
        }
    }
}

fn io(e: impl std::fmt::Display) -> InstallerError {
    InstallerError::Io(e.to_string())
}

fn bundle(e: BundleError) -> InstallerError {
    InstallerError::Io(format!("{e:?}"))
}

#[derive(Debug, Clone)]
pub struct InstallRequest<'a> {
    pub idempotency_key: &'a str,
    pub candidate_bundle_dir: &'a Path,
    pub target_app_dir: &'a Path,
    pub user_data_dir: &'a Path,
    pub desktop_data_dir: &'a Path,
    pub staging_root: &'a Path,
    pub gate_input: &'a ReleaseGateInput,
    pub allow_system_applications: bool,
    pub fault_injection: FaultInjection,
    pub run_real_launch_probe: bool,
    pub probe_timeout: Duration,
}

#[derive(Debug, Clone)]
pub struct LocalInstallRequest<'a> {
    pub idempotency_key: &'a str,
    pub candidate_bundle_dir: &'a Path,
    pub target_app_dir: &'a Path,
    pub user_data_dir: &'a Path,
    pub desktop_data_dir: &'a Path,
    pub staging_root: &'a Path,
    pub gate_input: &'a LocalInstallGateInput,
    pub allow_system_applications: bool,
    pub fault_injection: FaultInjection,
    pub run_real_launch_probe: bool,
    pub probe_timeout: Duration,
}

struct InstallPlan<'a> {
    idempotency_key: &'a str,
    candidate_bundle_dir: &'a Path,
    target_app_dir: &'a Path,
    user_data_dir: &'a Path,
    desktop_data_dir: &'a Path,
    staging_root: &'a Path,
    expected_candidate_hashes: &'a ArtifactBundleHashes,
    allow_system_applications: bool,
    fault_injection: FaultInjection,
    run_real_launch_probe: bool,
    probe_timeout: Duration,
    denied_note: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallReceipt {
    pub idempotency_key: String,
    pub decision: ReleaseDecision,
    pub phase: RollbackPhase,
    pub before_target_sha: Option<String>,
    pub before_userdata_sha: Option<String>,
    pub after_target_sha: Option<String>,
    pub after_userdata_sha: Option<String>,
    pub rollback_target_sha: Option<String>,
    pub rollback_userdata_sha: Option<String>,
    pub duplicate_replayed: bool,
    pub recovered_previous_run: Option<String>,
    pub run_dir: Option<PathBuf>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Journal {
    key: String,
    step: InstallStep,
    target: PathBuf,
    staged: PathBuf,
    user_data: PathBuf,
    user_data_backup: PathBuf,
    user_data_restore: PathBuf,
    user_data_kept: PathBuf,
    desktop_data_dir: PathBuf,
    #[serde(default)]
    skipped_user_entries: Vec<String>,
    had_prior_target: bool,
    had_prior_userdata: bool,
    before_target_sha: Option<String>,
    before_userdata_sha: Option<String>,
    candidate_sha: String,
    run_dir: PathBuf,
    decision: ReleaseDecision,
}

pub fn is_system_applications_target(path: &Path) -> bool {
    let hit = |p: &str| {
        p == "/Applications"
            || p.starts_with("/Applications/")
            || p == "/System/Applications"
            || p.starts_with("/System/Applications/")
    };
    if hit(&path.to_string_lossy()) {
        return true;
    }
    if fs::canonicalize(path).is_ok_and(|c| hit(&c.to_string_lossy())) {
        return true;
    }
    path.parent()
        .and_then(|p| fs::canonicalize(p).ok())
        .is_some_and(|c| hit(&c.to_string_lossy()))
}

pub fn enforce_target_safety(
    target_dir: &Path,
    allow_system_applications: bool,
    decision: &ReleaseDecision,
) -> Result<(), InstallerError> {
    if is_system_applications_target(target_dir)
        && (!allow_system_applications || !decision.allowed)
    {
        return Err(InstallerError::SystemApplicationsWriteBlocked(
            target_dir.display().to_string(),
        ));
    }
    Ok(())
}

// CONCURRENCY: same rule as studio-desktop's instance_lock: the running app holds an exclusive lock on instance.lock for its whole life. If the lock cannot be taken here, that app is still running and its files must not be replaced under it.
pub fn app_is_running(desktop_data_dir: &Path) -> bool {
    let Ok(file) = File::open(desktop_data_dir.join("instance.lock")) else {
        return false;
    };
    matches!(file.try_lock(), Err(fs::TryLockError::WouldBlock))
}

#[derive(Debug)]
pub struct HeldLock {
    dir: PathBuf,
    // CONCURRENCY: fields drop in this order: the answering socket goes away first, the lock is released last.
    _answer: Option<InstallingAnswer>,
    _file: File,
}

// CONCURRENCY: takes the app's own instance lock and keeps it for the whole install or recovery, so the app cannot be opened half way through. If the lock file does not exist the app has never run there; it is not created, so the user's data folder is left untouched.
// RATIONALE: if the app is open and may be asked (the gate allows the release), it is asked to quit politely; it is never signalled.
fn hold_instance_lock(
    desktop_data_dir: &Path,
    target: &Path,
    may_ask: bool,
) -> Result<Option<HeldLock>, InstallerError> {
    let Ok(file) = File::open(desktop_data_dir.join("instance.lock")) else {
        return Ok(None);
    };
    match file.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => {
            let still = || InstallerError::AppStillRunning(still_running_message(desktop_data_dir));
            if !may_ask {
                return Err(still());
            }
            auto_quit::ask_app_to_quit(
                &file,
                desktop_data_dir,
                target,
                auto_quit::Limits::default(),
                &|msg| eprintln!("{msg}"),
            )
            .map_err(|refusal| match refusal {
                QuitRefusal::CannotAsk(_) => still(),
                QuitRefusal::Declined(reason) => InstallerError::AppQuitDeclined(reason),
                QuitRefusal::DidNotQuit { pid, waited_secs } => {
                    InstallerError::AppDidNotQuit { pid, waited_secs }
                }
            })?;
        }
        Err(fs::TryLockError::Error(e)) => return Err(io(e)),
    }
    Ok(Some(HeldLock {
        dir: desktop_data_dir.to_path_buf(),
        _answer: InstallingAnswer::start(desktop_data_dir),
        _file: file,
    }))
}

fn declined_message(reason: &str) -> String {
    let (zh, en) = match reason {
        "user" => (
            "你在应用里选择了取消安装",
            "you cancelled the install in the app",
        ),
        "no_answer" => (
            "应用里的提示没有人回答",
            "nobody answered the question in the app",
        ),
        "wait_cap" => (
            "等了 10 分钟，应用里的任务还没有完成",
            "the work in the app was still not finished after 10 minutes",
        ),
        "another_request" | "already_busy" => (
            "已有另一个安装器在请求退出",
            "another installer is already asking",
        ),
        _ => ("应用里还有任务在进行", "the app is still busy"),
    };
    format!(
        "没有安装：{zh}。AK Studio Next 仍在运行，没有改动任何东西；准备好后再运行一次安装器。/ Not installed: {en}. AK Studio Next keeps running and nothing was changed; run the installer again when you are ready."
    )
}

fn preserved_note(p: &Option<PathBuf>) -> Option<String> {
    p.as_ref().map(|p| {
        format!(
            "user_data_before_install_kept:{}（安装前的用户数据备份保存在这里 / the user data from before the install is kept here）",
            p.display()
        )
    })
}

fn skipped_note(j: &Journal) -> Option<String> {
    (!j.skipped_user_entries.is_empty()).then(|| {
        format!(
            "user_data_not_copied_sockets_or_fifos:{}（这些套接字和管道无法复制，备份里没有它们 / these sockets and FIFOs cannot be copied and are not in the backup）",
            j.skipped_user_entries.join(",")
        )
    })
}

fn still_running_message(dir: &Path) -> String {
    format!(
        "AK Studio Next 仍在运行（{}），请先用 ⌘Q 退出再安装。/ AK Studio Next is still running ({}); quit it with ⌘Q before installing.",
        dir.display(),
        dir.display()
    )
}

fn sync_dir(dir: &Path) -> Result<(), InstallerError> {
    File::open(dir).and_then(|f| f.sync_all()).map_err(io)
}

// CRASH-RECOVERY: a state file is replaced by writing a sibling, syncing it, renaming it over the old one and syncing the folder, so after a power cut it holds either the old or the new content, never half of either.
fn write_durable(path: &Path, bytes: &[u8]) -> Result<(), InstallerError> {
    let parent = path
        .parent()
        .ok_or_else(|| InstallerError::Io("no_parent".to_string()))?;
    let tmp = parent.join(format!(
        ".{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy()
    ));
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp)
        .map_err(io)?;
    f.write_all(bytes).map_err(io)?;
    f.sync_all().map_err(io)?;
    fs::rename(&tmp, path).map_err(io)?;
    sync_dir(parent)
}

fn swap(a: &Path, b: &Path) -> Result<(), InstallerError> {
    renameat_with(CWD, a, CWD, b, RenameFlags::EXCHANGE)
        .map_err(|e| InstallerError::AtomicSwapUnsupported(format!("{}:{e}", b.display())))?;
    sync_dir(b.parent().unwrap_or(Path::new("/")))
}

fn move_into_free_place(from: &Path, to: &Path) -> Result<(), InstallerError> {
    renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE).map_err(io)?;
    sync_dir(to.parent().unwrap_or(Path::new("/")))
}

// OS-INVARIANT: an atomic exchange only works between two names on the same volume and only on file systems that support it (APFS does); this is tried on two empty folders next to the target before anything real is touched.
fn probe_atomic_swap(parent: &Path, key: &str) -> Result<(), InstallerError> {
    let a = parent.join(format!(".ak-swap-probe-a-{key}"));
    let b = parent.join(format!(".ak-swap-probe-b-{key}"));
    for p in [&a, &b] {
        let _ = fs::remove_dir(p);
        fs::create_dir(p).map_err(io)?;
    }
    let result = renameat_with(CWD, &a, CWD, &b, RenameFlags::EXCHANGE);
    let _ = fs::remove_dir(&a);
    let _ = fs::remove_dir(&b);
    result.map_err(|e| {
        InstallerError::AtomicSwapUnsupported(format!(
            "{}:{e}:这个磁盘不支持原子替换，拒绝安装 / this volume cannot swap atomically; install refused",
            parent.display()
        ))
    })
}

fn dir_sha(dir: &Path) -> Result<Option<String>, InstallerError> {
    if fs::symlink_metadata(dir).is_err() {
        return Ok(None);
    }
    Ok(Some(
        compute_directory_inventory(dir, None)
            .map_err(bundle)?
            .manifest_sha256,
    ))
}

fn ud_sha(dir: &Path) -> Result<Option<String>, InstallerError> {
    Ok(ud_inventory(dir)?.map(|i| i.manifest_sha256))
}

fn ud_inventory(dir: &Path) -> Result<Option<DirectoryInventory>, InstallerError> {
    if fs::symlink_metadata(dir).is_err() {
        return Ok(None);
    }
    compute_tree_inventory(dir, TreeRules::UserData)
        .map(|(inv, _)| Some(inv))
        .map_err(bundle)
}

fn dir_inventory(dir: &Path) -> Result<Option<DirectoryInventory>, InstallerError> {
    if fs::symlink_metadata(dir).is_err() {
        return Ok(None);
    }
    compute_directory_inventory(dir, None)
        .map(Some)
        .map_err(bundle)
}

fn write_list(run_dir: &Path, name: &str, j: &Journal) -> Result<(), InstallerError> {
    let list = serde_json::json!({
        "target": dir_inventory(&j.target)?,
        "user_data": ud_inventory(&j.user_data)?,
    });
    write_durable(
        &run_dir.join(name),
        serde_json::to_string_pretty(&list).map_err(io)?.as_bytes(),
    )
}

fn remove_if_present(p: &Path) -> Result<(), InstallerError> {
    match fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(p).map_err(io),
        Ok(_) => fs::remove_file(p).map_err(io),
        Err(_) => Ok(()),
    }
}

#[derive(Debug, Default)]
pub struct ControlledReleaseExecutor;

impl ControlledReleaseExecutor {
    pub fn new() -> Self {
        Self
    }

    pub fn execute_controlled_install(
        &self,
        req: &InstallRequest<'_>,
    ) -> Result<InstallReceipt, InstallerError> {
        self.execute_with_hook(req, &|_| {})
    }

    pub fn execute_local_signed_install(
        &self,
        req: &LocalInstallRequest<'_>,
    ) -> Result<InstallReceipt, InstallerError> {
        self.execute_local_with_hook(req, &|_| {})
    }

    pub fn execute_local_with_hook(
        &self,
        req: &LocalInstallRequest<'_>,
        hook: &dyn Fn(InstallStep),
    ) -> Result<InstallReceipt, InstallerError> {
        let decision = evaluate_local_signed_install_gate(req.gate_input);
        let plan = InstallPlan {
            idempotency_key: req.idempotency_key,
            candidate_bundle_dir: req.candidate_bundle_dir,
            target_app_dir: req.target_app_dir,
            user_data_dir: req.user_data_dir,
            desktop_data_dir: req.desktop_data_dir,
            staging_root: req.staging_root,
            expected_candidate_hashes: &req.gate_input.candidate_bundle,
            allow_system_applications: req.allow_system_applications,
            fault_injection: req.fault_injection,
            run_real_launch_probe: req.run_real_launch_probe,
            probe_timeout: req.probe_timeout,
            denied_note: "local_install_gate_denied_zero_writes",
        };
        self.execute_plan(&plan, decision, hook)
    }

    // RATIONALE: the hook only lets a test stop at a step (to kill the process there); it cannot change any decision, and the command line never passes one.
    pub fn execute_with_hook(
        &self,
        req: &InstallRequest<'_>,
        hook: &dyn Fn(InstallStep),
    ) -> Result<InstallReceipt, InstallerError> {
        let decision = evaluate_option_a_gate(req.gate_input);
        let plan = InstallPlan {
            idempotency_key: req.idempotency_key,
            candidate_bundle_dir: req.candidate_bundle_dir,
            target_app_dir: req.target_app_dir,
            user_data_dir: req.user_data_dir,
            desktop_data_dir: req.desktop_data_dir,
            staging_root: req.staging_root,
            expected_candidate_hashes: &req.gate_input.candidate_bundle,
            allow_system_applications: req.allow_system_applications,
            fault_injection: req.fault_injection,
            run_real_launch_probe: req.run_real_launch_probe,
            probe_timeout: req.probe_timeout,
            denied_note: "option_a_gate_denied_zero_writes",
        };
        self.execute_plan(&plan, decision, hook)
    }

    fn execute_plan(
        &self,
        req: &InstallPlan<'_>,
        decision: ReleaseDecision,
        hook: &dyn Fn(InstallStep),
    ) -> Result<InstallReceipt, InstallerError> {
        enforce_target_safety(req.target_app_dir, req.allow_system_applications, &decision)?;
        if is_system_applications_target(req.staging_root) {
            return Err(InstallerError::SystemApplicationsWriteBlocked(
                req.staging_root.display().to_string(),
            ));
        }

        fs::create_dir_all(req.staging_root).map_err(io)?;
        let lock = File::create(req.staging_root.join("installer.lock")).map_err(io)?;
        lock.try_lock().map_err(|_| {
            InstallerError::AnotherInstallerRunning(req.staging_root.display().to_string())
        })?;

        let (recovered, recovery_lock) = recover_unfinished(req, &decision, hook)?;

        let ledger_path = req.staging_root.join("release_ledger.json");
        let mut ledger = load_ledger(&ledger_path)?;
        if let Some(existing) = ledger.get(req.idempotency_key) {
            let mut replay = existing.clone();
            replay.duplicate_replayed = true;
            replay.recovered_previous_run = recovered;
            replay
                .notes
                .push("idempotency_key_seen_state_inspected_no_rewrite".to_string());
            return Ok(replay);
        }

        if !decision.allowed {
            let before_target_sha = dir_sha(req.target_app_dir)?;
            let before_userdata_sha = ud_sha(req.user_data_dir)?;
            let receipt = InstallReceipt {
                idempotency_key: req.idempotency_key.to_string(),
                decision,
                phase: RollbackPhase::Verified,
                after_target_sha: before_target_sha.clone(),
                after_userdata_sha: before_userdata_sha.clone(),
                before_target_sha,
                before_userdata_sha,
                rollback_target_sha: None,
                rollback_userdata_sha: None,
                duplicate_replayed: false,
                recovered_previous_run: recovered,
                run_dir: None,
                notes: vec![req.denied_note.to_string()],
            };
            ledger.insert(req.idempotency_key.to_string(), receipt.clone());
            save_ledger(&ledger_path, &ledger)?;
            return Ok(receipt);
        }

        // RATIONALE: checked before the app is asked to quit, so a broken candidate never closes it; the staged copy is compared with this result later.
        let verified = verify_candidate_bundle_on_disk(req.candidate_bundle_dir)
            .map_err(|e| InstallerError::CandidateVerificationFailed(format!("{e:?}")))?;
        if verified.hashes != *req.expected_candidate_hashes {
            return Err(InstallerError::CandidateToctouMismatch(
                "disk_candidate_hashes_diverged_from_gate_input".to_string(),
            ));
        }

        // CONCURRENCY: held until this function returns, so the app cannot start in the middle of the install.
        let _instance_lock = match recovery_lock {
            Some(held) if held.dir == req.desktop_data_dir => Some(held),
            other => {
                drop(other);
                hold_instance_lock(req.desktop_data_dir, req.target_app_dir, true)?
            }
        };

        // RATIONALE: read only now, because the app may still write to its data while it quits.
        let before_target_sha = dir_sha(req.target_app_dir)?;
        let before_userdata_sha = ud_sha(req.user_data_dir)?;

        let parent = req
            .target_app_dir
            .parent()
            .ok_or_else(|| InstallerError::Io("target_has_no_parent".to_string()))?;
        fs::create_dir_all(parent).map_err(io)?;
        let key = sanitize_key(req.idempotency_key);
        probe_atomic_swap(parent, &key)?;
        let ud_parent = req
            .user_data_dir
            .parent()
            .ok_or_else(|| InstallerError::Io("user_data_has_no_parent".to_string()))?;
        fs::create_dir_all(ud_parent).map_err(io)?;
        probe_atomic_swap(ud_parent, &key)?;

        let name = req
            .target_app_dir
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let ud_name = req
            .user_data_dir
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let run_dir = req.staging_root.join(format!("run-{key}"));
        remove_if_present(&run_dir)?;
        fs::create_dir_all(&run_dir).map_err(io)?;
        let mut j = Journal {
            key: req.idempotency_key.to_string(),
            step: InstallStep::JournalWritten,
            target: req.target_app_dir.to_path_buf(),
            staged: parent.join(format!(".{name}.install-{key}")),
            user_data: req.user_data_dir.to_path_buf(),
            user_data_backup: ud_parent.join(format!(".{ud_name}.backup-{key}")),
            user_data_restore: ud_parent.join(format!(".{ud_name}.restore-{key}")),
            user_data_kept: ud_parent.join(format!(".{ud_name}.kept-{key}")),
            desktop_data_dir: req.desktop_data_dir.to_path_buf(),
            skipped_user_entries: Vec::new(),
            had_prior_target: fs::symlink_metadata(req.target_app_dir).is_ok(),
            had_prior_userdata: fs::symlink_metadata(req.user_data_dir).is_ok(),
            before_target_sha: before_target_sha.clone(),
            before_userdata_sha: before_userdata_sha.clone(),
            candidate_sha: verified.inventory.manifest_sha256.clone(),
            run_dir: run_dir.clone(),
            decision: decision.clone(),
        };
        for p in [&j.staged, &j.user_data_backup, &j.user_data_restore] {
            remove_if_present(p)?;
        }
        write_list(&run_dir, "before.json", &j)?;
        save_journal(req.staging_root, &j)?;
        hook(InstallStep::JournalWritten);

        copy_tree_exact(&candidate_app(req.candidate_bundle_dir), &j.staged).map_err(bundle)?;
        if dir_sha(&j.staged)?.as_deref() != Some(j.candidate_sha.as_str()) {
            return self.abort(req, &mut j, "staged_copy_differs_from_candidate", hook);
        }
        sync_dir(parent)?;
        j.step = InstallStep::CandidateStaged;
        save_journal(req.staging_root, &j)?;
        hook(InstallStep::CandidateStaged);

        if j.had_prior_userdata {
            j.skipped_user_entries =
                copy_tree(&j.user_data, &j.user_data_backup, TreeRules::UserData)
                    .map_err(bundle)?;
            // RATIONALE: the installer's own answering socket is not something the user is missing.
            let own = j.desktop_data_dir.join(auto_quit::WAKE_SOCKET);
            j.skipped_user_entries
                .retain(|e| j.user_data.join(e) != own);
            sync_dir(ud_parent)?;
        }
        j.step = InstallStep::UserDataBackedUp;
        save_journal(req.staging_root, &j)?;
        hook(InstallStep::UserDataBackedUp);

        if j.had_prior_target {
            swap(&j.staged, &j.target)?;
        } else {
            move_into_free_place(&j.staged, &j.target)?;
        }
        j.step = InstallStep::Swapped;
        save_journal(req.staging_root, &j)?;
        hook(InstallStep::Swapped);

        if req.fault_injection == FaultInjection::SchemaMigrationFailure {
            fs::create_dir_all(&j.user_data).map_err(io)?;
            fs::write(
                j.user_data.join("corrupted_migration.tmp"),
                b"partial_migration_corruption",
            )
            .map_err(io)?;
            return self.abort(req, &mut j, "injected_schema_migration_failure", hook);
        }
        j.step = InstallStep::UserDataMigrated;
        save_journal(req.staging_root, &j)?;
        hook(InstallStep::UserDataMigrated);

        if req.fault_injection == FaultInjection::PostInstallLaunchFailure {
            return self.abort(req, &mut j, "injected_launch_failure", hook);
        }
        if req.run_real_launch_probe {
            if let Err(why) = probe_installed_app(&j.target, &run_dir, req.probe_timeout) {
                return self.abort(req, &mut j, &format!("launch_probe_failed:{why}"), hook);
            }
        }
        j.step = InstallStep::Probed;
        save_journal(req.staging_root, &j)?;
        hook(InstallStep::Probed);

        j.step = InstallStep::Committed;
        save_journal(req.staging_root, &j)?;
        hook(InstallStep::Committed);
        finish_commit(&j)?;
        let receipt = InstallReceipt {
            idempotency_key: req.idempotency_key.to_string(),
            decision,
            phase: if j.had_prior_target {
                RollbackPhase::Upgrade
            } else {
                RollbackPhase::CleanInstall
            },
            before_target_sha,
            before_userdata_sha,
            after_target_sha: dir_sha(&j.target)?,
            after_userdata_sha: ud_sha(&j.user_data)?,
            rollback_target_sha: None,
            rollback_userdata_sha: None,
            duplicate_replayed: false,
            recovered_previous_run: recovered,
            run_dir: Some(run_dir.clone()),
            notes: std::iter::once("install_verified_bytes_and_launch".to_string())
                .chain(skipped_note(&j))
                .collect(),
        };
        write_list(&run_dir, "after.json", &j)?;
        ledger.insert(req.idempotency_key.to_string(), receipt.clone());
        save_ledger(&ledger_path, &ledger)?;
        clear_journal(req.staging_root)?;
        Ok(receipt)
    }

    fn abort(
        &self,
        req: &InstallPlan<'_>,
        j: &mut Journal,
        why: &str,
        hook: &dyn Fn(InstallStep),
    ) -> Result<InstallReceipt, InstallerError> {
        let restored = roll_back(req.staging_root, j, hook)?;
        let mut notes = vec![why.to_string()];
        notes.extend(kept_note(&restored.kept_user_data));
        notes.extend(preserved_note(&restored.preserved_backup));
        notes.extend(skipped_note(j));
        let receipt = InstallReceipt {
            idempotency_key: req.idempotency_key.to_string(),
            decision: j.decision.clone(),
            phase: RollbackPhase::RolledBack,
            before_target_sha: j.before_target_sha.clone(),
            before_userdata_sha: j.before_userdata_sha.clone(),
            after_target_sha: None,
            after_userdata_sha: None,
            rollback_target_sha: restored.target_sha,
            rollback_userdata_sha: restored.userdata_sha,
            duplicate_replayed: false,
            recovered_previous_run: None,
            run_dir: Some(j.run_dir.clone()),
            notes,
        };
        let ledger_path = req.staging_root.join("release_ledger.json");
        let mut ledger = load_ledger(&ledger_path)?;
        ledger.insert(req.idempotency_key.to_string(), receipt.clone());
        save_ledger(&ledger_path, &ledger)?;
        clear_journal(req.staging_root)?;
        Ok(receipt)
    }
}

struct Restored {
    target_sha: Option<String>,
    userdata_sha: Option<String>,
    kept_user_data: Option<PathBuf>,
    preserved_backup: Option<PathBuf>,
    resolved_by_user: bool,
}

fn unrecognized(j: &Journal) -> InstallerError {
    InstallerError::AppStateUnrecognized {
        target: j.target.display().to_string(),
        staged: j.staged.display().to_string(),
    }
}

// CRASH-RECOVERY: puts the old app back without ever deleting the only complete copy. The staged slot is deleted only once the target is confirmed to be the old app; if neither place holds it, nothing is touched and both places are reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppRestore {
    OldApp,
    ResolvedByUser,
}

fn is_complete_app(path: &Path) -> bool {
    compute_bundle_hashes(path, "").is_ok()
}

fn restore_old_app(j: &Journal) -> Result<AppRestore, InstallerError> {
    if dir_sha(&j.target)? == j.before_target_sha {
        remove_if_present(&j.staged)?;
        return Ok(AppRestore::OldApp);
    }
    if j.had_prior_target && dir_sha(&j.staged)? == j.before_target_sha {
        if fs::symlink_metadata(&j.target).is_ok() {
            swap(&j.staged, &j.target)?;
        } else {
            move_into_free_place(&j.staged, &j.target)?;
        }
        if dir_sha(&j.target)? != j.before_target_sha {
            return Err(unrecognized(j));
        }
        remove_if_present(&j.staged)?;
        return Ok(AppRestore::OldApp);
    }
    let staged_there = fs::symlink_metadata(&j.staged).is_ok();
    if !j.had_prior_target
        && !staged_there
        && dir_sha(&j.target)?.as_deref() == Some(j.candidate_sha.as_str())
    {
        move_into_free_place(&j.target, &j.staged)?;
        remove_if_present(&j.staged)?;
        return Ok(AppRestore::OldApp);
    }
    if user_resolved(j)? {
        return Ok(AppRestore::ResolvedByUser);
    }
    Err(unrecognized(j))
}

// CRASH-RECOVERY: after an AppStateUnrecognized stop the user is told to keep the copy that works and move the other away. Once exactly one complete app is left, that copy is the user's decision: it is kept (moved into the target if needed) and the installer carries on.
fn user_resolved(j: &Journal) -> Result<bool, InstallerError> {
    let target_there = fs::symlink_metadata(&j.target).is_ok();
    let staged_there = fs::symlink_metadata(&j.staged).is_ok();
    if target_there && !staged_there && is_complete_app(&j.target) {
        return Ok(true);
    }
    if !target_there && staged_there && is_complete_app(&j.staged) {
        move_into_free_place(&j.staged, &j.target)?;
        return Ok(true);
    }
    Ok(false)
}

fn preserved_backup_path(j: &Journal) -> PathBuf {
    let name = j
        .user_data_kept
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .replace(".kept-", ".before-install-");
    j.user_data_kept.with_file_name(name)
}

// CRASH-RECOVERY: when the user has used the app since the interruption, the backup from before the install is kept under a reserved name instead of being deleted, and its place is reported.
fn preserve_backup(j: &Journal) -> Result<Option<PathBuf>, InstallerError> {
    let preserved = preserved_backup_path(j);
    if fs::symlink_metadata(&j.user_data_backup).is_ok()
        && fs::symlink_metadata(&preserved).is_err()
    {
        move_into_free_place(&j.user_data_backup, &preserved)?;
    }
    Ok(fs::symlink_metadata(&preserved)
        .is_ok()
        .then_some(preserved))
}

struct UdRestore {
    kept: Option<PathBuf>,
    preserved_backup: Option<PathBuf>,
    left_as_is: bool,
}

// CRASH-RECOVERY: puts the user data from before the install back. The current user data is first moved aside to the kept folder, then a fresh copy of the backup is moved into place, so the restore folder is only ever a disposable copy. Each state in between is recognised on the next run and finished.
fn restore_user_data(j: &Journal, hook: &dyn Fn(InstallStep)) -> Result<UdRestore, InstallerError> {
    remove_if_present(&j.user_data_restore)?;
    let kept_there = fs::symlink_metadata(&j.user_data_kept).is_ok();
    if ud_sha(&j.user_data)? == j.before_userdata_sha {
        remove_if_present(&j.user_data_backup)?;
        return Ok(UdRestore {
            kept: kept_there.then(|| j.user_data_kept.clone()),
            preserved_backup: None,
            left_as_is: false,
        });
    }
    if fs::symlink_metadata(&j.user_data).is_ok() {
        if kept_there {
            // CRASH-RECOVERY: the current folder was already set aside to kept, so a user_data folder here was put back (one atomic move) or recreated by the app, and changed by the user since. It stays as it is; kept and the old backup are both left in place and reported.
            return Ok(UdRestore {
                kept: Some(j.user_data_kept.clone()),
                preserved_backup: preserve_backup(j)?,
                left_as_is: true,
            });
        }
        move_into_free_place(&j.user_data, &j.user_data_kept)?;
    }
    hook(InstallStep::UserDataSetAside);
    if j.had_prior_userdata {
        if ud_sha(&j.user_data_backup)? != j.before_userdata_sha {
            return Err(InstallerError::RollbackVerificationMismatch {
                component: format!("user_data_backup:{}", j.user_data_backup.display()),
                expected: j.before_userdata_sha.clone(),
                actual: ud_sha(&j.user_data_backup)?,
            });
        }
        copy_tree(
            &j.user_data_backup,
            &j.user_data_restore,
            TreeRules::UserData,
        )
        .map_err(bundle)?;
        sync_dir(j.user_data_restore.parent().unwrap_or(Path::new("/")))?;
        move_into_free_place(&j.user_data_restore, &j.user_data)?;
    }
    hook(InstallStep::UserDataPutBack);
    remove_if_present(&j.user_data_backup)?;
    Ok(UdRestore {
        kept: fs::symlink_metadata(&j.user_data_kept)
            .is_ok()
            .then(|| j.user_data_kept.clone()),
        preserved_backup: None,
        left_as_is: false,
    })
}

fn roll_back(
    staging_root: &Path,
    j: &mut Journal,
    hook: &dyn Fn(InstallStep),
) -> Result<Restored, InstallerError> {
    if j.step != InstallStep::RollingBack {
        j.step = InstallStep::RollingBack;
        save_journal(staging_root, j)?;
    }
    hook(InstallStep::RollingBack);
    let resolved_by_user = restore_old_app(j)? == AppRestore::ResolvedByUser;
    // CRASH-RECOVERY: once the user has settled which app to keep they will have opened it, so their user data is never touched; the old backup is kept and reported.
    let ud = if resolved_by_user {
        UdRestore {
            kept: fs::symlink_metadata(&j.user_data_kept)
                .is_ok()
                .then(|| j.user_data_kept.clone()),
            preserved_backup: preserve_backup(j)?,
            left_as_is: true,
        }
    } else {
        restore_user_data(j, hook)?
    };
    let kept_user_data = ud.kept;
    let restored = Restored {
        preserved_backup: ud.preserved_backup,
        resolved_by_user,
        target_sha: dir_sha(&j.target)?,
        userdata_sha: ud_sha(&j.user_data)?,
        kept_user_data,
    };
    if !ud.left_as_is && restored.userdata_sha != j.before_userdata_sha {
        return Err(InstallerError::RollbackVerificationMismatch {
            component: "user_data_dir".to_string(),
            expected: j.before_userdata_sha.clone(),
            actual: restored.userdata_sha,
        });
    }
    write_list(&j.run_dir, "rollback.json", j)?;
    Ok(restored)
}

// CRASH-RECOVERY: the old app in the staged slot is deleted only after the target is confirmed to be the complete new app.
fn finish_commit(j: &Journal) -> Result<(), InstallerError> {
    if dir_sha(&j.target)?.as_deref() != Some(j.candidate_sha.as_str()) {
        return Err(unrecognized(j));
    }
    remove_if_present(&j.staged)?;
    remove_if_present(&j.user_data_backup)?;
    remove_if_present(&j.user_data_restore)
}

fn kept_note(kept: &Option<PathBuf>) -> Option<String> {
    kept.as_ref().map(|k| {
        format!(
            "user_data_kept:{}（回滚时被换下的用户数据保存在这里 / the user data that was replaced is kept here）",
            k.display()
        )
    })
}

// CRASH-RECOVERY: runs before every install, after checking that the app is not running and that the gate allows writing to the old target. A committed journal is finished; otherwise the old app is put back. If the user data changed after the kill (outside a rollback), the app was used since, so the user data is left exactly as it is.
fn recover_unfinished(
    req: &InstallPlan<'_>,
    decision: &ReleaseDecision,
    hook: &dyn Fn(InstallStep),
) -> Result<(Option<String>, Option<HeldLock>), InstallerError> {
    let staging_root = req.staging_root;
    let Some(mut j) = load_journal(staging_root)? else {
        return Ok((None, None));
    };
    let pending = "上次安装未收尾，目标仍是一个完整的应用，本次没有改动 / an earlier install is unfinished; the target is still one complete app and nothing was changed";
    if let Err(InstallerError::SystemApplicationsWriteBlocked(path)) =
        enforce_target_safety(&j.target, req.allow_system_applications, decision)
    {
        return Err(InstallerError::SystemApplicationsWriteBlocked(format!(
            "{path}:{pending}"
        )));
    }
    let held = match hold_instance_lock(&j.desktop_data_dir, &j.target, decision.allowed) {
        Err(InstallerError::AppStillRunning(msg)) => {
            return Err(InstallerError::AppStillRunning(format!("{msg} {pending}")))
        }
        other => other?,
    };
    let user_data_changed = ud_sha(&j.user_data)? != j.before_userdata_sha;
    let target_sha = dir_sha(&j.target)?;
    let mut kept = None;
    let mut preserved = None;
    let (committed, outcome) = if j.step == InstallStep::Committed {
        if target_sha.as_deref() == Some(j.candidate_sha.as_str()) {
            finish_commit(&j)?;
            (true, format!("{}:committed_finished", j.key))
        } else if user_resolved(&j)? {
            preserved = preserve_backup(&j)?;
            (false, format!("{}:resolved_by_user_after_commit", j.key))
        } else {
            return Err(unrecognized(&j));
        }
    } else if j.step != InstallStep::RollingBack && user_data_changed {
        if target_sha == j.before_target_sha {
            remove_if_present(&j.staged)?;
            remove_if_present(&j.user_data_backup)?;
            remove_if_present(&j.user_data_restore)?;
            (false, format!("{}:rolled_back_user_data_untouched", j.key))
        } else if target_sha.as_deref() == Some(j.candidate_sha.as_str()) {
            finish_commit(&j)?;
            (
                true,
                format!("{}:committed_finished_user_data_untouched", j.key),
            )
        } else {
            let how = restore_old_app(&j)?;
            if how == AppRestore::ResolvedByUser {
                preserved = preserve_backup(&j)?;
            } else {
                remove_if_present(&j.user_data_backup)?;
            }
            if how == AppRestore::ResolvedByUser {
                (
                    false,
                    format!("{}:resolved_by_user_user_data_untouched", j.key),
                )
            } else {
                (false, format!("{}:rolled_back_user_data_untouched", j.key))
            }
        }
    } else {
        let from = j.step;
        let restored = roll_back(staging_root, &mut j, hook)?;
        kept = restored.kept_user_data;
        preserved = restored.preserved_backup;
        if restored.resolved_by_user {
            (false, format!("{}:resolved_by_user", j.key))
        } else {
            (false, format!("{}:rolled_back_from_{from:?}", j.key))
        }
    };
    if committed {
        write_list(&j.run_dir, "after.json", &j)?;
    }
    let ledger_path = staging_root.join("release_ledger.json");
    let mut ledger = load_ledger(&ledger_path)?;
    let mut notes = vec!["recovered_after_interruption".to_string()];
    notes.extend(kept_note(&kept));
    notes.extend(preserved_note(&preserved));
    notes.extend(skipped_note(&j));
    let now_target = dir_sha(&j.target)?;
    let now_ud = ud_sha(&j.user_data)?;
    ledger.insert(
        j.key.clone(),
        InstallReceipt {
            idempotency_key: j.key.clone(),
            decision: j.decision.clone(),
            phase: match (committed, j.had_prior_target) {
                (true, true) => RollbackPhase::Upgrade,
                (true, false) => RollbackPhase::CleanInstall,
                (false, _) => RollbackPhase::RolledBack,
            },
            before_target_sha: j.before_target_sha.clone(),
            before_userdata_sha: j.before_userdata_sha.clone(),
            after_target_sha: committed.then(|| now_target.clone()).flatten(),
            after_userdata_sha: committed.then(|| now_ud.clone()).flatten(),
            rollback_target_sha: (!committed).then(|| now_target.clone()).flatten(),
            rollback_userdata_sha: (!committed).then(|| now_ud.clone()).flatten(),
            duplicate_replayed: false,
            recovered_previous_run: Some(outcome.clone()),
            run_dir: Some(j.run_dir.clone()),
            notes: notes.clone(),
        },
    );
    save_ledger(&ledger_path, &ledger)?;
    clear_journal(staging_root)?;
    let mut summary = outcome;
    for extra in kept_note(&kept)
        .into_iter()
        .chain(preserved_note(&preserved))
    {
        summary = format!("{summary};{extra}");
    }
    Ok((Some(summary), held))
}

fn journal_path(staging_root: &Path) -> PathBuf {
    staging_root.join("install_journal.json")
}

fn save_journal(staging_root: &Path, j: &Journal) -> Result<(), InstallerError> {
    write_durable(
        &journal_path(staging_root),
        serde_json::to_string_pretty(j).map_err(io)?.as_bytes(),
    )
}

fn load_journal(staging_root: &Path) -> Result<Option<Journal>, InstallerError> {
    let p = journal_path(staging_root);
    if !p.is_file() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&p).map_err(io)?;
    serde_json::from_str(&raw).map(Some).map_err(io)
}

fn clear_journal(staging_root: &Path) -> Result<(), InstallerError> {
    remove_if_present(&journal_path(staging_root))?;
    sync_dir(staging_root)
}

pub const PROBE_TIMEOUT: Duration = Duration::from_secs(60);

// RATIONALE: proves the installed copy starts without opening a window or touching the user's folders: each program answers a read-only question, with its data folder pointed into this run's own directory.
fn probe_installed_app(app: &Path, run_dir: &Path, limit: Duration) -> Result<(), String> {
    let macos = app.join("Contents/MacOS");
    let scratch = run_dir.join("probe-data");
    let _ = fs::create_dir_all(&scratch);
    let run = |program: &str, arg: &str| -> Result<(bool, String), String> {
        let out_path = run_dir.join(format!("probe-{program}.out"));
        let out = File::create(&out_path).map_err(|e| format!("{program}:{e}"))?;
        let mut child = Command::new(macos.join(program))
            .arg(arg)
            .env("STUDIO_DESKTOP_DATA_DIR", &scratch)
            .env("HOME", &scratch)
            .env_remove("STUDIO_DESKTOP_SERVER_BIN")
            .env_remove("STUDIO_DESKTOP_WEB_DIR")
            .env_remove("STUDIO_DESKTOP_WORKSPACE")
            .current_dir(&scratch)
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map_err(|e| format!("{program}:{e}"))?;
        let group = Pid::from_child(&child);
        let deadline = Instant::now() + limit;
        // CONCURRENCY: the probe runs in its own process group; when it ends or runs out of time the whole group is killed, so nothing it started outlives the probe.
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => break None,
            }
        };
        let _ = kill_process_group(group, Signal::KILL);
        let _ = child.wait();
        let Some(status) = status else {
            return Err(format!("{program}:timed_out_after_{}s", limit.as_secs()));
        };
        let text = fs::read_to_string(&out_path).unwrap_or_default();
        Ok((status.success(), text))
    };
    let (ok, text) = run("studio-desktop", "--check-config")?;
    let expected_server = macos.join("studio-server");
    let parsed: serde_json::Value = serde_json::from_str(text.trim()).unwrap_or_default();
    if !ok
        || parsed["ok"] != true
        || parsed["web_dir_ready"] != true
        || parsed["server_bin"]
            .as_str()
            .and_then(|s| fs::canonicalize(s).ok())
            != fs::canonicalize(&expected_server).ok()
    {
        return Err(format!("studio-desktop:{}", text.trim()));
    }
    if !run("studio-server", "--version")?.0 {
        return Err("studio-server".to_string());
    }
    if !run("studio-hyperdive", "doctor")?.0 {
        return Err("studio-hyperdive".to_string());
    }
    let helper = app.join("Contents/Helpers/HyperDive.app/Contents/MacOS/HyperDive");
    if !helper.is_file() {
        return Err("hyperdive_helper_missing".to_string());
    }
    Ok(())
}

fn load_ledger(path: &Path) -> Result<BTreeMap<String, InstallReceipt>, InstallerError> {
    if !path.is_file() {
        return Ok(BTreeMap::new());
    }
    let raw = fs::read_to_string(path).map_err(io)?;
    serde_json::from_str(&raw).map_err(io)
}

fn save_ledger(
    path: &Path,
    ledger: &BTreeMap<String, InstallReceipt>,
) -> Result<(), InstallerError> {
    write_durable(
        path,
        serde_json::to_string_pretty(ledger).map_err(io)?.as_bytes(),
    )
}

fn sanitize_key(key: &str) -> String {
    key.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}
