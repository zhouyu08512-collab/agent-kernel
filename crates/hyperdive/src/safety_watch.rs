use crate::input_controller::{InputBackend, InputController, PhysicalEvent, SafetySignal};
use crate::macos_driver::{
    drain_physical_events, event_tap_is_active, start_event_tap, stop_event_tap,
};
use std::os::unix::process::parent_id;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

const POLL: Duration = Duration::from_millis(4);

pub trait PhysicalEventSource: Send + 'static {
    fn start(&self) -> Result<(), String>;
    fn stop(&self);
    fn lost(&self) -> Option<&'static str>;
    fn drain(&self) -> Vec<(PhysicalEvent, u64)>;
}

#[derive(Debug, Default)]
pub struct MacosEventSource {
    parent: Option<u32>,
}

impl MacosEventSource {
    pub fn bound_to_parent() -> Self {
        Self {
            parent: Some(parent_id()),
        }
    }
}

impl PhysicalEventSource for MacosEventSource {
    fn start(&self) -> Result<(), String> {
        start_event_tap()
    }
    fn stop(&self) {
        stop_event_tap();
    }
    fn lost(&self) -> Option<&'static str> {
        if self.parent.is_some_and(|p| p != parent_id()) {
            return Some("parent_process_exited");
        }
        (!event_tap_is_active()).then_some("input_watch_lost")
    }
    fn drain(&self) -> Vec<(PhysicalEvent, u64)> {
        drain_physical_events()
    }
}

#[derive(Debug)]
pub struct SafetyWatch {
    done: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl SafetyWatch {
    // Security invariant: real input is never driven unless the user's own mouse and Escape key are being watched; losing the watch stops the action.
    pub fn start<B, S>(
        input: Arc<InputController<B>>,
        source: S,
        on_stop: impl FnOnce(&str) + Send + 'static,
    ) -> Result<Self, String>
    where
        B: InputBackend + 'static,
        S: PhysicalEventSource,
    {
        source.start()?;
        let _ = source.drain();
        let done = Arc::new(AtomicBool::new(false));
        let finished = Arc::clone(&done);
        let worker = std::thread::spawn(move || {
            let mut on_stop = Some(on_stop);
            while !finished.load(Ordering::SeqCst) {
                let mut stopped = None;
                if let Some(reason) = source.lost() {
                    let _ = input.emergency_stop(reason);
                    stopped = Some(reason.to_string());
                }
                for (event, at_ms) in source.drain() {
                    if let SafetySignal::EmergencyStopped { reason } =
                        input.observe_physical_event(event, at_ms)
                    {
                        stopped = Some(reason);
                        break;
                    }
                }
                if let Some(reason) = stopped {
                    if let Some(notify) = on_stop.take() {
                        notify(&reason);
                    }
                    break;
                }
                std::thread::sleep(POLL);
            }
            source.stop();
        });
        Ok(Self {
            done,
            worker: Some(worker),
        })
    }
}

impl Drop for SafetyWatch {
    fn drop(&mut self) {
        self.done.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
