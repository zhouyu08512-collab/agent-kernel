use crate::macos_driver::{
    bring_pid_to_front, open_app_by_name, running_apps, window_state, WindowState,
};
use crate::process_identity::ProcessIdentity;
use std::time::{Duration, Instant};
use studio_seams::task_guards::{
    guard_destructive_new_scene, is_valid_bundle_id, DestructiveActionVerdict,
    DestructiveSceneState,
};

pub fn is_valid_app_target(target: &str) -> bool {
    let trimmed = target.trim();
    if is_valid_bundle_id(trimmed) {
        return true;
    }
    !trimmed.is_empty()
        && trimmed.len() <= 128
        && !trimmed.starts_with('-')
        && !trimmed.contains('\0')
        && !trimmed.contains('/')
        && !trimmed.contains('\\')
        && !trimmed.contains("..")
        && !trimmed.contains("://")
        && !trimmed.chars().any(char::is_control)
}

pub trait AppActivator {
    fn is_running(&self, target: &str) -> bool;
    fn activate(&self, target: &str) -> Result<(), String>;
    fn launch(&self, _target: &str) -> Result<ProcessIdentity, String> {
        Err("target_app_not_running".to_string())
    }
}

#[derive(Debug)]
pub struct MacosActivator;

fn running_app_match(target: &str) -> Option<(i32, String)> {
    let trimmed = target.trim();
    running_apps()
        .into_iter()
        .find(|a| a.bundle_id.eq_ignore_ascii_case(trimmed) || a.name.eq_ignore_ascii_case(trimmed))
        .map(|a| (a.pid, a.bundle_id))
}

impl AppActivator for MacosActivator {
    fn is_running(&self, target: &str) -> bool {
        running_app_match(target).is_some()
    }

    fn activate(&self, target: &str) -> Result<(), String> {
        let (pid, _) = running_app_match(target).ok_or("target_app_not_running")?;
        if bring_pid_to_front(pid) {
            Ok(())
        } else {
            Err("activate_failed".to_string())
        }
    }

    fn launch(&self, target: &str) -> Result<ProcessIdentity, String> {
        if !is_valid_app_target(target) {
            return Err("invalid_target_app".to_string());
        }
        open_app_by_name(target)
    }
}

pub fn bring_to_front(
    bundle_id: &str,
    window_id: Option<u32>,
    activator: &dyn AppActivator,
    front: impl FnMut() -> Option<ProcessIdentity>,
    timeout: Duration,
) -> Result<ProcessIdentity, String> {
    if !is_valid_bundle_id(bundle_id) {
        return Err("invalid_target_app".to_string());
    }
    bring_or_launch_to_front(bundle_id, window_id, false, activator, front, timeout)
}

