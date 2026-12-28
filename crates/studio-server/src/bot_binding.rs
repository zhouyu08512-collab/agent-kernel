use crate::loop_control;
use crate::studio_runtime::{
    check_turn, loop_scope, route_turn, ChatAsk, StudioAppState, TurnCheck, TurnReady,
};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use std::sync::Arc;
use studio_orchestrator::group_routing::{parse_explicit_mentions, GroupChatMode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BotModel {
    pub(crate) provider: String,
    pub(crate) model_id: String,
    pub(crate) account_slot: Option<String>,
    pub(crate) effort: Option<String>,
    pub(crate) bound: bool,
}

impl BotModel {
    pub(crate) fn source(&self) -> &'static str {
        if self.bound {
            "bot_binding"
        } else {
            "request"
        }
    }
}

fn filled(value: Option<&String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

// Security invariant: every turn learns its account and model here. A bound account that is gone refuses the turn, because answering through another login would spend an account the user did not choose.
pub(crate) fn model_for_bot(
    state: &StudioAppState,
    bot_id: &str,
    ask: &ChatAsk,
) -> Result<BotModel, Response> {
    let asked = BotModel {
        provider: ask.provider.clone(),
        model_id: ask.model_id.clone(),
        account_slot: ask.account_slot.clone(),
        effort: ask.effort.clone(),
        bound: false,
    };
    if !ask.follow_bot_binding {
        return Ok(asked);
    }
    let bot = state
        .orchestrator
        .lock()
        .ok()
        .and_then(|o| o.roster().iter().find(|b| b.id.as_str() == bot_id).cloned());
    let Some(bot) = bot else {
        return Ok(asked);
    };
    let account = filled(bot.bound_account_slot.as_ref());
    let provider = filled(bot.bound_provider.as_ref());
    // RATIONALE: the old form could save a model name alone. Without an account or a channel nothing says where that name would run, so it does not count as a binding.
    let (Some(model_id), true) = (
        filled(bot.bound_model_id.as_ref()),
        account.is_some() || provider.is_some(),
    ) else {
        return Ok(asked);
    };
    if account.is_none() && provider.as_deref() == Some("local_partner") {
        return Ok(asked);
    }
    let provider = match &account {
        Some(slot) => {
            let vendor = state
                .account_vault
                .lock()
                .ok()
                .and_then(|v| v.get_record(slot).map(|rec| rec.vendor));
            let Some(vendor) = vendor else {
                return Err((
                    StatusCode::CONFLICT,
                    Json(json!({
                        "ok": false,
                        "error": "bot_account_missing",
                        "bot_id": bot_id,
                        "bot_name": bot.display_name,
                        "account_slot": slot
                    })),
                )
                    .into_response());
            };
            vendor.provider_key().to_string()
        }
        None => provider.unwrap_or_default(),
    };
    Ok(BotModel {
        provider,
        model_id,
        account_slot: account,
        effort: filled(bot.bound_effort.as_ref()).or(asked.effort),
        bound: true,
    })
}

pub(crate) fn who_answers(
    state: &StudioAppState,
    ws_id: &str,
    thr_id: &str,
    ask: &ChatAsk,
    group_mode: Option<GroupChatMode>,
    before_seq: Option<u64>,
) -> Result<Vec<String>, Response> {
    let mode = round_mode(state, ws_id, thr_id, ask, group_mode);
    let named;
    let ask = if mode.is_some_and(whole_group) && ask.target_bot_ids.is_empty() {
        let targets = state
            .orchestrator
            .lock()
            .map(|o| {
                let roster = o.roster();
                let mentions = parse_explicit_mentions(&ask.text, roster);
                if !mentions.is_empty() {
                    mentions
                } else {
                    roster.iter().map(|b| b.id.as_str().to_string()).collect()
                }
            })
            .unwrap_or_default();
        named = ChatAsk {
            target_bot_ids: targets,
            ..ask.clone()
        };
        &named
    } else {
        ask
    };
    // RATIONALE: routing names every role once and refuses one that does not exist, so nobody answers twice and a round never stops half way over a wrong name.
    route_turn(state, ws_id, thr_id, ask, mode, before_seq).map(|r| r.route.bots)
}

pub(crate) fn whole_group(mode: GroupChatMode) -> bool {
    matches!(
        mode,
        GroupChatMode::Parallel | GroupChatMode::Sequential | GroupChatMode::Independent
    )
}

// Security invariant: every way to send learns its group mode here. A one-to-one thread belongs to one role, so a mode it stores or a client asks for counts for nothing; honouring it would ask that role once per member of a group, spending the user's limits each time, or make it blind to its own earlier answers.
pub(crate) fn round_mode(
    state: &StudioAppState,
    ws_id: &str,
    thr_id: &str,
    ask: &ChatAsk,
    asked: Option<GroupChatMode>,
) -> Option<GroupChatMode> {
    let store = state.kernel_store.lock().ok()?;
    let thread = store.get_thread(ws_id, thr_id).ok().flatten()?;
    if is_direct(&thread.channel_kind, ask) {
        return Some(GroupChatMode::Mentions);
    }
    asked.or_else(|| GroupChatMode::parse(&thread.group_mode))
}

pub(crate) fn is_direct(channel_kind: &str, ask: &ChatAsk) -> bool {
    channel_kind == "direct" || ask.channel == "direct"
}

pub(crate) fn check_bot_turn(
    state: &Arc<StudioAppState>,
    ws_id: &str,
    thr_id: &str,
    ask: &ChatAsk,
    model: &BotModel,
) -> Result<TurnReady, Response> {
    let root_task_id = filled(ask.root_task_id.as_ref());
    check_turn(
        state,
        &TurnCheck {
            ws_id,
            thr_id,
            text: &ask.text,
            provider: &model.provider,
            model_id: &model.model_id,
            account_slot: model.account_slot.as_deref(),
            effort: model.effort.as_deref(),
            unattended: ask.unattended,
            root_task_id: root_task_id.as_deref(),
            est_units: ask.estimated_cost_units.unwrap_or(1).max(1),
            attachment_ids: &ask.attachments,
            target_bots: &ask.target_bot_ids,
        },
    )
}

pub(crate) fn halted_for(
    state: &StudioAppState,
    ws_id: &str,
    thr_id: &str,
    ask: &ChatAsk,
    bots: &[String],
) -> Result<(), Response> {
    for bot_id in bots {
        let model = model_for_bot(state, bot_id, ask)?;
        let scope = loop_scope(
            state,
            ws_id,
            thr_id,
            ask.unattended,
            &model.provider,
            &model.model_id,
            model.account_slot.as_deref(),
        );
        if let Some(resp) = loop_control::halted_response(state, &scope) {
            return Err(resp);
        }
    }
    Ok(())
}

// Security invariant: callers that delete messages, stop a running reply or let a first role answer pass this for every role first, so a missing account of the second role cannot cost the user anything.
pub(crate) fn check_bots(
    state: &Arc<StudioAppState>,
    ws_id: &str,
    thr_id: &str,
    ask: &ChatAsk,
    bots: &[String],
) -> Result<(), Response> {
    halted_for(state, ws_id, thr_id, ask, bots)?;
    for bot_id in bots {
        let model = model_for_bot(state, bot_id, ask)?;
        check_bot_turn(state, ws_id, thr_id, ask, &model)?;
    }
    Ok(())
}
