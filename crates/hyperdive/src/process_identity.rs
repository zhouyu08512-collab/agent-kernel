use serde::{Deserialize, Serialize};
use studio_seams::TargetIdentity;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessIdentity {
    pub pid: i32,
    pub start_time_us: u64,
    pub window_id: u32,
    pub bundle_id: String,
    pub epoch: u64,
    pub human_seq: u64,
}

impl ProcessIdentity {
    pub fn is_valid_process(&self) -> bool {
        self.pid > 0 && self.start_time_us > 0
    }

    pub fn is_valid_window(&self) -> bool {
        self.is_valid_process() && self.window_id > 0
    }

    pub fn to_target_identity(&self) -> TargetIdentity {
        TargetIdentity {
            pid: self.pid.max(0) as u32,
            process_start_time_us: self.start_time_us,
            window_id: u64::from(self.window_id),
            bundle_id: self.bundle_id.clone(),
        }
    }
}

#[cfg(unix)]
#[allow(unsafe_code)]
pub fn is_pid_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    // SAFETY: kill(pid, 0) checks process existence without delivering any signal.
    let rc = unsafe { libc::kill(pid, 0) };
    if rc == 0 {
        return true;
    }
    matches!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM)
    )
}

#[cfg(not(unix))]
pub fn is_pid_alive(_pid: i32) -> bool {
    false
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn process_start_time_us(pid: i32) -> Option<u64> {
    if pid <= 0 {
        return None;
    }
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let expected_size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: proc_pidinfo writes into the properly sized proc_bsdinfo buffer for pid.
    let written = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast::<libc::c_void>(),
            expected_size,
        )
    };
    if written != expected_size {
        return None;
    }
    // SAFETY: written == expected_size guarantees proc_pidinfo initialized the full struct.
    let info = unsafe { info.assume_init() };
    let start_us = info
        .pbi_start_tvsec
        .checked_mul(1_000_000)?
        .checked_add(info.pbi_start_tvusec)?;
    if start_us == 0 {
        None
    } else {
        Some(start_us)
    }
}

#[cfg(not(target_os = "macos"))]
pub fn process_start_time_us(_pid: i32) -> Option<u64> {
    None
}

pub fn verify_same_process(
    expected: &ProcessIdentity,
    current: &ProcessIdentity,
) -> Result<(), String> {
    if !expected.is_valid_process() {
        return Err("owner_invalid:expected_process".to_string());
    }
    if !current.is_valid_process() {
        return Err("owner_invalid:current_process".to_string());
    }
    if expected.pid != current.pid {
        return Err(format!(
            "owner_pid_changed:expected={} got={}",
            expected.pid, current.pid
        ));
    }
    if expected.start_time_us != current.start_time_us {
        return Err(format!(
            "owner_pid_reused:pid={} start_us {}->{}",
            expected.pid, expected.start_time_us, current.start_time_us
        ));
    }
    if !expected.bundle_id.is_empty()
        && !current.bundle_id.is_empty()
        && expected.bundle_id != current.bundle_id
    {
        return Err(format!(
            "owner_bundle_changed:expected={} got={}",
            expected.bundle_id, current.bundle_id
        ));
    }
    Ok(())
}

pub fn verify_same_window(
    expected: &ProcessIdentity,
    current: &ProcessIdentity,
) -> Result<(), String> {
    verify_same_process(expected, current)?;
    if !expected.is_valid_window() {
        return Err("owner_invalid:expected_window".to_string());
    }
    if !current.is_valid_window() {
        return Err("owner_invalid:current_window".to_string());
    }
    if expected.window_id != current.window_id {
        return Err(format!(
            "owner_window_changed:expected={} got={}",
            expected.window_id, current.window_id
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerFence {
    pub expected: ProcessIdentity,
}

impl OwnerFence {
    pub fn new(expected: ProcessIdentity) -> Result<Self, String> {
        if !expected.is_valid_window() {
            return Err("owner_fence_invalid".to_string());
        }
        Ok(Self { expected })
    }

    pub fn verify(
        &self,
        current: &ProcessIdentity,
        current_epoch: u64,
        current_human_seq: u64,
    ) -> Result<(), String> {
        if current_epoch != self.expected.epoch {
            return Err(format!(
                "owner_epoch_changed:expected={} got={}",
                self.expected.epoch, current_epoch
            ));
        }
        if current_human_seq != self.expected.human_seq {
            return Err(format!(
                "human_takeover_detected:human_seq {}->{}",
                self.expected.human_seq, current_human_seq
            ));
        }
        verify_same_window(&self.expected, current)
    }
}