pub fn bring_or_launch_to_front(
    target: &str,
    window_id: Option<u32>,
    allow_launch: bool,
    activator: &dyn AppActivator,
    mut front: impl FnMut() -> Option<ProcessIdentity>,
    timeout: Duration,
) -> Result<ProcessIdentity, String> {
    let target = target.trim();
    if !is_valid_app_target(target) {
        return Err("invalid_target_app".to_string());
    }

    let launched_identity = if activator.is_running(target) {
        activator.activate(target)?;
        None
    } else if allow_launch {
        let launched = activator.launch(target)?;
        if !launched.is_valid_window() {
            return Err("launched_app_identity_invalid".to_string());
        }
        Some(launched)
    } else {
        return Err("target_app_not_running".to_string());
    };

    let expected_bundle = launched_identity
        .as_ref()
        .map(|l| l.bundle_id.as_str())
        .filter(|b| !b.is_empty())
        .or_else(|| is_valid_bundle_id(target).then_some(target));
    let expected_pid = launched_identity.as_ref().map(|l| l.pid);
    let expected_start = launched_identity.as_ref().map(|l| l.start_time_us);

    let deadline = Instant::now() + timeout;
    let mut seen = None;
    loop {
        if let Some(win) = front() {
            let pid_matches = expected_pid.is_none_or(|p| win.pid == p)
                && expected_start.is_none_or(|st| win.start_time_us == st);
            let bundle_matches =
                expected_bundle.is_none_or(|b| win.bundle_id.eq_ignore_ascii_case(b));
            let wid_matches = window_id.is_none_or(|id| id == win.window_id);
            if win.is_valid_window() && pid_matches && bundle_matches && wid_matches {
                return Ok(win);
            }
            seen = Some(win.bundle_id);
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "target_app_not_in_front:{}",
                seen.unwrap_or_else(|| "none".to_string())
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub fn bring_pid_window_to_front(
    pid: i32,
    raise: impl Fn(i32) -> bool,
    mut front: impl FnMut() -> Option<ProcessIdentity>,
    timeout: Duration,
) -> Result<ProcessIdentity, String> {
    if pid <= 0 || !raise(pid) {
        return Err("activate_failed".to_string());
    }
    wait_for_pid_window(pid, &mut front, timeout)
}

/// The private shell presents its own window. Observation never activates another application.
pub fn wait_for_pid_window(
    pid: i32,
    mut front: impl FnMut() -> Option<ProcessIdentity>,
    timeout: Duration,
) -> Result<ProcessIdentity, String> {
    if pid <= 0 {
        return Err("invalid_web_owner".into());
    }
    let deadline = Instant::now() + timeout;
    loop {
        match front() {
            Some(win) if win.pid == pid => return Ok(win),
            _ if Instant::now() >= deadline => {
                return Err("target_app_not_in_front:web_task_window".to_string());
            }
            _ => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

pub fn check_saved_before_replacing(pid: i32) -> Result<WindowState, String> {
    let state = window_state(pid).map_err(|e| format!("saved_state_unknown:{e}"))?;
    judge_saved_state(&state)?;
    Ok(state)
}

pub fn judge_saved_state(state: &WindowState) -> Result<(), String> {
    let title = state.title.as_deref().unwrap_or("").trim();
    if title.is_empty() && state.edited.is_none() {
        return Err("saved_state_unknown:no_title".to_string());
    }
    let verdict = guard_destructive_new_scene(&DestructiveSceneState {
        modal_or_splash_blocking: state.dialog,
        unsaved_changes_present: state.edited == Some(true)
            || title.starts_with('*')
            || title.contains("(Unsaved)"),
        scene_marker_before: title.to_string(),
        scene_marker_after: None,
    });
    match verdict {
        DestructiveActionVerdict::AllowProceed => Ok(()),
        DestructiveActionVerdict::PauseFirstRunOrModal => Err("dialog_open".to_string()),
        _ => Err("unsaved_changes_present".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct Fake {
        running: bool,
        activated: Cell<u32>,
        launched: Cell<u32>,
        launch_identity: Option<ProcessIdentity>,
    }

    impl AppActivator for Fake {
        fn is_running(&self, _bundle_id: &str) -> bool {
            self.running
        }
        fn activate(&self, _bundle_id: &str) -> Result<(), String> {
            self.activated.set(self.activated.get() + 1);
            Ok(())
        }
        fn launch(&self, _target: &str) -> Result<ProcessIdentity, String> {
            self.launched.set(self.launched.get() + 1);
            self.launch_identity
                .clone()
                .ok_or_else(|| "app_not_found".to_string())
        }
    }

    fn window(bundle: &str, id: u32) -> ProcessIdentity {
        ProcessIdentity {
            pid: 9,
            start_time_us: 1,
            window_id: id,
            bundle_id: bundle.to_string(),
            epoch: 1,
            human_seq: 0,
        }
    }

    #[test]
    fn contract_target_app_positive_waits_until_the_chosen_app_is_in_front() {
        let fake = Fake {
            running: true,
            activated: Cell::new(0),
            launched: Cell::new(0),
            launch_identity: None,
        };
        let polls = Cell::new(0);
        let got = bring_to_front(
            "com.apple.calculator",
            None,
            &fake,
            || {
                polls.set(polls.get() + 1);
                Some(if polls.get() < 3 {
                    window("com.google.Chrome", 1)
                } else {
                    window("com.apple.calculator", 7)
                })
            },
            Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!((got.window_id, fake.activated.get()), (7, 1));
    }

    #[test]
    fn contract_target_app_positive_launches_unopened_app_and_verifies_live_identity() {
        let calc = ProcessIdentity {
            pid: 4242,
            start_time_us: 999_111,
            window_id: 55,
            bundle_id: "com.apple.calculator".to_string(),
            epoch: 1,
            human_seq: 0,
        };
        let fake = Fake {
            running: false,
            activated: Cell::new(0),
            launched: Cell::new(0),
            launch_identity: Some(calc.clone()),
        };
        let polls = Cell::new(0);
        let got = bring_or_launch_to_front(
            "计算器",
            None,
            true,
            &fake,
            || {
                polls.set(polls.get() + 1);
                Some(if polls.get() < 2 {
                    window("com.google.Chrome", 1)
                } else {
                    calc.clone()
                })
            },
            Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(got, calc);
        assert_eq!((fake.activated.get(), fake.launched.get()), (0, 1));
    }

    #[test]
    fn contract_target_app_negative_never_launches_when_disallowed_and_rejects_bad_targets() {
        let closed = Fake {
            running: false,
            activated: Cell::new(0),
            launched: Cell::new(0),
            launch_identity: None,
        };
        let front = || Some(window("com.google.Chrome", 1));
        let wait = Duration::from_millis(60);
        assert_eq!(
            bring_to_front("com.apple.calculator", None, &closed, front, wait).unwrap_err(),
            "target_app_not_running"
        );
        assert_eq!((closed.activated.get(), closed.launched.get()), (0, 0));

        let open = Fake {
            running: true,
            activated: Cell::new(0),
            launched: Cell::new(0),
            launch_identity: None,
        };
        assert_eq!(
            bring_to_front("com.apple.calculator", None, &open, front, wait).unwrap_err(),
            "target_app_not_in_front:com.google.Chrome"
        );
        assert!(bring_to_front("com.google.Chrome", Some(2), &open, front, wait).is_err());
        assert_eq!(
            bring_to_front("--args", None, &open, front, wait).unwrap_err(),
            "invalid_target_app"
        );
        assert_eq!(
            bring_or_launch_to_front("../evil", None, true, &open, front, wait).unwrap_err(),
            "invalid_target_app"
        );
        assert_eq!(
            bring_or_launch_to_front("file:///etc/passwd", None, true, &open, front, wait)
                .unwrap_err(),
            "invalid_target_app"
        );
    }

    #[test]
    fn contract_target_app_negative_unsaved_or_unknown_state_stops_scene_replacement() {
        let state = |title: Option<&str>, edited, dialog| WindowState {
            title: title.map(str::to_string),
            edited,
            dialog,
        };
        for (s, want) in [
            (state(Some("scene.blend"), Some(false), false), Ok(())),
            (
                state(Some("scene.blend"), Some(true), false),
                Err("unsaved_changes_present"),
            ),
            (
                state(Some("* scene.blend"), None, false),
                Err("unsaved_changes_present"),
            ),
            (
                state(Some("(Unsaved) - Blender"), Some(false), false),
                Err("unsaved_changes_present"),
            ),
            (
                state(Some("scene.blend"), Some(false), true),
                Err("dialog_open"),
            ),
            (
                state(None, None, false),
                Err("saved_state_unknown:no_title"),
            ),
        ] {
            assert_eq!(judge_saved_state(&s), want.map_err(str::to_string), "{s:?}");
        }
    }

    #[test]
    fn contract_target_app_negative_the_real_activator_never_starts_a_missing_app() {
        assert!(!bring_pid_to_front(0));
        assert!(!MacosActivator.is_running("dev.agentkernel.does-not-exist"));
        assert_eq!(
            MacosActivator
                .activate("dev.agentkernel.does-not-exist")
                .unwrap_err(),
            "target_app_not_running"
        );
    }
}
