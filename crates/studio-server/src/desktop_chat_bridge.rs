use crate::desktop_gate::{
    classify_target_and_goal_risk, execute_visual_task_blocking, is_valid_app_display_name,
    register_estop_release_hook, stage_pending_visual_task, VisualPlan, DEFAULT_MAX_DURATION_MS,
};
use crate::studio_runtime::StudioAppState;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use studio_gateway::account_vault::AccountVendor;
use studio_gateway::live_adapters::OfficialCliInventory;
use studio_glacier::egress_client::scan_payload_for_secrets;
use studio_glacier::kernel_store::OutboxLane;
use studio_orchestrator::governance::PermissionMode;
use studio_seams::task_guards::{guard_goal, is_valid_bundle_id, is_web_task_url, GoalGuard};
use studio_seams::{parse_effort_for_context, DesktopActionRisk};

const CHAT_BRIDGE_WINDOW_ID: &str = "chat-desktop-bridge";
const MAX_GOAL_BYTES: usize = 1200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedDesktopTarget {
    WebUrl(String),
    App {
        target: String,
        display_name: String,
    },
}

/// Strict visual execution binding inherited verbatim from the active chat turn / thread.
/// Security invariant (J2 / P0-01): HyperDive MUST run with the exact vendor, account slot,
/// model ID, and effort authorized by the user's session; never silently fall back across
/// vendors, strip `account_slot`, or override `effort` to `"medium"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisualExecutionBinding {
    pub provider: String,
    pub backend: String,
    pub account_slot: Option<String>,
    pub account_label: Option<String>,
    pub model_id: String,
    pub effort: String,
    pub supports_image: bool,
}

fn known_localized_app_bundle(query: &str) -> Option<&'static str> {
    match query.trim().to_ascii_lowercase().as_str() {
        "计算器" | "calculator" => Some("com.apple.calculator"),
        "备忘录" | "notes" => Some("com.apple.Notes"),
        "访达" | "finder" => Some("com.apple.finder"),
        "safari" | "safari浏览器" | "safari 浏览器" => Some("com.apple.Safari"),
        "日历" | "calendar" => Some("com.apple.iCal"),
        "提醒事项" | "reminders" => Some("com.apple.reminders"),
        "预览" | "preview" => Some("com.apple.Preview"),
        "文本编辑" | "textedit" => Some("com.apple.TextEdit"),
        "音乐" | "music" => Some("com.apple.Music"),
        "照片" | "photos" => Some("com.apple.Photos"),
        "地图" | "maps" => Some("com.apple.Maps"),
        "天气" | "weather" => Some("com.apple.weather"),
        "邮件" | "mail" => Some("com.apple.mail"),
        "信息" | "messages" => Some("com.apple.MobileSMS"),
        "终端" | "terminal" => Some("com.apple.Terminal"),
        "iterm" | "iterm2" => Some("com.googlecode.iterm2"),
        "warp" => Some("dev.warp.warp-stable"),
        "系统设置" | "系统偏好设置" | "system settings" | "system preferences" => {
            Some("com.apple.systempreferences")
        }
        "钥匙串" | "钥匙串访问" | "keychain" | "keychain access" => {
            Some("com.apple.keychainaccess")
        }
        "磁盘工具" | "disk utility" => Some("com.apple.DiskUtility"),
        "1password" => Some("com.1password.1password"),
        "bitwarden" => Some("com.bitwarden.desktop"),
        "blender" => Some("org.blenderfoundation.blender"),
        _ => None,
    }
}

