use std::collections::{BTreeSet, HashMap};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcInfo {
    pub pid: u32,
    pub ppid: u32,
    pub pgid: u32,
    pub zombie: bool,
    pub start: String,
    pub comm: String,
}

impl ProcInfo {
    pub fn identity(&self) -> (u32, String) {
        (self.pid, self.start.clone())
    }
}

// RATIONALE: `lstart` is five fixed tokens, so pid/ppid/pgid/stat/lstart are positional and the command path (which may contain spaces) is the remainder.
pub fn parse_ps(out: &str) -> Vec<ProcInfo> {
    out.lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let pid = it.next()?.parse().ok()?;
            let ppid = it.next()?.parse().ok()?;
            let pgid = it.next()?.parse().ok()?;
            let stat = it.next()?;
            let start: Vec<&str> = (0..5).filter_map(|_| it.next()).collect();
            if start.len() != 5 {
                return None;
            }
            let comm = it.collect::<Vec<_>>().join(" ");
            Some(ProcInfo {
                pid,
                ppid,
                pgid,
                zombie: stat.starts_with('Z'),
                start: start.join(" "),
                comm,
            })
        })
        .collect()
}

pub fn snapshot() -> Vec<ProcInfo> {
    Command::new("/bin/ps")
        .args(["-A", "-o", "pid=,ppid=,pgid=,stat=,lstart=,comm="])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map(|o| parse_ps(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or_default()
}

pub fn descendants(snap: &[ProcInfo], root: u32) -> Vec<ProcInfo> {
    let mut kids: HashMap<u32, Vec<&ProcInfo>> = HashMap::new();
    for p in snap {
        kids.entry(p.ppid).or_default().push(p);
    }
    let mut out = Vec::new();
    let mut stack = vec![root];
    let mut seen = BTreeSet::new();
    while let Some(pid) = stack.pop() {
        for k in kids.get(&pid).into_iter().flatten() {
            if k.pid != root && seen.insert(k.pid) {
                out.push((*k).clone());
                stack.push(k.pid);
            }
        }
    }
    out
}

// OS-INVARIANT: helpers launched through LaunchServices (HyperDive.app) are re-parented to launchd, so inside a .app bundle the shell also claims live processes whose executable sits inside its own bundle.
pub fn bundle_members(snap: &[ProcInfo], bundle_contents: &str, me: u32) -> Vec<ProcInfo> {
    if !bundle_contents.ends_with(".app/Contents/") {
        return Vec::new();
    }
    snap.iter()
        .filter(|p| p.pid != me && !p.zombie && p.comm.starts_with(bundle_contents))
        .cloned()
        .collect()
}

fn signal(pid: u32, sig: &str) {
    let _ = Command::new("/bin/kill")
        .args([sig, &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn alive(snap: &[ProcInfo], ids: &BTreeSet<(u32, String)>) -> Vec<ProcInfo> {
    snap.iter()
        .filter(|p| !p.zombie && ids.contains(&p.identity()))
        .cloned()
        .collect()
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReapReport {
    pub targeted: usize,
    pub terminated: usize,
    pub killed: usize,
    pub survivors: Vec<u32>,
}

// Security invariant: every signal goes to a (pid, start time) pair seen as ours in a fresh snapshot, so a pid that was recycled by an unrelated process is never signalled.
pub fn reap_tree(
    root_pid: u32,
    root_reaped: bool,
    extra: Vec<ProcInfo>,
    budget: Duration,
) -> ReapReport {
    let deadline = Instant::now() + budget;
    let grace = budget.mul_f32(0.6);
    let snap = snapshot();
    // Security invariant: pid 0/1 are never treated as a root, so an empty shutdown can never walk launchd's tree.
    let mut targets: Vec<ProcInfo> = if root_pid > 1 {
        descendants(&snap, root_pid)
    } else {
        Vec::new()
    };
    if !root_reaped && root_pid > 1 {
        if let Some(r) = snap.iter().find(|p| p.pid == root_pid) {
            targets.push(r.clone());
        }
    }
    for e in extra {
        if !targets.iter().any(|t| t.pid == e.pid) {
            targets.push(e);
        }
    }
    let mut ids: BTreeSet<(u32, String)> = targets.iter().map(ProcInfo::identity).collect();
    let mut report = ReapReport {
        targeted: ids.len(),
        ..Default::default()
    };
    for t in targets.iter().filter(|t| !t.zombie) {
        signal(t.pid, "-TERM");
    }
    let term_until = Instant::now() + grace;
    loop {
        let snap = snapshot();
        for p in &alive(&snap, &ids) {
            for d in descendants(&snap, p.pid) {
                if ids.insert(d.identity()) {
                    report.targeted += 1;
                    signal(d.pid, "-TERM");
                }
            }
        }
        let left = alive(&snap, &ids);
        if left.is_empty() {
            report.terminated = report.targeted;
            return report;
        }
        if Instant::now() >= term_until {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let snap = snapshot();
    let left = alive(&snap, &ids);
    report.terminated = report.targeted - left.len();
    for p in &left {
        signal(p.pid, "-KILL");
        report.killed += 1;
    }
    while Instant::now() < deadline {
        let left = alive(&snapshot(), &ids);
        if left.is_empty() {
            return report;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    report.survivors = alive(&snapshot(), &ids).iter().map(|p| p.pid).collect();
    report
}
