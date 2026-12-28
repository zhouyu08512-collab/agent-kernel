use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError};

use axum::extract::ws::{Message, WebSocket};
use serde_json::{json, Value};
use studio_glacier::kernel_store::{KernelStore, OutboxLane, PersistedStudioEvent};
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;

use crate::studio_runtime::{now_epoch_ms, StudioAppState, StudioPushEvent};

const HISTORY_LIMIT: usize = 500;
const PAGE: usize = 500;

// CONCURRENCY: the number and the history entry are one step, so history never shows a number whose predecessor is still missing.
fn stamp(
    state: &StudioAppState,
    lane: OutboxLane,
    event_type: &str,
    payload: Value,
) -> StudioPushEvent {
    let mut history = state
        .push_history
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let event = StudioPushEvent {
        seq: state.seq_counter.fetch_add(1, Ordering::SeqCst),
        lane: lane.as_str().to_string(),
        event_type: event_type.to_string(),
        payload,
        ts_ms: now_epoch_ms(),
    };
    history.push(event.clone());
    if history.len() > HISTORY_LIMIT {
        let extra = history.len() - HISTORY_LIMIT;
        history.drain(0..extra);
    }
    event
}

fn record(store: &Mutex<KernelStore>, lane: OutboxLane, event: &StudioPushEvent) {
    if let Ok(mut store) = store.lock() {
        let _ = store.append_studio_event(&PersistedStudioEvent {
            seq: event.seq,
            lane,
            event_type: event.event_type.clone(),
            payload_json: event.payload.to_string(),
            ts_ms: event.ts_ms,
        });
    }
}

// CONCURRENCY: ordinary events are numbered, stored and sent one at a time, so subscribers of event_tx see them in number order. A control event never waits for that: it goes out on control_tx at once and takes its place in the ordered stream from a thread, because a busy database must not delay a stop.
pub(crate) fn emit(
    state: &StudioAppState,
    lane: OutboxLane,
    event_type: &str,
    payload: Value,
) -> StudioPushEvent {
    if lane != OutboxLane::Control {
        let _turn = state
            .emit_order
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let event = stamp(state, lane, event_type, payload);
        record(&state.kernel_store, lane, &event);
        let _ = state.event_tx.send(event.clone());
        return event;
    }
    let event = stamp(state, lane, event_type, payload);
    let _ = state.control_tx.send(event.clone());
    let order = Arc::clone(&state.emit_order);
    let store = Arc::clone(&state.kernel_store);
    let ordered_tx = state.event_tx.clone();
    let ordered = event.clone();
    let _ = std::thread::Builder::new()
        .name("control-event-persist".to_string())
        .spawn(move || {
            let _turn = order.lock().unwrap_or_else(PoisonError::into_inner);
            record(&store, lane, &ordered);
            let _ = ordered_tx.send(ordered);
        });
    event
}

// CONCURRENCY: these travel on the fast lane because they are in neither the store nor the history. In the ordered stream a window that has already caught up past their number would drop them for good.
pub(crate) fn push_unrecorded(state: &StudioAppState, event_type: &str, payload: Value) {
    let _ = state.control_tx.send(StudioPushEvent {
        seq: state.seq_counter.fetch_add(1, Ordering::SeqCst),
        lane: OutboxLane::Audit.as_str().to_string(),
        event_type: event_type.to_string(),
        payload,
        ts_ms: now_epoch_ms(),
    });
}

struct Page {
    events: VecDeque<StudioPushEvent>,
    more: bool,
}

fn page_after(state: &StudioAppState, seq: u64) -> Page {
    let stored = state
        .kernel_store
        .lock()
        .ok()
        .and_then(|s| s.studio_events_since(seq, PAGE as u32).ok())
        .unwrap_or_default();
    let more = stored.len() == PAGE;
    let last = stored.last().filter(|_| more).map_or(u64::MAX, |e| e.seq);
    let mut merged: BTreeMap<u64, StudioPushEvent> = stored
        .into_iter()
        .map(|e| {
            let event = StudioPushEvent {
                seq: e.seq,
                lane: e.lane.as_str().to_string(),
                event_type: e.event_type,
                payload: serde_json::from_str(&e.payload_json).unwrap_or(Value::Null),
                ts_ms: e.ts_ms,
            };
            (e.seq, event)
        })
        .collect();
    let history = state
        .push_history
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    for event in history.iter().filter(|e| e.seq > seq && e.seq <= last) {
        merged.entry(event.seq).or_insert_with(|| event.clone());
    }
    Page {
        events: merged.into_values().collect(),
        more,
    }
}

