use crate::attachments_runtime::{self, AttachmentMeta};
use crate::bot_binding;
use crate::loop_control;
use crate::schedule_runtime;
use crate::studio_runtime::{
    answer_message, default_assist, loop_scope, now_epoch_ms, ChatAsk, StudioAppState,
};
use axum::response::Response;
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use studio_glacier::kernel_store::StoredQueueItem;
use studio_seams::model_seam::ReasoningEffort;

// RATIONALE: carried on the response inside this process only, it says that every role asked has answered and nothing was stopped or refused.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Answered;

#[derive(Debug, Clone, Default)]
struct QueuedBudgetContext {
    root_task_id: Option<String>,
    estimated_cost_units: Option<u64>,
    unattended: bool,
}

#[derive(Debug, Default)]
pub(crate) struct ChatRounds {
    running: AtomicUsize,
    sending: tokio::sync::Mutex<()>,
    // Scopes whose queue drain deferred because another thread held the chat runner; woken once idle.
    pending_scopes: Mutex<Vec<(String, String)>>,
    // In-process budget context recorded on enqueue (`attachments_for`) when not yet embedded in `assist_json`.
    budget_by_claim: Mutex<BTreeMap<String, QueuedBudgetContext>>,
    budget_by_scope_prompt:
        Mutex<BTreeMap<(String, String, String), VecDeque<QueuedBudgetContext>>>,
}

struct Running<'a>(&'a AtomicUsize);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl ChatRounds {
    fn enter(&self) -> Running<'_> {
        self.running.fetch_add(1, Ordering::SeqCst);
        Running(&self.running)
    }

    fn enter_if_idle(&self) -> Option<Running<'_>> {
        self.running
            .compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| Running(&self.running))
    }

    pub(crate) fn idle(&self) -> bool {
        self.running.load(Ordering::SeqCst) == 0
    }

    fn defer_scope(&self, ws_id: String, thr_id: String) {
        let mut scopes = self
            .pending_scopes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !scopes.iter().any(|(w, t)| w == &ws_id && t == &thr_id) {
            scopes.push((ws_id, thr_id));
        }
    }

    fn take_deferred_scopes(&self) -> Vec<(String, String)> {
        let mut scopes = self
            .pending_scopes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *scopes)
    }

    fn remember_budget(&self, ws_id: &str, thr_id: &str, ask: &ChatAsk) {
        let root_task_id = ask
            .root_task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if root_task_id.is_none() && ask.estimated_cost_units.is_none() && !ask.unattended {
            return;
        }
        let ctx = QueuedBudgetContext {
            root_task_id,
            estimated_cost_units: ask.estimated_cost_units,
            unattended: ask.unattended,
        };
        if let Some(claim) = ask
            .claim_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.budget_by_claim
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(claim.to_string(), ctx.clone());
        }
        self.budget_by_scope_prompt
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry((ws_id.to_string(), thr_id.to_string(), ask.text.clone()))
            .or_default()
            .push_back(ctx);
    }

    fn resolve_budget(
        &self,
        ws_id: &str,
        thr_id: &str,
        claim_token: &str,
        prompt: &str,
        consume: bool,
    ) -> Option<QueuedBudgetContext> {
        let by_claim = {
            let mut map = self
                .budget_by_claim
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if consume {
                map.remove(claim_token)
            } else {
                map.get(claim_token).cloned()
            }
        };
        if let Some(ctx) = by_claim {
            if consume {
                let mut sp = self
                    .budget_by_scope_prompt
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let key = (ws_id.to_string(), thr_id.to_string(), prompt.to_string());
                if let Some(q) = sp.get_mut(&key) {
                    q.pop_front();
                    if q.is_empty() {
                        sp.remove(&key);
                    }
                }
            }
            return Some(ctx);
        }
        let mut sp = self
            .budget_by_scope_prompt
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let key = (ws_id.to_string(), thr_id.to_string(), prompt.to_string());
        if consume {
            let ctx = sp.get_mut(&key).and_then(VecDeque::pop_front);
            if sp.get(&key).is_some_and(VecDeque::is_empty) {
                sp.remove(&key);
            }
            ctx
        } else {
            sp.get(&key).and_then(VecDeque::front).cloned()
        }
    }
}

