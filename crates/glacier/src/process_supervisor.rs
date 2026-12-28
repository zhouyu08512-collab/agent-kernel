use crate::estop_controller::DirectEStopController;
use std::collections::BTreeMap;
use std::fmt;
use std::io::{BufRead, BufReader};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

pub const TERMINAL_DONE_MARKER: &str = "__STUDIO_TERMINAL__:done";
pub const TERMINAL_FAILED_MARKER: &str = "__STUDIO_TERMINAL__:failed";

#[derive(Debug, Clone)]
pub struct SupervisedRunSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: BTreeMap<String, String>,
    pub require_terminal_marker: bool,
    pub overall_timeout_ms: u64,
    pub post_eof_timeout_ms: u64,
    pub kill_grace_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupervisedStatus {
    Completed,
    FailedNonZeroExit,
    FailedDuplicateTerminal,
    FailedMissingTerminal,
    FailedExplicitTerminalError,
    FailedHungAfterEof,
    FailedTimeout,
    Cancelled,
    SpawnFailed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupervisedOutcome {
    pub status: SupervisedStatus,
    pub exit_code: Option<i32>,
    pub pgid: Option<u32>,
    pub terminal_done_count: usize,
    pub terminal_failed_count: usize,
    pub stdout_lines: Vec<String>,
}

impl SupervisedOutcome {
    pub fn allow_downstream(&self) -> bool {
        self.status == SupervisedStatus::Completed && self.exit_code == Some(0)
    }
}

#[allow(unsafe_code)]
fn send_signal_to_pgid(pgid: u32, signal: libc::c_int) {
    if pgid == 0 || pgid > i32::MAX as u32 {
        return;
    }
    let neg_pgid = -(pgid as libc::pid_t);
    // SAFETY: neg_pgid targets the child's dedicated process group created via process_group(0).
    unsafe {
        let _ = libc::kill(neg_pgid, signal);
    }
}

#[allow(unsafe_code)]
pub fn is_process_group_dead_esrch(pgid: u32) -> bool {
    if pgid == 0 || pgid > i32::MAX as u32 {
        return true;
    }
    let neg_pgid = -(pgid as libc::pid_t);
    // SAFETY: signal 0 probes existence of the dedicated process group without sending a signal.
    let rc = unsafe { libc::kill(neg_pgid, 0) };
    if rc == 0 {
        return false;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[allow(unsafe_code)]
fn has_exited_unreaped(pid: u32) -> std::io::Result<bool> {
    // SAFETY: siginfo_t is plain data for which all zeroes is valid, and waitid only writes to it.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
    // SAFETY: WNOWAIT leaves the child waitable, so the std Child handle stays valid.
    let rc = unsafe { libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, flags) };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::Interrupted {
            return Ok(false);
        }
        return Err(err);
    }
    // SAFETY: waitid filled the SIGCHLD fields, or left them zero when nothing has exited.
    Ok(unsafe { info.si_pid() } != 0)
}

pub fn ask_process_group_to_exit(pgid: u32) {
    send_signal_to_pgid(pgid, libc::SIGTERM);
}

pub fn kill_process_group_immediate(pgid: u32) {
    send_signal_to_pgid(pgid, libc::SIGKILL);
}

pub fn kill_process_group_graceful(pgid: u32, grace_ms: u64) {
    let _ = terminate_process_group_verified_esrch(pgid, grace_ms);
}

pub fn terminate_process_group_verified_esrch(pgid: u32, grace_ms: u64) -> bool {
    if is_process_group_dead_esrch(pgid) {
        return true;
    }
    send_signal_to_pgid(pgid, libc::SIGTERM);
    let term_deadline = Instant::now() + Duration::from_millis(grace_ms.min(500));
    while Instant::now() < term_deadline {
        if is_process_group_dead_esrch(pgid) {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    send_signal_to_pgid(pgid, libc::SIGKILL);
    let kill_deadline = Instant::now() + Duration::from_millis(250);
    while Instant::now() < kill_deadline {
        if is_process_group_dead_esrch(pgid) {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    is_process_group_dead_esrch(pgid)
}

pub struct ProcessGroupHandle {
    child: Child,
    pgid: u32,
    extra_pgids: Vec<u32>,
    reaped: bool,
    estop: Option<Arc<DirectEStopController>>,
}

impl fmt::Debug for ProcessGroupHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProcessGroupHandle")
            .field("pgid", &self.pgid)
            .field("extra_pgids", &self.extra_pgids)
            .field("reaped", &self.reaped)
            .finish_non_exhaustive()
    }
}

impl ProcessGroupHandle {
    pub fn spawn_command(
        mut cmd: Command,
        estop: Option<Arc<DirectEStopController>>,
    ) -> std::io::Result<Self> {
        cmd.process_group(0);
        let child = cmd.spawn()?;
        let pgid = child.id();
        if let Some(ref ctrl) = estop {
            ctrl.register_process_group(pgid);
        }
        Ok(Self {
            child,
            pgid,
            extra_pgids: Vec::new(),
            reaped: false,
            estop,
        })
    }

    pub fn register_extra_pgid(&mut self, pgid: u32) {
        if pgid == 0 || pgid == self.pgid || self.extra_pgids.contains(&pgid) {
            return;
        }
        self.extra_pgids.push(pgid);
        if let Some(ref ctrl) = self.estop {
            ctrl.register_process_group(pgid);
        }
    }

    pub fn pgid(&self) -> u32 {
        self.pgid
    }

    pub fn is_reaped(&self) -> bool {
        self.reaped
    }

    pub fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.child.stdin.take()
    }

    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.child.stdout.take()
    }

    pub fn take_stderr(&mut self) -> Option<ChildStderr> {
        self.child.stderr.take()
    }

    pub fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        if self.reaped {
            return Ok(None);
        }
        let status = self.child.try_wait()?;
        if status.is_some() {
            self.reaped = true;
            self.unregister_all_pgids();
        }
        Ok(status)
    }

    pub fn wait(&mut self) -> std::io::Result<ExitStatus> {
        let status = self.child.wait()?;
        self.reaped = true;
        self.unregister_all_pgids();
        Ok(status)
    }

    // OS-INVARIANT: an exited leader keeps its process group id until it is reaped, so what is left of the group is ended before the reap and the signal cannot reach a stranger.
    pub fn reap_exited_group(&mut self) -> std::io::Result<Option<ExitStatus>> {
        if self.reaped || !has_exited_unreaped(self.pgid)? {
            return Ok(None);
        }
        kill_process_group_immediate(self.pgid);
        self.wait().map(Some)
    }

    pub fn terminate_and_reap(&mut self, grace_ms: u64) -> bool {
        // OS-INVARIANT: never signal a process group after child has been reaped to avoid PID reuse hits.
        if self.reaped {
            return true;
        }
        let extras = std::mem::take(&mut self.extra_pgids);
        for extra in extras {
            let _ = terminate_process_group_verified_esrch(extra, grace_ms);
            if let Some(ref ctrl) = self.estop {
                ctrl.unregister_process_group(extra);
            }
        }
        send_signal_to_pgid(self.pgid, libc::SIGTERM);
        let term_deadline = Instant::now() + Duration::from_millis(grace_ms.min(500));
        while Instant::now() < term_deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        if self.child.try_wait().ok().flatten().is_none() {
            kill_process_group_immediate(self.pgid);
            let _ = self.child.wait();
        }
        kill_process_group_immediate(self.pgid);
        let dead_deadline = Instant::now() + Duration::from_millis(250);
        while Instant::now() < dead_deadline {
            if is_process_group_dead_esrch(self.pgid) {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        self.reaped = true;
        self.unregister_all_pgids();
        is_process_group_dead_esrch(self.pgid)
    }

    fn unregister_all_pgids(&mut self) {
        if let Some(ref ctrl) = self.estop {
            ctrl.unregister_process_group(self.pgid);
            for &extra in &self.extra_pgids {
                ctrl.unregister_process_group(extra);
            }
        }
    }
}

impl Drop for ProcessGroupHandle {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.terminate_and_reap(250);
        }
    }
}