fn load(state: &Arc<StudioAppState>, seq: u64) -> JoinHandle<Page> {
    let state = Arc::clone(state);
    tokio::task::spawn_blocking(move || page_after(&state, seq))
}

async fn loaded(page: &mut Option<JoinHandle<Page>>) -> Page {
    let done = match page {
        Some(handle) => handle.await.ok(),
        None => None,
    };
    *page = None;
    done.unwrap_or(Page {
        events: VecDeque::new(),
        more: false,
    })
}

fn command(state: &Arc<StudioAppState>, raw: &str) {
    let Ok(message) = serde_json::from_str::<Value>(raw) else {
        return;
    };
    if message["lane"] != "control" {
        return;
    }
    if message["command"].as_str() == Some("stop") {
        let reason = message["reason"].as_str().unwrap_or("ws_control_lane");
        state.trigger_control_stop(reason);
    }
}

// CONCURRENCY: a window gets every event once, in number order. A control event is also sent ahead, marked "preempt", the moment it happens; it does not move the window's position, so whatever it overtook still arrives. A window that falls behind is caught up from the store, and the store is read off this task so that a stop still gets through meanwhile.
pub(crate) async fn serve(mut socket: WebSocket, state: Arc<StudioAppState>, last_seq: u64) {
    let mut control_rx = state.control_tx.subscribe();
    let mut live_rx = state.event_tx.subscribe();
    let mut pty_rx = state.pty_tx.subscribe();
    let mut sent = last_seq;
    let mut page = Some(load(&state, sent));
    let mut more = false;
    let mut waiting: VecDeque<StudioPushEvent> = VecDeque::new();

    loop {
        if more && waiting.is_empty() && page.is_none() {
            more = false;
            page = Some(load(&state, sent));
        }
        let caught_up = page.is_none() && waiting.is_empty();
        let frame = tokio::select! {
            biased;
            urgent = control_rx.recv() => match urgent {
                Ok(event) if event.lane == OutboxLane::Control.as_str() && event.seq <= sent => continue,
                Ok(event) => {
                    let mut frame = json!(event);
                    frame["preempt"] = json!(true);
                    frame
                }
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => return,
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Text(raw))) => {
                    command(&state, &raw);
                    continue;
                }
                Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                Some(Ok(_)) => continue,
            },
            next = loaded(&mut page), if page.is_some() => {
                waiting = next.events;
                more = next.more;
                continue;
            },
            () = std::future::ready(()), if !waiting.is_empty() => match waiting.pop_front() {
                Some(event) if event.seq > sent => {
                    sent = event.seq;
                    json!(event)
                }
                _ => continue,
            },
            live = live_rx.recv(), if caught_up => match live {
                Ok(event) if event.seq > sent => {
                    sent = event.seq;
                    json!(event)
                }
                Ok(_) => continue,
                Err(RecvError::Lagged(_)) => {
                    page = Some(load(&state, sent));
                    continue;
                }
                Err(RecvError::Closed) => return,
            },
            // Security invariant: terminal output is streamed but never written to the event store; it is polled last so a flood cannot delay state events.
            pty = pty_rx.recv() => match pty {
                Ok(event) => json!({"channel": "pty", "event": event}),
                Err(RecvError::Lagged(_)) => json!({"channel": "pty", "event": {"kind": "lagged"}}),
                Err(RecvError::Closed) => return,
            },
        };
        if socket
            .send(Message::Text(frame.to_string().into()))
            .await
            .is_err()
        {
            return;
        }
    }
}