/// Encodes `assist` JSON together with optional queued `root_task_id` and `estimated_cost_units`
/// so budget attribution survives server restarts when persisted in `StoredQueueItem.assist_json`.
#[allow(dead_code)]
pub(crate) fn encode_assist_with_budget(
    assist: &Value,
    root_task_id: Option<&str>,
    estimated_cost_units: Option<u64>,
    unattended: bool,
) -> String {
    let mut obj = match assist {
        Value::Object(map) => map.clone(),
        _ => serde_json::Map::new(),
    };
    if let Some(root) = root_task_id.map(str::trim).filter(|s| !s.is_empty()) {
        obj.insert("_root_task_id".to_string(), Value::String(root.to_string()));
    }
    if let Some(units) = estimated_cost_units {
        obj.insert("_estimated_cost_units".to_string(), Value::from(units));
    }
    if unattended {
        obj.insert("_unattended".to_string(), Value::Bool(true));
    }
    Value::Object(obj).to_string()
}

fn answered(resp: &Response) -> bool {
    resp.extensions().get::<Answered>().is_some()
}

fn thread_exists(state: &StudioAppState, ws_id: &str, thr_id: &str) -> bool {
    state
        .kernel_store
        .lock()
        .ok()
        .and_then(|s| s.get_thread(ws_id, thr_id).ok().flatten())
        .is_some()
}

// RATIONALE: the queue moves on only after a good answer. After a stop, a failure or an emergency stop the waiting messages stay where the user can see them.
pub(crate) async fn round(
    state: &Arc<StudioAppState>,
    ws_id: &str,
    thr_id: &str,
    work: impl Future<Output = Response>,
) -> Response {
    let running = state.chat_rounds.enter();
    let resp = work.await;
    drop(running);
    // CONCURRENCY: looked up here and not in the task, so a message queued after this reply is left to whoever queued it, who is told that the thread is idle.
    if answered(&resp) && next_waiting(state, ws_id, thr_id).is_some() {
        tokio::spawn(send_waiting(
            Arc::clone(state),
            ws_id.to_string(),
            thr_id.to_string(),
        ));
    }
    // Wake any other thread's background queue drain that deferred while this round was running.
    if !state.estop.is_engaged() && !state.shutting_down.load(Ordering::SeqCst) {
        for (p_ws, p_thr) in state.chat_rounds.take_deferred_scopes() {
            if (p_ws != ws_id || p_thr != thr_id) && next_waiting(state, &p_ws, &p_thr).is_some() {
                tokio::spawn(send_waiting(Arc::clone(state), p_ws, p_thr));
            }
        }
    }
    resp
}

async fn send_waiting(state: Arc<StudioAppState>, ws_id: String, thr_id: String) {
    let _one_sender = state.chat_rounds.sending.lock().await;
    while next_waiting(&state, &ws_id, &thr_id).is_some() {
        // Keep draining this thread's queue even if the user switched UI tabs to another thread/workspace.
        // Stop only on shutdown, deleted thread, E-Stop, or loop halt refusal.
        if state.shutting_down.load(Ordering::SeqCst)
            || !thread_exists(&state, &ws_id, &thr_id)
            || refusal(&state, &ws_id, &thr_id).is_some()
        {
            return;
        }
        // CONCURRENCY: if another thread is currently running a turn, defer and resume automatically when that round finishes.
        let Some(running) = state.chat_rounds.enter_if_idle() else {
            state.chat_rounds.defer_scope(ws_id, thr_id);
            return;
        };
        let item = next_waiting(&state, &ws_id, &thr_id)
            .and_then(|id| claim(&state, &ws_id, &thr_id, &id));
        if let Some(item) = item {
            if !answered(&deliver(&state, item).await) {
                return;
            }
        }
        drop(running);
    }
}

