use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};
use studio_glacier::process_supervisor::ProcessGroupHandle;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HyperDiveSessionStatus {
    pub running: bool,
    pub socket_path: String,
    pub isolated_process: bool,
    pub daemon_status: Option<Value>,
}

struct ManagedDaemon {
    proc: ProcessGroupHandle,
    socket_path: PathBuf,
    token_path: PathBuf,
    reset_token: String,
}

impl Drop for ManagedDaemon {
    fn drop(&mut self) {
        let _ = send_uds_rpc(&self.socket_path, 9999, "shutdown", json!({}));
        let _ = self.proc.terminate_and_reap(250);
        let _ = fs::remove_file(&self.socket_path);
        let _ = fs::remove_file(&self.token_path);
    }
}

impl std::fmt::Debug for ManagedDaemon {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ManagedDaemon")
            .field("socket_path", &self.socket_path)
            .finish()
    }
}

#[derive(Debug)]
pub struct HyperDiveUdsSupervisor {
    hyperdive_bin: Option<PathBuf>,
    runtime_dir: PathBuf,
    next_id: AtomicU64,
    daemon: Mutex<Option<ManagedDaemon>>,
}

impl HyperDiveUdsSupervisor {
    pub fn new(hyperdive_bin: Option<PathBuf>, runtime_dir: PathBuf) -> Self {
        Self {
            hyperdive_bin,
            runtime_dir,
            next_id: AtomicU64::new(1),
            daemon: Mutex::new(None),
        }
    }

    pub fn is_binary_available(&self) -> bool {
        self.hyperdive_bin.as_ref().is_some_and(|p| p.is_file())
    }

    pub fn start_daemon(&self) -> Result<HyperDiveSessionStatus, String> {
        let mut guard = self
            .daemon
            .lock()
            .map_err(|_| "hyperdive_supervisor_mutex_poisoned".to_string())?;
        if let Some(ref mut managed) = *guard {
            if managed.proc.try_wait().ok().flatten().is_none() {
                let st = send_uds_rpc(&managed.socket_path, self.alloc_id(), "status", json!({}))?;
                return Ok(HyperDiveSessionStatus {
                    running: true,
                    socket_path: managed.socket_path.display().to_string(),
                    isolated_process: true,
                    daemon_status: Some(st),
                });
            }
            *guard = None;
        }

        let Some(ref bin) = self.hyperdive_bin else {
            return Err("hyperdive_binary_not_configured".to_string());
        };
        if !bin.is_file() {
            return Err(format!("hyperdive_binary_missing:{}", bin.display()));
        }

        // OS-INVARIANT: keep macOS sun_path well under 104 bytes inside a 0700 directory.
        let sock_dir = if self.runtime_dir.as_os_str().len() > 64 {
            PathBuf::from(format!("/tmp/sn-hd-{}", std::process::id()))
        } else {
            self.runtime_dir.clone()
        };
        fs::create_dir_all(&sock_dir).map_err(|e| format!("create_hd_dir:{e}"))?;
        fs::set_permissions(&sock_dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("chmod_hd_dir:{e}"))?;

        let socket_path = sock_dir.join("hd.sock");
        let token_path = sock_dir.join("hd.reset.tok");
        let reset_token = format!("hd-reset-{}-token-0123456789", std::process::id());
        if token_path.exists() {
            let _ = fs::remove_file(&token_path);
        }
        fs::write(&token_path, &reset_token).map_err(|e| format!("write_hd_token:{e}"))?;
        fs::set_permissions(&token_path, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("chmod_hd_token:{e}"))?;

        let mut cmd = Command::new(bin);
        cmd.arg("serve")
            .arg("--socket")
            .arg(&socket_path)
            .arg("--reset-token-file")
            .arg(&token_path)
            .arg("--parent-pid")
            .arg(std::process::id().to_string())
            .arg("--idle-capture-secs")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut proc = ProcessGroupHandle::spawn_command(cmd, None)
            .map_err(|e| format!("spawn_hyperdive_daemon_failed:{e}"))?;

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut last_err = String::from("waiting_for_uds");
        while Instant::now() < deadline {
            if let Ok(Some(status)) = proc.try_wait() {
                let _ = fs::remove_file(&token_path);
                return Err(format!("hyperdive_daemon_exited_early:{status}"));
            }
            if socket_path.exists() {
                match send_uds_rpc(&socket_path, self.alloc_id(), "status", json!({})) {
                    Ok(st) => {
                        *guard = Some(ManagedDaemon {
                            proc,
                            socket_path: socket_path.clone(),
                            token_path,
                            reset_token,
                        });
                        return Ok(HyperDiveSessionStatus {
                            running: true,
                            socket_path: socket_path.display().to_string(),
                            isolated_process: true,
                            daemon_status: Some(st),
                        });
                    }
                    Err(e) => last_err = e,
                }
            }
            thread::sleep(Duration::from_millis(30));
        }

        let _ = proc.terminate_and_reap(200);
        let _ = fs::remove_file(&token_path);
        Err(format!("hyperdive_daemon_startup_timeout:{last_err}"))
    }

