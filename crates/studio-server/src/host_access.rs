//! Host grants belong to the Studio user. Models see the decision, never the settings API.
use crate::studio_runtime::StudioAppState;
use axum::{
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    routing::get,
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use studio_gateway::live_adapters::WriteProposal;
use studio_glacier::egress_client::sha256_hex;

#[derive(Default, Clone, Copy, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Mode {
    #[default]
    Ask,
    Remember,
    Full,
}

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(deny_unknown_fields)]
struct Saved {
    mode: Mode,
    grants: BTreeSet<String>,
}
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Update {
    Mode {
        mode: Mode,
        #[serde(default)]
        confirmed: bool,
    },
    Clear,
}

pub(crate) struct Policy {
    file: PathBuf,
    saved: Saved,
    epoch: u64,
}
impl std::fmt::Debug for Policy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Policy")
            .field("mode", &self.saved.mode)
            .field("count", &self.saved.grants.len())
            .finish()
    }
}
impl Policy {
    pub(crate) fn load(dir: &Path) -> Self {
        let file = dir.join("host-access-v1.json");
        let saved = read(&file).unwrap_or_default();
        Self {
            file,
            saved,
            epoch: 0,
        }
    }
    fn persist(&mut self, next: Saved) -> io::Result<()> {
        let mut file = self.file.clone();
        file.set_extension(format!("{}.new", std::process::id()));
        let mut out = OpenOptions::new()
            .write(true)
            .mode(0o600)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&file)?;
        let result = (|| {
            out.write_all(&serde_json::to_vec(&next)?)?;
            out.sync_all()?;
            fs::rename(&file, &self.file)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&file);
        }
        result?;
        self.saved = next;
        Ok(())
    }
    fn view(&self) -> Value {
        json!({"mode":self.saved.mode,"grants":self.saved.grants.len()})
    }
    fn update(&mut self, op: Update) -> Result<(), StatusCode> {
        let mut next = self.saved.clone();
        match op {
            Update::Mode {
                mode: Mode::Full,
                confirmed: false,
            } => return Err(StatusCode::FORBIDDEN),
            Update::Mode { mode, .. } => next.mode = mode,
            Update::Clear => next.grants.clear(),
        }
        self.persist(next)
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        self.epoch = self.epoch.wrapping_add(1);
        Ok(())
    }
    pub(crate) fn bind(&self, scope: String) -> Access {
        Access {
            mode: self.saved.mode,
            scope,
            epoch: self.epoch,
        }
    }
    pub(crate) fn valid(&self, a: &Access) -> bool {
        a.epoch == self.epoch && a.mode == self.saved.mode
    }
    pub(crate) fn allows(&self, a: &Access, key: Option<&str>) -> bool {
        self.valid(a)
            && (a.mode == Mode::Full
                || (a.mode == Mode::Remember && key.is_some_and(|k| self.saved.grants.contains(k))))
    }
    pub(crate) fn remember(&mut self, a: &Access, key: Option<String>) -> Result<(), String> {
        if !self.valid(a) {
            return Err("授权设置已改变，请重新发起。".into());
        }
        if a.mode == Mode::Remember {
            if let Some(key) = key {
                let mut next = self.saved.clone();
                if next.grants.len() >= 1024 && !next.grants.contains(&key) {
                    return Err("常用授权已满，请先在设置中清除。".into());
                }
                if next.grants.insert(key) {
                    self.persist(next)
                        .map_err(|_| "无法保存本次授权。".to_string())?;
                }
            }
        }
        Ok(())
    }
}
fn read(file: &Path) -> Option<Saved> {
    let mut f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(file)
        .ok()?;
    let meta = f.metadata().ok()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.mode() & 0o077 != 0 || meta.len() > 96 * 1024 {
        return None;
    }
    let mut s = String::new();
    f.read_to_string(&mut s).ok()?;
    let v: Saved = serde_json::from_str(&s).ok()?;
    (v.grants.len() <= 1024
        && v.grants
            .iter()
            .all(|g| g.len() == 64 && g.bytes().all(|b| b.is_ascii_hexdigit())))
    .then_some(v)
}