fn next_waiting(state: &StudioAppState, ws_id: &str, thr_id: &str) -> Option<String> {
    let store = state.kernel_store.lock().ok()?;
    let items = store.list_thread_queue(ws_id, thr_id).ok()?;
    items
        .into_iter()
        .find(|i| i.status == "queued")
        .map(|i| i.queue_id)
}

pub(crate) fn refusal(state: &StudioAppState, ws_id: &str, thr_id: &str) -> Option<Response> {
    if state.estop.is_engaged() {
        return Some(crate::studio_runtime::estop_engaged_response());
    }
    // RATIONALE: a queued prompt was written before the halt, so dispatching it is never a human change of route.
    let scope = loop_scope(state, ws_id, thr_id, true, "queue", "queue", None);
    loop_control::halted_response(state, &scope)
}

pub(crate) fn claim(
    state: &StudioAppState,
    ws_id: &str,
    thr_id: &str,
    queue_id: &str,
) -> Option<StoredQueueItem> {
    let item = state
        .kernel_store
        .lock()
        .ok()?
        .claim_queue_item_by_id(ws_id, thr_id, queue_id, now_epoch_ms())
        .ok()
        .flatten()?;
    state.announce_queue(ws_id, thr_id, "claimed", queue_id);
    Some(item)
}

pub(crate) async fn deliver(state: &Arc<StudioAppState>, item: StoredQueueItem) -> Response {
    let (ws_id, thr_id) = (item.workspace_id.clone(), item.thread_id.clone());
    let (queue_id, claim_token) = (item.queue_id.clone(), item.claim_token.clone());
    let resp = answer_message(state, &ws_id, &thr_id, queued_ask(state, item, true)).await;
    let released = state.kernel_store.lock().ok().is_some_and(|mut store| {
        // CRASH-RECOVERY: once the message is in the thread it has been sent, also when its reply was stopped; leaving it claimed would offer it again after a restart.
        if store
            .release_unsent_queue_item(&queue_id, now_epoch_ms())
            .unwrap_or(false)
        {
            return true;
        }
        let sent_as = store
            .list_messages(&ws_id, &thr_id)
            .unwrap_or_default()
            .into_iter()
            .rev()
            .find(|m| m.claim_token.as_deref() == Some(&claim_token))
            .map(|m| m.message_id)
            .unwrap_or_default();
        let _ = store.mark_queue_item_completed(&queue_id, &sent_as, now_epoch_ms());
        false
    });
    let action = if released { "released" } else { "completed" };
    state.announce_queue(&ws_id, &thr_id, action, &queue_id);
    resp
}

// RATIONALE: asked before a running reply is ended, so a message that would be refused anyway costs nothing.
pub(crate) fn cannot_be_sent(state: &Arc<StudioAppState>, queue_id: &str) -> Option<Response> {
    let item = state
        .kernel_store
        .lock()
        .ok()?
        .get_queue_item(queue_id)
        .ok()
        .flatten()?;
    let (ws_id, thr_id) = (item.workspace_id.clone(), item.thread_id.clone());
    let ask = queued_ask(state, item, false);
    bot_binding::who_answers(state, &ws_id, &thr_id, &ask, None, None)
        .and_then(|bots| bot_binding::check_bots(state, &ws_id, &thr_id, &ask, &bots))
        .err()
}

fn effective_queue_provider(
    state: &Arc<StudioAppState>,
    provider: &str,
    account_slot: Option<&str>,
) -> String {
    if let Some(slot_id) = account_slot.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(vault) = state.account_vault.lock() {
            if let Some(rec) = vault.get_record(slot_id) {
                return rec.vendor.provider_key().to_string();
            }
        }
    }
    if provider.trim().is_empty() || provider == "auto" {
        if let Some(chosen) =
            schedule_runtime::resolve_auto_route(state, ReasoningEffort::Low, false)
        {
            return chosen.provider;
        }
    }
    provider.to_string()
}