    pub fn status(&self) -> HyperDiveSessionStatus {
        self.checked_status(false)
            .unwrap_or_else(|_| Self::offline())
    }

    fn offline() -> HyperDiveSessionStatus {
        HyperDiveSessionStatus {
            running: false,
            socket_path: String::new(),
            isolated_process: true,
            daemon_status: None,
        }
    }

    pub(crate) fn checked_status(
        &self,
        try_lock_only: bool,
    ) -> Result<HyperDiveSessionStatus, &'static str> {
        let acquire = || {
            if try_lock_only {
                self.daemon.try_lock().map_err(|e| match e {
                    std::sync::TryLockError::WouldBlock => "probe_busy",
                    std::sync::TryLockError::Poisoned(_) => "probe_failed",
                })
            } else {
                self.daemon.lock().map_err(|_| "probe_failed")
            }
        };
        let (socket, pid) = {
            let mut guard = acquire()?;
            let Some(managed) = guard.as_mut() else {
                return Ok(Self::offline());
            };
            // CONCURRENCY: dropping a managed daemon requests shutdown. Only a confirmed exit allows a probe to do so.
            if managed.proc.is_reaped()
                || managed
                    .proc
                    .try_wait()
                    .map_err(|_| "probe_failed")?
                    .is_some()
            {
                *guard = None;
                return Ok(Self::offline());
            }
            (managed.socket_path.clone(), managed.proc.pgid())
        };
        // CONCURRENCY: never hold the stop lock over status I/O. Reject replies for a replaced daemon.
        let st = send_uds_rpc(&socket, self.alloc_id(), "status", json!({}))
            .map_err(|_| "probe_failed")?;
        if !st["capture_active"].is_boolean()
            || st["ok"] == false
            || st
                .get("pid")
                .is_some_and(|id| id.as_u64() != Some(u64::from(pid)))
        {
            return Err("probe_failed");
        }
        let guard = acquire()?;
        let current = guard.as_ref().ok_or("probe_changed")?;
        if current.proc.pgid() != pid || current.proc.is_reaped() {
            return Err("probe_changed");
        }
        Ok(HyperDiveSessionStatus {
            running: true,
            socket_path: socket.display().to_string(),
            isolated_process: true,
            daemon_status: Some(st),
        })
    }

    pub fn is_alive(&self) -> bool {
        // CONCURRENCY: a held lock means a request is in flight, so the daemon is up; waiting here could delay an emergency stop.
        let Ok(mut guard) = self.daemon.try_lock() else {
            return true;
        };
        guard.as_mut().is_some_and(|m| {
            !m.proc.is_reaped() && m.proc.try_wait().is_ok_and(|status| status.is_none())
        })
    }

    pub fn emergency_stop(&self, reason: &str) -> Result<Value, String> {
        let guard = self
            .daemon
            .lock()
            .map_err(|_| "hyperdive_supervisor_mutex_poisoned".to_string())?;
        let Some(ref managed) = *guard else {
            return Ok(json!({"running": false, "emergency_stopped": true}));
        };
        send_uds_rpc(
            &managed.socket_path,
            self.alloc_id(),
            "emergency_stop",
            json!({ "reason": reason }),
        )
    }

    pub fn reset_stop_with_human_confirmation(&self, confirmed: bool) -> Result<Value, String> {
        if !confirmed {
            return Err("human_confirmation_required".to_string());
        }
        let guard = self
            .daemon
            .lock()
            .map_err(|_| "hyperdive_supervisor_mutex_poisoned".to_string())?;
        let Some(ref managed) = *guard else {
            return Err("hyperdive_daemon_not_running".to_string());
        };
        send_uds_rpc(
            &managed.socket_path,
            self.alloc_id(),
            "reset_stop",
            json!({ "user_token": managed.reset_token }),
        )
    }

    pub fn front_window(&self) -> Result<Value, String> {
        let guard = self
            .daemon
            .lock()
            .map_err(|_| "hyperdive_supervisor_mutex_poisoned".to_string())?;
        let Some(ref managed) = *guard else {
            return Err("hyperdive_daemon_not_running".to_string());
        };
        send_uds_rpc(
            &managed.socket_path,
            self.alloc_id(),
            "front_window",
            json!({}),
        )
    }

    pub fn observe_safe_frame(
        &self,
        include_image: bool,
        include_ocr: bool,
    ) -> Result<Value, String> {
        let guard = self
            .daemon
            .lock()
            .map_err(|_| "hyperdive_supervisor_mutex_poisoned".to_string())?;
        let Some(ref managed) = *guard else {
            return Err("hyperdive_daemon_not_running".to_string());
        };
        send_uds_rpc(
            &managed.socket_path,
            self.alloc_id(),
            "observe",
            json!({
                "include_image": include_image,
                "include_ocr": include_ocr,
                "max_dim": 1024,
                "quality": 0.72,
                "fast_ocr": true,
                "target_fps": 4
            }),
        )
    }

    pub fn execute_atomic_action(&self, params: Value) -> Result<Value, String> {
        let guard = self
            .daemon
            .lock()
            .map_err(|_| "hyperdive_supervisor_mutex_poisoned".to_string())?;
        let Some(ref managed) = *guard else {
            return Err("hyperdive_daemon_not_running".to_string());
        };
        send_uds_rpc(
            &managed.socket_path,
            self.alloc_id(),
            "execute_atomic",
            params,
        )
    }

    pub fn stop_daemon(&self) -> Result<(), String> {
        let mut guard = self
            .daemon
            .lock()
            .map_err(|_| "hyperdive_supervisor_mutex_poisoned".to_string())?;
        *guard = None;
        Ok(())
    }

    fn alloc_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }
}

pub fn send_uds_rpc(
    socket_path: &Path,
    id: u64,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    let mut stream =
        UnixStream::connect(socket_path).map_err(|e| format!("uds_connect_failed:{e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));

    let req = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params
    });
    let line = serde_json::to_string(&req).map_err(|e| format!("uds_serialize:{e}"))?;
    writeln!(stream, "{line}").map_err(|e| format!("uds_write:{e}"))?;
    stream.flush().map_err(|e| format!("uds_flush:{e}"))?;

    let mut reader = BufReader::new(stream);
    let mut resp_line = String::new();
    let n = reader
        .read_line(&mut resp_line)
        .map_err(|e| format!("uds_read:{e}"))?;
    if n == 0 {
        return Err("uds_eof".to_string());
    }
    let resp: Value =
        serde_json::from_str(resp_line.trim()).map_err(|e| format!("uds_parse:{e}"))?;
    if let Some(err) = resp.get("error") {
        return Err(format!("uds_rpc_error:{err}"));
    }
    Ok(resp.get("result").cloned().unwrap_or(Value::Null))
}