#[derive(Clone)]
pub(crate) struct Access {
    pub(crate) mode: Mode,
    scope: String,
    epoch: u64,
}
impl Access {
    pub(crate) fn key(&self, proposal: &WriteProposal) -> Option<String> {
        if self.mode != Mode::Remember {
            return None;
        }
        let tag = match proposal {
            WriteProposal::Command { command, cwd, .. } => {
                let arg = command.strip_prefix("/usr/bin/").unwrap_or(command);
                let app = match arg {
                    "open -a Safari" | "open -a \"Safari\"" | "open -a 'Safari'" => "Safari",
                    "open -a \"Google Chrome\"" | "open -a 'Google Chrome'" => "Google Chrome",
                    "open -a Firefox" | "open -a \"Firefox\"" | "open -a 'Firefox'" => "Firefox",
                    "open -a Notes" | "open -a 'Notes'" | "open -a \"Notes\"" => "Notes",
                    _ => return None,
                };
                json!(["open", app, cwd])
            }
            WriteProposal::Files { changes } if changes.len() == 1 => {
                let c = &changes[0];
                if c.move_path.is_some() || !matches!(c.kind.as_str(), "add" | "update") {
                    return None;
                }
                let path = Path::new(&c.path);
                if !path.is_absolute()
                    || path.components().any(|p| {
                        !matches!(
                            p,
                            std::path::Component::RootDir | std::path::Component::Normal(_)
                        ) || p.as_os_str().as_encoded_bytes().starts_with(b".")
                    })
                    || !matches!(
                        path.extension().and_then(|v| v.to_str()),
                        Some("txt" | "md" | "csv" | "rtf")
                    )
                {
                    return None;
                }
                json!(["file", c.kind, c.path])
            }
            _ => return None,
        };
        Some(sha256_hex(json!([self.scope, tag]).to_string().as_bytes()))
    }
}
pub(crate) fn routes() -> Router<Arc<StudioAppState>> {
    Router::new().route(
        "/api/settings/host-access",
        get(show).post(change).layer(DefaultBodyLimit::max(1024)),
    )
}
fn checked<'a>(s: &'a StudioAppState, h: &HeaderMap) -> Result<&'a Mutex<Policy>, StatusCode> {
    if !s.verify_token(h, None) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(&s.host_policy)
}
async fn show(
    State(s): State<Arc<StudioAppState>>,
    h: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    Ok(Json(
        checked(&s, &h)?
            .lock()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
            .view(),
    ))
}
async fn change(
    State(s): State<Arc<StudioAppState>>,
    h: HeaderMap,
    Json(op): Json<Update>,
) -> Result<Json<Value>, StatusCode> {
    let mut p = checked(&s, &h)?
        .lock()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    p.update(op)?;
    Ok(Json(p.view()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use studio_gateway::live_adapters::FileChangeProposal;
    fn cmd(s: &str) -> WriteProposal {
        WriteProposal::Command {
            command: s.into(),
            cwd: "/project".into(),
            reason: None,
        }
    }
    fn doc(s: &str) -> WriteProposal {
        WriteProposal::Files {
            changes: vec![FileChangeProposal {
                path: s.into(),
                kind: "update".into(),
                diff: "x".into(),
                move_path: None,
                new_line_ends: false,
            }],
        }
    }
    #[test]
    fn mode_scope_and_revocation() {
        let root = std::env::temp_dir().join(format!(
            "aks-policy-{}-{}",
            std::process::id(),
            crate::studio_runtime::now_epoch_ms()
        ));
        fs::create_dir(&root).unwrap();
        let mut p = Policy::load(&root);
        let a = p.bind("w/slot/a".into());
        assert_eq!(a.mode, Mode::Ask);
        assert!(!p.allows(&a, None));
        assert_eq!(
            p.update(Update::Mode {
                mode: Mode::Full,
                confirmed: false
            }),
            Err(StatusCode::FORBIDDEN)
        );
        assert!(p.valid(&a));
        p.update(Update::Mode {
            mode: Mode::Remember,
            confirmed: false,
        })
        .unwrap();
        let r = p.bind("w/slot/a".into());
        assert!(!p.valid(&a));
        let open = cmd("open -a 'Google Chrome'");
        let x = r.key(&open).unwrap();
        assert!(!p.allows(&r, Some(&x)));
        p.remember(&r, Some(x.clone())).unwrap();
        assert!(p.allows(&r, Some(&x)));
        assert!(!p.allows(&r, None));
        assert!(!p.allows(&r, p.bind("w/slot/b".into()).key(&open).as_deref()));
        for s in [
            "open -a Safari; echo hello",
            "open -a Safari https://example.org",
            "open -a Safari\n",
            "echo test",
            "open -a 'Google Chrome' --args",
        ] {
            assert!(r.key(&cmd(s)).is_none());
        }
        assert_ne!(
            r.key(&doc("/user/Downloads/a.md")),
            r.key(&doc("/user/Downloads/b.md"))
        );
        assert!(r.key(&doc("/user/.config/a.md")).is_none());
        assert!(r.key(&doc("/user/a.command")).is_none());
        let disk = fs::read_to_string(&p.file).unwrap();
        assert!(!disk.contains("Chrome") && !disk.contains("slot"));
        let mut p = Policy::load(&root);
        let r = p.bind("w/slot/a".into());
        assert!(p.allows(&r, Some(&x)));
        p.update(Update::Clear).unwrap();
        assert!(!p.valid(&r));
        assert!(p.saved.grants.is_empty());
        p.update(Update::Mode {
            mode: Mode::Full,
            confirmed: true,
        })
        .unwrap();
        let f = p.bind("w".into());
        assert!(p.allows(&f, None));
        p.update(Update::Mode {
            mode: Mode::Ask,
            confirmed: false,
        })
        .unwrap();
        assert!(!p.allows(&f, None));
        fs::write(&p.file, b"bad").unwrap();
        assert_eq!(Policy::load(&root).saved.mode, Mode::Ask);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn user_decision_reuse_revoke_and_stop_before_dispatch() {
        use crate::{
            studio_runtime::{now_epoch_ms, StudioServerConfig},
            turn_access::TurnWriteSession,
        };
        use std::{
            sync::atomic::{AtomicBool, Ordering},
            time::{Duration, Instant},
        };
        use studio_gateway::live_adapters::{TurnAccess, WriteDesk};
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "aks-authorize-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        let ws = root.join("work");
        fs::create_dir_all(&ws).unwrap();
        let state = StudioAppState::try_new_with_dialog_check(
            StudioServerConfig {
                workspace_root: ws.clone(),
                data_dir: root.join("data"),
                web_dir: None,
                hyperdive_bin: None,
                bearer_token: "fixture-authorize-not-a-real-session".into(),
            },
            || false,
        )
        .unwrap();
        let (wid, tid) = state.active_scope();
        assert!(state
            .kernel_store
            .lock()
            .unwrap()
            .update_thread_permission_mode(&wid, &tid, "ask", now_epoch_ms())
            .unwrap()
            .is_some());
        let cancel = Arc::new(AtomicBool::new(false));
        let new_session = || {
            TurnWriteSession::begin(
                &state,
                (&wid, &tid),
                "test-role",
                "synthetic",
                ws.clone(),
                TurnAccess::AskFirst,
                Arc::clone(&cancel),
            )
            .with_host_access(Some(
                state.host_policy.lock().unwrap().bind("w/role/slot".into()),
            ))
        };
        let action = WriteProposal::Command {
            command: "open -a Safari".into(),
            cwd: ws.to_str().unwrap().into(),
            reason: Some("host_access".into()),
        };
        let decide = |allow: bool, remember: bool| {
            let ask = new_session().host_authorizer().unwrap();
            let p = action.clone();
            let task = std::thread::spawn(move || ask(&p));
            let started = Instant::now();
            loop {
                let mut store = state.kernel_store.lock().unwrap();
                let t = store
                    .list_approval_tickets(&wid, &tid)
                    .unwrap()
                    .into_iter()
                    .find(|t| t.status == "pending");
                if let Some(t) = t {
                    assert_eq!(
                        serde_json::from_str::<Value>(&t.payload_json).unwrap()
                            ["remember_host_scope"],
                        remember
                    );
                    assert!(store
                        .update_approval_ticket_status(
                            &t.approval_id,
                            "pending",
                            if allow { "approved_once" } else { "rejected" },
                            now_epoch_ms(),
                            Some("fixture")
                        )
                        .unwrap());
                    break;
                }
                drop(store);
                assert!(!task.is_finished() && started.elapsed() < Duration::from_secs(4));
                std::thread::sleep(Duration::from_millis(10));
            }
            task.join().unwrap()
        };
        assert!(decide(false, false).is_err());
        let once = decide(true, false).unwrap();
        assert!(once(&action).is_ok());
        assert!(once(&cmd("open -a Notes")).is_err());
        state
            .host_policy
            .lock()
            .unwrap()
            .update(Update::Mode {
                mode: Mode::Remember,
                confirmed: false,
            })
            .unwrap();
        assert!(once(&action).is_err());
        let approved = decide(true, true).unwrap();
        assert!(approved(&action).is_ok());
        let ask = new_session().host_authorizer().unwrap();
        let action2 = action.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let _ = tx.send(ask(&action2));
        });
        let permit = rx.recv_timeout(Duration::from_secs(3));
        if permit.is_err() {
            cancel.store(true, Ordering::SeqCst);
        }
        worker.join().unwrap();
        let permit = permit.unwrap().unwrap();
        assert!(permit(&action).is_ok());
        state
            .host_policy
            .lock()
            .unwrap()
            .update(Update::Clear)
            .unwrap();
        assert!(permit(&action).is_err());
        state
            .host_policy
            .lock()
            .unwrap()
            .update(Update::Mode {
                mode: Mode::Full,
                confirmed: true,
            })
            .unwrap();
        let full = new_session();
        assert!(full.host_full());
        let verify = full.host_authorizer().unwrap()(&action).unwrap();
        cancel.store(true, Ordering::SeqCst);
        assert!(verify(&action).is_err());
        drop(state);
        fs::remove_dir_all(root).unwrap();
    }
}