pub(crate) fn attachments_for(
    state: &Arc<StudioAppState>,
    ws_id: &str,
    thr_id: &str,
    ask: &ChatAsk,
) -> Result<Vec<AttachmentMeta>, Response> {
    if !ask.follow_bot_binding {
        let provider = effective_queue_provider(state, &ask.provider, ask.account_slot.as_deref());
        let metas = attachments_runtime::prepare_attachments(state, &ask.attachments, &provider)?;
        state.chat_rounds.remember_budget(ws_id, thr_id, ask);
        return Ok(metas);
    }
    let mut metas = Vec::new();
    // RATIONALE: the roles may run on different channels, and an image one of them cannot take is better refused now than after the wait.
    for bot_id in bot_binding::who_answers(state, ws_id, thr_id, ask, None, None)? {
        let model = bot_binding::model_for_bot(state, &bot_id, ask)?;
        let provider =
            effective_queue_provider(state, &model.provider, model.account_slot.as_deref());
        metas = attachments_runtime::prepare_attachments(state, &ask.attachments, &provider)?;
    }
    state.chat_rounds.remember_budget(ws_id, thr_id, ask);
    Ok(metas)
}

fn queued_ask(state: &StudioAppState, item: StoredQueueItem, consume_budget: bool) -> ChatAsk {
    let attachments = attachments_runtime::parse_attachments_json(&item.attachments_json)
        .into_iter()
        .map(|a| a.attachment_id)
        .collect();
    let assist_val = serde_json::from_str::<Value>(&item.assist_json).ok();
    let assist = assist_val
        .as_ref()
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_else(default_assist);
    let embedded_root = assist_val
        .as_ref()
        .and_then(|v| {
            v.get("_root_task_id")
                .or_else(|| v.get("root_task_id"))
                .and_then(Value::as_str)
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let embedded_units = assist_val.as_ref().and_then(|v| {
        v.get("_estimated_cost_units")
            .or_else(|| v.get("estimated_cost_units"))
            .and_then(Value::as_u64)
    });
    let embedded_unattended = assist_val.as_ref().and_then(|v| {
        v.get("_unattended")
            .or_else(|| v.get("unattended"))
            .and_then(Value::as_bool)
    });
    let remembered = state.chat_rounds.resolve_budget(
        &item.workspace_id,
        &item.thread_id,
        &item.claim_token,
        &item.prompt,
        consume_budget,
    );
    let root_task_id =
        embedded_root.or_else(|| remembered.as_ref().and_then(|b| b.root_task_id.clone()));
    let estimated_cost_units =
        embedded_units.or_else(|| remembered.as_ref().and_then(|b| b.estimated_cost_units));
    let unattended = embedded_unattended
        .or_else(|| remembered.as_ref().map(|b| b.unattended))
        .unwrap_or(false);
    ChatAsk {
        text: item.prompt,
        target_bot_ids: item.target_bot_ids,
        bot_id: Some(item.bot_id).filter(|b| !b.is_empty()),
        channel: item.channel,
        assist,
        provider: item.provider,
        model_id: item.model_id,
        account_slot: item.account_slot,
        effort: item.effort,
        auto_speak: item.auto_speak,
        attachments,
        claim_token: Some(item.claim_token),
        bot_source: None,
        chain_hop: 0,
        reply_to_message_id: None,
        question_id: None,
        quoted_question_snapshot: None,
        selected_choice: None,
        unattended,
        root_task_id,
        estimated_cost_units,
        expected_epoch: None,
        follow_bot_binding: item.follow_bot_binding,
        follows_user_message: false,
    }
}