fn probe_hyperdive_find_app(hyperdive_bin: &Path, query: &str) -> Option<(String, String)> {
    let out = Command::new(hyperdive_bin)
        .args(["find-app", query])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let v: Value = serde_json::from_slice(&out.stdout).ok()?;
    if v["ok"] != json!(true) {
        return None;
    }
    let bundle_id = v["app"]["bundle_id"].as_str()?.trim().to_string();
    if bundle_id.is_empty() {
        return None;
    }
    let name = v["app"]["name"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(query)
        .to_string();
    Some((bundle_id, name))
}

/// Resolves a user-supplied target (URL, bundle ID, or Chinese/English app name) safely.
pub fn resolve_desktop_target(
    hyperdive_bin: Option<&Path>,
    raw_target: &str,
) -> Result<ResolvedDesktopTarget, String> {
    let trimmed = raw_target.trim();
    if trimmed.is_empty() {
        return Err("target_app_required".to_string());
    }
    if is_web_task_url(trimmed) {
        return Ok(ResolvedDesktopTarget::WebUrl(trimmed.to_string()));
    }
    if trimmed.contains("://") {
        return Err("invalid_web_url".to_string());
    }
    if is_valid_bundle_id(trimmed) {
        return Ok(ResolvedDesktopTarget::App {
            target: trimmed.to_string(),
            display_name: trimmed.to_string(),
        });
    }
    if !is_valid_app_display_name(trimmed) {
        return Err("invalid_target_app".to_string());
    }
    if let Some(bin) = hyperdive_bin.filter(|p| p.is_file()) {
        if let Some((bundle_id, name)) = probe_hyperdive_find_app(bin, trimmed) {
            return Ok(ResolvedDesktopTarget::App {
                target: bundle_id,
                display_name: name,
            });
        }
    }
    if let Some(bundle_id) = known_localized_app_bundle(trimmed) {
        return Ok(ResolvedDesktopTarget::App {
            target: bundle_id.to_string(),
            display_name: trimmed.to_string(),
        });
    }
    Ok(ResolvedDesktopTarget::App {
        target: trimmed.to_string(),
        display_name: trimmed.to_string(),
    })
}

fn backend_and_vendor_for_provider(
    provider: &str,
) -> Result<(&'static str, AccountVendor), String> {
    match provider.trim() {
        "codex" | "codex_app_server" => Ok(("codex", AccountVendor::Codex)),
        "acp" | "antigravity_acp" => Ok(("acp", AccountVendor::Antigravity)),
        "claude" | "claude_stream_json" => Ok(("claude", AccountVendor::Claude)),
        "gemini" | "gemini_cli" => Ok(("gemini", AccountVendor::Gemini)),
        other => Err(format!("visual_binding_provider_unsupported:{other}")),
    }
}

pub(super) fn model_explicitly_text_only(model_id: &str) -> bool {
    let lower = model_id.trim().to_ascii_lowercase();
    lower.contains("embedding")
        || lower.contains("tts")
        || lower.contains("whisper")
        || lower.contains("transcribe")
        || lower.contains("text-only")
}

/// Validates and locks the exact `(provider, account_slot, account_label, model_id, effort)`
/// bound to the active chat turn. Fails closed instead of silently switching vendor, account,
/// model, or effort.
pub fn resolve_visual_execution_binding(
    state: &StudioAppState,
    provider: &str,
    account_slot: Option<&str>,
    account_label: Option<&str>,
    model_id: &str,
    effort: &str,
) -> Result<(VisualExecutionBinding, &'static str), String> {
    let (backend, vendor) = backend_and_vendor_for_provider(provider)?;
    let clean_model = model_id.trim();
    if clean_model.is_empty() {
        return Err("visual_binding_model_required".to_string());
    }
    if model_explicitly_text_only(clean_model) {
        return Err(format!("visual_binding_model_no_vision:{clean_model}"));
    }

    // Security invariant: autonomous visual loops are unattended, so max/xhigh/persistent efforts
    // are explicitly refused instead of silently rewritten to "medium".
    let validated_effort = parse_effort_for_context(effort.trim(), true)
        .map_err(|err| format!("visual_binding_effort_rejected:{}", err.code()))?;

    let cli = OfficialCliInventory::discover();
    let has_cli = match backend {
        "codex" => cli.codex.binary_path.is_some(),
        "claude" => cli.claude.binary_path.is_some(),
        "gemini" => cli.gemini.binary_path.is_some(),
        _ => cli.agy_acp.binary_path.is_some(),
    };
    if !has_cli {
        return Err(format!(
            "official_cli_missing_for_{backend}_no_silent_fallback"
        ));
    }

    let clean_slot = account_slot
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let mut resolved_label = account_label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    if let Some(ref slot) = clean_slot {
        let vault = state
            .account_vault
            .lock()
            .map_err(|_| "account_vault_unavailable".to_string())?;
        let rec = vault
            .get_record(slot)
            .filter(|r| r.vendor == vendor)
            .ok_or_else(|| format!("visual_binding_account_mismatch:{slot}"))?;
        if resolved_label.is_none() {
            resolved_label = Some(rec.label.clone());
        }
    }

    Ok((
        VisualExecutionBinding {
            provider: provider.trim().to_string(),
            backend: backend.to_string(),
            account_slot: clean_slot,
            account_label: resolved_label,
            model_id: clean_model.to_string(),
            effort: validated_effort.as_str().to_string(),
            supports_image: true,
        },
        backend,
    ))
}

fn thread_permission_mode(state: &StudioAppState, ws_id: &str, thr_id: &str) -> PermissionMode {
    state
        .kernel_store
        .lock()
        .ok()
        .and_then(|s| s.get_thread(ws_id, thr_id).ok().flatten())
        .and_then(|t| PermissionMode::parse(&t.permission_mode))
        .unwrap_or(PermissionMode::Auto)
}

/// Unified chat/capsule desktop task bridge (J2 + J4).
///
/// Enforces:
/// 1. Dynamic call-time HyperDive check: models CANNOT self-enable HyperDive / screen sharing
///    when the user has HyperDive turned OFF (`hyperdive_disabled_enable_in_ui`).
/// 2. Strict `VisualExecutionBinding`: inherits the exact `(provider, account_slot, account_label,
///    model_id, effort)` of the calling chat turn with ZERO silent fallback.
/// 3. Respects `DesktopSessionLease`, `classify_desktop_risk`, `guard_goal`, and global `E-Stop`.
#[allow(clippy::too_many_arguments)]
pub fn run_chat_desktop_task(
    state: &Arc<StudioAppState>,
    ws_id: &str,
    thr_id: &str,
    target: &str,
    goal: &str,
    provider: &str,
    account_slot: Option<&str>,
    account_label: Option<&str>,
    model_id: &str,
    effort: &str,
) -> Result<Value, String> {
    register_estop_release_hook(state);
    if state.estop.is_engaged() {
        return Err("estop_engaged".to_string());
    }
    // Security invariant (J4): when HyperDive is OFF, a model tool call MUST NOT auto-enable
    // HyperDive or screen capture. The user must toggle HyperDive ON explicitly.
    if !state.hyperdive.status().running {
        return Err(
            "hyperdive_disabled_enable_in_ui: HyperDive 当前未开启。模型无权自动开启桌面控制或屏幕共享；请用户在左下角开启 HyperDive 后直接重试，无需新建会话。"
                .to_string(),
        );
    }
    if thread_permission_mode(state, ws_id, thr_id) == PermissionMode::Plan {
        return Err("permission_mode_plan_readonly".to_string());
    }
    let goal = goal.trim();
    if goal.is_empty() {
        return Err("empty_goal".to_string());
    }
    if goal.len() > MAX_GOAL_BYTES {
        return Err("goal_too_long".to_string());
    }
    let live_env: BTreeMap<String, String> = std::env::vars().collect();
    if let Err(err) = scan_payload_for_secrets(&format!("{target}\n{goal}"), &live_env) {
        return Err(format!("egress_blocked:{err:?}"));
    }

    let resolved = resolve_desktop_target(state.hyperdive_bin.as_deref(), target)?;
    let (target_id, display_name, web_url) = match resolved {
        ResolvedDesktopTarget::WebUrl(url) => (url.clone(), url.clone(), Some(url)),
        ResolvedDesktopTarget::App {
            target: app_id,
            display_name,
        } => (app_id, display_name, None),
    };

    let (expected_display, needs_saved_scene, needs_leading_zero_choice) =
        match guard_goal(&target_id, goal) {
            GoalGuard::Refuse(code) => return Err(code.to_string()),
            GoalGuard::ChooseLeadingZero { .. } => (None, false, true),
            GoalGuard::Ready {
                expected_display,
                needs_saved_scene,
            } => (expected_display, needs_saved_scene, false),
        };

    let (binding, backend) = resolve_visual_execution_binding(
        state,
        provider,
        account_slot,
        account_label,
        model_id,
        effort,
    )?;
    let (risk, risk_reason) = classify_target_and_goal_risk(&target_id, target, goal);

    if state.desktop_gate.is_halted() {
        return Err("hyperdive_halted".into());
    }
    let plan = VisualPlan {
        dive: None,
        goal: goal.to_string(),
        backend,
        account_slot: binding.account_slot.clone(),
        account_label: binding.account_label.clone(),
        model_id: binding.model_id.clone(),
        effort: binding.effort.clone(),
        mode: "drive_mixed",
        max_rounds: 0,
        max_duration_ms: DEFAULT_MAX_DURATION_MS,
        expected_display,
        needs_saved_scene,
        web_url,
        desktop_scope: false,
    };

    let current_epoch = state.estop.current_epoch();
    let lease_active = !state.estop.is_engaged()
        && super::load_hyperdive_settings(state).safety_policy != "confirm_every_task"
        && state
            .desktop_gate
            .has_valid_session_lease(ws_id, thr_id, current_epoch);

    if lease_active
        && risk == DesktopActionRisk::Routine
        && !needs_saved_scene
        && !needs_leading_zero_choice
    {
        state.emit_push_in_lane(
            OutboxLane::Control,
            "desktop_action_lease_dispatched",
            json!({
                "project_id": ws_id,
                "thread_id": thr_id,
                "target_app": target_id,
                "display_name": display_name,
                "user_words": goal,
                "estop_epoch": current_epoch,
                "visual_binding": binding,
                "source": "chat_bridge",
            }),
        );
        let run = execute_visual_task_blocking(state, current_epoch, plan, target_id.clone())?;
        return Ok(json!({
            "ok": run["ok"],
            "status": "executed",
            "executed": true,
            "dispatched_via_lease": true,
            "risk": risk,
            "risk_reason": risk_reason,
            "target_app": target_id,
            "display_name": display_name,
            "visual_binding": binding,
            "evidence_dir": run["evidence_dir"],
            "evidence_audit": run["evidence_audit"],
            "result": run["result"],
            "error": run.get("error").cloned().unwrap_or(Value::Null),
        }));
    }

    let pending = stage_pending_visual_task(
        state,
        ws_id,
        thr_id,
        CHAT_BRIDGE_WINDOW_ID,
        target_id.clone(),
        &display_name,
        goal.to_string(),
        plan,
    )?;
    state.emit_push_in_lane(
        OutboxLane::Control,
        "desktop_pending_confirmation",
        json!({
            "pending": pending,
            "lease_active": lease_active,
            "risk": risk,
            "risk_reason": risk_reason,
            "display_name": display_name,
            "visual_binding": binding,
            "source": "chat_bridge",
        }),
    );
    Ok(json!({
        "ok": true,
        "status": "pending_confirmation",
        "executed": false,
        "requires_confirmation": true,
        "lease_active": lease_active,
        "risk": risk,
        "risk_reason": risk_reason,
        "target_app": target_id,
        "display_name": display_name,
        "visual_binding": binding,
        "pending_confirmation": pending,
    }))
}

pub(crate) fn chat_availability(
    status: &Result<crate::hyperdive_uds_client::HyperDiveSessionStatus, &'static str>,
    writable: bool,
    halted: bool,
    driving: bool,
    estop: bool,
) -> (&'static str, &'static str) {
    match status {
        _ if estop => ("estop", "当前任务已失效，请重新发起桌面任务。"),
        _ if halted => ("halted", "桌面控制已暂停，请用户恢复后再试。"),
        Err("probe_busy") => ("probe_busy", "控制器正在处理请求，暂时无法确认状态。"),
        Err(_) => (
            "unavailable",
            "暂时无法核实 HyperDive 状态。请稍后重查，勿自行启动或重复提交。",
        ),
        Ok(s) if !s.running => (
            "off",
            "HyperDive 当前未开启。请用户在桌面任务面板启动任务或手动开启 HyperDive。",
        ),
        Ok(s)
            if s.daemon_status
                .as_ref()
                .is_some_and(|d| d["emergency_stopped"] == true) =>
        {
            ("halted", "桌面任务已停止，请先恢复桌面控制。")
        }
        _ if !writable => ("read_only", "当前轮次仅可查询桌面控制状态。"),
        _ if driving => ("busy", "已有桌面任务在执行，请勿重复提交。"),
        Ok(_) => (
            "ready",
            "HyperDive 已开启。可请求桌面任务，执行前仍按当前授权和风险核验。",
        ),
    }
}

#[cfg(test)]
mod status_tests {
    use super::chat_availability;
    use crate::hyperdive_uds_client::HyperDiveSessionStatus;
    use serde_json::json;

    #[test]
    fn distinguishes_unreachable_off_and_not_actionable() {
        let status = |running: bool, stopped: bool| {
            Ok(HyperDiveSessionStatus {
                running,
                isolated_process: true,
                socket_path: String::new(),
                daemon_status: Some(json!({"emergency_stopped":stopped})),
            })
        };
        let ready = status(true, false);
        for (probe, writable, halted, driving, estop, expected) in [
            (
                &Err("probe_failed"),
                true,
                false,
                false,
                false,
                "unavailable",
            ),
            (&Err("probe_busy"), true, false, false, false, "probe_busy"),
            (&status(false, false), true, false, false, false, "off"),
            (&status(true, true), true, false, false, false, "halted"),
            (&ready, false, false, false, false, "read_only"),
            (&ready, true, true, false, false, "halted"),
            (&ready, true, false, true, false, "busy"),
            (&ready, true, false, false, true, "estop"),
            (&ready, true, false, false, false, "ready"),
        ] {
            assert_eq!(
                chat_availability(probe, writable, halted, driving, estop).0,
                expected
            );
        }
    }
}