pub fn run_supervised(
    spec: &SupervisedRunSpec,
    cancel_flag: Option<Arc<AtomicBool>>,
    estop: Option<&DirectEStopController>,
) -> SupervisedOutcome {
    if estop.is_some_and(DirectEStopController::is_engaged)
        || cancel_flag
            .as_ref()
            .is_some_and(|f| f.load(Ordering::SeqCst))
    {
        return SupervisedOutcome {
            status: SupervisedStatus::Cancelled,
            exit_code: None,
            pgid: None,
            terminal_done_count: 0,
            terminal_failed_count: 0,
            stdout_lines: Vec::new(),
        };
    }

    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);
    if let Some(dir) = &spec.cwd {
        cmd.current_dir(dir);
    }
    if !spec.env.is_empty() {
        cmd.env_clear();
        cmd.envs(&spec.env);
    }

    let Ok(mut child) = cmd.spawn() else {
        return SupervisedOutcome {
            status: SupervisedStatus::SpawnFailed,
            exit_code: None,
            pgid: None,
            terminal_done_count: 0,
            terminal_failed_count: 0,
            stdout_lines: Vec::new(),
        };
    };

    let pgid = child.id();
    if let Some(ctrl) = estop {
        ctrl.register_process_group(pgid);
    }

    let (tx, rx) = mpsc::channel::<Option<String>>();
    let reader_handle = child.stdout.take().map(|stdout| {
        thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                let _ = tx.send(Some(line));
            }
            let _ = tx.send(None);
        })
    });

    let started = Instant::now();
    let mut eof_at: Option<Instant> = None;
    let mut stdout_lines = Vec::new();
    let mut terminal_done_count = 0usize;
    let mut terminal_failed_count = 0usize;
    let mut aborted_status: Option<SupervisedStatus> = None;
    let mut exit_code: Option<i32> = None;

    loop {
        while let Ok(msg) = rx.try_recv() {
            match msg {
                Some(line) => {
                    let trimmed = line.trim();
                    if trimmed == TERMINAL_DONE_MARKER {
                        terminal_done_count += 1;
                    } else if trimmed == TERMINAL_FAILED_MARKER {
                        terminal_failed_count += 1;
                    }
                    stdout_lines.push(line);
                }
                None => {
                    if eof_at.is_none() {
                        eof_at = Some(Instant::now());
                    }
                }
            }
        }

        if let Ok(Some(status)) = child.try_wait() {
            exit_code = status.code();
            break;
        }

        let cancelled = cancel_flag
            .as_ref()
            .is_some_and(|f| f.load(Ordering::SeqCst));
        let estopped = estop.is_some_and(DirectEStopController::is_engaged);
        if cancelled || estopped {
            if estopped {
                kill_process_group_immediate(pgid);
            } else {
                kill_process_group_graceful(pgid, spec.kill_grace_ms);
            }
            let _ = child.wait();
            aborted_status = Some(SupervisedStatus::Cancelled);
            break;
        }

        if let Some(eof_time) = eof_at {
            if eof_time.elapsed() >= Duration::from_millis(spec.post_eof_timeout_ms) {
                kill_process_group_graceful(pgid, spec.kill_grace_ms);
                let _ = child.wait();
                aborted_status = Some(SupervisedStatus::FailedHungAfterEof);
                break;
            }
        }

        if started.elapsed() >= Duration::from_millis(spec.overall_timeout_ms) {
            kill_process_group_graceful(pgid, spec.kill_grace_ms);
            let _ = child.wait();
            aborted_status = Some(SupervisedStatus::FailedTimeout);
            break;
        }

        thread::sleep(Duration::from_millis(5));
    }

    // OS-INVARIANT: reap any surviving orphan descendants in the child process group after exit.
    kill_process_group_immediate(pgid);
    let dead_deadline = Instant::now() + Duration::from_millis(100);
    while Instant::now() < dead_deadline {
        if is_process_group_dead_esrch(pgid) {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }

    if let Some(ctrl) = estop {
        ctrl.unregister_process_group(pgid);
    }
    if let Some(handle) = reader_handle {
        let _ = handle.join();
    }
    while let Ok(Some(line)) = rx.try_recv() {
        let trimmed = line.trim();
        if trimmed == TERMINAL_DONE_MARKER {
            terminal_done_count += 1;
        } else if trimmed == TERMINAL_FAILED_MARKER {
            terminal_failed_count += 1;
        }
        stdout_lines.push(line);
    }

    let status = if let Some(aborted) = aborted_status {
        aborted
    } else if terminal_failed_count > 0 {
        SupervisedStatus::FailedExplicitTerminalError
    } else if terminal_done_count > 1 {
        SupervisedStatus::FailedDuplicateTerminal
    } else if exit_code != Some(0) {
        SupervisedStatus::FailedNonZeroExit
    } else if spec.require_terminal_marker && terminal_done_count == 0 {
        SupervisedStatus::FailedMissingTerminal
    } else {
        SupervisedStatus::Completed
    };

    SupervisedOutcome {
        status,
        exit_code,
        pgid: Some(pgid),
        terminal_done_count,
        terminal_failed_count,
        stdout_lines,
    }
}
