use crate::account_login_runtime::{login_refusal_response, refuse, release_slot_adapter};
use crate::arena_runtime::{self, ArenaRuntime};
use crate::attachments_runtime::{self, AttachmentMeta};
use crate::bot_binding;
use crate::browser_runtime;
use crate::chat_queue::{self, Answered, ChatRounds};
use crate::chat_turns::{self, ChatTurns};
use crate::desktop_gate::{self, DesktopGate};
use crate::hyperdive_uds_client::HyperDiveUdsSupervisor;
use crate::ignored_watch::IgnoredBackups;
use crate::loop_control::{self, TurnOutcome, TurnScope};
use crate::mcp_runtime;
use crate::memory_runtime;
use crate::preview_runtime::{self, PreviewRuntime};
use crate::repository_runtime;
use crate::review_runtime;
use crate::turn_access::{access_prompt, decide_access, AccessInput, TurnWriteSession};
use crate::voice_runtime::{self, VoiceRuntime};
use crate::workbench_runtime::{self, pty_session_guard};
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use studio_gateway::account_vault::{
    AccountSlotRecord, AccountSlotView, AccountVault, AccountVaultError, AccountVendor,
    CreateAccountRequest, MODEL_LIST_LIMIT,
};
use studio_gateway::activity_timeline::ActivityStep;
use studio_gateway::custom_api_adapter::{
    api_key_file_mode, is_local_loopback_host, validate_custom_api_host,
    validate_endpoint_matches_host, write_isolated_api_key, CustomApiDialect,
    CustomApiProfileConfig, CustomApiSseAdapter,
};
use studio_gateway::live_adapters::{
    ContextUsage, OfficialCliInventory, PersistentStdioModelAdapter, StdioProviderConfig,
    TurnAccess, CLAUDE_EXITED_SILENTLY, UPSTREAM_SESSION_UNAVAILABLE,
};
use studio_gateway::model_gateway::{
    enforce_billing_policy, official_allowlisted_hosts, verify_turn_receipt, GatewayError,
    ModelGateway, ModelOverlay, RawAdapterTurnOutput, TurnRequest,
};
use studio_gateway::official_quota::{query_official_quota, read_stream_pools};
use studio_gateway::quota_and_attribution::{
    classify_failure_error, compute_stable_identity_fingerprint, evaluate_failure_attribution,
    AsyncQuotaRegistry, OrdinaryChatUsageStats, QuotaPoolSignal, QuotaSignalSource,
    QuotaUpdateError, RefreshGateDecision, SlotDispatchDecision,
};
use studio_gateway::turn_stop::{TurnStop, TURN_STOPPED};
use studio_gateway::unified_session::{
    CancelOutcome, SessionMessage, SteerOutcome, UnifiedSessionProjection,
};
use studio_glacier::action_intent_wal::ActionIntentWal;
use studio_glacier::bash_guard::{
    evaluate_bash_command, ExecutionMode, GuardAvailability, GuardDecision, SafetyPolarity,
};
use studio_glacier::egress_client::{scan_payload_for_secrets, sha256_hex};
use studio_glacier::estop_controller::DirectEStopController;
use studio_glacier::freeze_boundary::{generate_owner_token_hex, FreezeBoundary, FreezeError};
use studio_glacier::kernel_store::{
    BudgetSnapshot, KernelStore, KernelStoreError, NewQueueItem, NewStoredMessage, OutboxEntry,
    OutboxLane, QueueRecoveryReport, StoredApprovalTicket, StoredGovernedMethodPack,
    StoredGovernedSkill, StoredIntent, StoredMessage, StoredQueueItem, StoredThread,
    StoredWorkspace,
};
use studio_kernel_rpc::loopback_rpc::LoopbackBindAddr;
use studio_memory::memory_store::MemoryStore;
use studio_memory::portable_export::{export_portable_bundle, ExportRequest};
use studio_orchestrator::governance::{
    approve_governed_skill, approve_method_pack, build_fenced_skill_context, evaluate_context_bill,
    load_workspace_skills_from_dir, skill_is_retired, stage_method_pack, ApprovalBrokerError,
    ApprovalTicket, ApprovalTicketStatus, BotCrudError, ContextBillReport, GovernanceError,
    GovernedMethodPack, GovernedSkill, PermissionMode, SkillGovernanceState, StudioApprovalBroker,
    KNOWN_TOOL_IDS,
};
use studio_orchestrator::group_routing::{
    build_routed_prompt, filter_context_for_blind_independent, parse_handoff, resolve_turn,
    validate_team_default_role, GroupChatMode, HandoffProposal, RouteError, RouteSource,
    RoutingInput, ThreadRoutingMeta, TurnEntrypoint, TurnRoute,
};
use studio_orchestrator::handoff_and_loop::LoopControlConfig;
use studio_orchestrator::partner_orchestrator::{
    PartnerError, PartnerOrchestrator, PartnerStateSnapshot,
};
use studio_seams::{
    parse_effort_for_context, ActionId, ActionIntent, ActionState, BillingPolicy, BotAppearance3D,
    BotProfile, CapabilityGrant, ExecutionIntentKind, ExportShareScope, FailureAttribution,
    IntentTransitionError, LeaseEpoch, LockedModelSelection, MemoryItemInput, MemoryRecordKind,
    MethodPackV1, PartnerAssistSelection, ProviderProtocol, ReasoningEffort, ReceiptConfirmation,
    RepoTrustState, ReviewFinding, RoleId, SafeRepoPath, TargetIdentity, TaskId, TurnChannel,
    TurnReceipt,
};
use studio_voice::live_voice_daemon::{ExternalVoiceAssets, ACTIVE_REQUEST_TARGET};
use studio_voice::speech_text::IncrementalSentenceSplitter;
use studio_workbench::browser_cdp::discover_chrome;
use studio_workbench::browser_controller::{system_password_dialog_open, BrowserController};
use studio_workbench::git_undo::{GitUndoError, WorkspaceCheckpointLedger};
use studio_workbench::pty_host::{PtyEvent, PtyHost, PtyHostError};
use studio_workbench::repo_identity;
use studio_workbench::structured_review::{
    select_review_mode, verify_findings_against_disk_with_options, ReviewGateError,
};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, oneshot};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioMessage {
    pub seq: u64,
    pub message_id: String,
    pub workspace_id: String,
    pub thread_id: String,
    pub role: String,
    pub bot_id: String,
    pub bot_name: String,
    pub content: String,
    pub channel: String,
    pub model_requested: String,
    pub model_confirmed: Option<String>,
    pub effort_requested: String,
    pub effort_confirmed: Option<String>,
    pub receipt_confirmation: String,
    pub route_source: String,
    pub execution_mode: String,
    pub read_only_forced: bool,
    pub reply_to_message_id: Option<String>,
    #[serde(default)]
    pub question_id: Option<String>,
    #[serde(default)]
    pub quoted_question_snapshot: Option<String>,
    #[serde(default)]
    pub selected_choice: Option<String>,
    pub bot_source: Option<String>,
    pub handoff: Option<HandoffProposal>,
    pub assist_summary: Option<Value>,
    pub activity_steps: Vec<ActivityStep>,
    #[serde(default)]
    pub attachments: Vec<Value>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub account_label: Option<String>,
    pub latency_ms: u64,
    pub created_at_ms: u64,
}

impl From<StoredMessage> for StudioMessage {
    fn from(m: StoredMessage) -> Self {
        let assist_summary = m
            .assist_summary_json
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok());
        let handoff = m
            .handoff_json
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok());
        Self {
            seq: m.seq,
            message_id: m.message_id,
            workspace_id: m.workspace_id,
            thread_id: m.thread_id,
            role: m.role,
            bot_id: m.bot_id,
            bot_name: m.bot_name,
            content: m.content,
            channel: m.channel,
            model_requested: m.model_requested,
            model_confirmed: m.model_confirmed,
            effort_requested: m.effort_requested,
            effort_confirmed: m.effort_confirmed,
            receipt_confirmation: m.receipt_confirmation,
            route_source: m.route_source,
            execution_mode: m.execution_mode,
            read_only_forced: m.read_only_forced,
            reply_to_message_id: m.reply_to_message_id,
            question_id: m.question_id,
            quoted_question_snapshot: m.quoted_question_snapshot,
            selected_choice: m.selected_choice,
            bot_source: m.bot_source,
            handoff,
            assist_summary,
            activity_steps: serde_json::from_str(&m.activity_steps_json).unwrap_or_default(),
            attachments: attachments_runtime::view_attachments_json(&m.attachments_json),
            provider: m.provider,
            account_label: m.account_label,
            latency_ms: m.latency_ms,
            created_at_ms: m.created_at_ms,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ActiveTurnControl {
    pub workspace_id: String,
    pub thread_id: String,
    pub request_id: String,
    pub provider: String,
    pub cancel_flag: Arc<AtomicBool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioPushEvent {
    pub seq: u64,
    pub lane: String,
    pub event_type: String,
    pub payload: Value,
    pub ts_ms: u64,
}

#[derive(Debug, Clone)]
pub struct StudioServerConfig {
    pub workspace_root: PathBuf,
    pub data_dir: PathBuf,
    pub web_dir: Option<PathBuf>,
    pub hyperdive_bin: Option<PathBuf>,
    pub bearer_token: String,
}

#[derive(Debug, Clone)]
pub struct ActiveWorkspaceFreeze {
    pub boundary: FreezeBoundary,
    pub boundary_dir: PathBuf,
    pub acquired_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceFreezeStatus {
    pub active: bool,
    pub boundary_dir: Option<String>,
    pub acquired_at_ms: Option<u64>,
}

#[derive(Debug)]
pub struct StudioAppState {
    pub(crate) host_policy: Mutex<crate::host_access::Policy>,
    pub(crate) local_log: crate::operation_log::LocalLog,
    pub workspace_root: PathBuf,
    pub data_dir: PathBuf,
    pub web_dir: Option<PathBuf>,
    pub hyperdive_bin: Option<PathBuf>,
    pub estop: Arc<DirectEStopController>,
    pub kernel_store: Arc<Mutex<KernelStore>>,
    pub action_wal: Arc<Mutex<ActionIntentWal>>,
    pub recovered_on_startup: Vec<String>,
    pub base_boundary: FreezeBoundary,
    pub active_freeze: Arc<Mutex<Option<ActiveWorkspaceFreeze>>>,
    pub memory_store: Arc<Mutex<MemoryStore>>,
    pub orchestrator: Arc<Mutex<PartnerOrchestrator>>,
    pub session_projection: Arc<Mutex<UnifiedSessionProjection>>,
    pub active_workspace_id: Arc<Mutex<String>>,
    pub active_thread_id: Arc<Mutex<String>>,
    pub active_turn_cancel: Arc<Mutex<Option<ActiveTurnControl>>>,
    pub(crate) chat_turns: ChatTurns,
    pub(crate) chat_rounds: ChatRounds,
    pub loop_config: Arc<Mutex<LoopControlConfig>>,
    pub queue_recovery_on_startup: QueueRecoveryReport,
    pub push_history: Arc<Mutex<Vec<StudioPushEvent>>>,
    pub model_gateway: Arc<Mutex<ModelGateway<Arc<PersistentStdioModelAdapter>>>>,
    pub live_adapters: Arc<Mutex<BTreeMap<String, Arc<PersistentStdioModelAdapter>>>>,
    pub account_vault: Arc<Mutex<AccountVault>>,
    pub quota_registry: Arc<Mutex<AsyncQuotaRegistry>>,
    pub hyperdive: Arc<HyperDiveUdsSupervisor>,
    pub pty_host: Arc<PtyHost>,
    pub checkpoint_ledger: Arc<Mutex<WorkspaceCheckpointLedger>>,
    pub(crate) ignored_backups: IgnoredBackups,
    pub(crate) questions_open: AtomicUsize,
    pub voice: Arc<VoiceRuntime>,
    pub browser: Arc<BrowserController>,
    pub preview: PreviewRuntime,
    pub(crate) control_port: AtomicU16,
    pub arena: ArenaRuntime,
    pub desktop_gate: DesktopGate,
    pub capsule: crate::capsule_runtime::CapsuleRuntime,
    pub logins: crate::account_login_runtime::AccountLogins,
    pub event_tx: broadcast::Sender<StudioPushEvent>,
    pub control_tx: broadcast::Sender<StudioPushEvent>,
    pub(crate) emit_order: Arc<Mutex<()>>,
    pub pty_tx: broadcast::Sender<PtyEvent>,
    pub(crate) seq_counter: AtomicU64,
    pub(crate) shutting_down: AtomicBool,
    undone_scopes: Mutex<BTreeSet<String>>,
    pub(crate) bearer_token: String,
}

fn validate_safe_workspace_dir(raw: &Path) -> Result<SafeRepoPath, String> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let safe = SafeRepoPath::parse_with_home(raw, home.as_deref())
        .map_err(|e| format!("unsafe_workspace_path:{e}"))?;
    if let Ok(meta) = fs::symlink_metadata(raw) {
        if meta.file_type().is_symlink() {
            return Err("unsafe_workspace_path:symlink_directory_forbidden".to_string());
        }
    }
    if raw.exists() {
        let canon = fs::canonicalize(raw)
            .map_err(|e| format!("unsafe_workspace_path:canonicalize_failed:{e}"))?;
        SafeRepoPath::parse_with_home(&canon, home.as_deref())
            .map_err(|e| format!("unsafe_workspace_path_canonical:{e}"))?;
    }
    Ok(safe)
}

impl StudioAppState {
    pub fn try_new(cfg: StudioServerConfig) -> Result<Arc<Self>, String> {
        Self::try_new_with_dialog_check(cfg, system_password_dialog_open)
    }

    // RATIONALE: contract tests pass their own check, so a password dialog that happens to be on the desktop cannot decide their result.
    pub fn try_new_with_dialog_check(
        cfg: StudioServerConfig,
        system_dialog_open: fn() -> bool,
    ) -> Result<Arc<Self>, String> {
        if cfg.bearer_token.trim().len() < 16 {
            return Err("bearer_token_too_short".to_string());
        }
        let safe_workspace = validate_safe_workspace_dir(&cfg.workspace_root)?;
        fs::create_dir_all(&cfg.data_dir).map_err(|e| format!("create_data_dir:{e}"))?;
        let base_token = generate_owner_token_hex().map_err(|e| format!("freeze_token:{e:?}"))?;
        let base_boundary = FreezeBoundary::acquire(safe_workspace.as_path(), base_token)
            .map_err(|e| format!("init_base_boundary:{e:?}"))?;

        let mut kernel_store = KernelStore::open(
            &cfg.data_dir.join("kernel.sqlite"),
            LeaseEpoch(1),
            official_allowlisted_hosts(),
        )
        .map_err(|e| format!("open_kernel_store:{e}"))?;
        let startup_ms = now_epoch_ms();
        let recovered_ids = kernel_store
            .recover_after_crash(startup_ms)
            .map_err(|e| format!("recover_inflight_intents:{e}"))?;
        let recovered_on_startup: Vec<String> = recovered_ids
            .iter()
            .map(|id| id.as_str().to_string())
            .collect();
        let current_epoch = kernel_store
            .current_epoch()
            .map_err(|e| format!("read_lease_epoch:{e}"))?;
        let mut action_wal = ActionIntentWal::new(current_epoch);
        for stored in kernel_store
            .list_all_intents()
            .map_err(|e| format!("hydrate_action_wal:{e}"))?
        {
            action_wal.upsert_persisted_record(stored.into());
        }

        let mut memory_store = MemoryStore::open(&cfg.data_dir.join("memory.sqlite"))
            .map_err(|e| format!("open_memory_store:{e}"))?;
        let repo_id = workspace_repo_id(safe_workspace.as_path());
        memory_store
            .ensure_repo_trust(&repo_id, RepoTrustState::ReadWrite)
            .map_err(|e| format!("init_repo_trust:{e}"))?;
        crate::mcp_runtime::erase_text_of_deleted_items(&cfg.data_dir, &memory_store);

        let init_ws_root_str = safe_workspace.as_path().display().to_string();
        let init_ws_id = deterministic_workspace_id(safe_workspace.as_path());
        let init_ws_name = workspace_repo_id(safe_workspace.as_path());
        kernel_store
            .upsert_workspace(&init_ws_id, &init_ws_root_str, &init_ws_name, startup_ms)
            .map_err(|e| format!("upsert_initial_workspace:{e}"))?;
        let mut active_ws_id = init_ws_id.clone();
        let mut active_thr_id = format!("thr-main-{init_ws_id}");
        if let Some((saved_ws_id, saved_thr_id)) = kernel_store
            .get_active_scope()
            .map_err(|e| format!("read_active_scope:{e}"))?
        {
            let ws_valid = kernel_store
                .get_workspace(&saved_ws_id)
                .ok()
                .flatten()
                .is_some_and(|w| validate_safe_workspace_dir(Path::new(&w.root_path)).is_ok());
            let thr_valid = kernel_store
                .get_thread(&saved_ws_id, &saved_thr_id)
                .ok()
                .flatten()
                .is_some();
            if ws_valid && thr_valid {
                active_ws_id = saved_ws_id;
                active_thr_id = saved_thr_id;
            }
        }
        if kernel_store
            .get_thread(&active_ws_id, &active_thr_id)
            .map_err(|e| format!("read_active_thread:{e}"))?
            .is_none()
        {
            let default_bot = kernel_store
                .get_team_default_bot()
                .unwrap_or_else(|_| "partner".to_string());
            kernel_store
                .create_thread(
                    &active_ws_id,
                    &active_thr_id,
                    "team",
                    "默认会话",
                    &default_bot,
                    startup_ms,
                )
                .map_err(|e| format!("create_default_thread:{e}"))?;
        }
        kernel_store
            .set_active_scope(&active_ws_id, &active_thr_id)
            .map_err(|e| format!("persist_active_scope:{e}"))?;
        let queue_recovery_on_startup = kernel_store
            .recover_persisted_queues(startup_ms)
            .map_err(|e| format!("recover_persisted_queues:{e}"))?;
        let persisted_msgs = kernel_store
            .list_messages(&active_ws_id, &active_thr_id)
            .map_err(|e| format!("hydrate_thread_messages:{e}"))?;
        let persisted_queue = kernel_store
            .list_thread_queue(&active_ws_id, &active_thr_id)
            .map_err(|e| format!("hydrate_thread_queue:{e}"))?;
        let mut projection =
            UnifiedSessionProjection::new("studio-main", &active_ws_id, &active_thr_id);
        projection.hydrate_from_persisted(
            &active_ws_id,
            &active_thr_id,
            persisted_msgs.iter().map(stored_to_session_msg).collect(),
            persisted_queue.iter().map(|q| q.queue_id.clone()).collect(),
        );

        let (event_tx, _) = broadcast::channel(256);
        let (control_tx, _) = broadcast::channel(64);
        let (pty_tx, _) = broadcast::channel(1024);
        let latest_persisted_seq = kernel_store
            .latest_studio_event_seq()
            .map_err(|e| format!("read_latest_event_seq:{e}"))?;
        let estop = Arc::new(DirectEStopController::new(current_epoch.0));
        let pty_host = Arc::new(PtyHost::with_estop(Arc::clone(&estop)));
        let pty_sink = pty_tx.clone();
        pty_host.set_sink(move |ev| {
            let _ = pty_sink.send(ev);
        });
        let hyperdive = Arc::new(HyperDiveUdsSupervisor::new(
            cfg.hyperdive_bin.clone(),
            cfg.data_dir.join("hd-uds"),
        ));
        let capsule = crate::capsule_runtime::CapsuleRuntime::new(cfg.hyperdive_bin.as_deref());
        let voice = VoiceRuntime::new(Arc::clone(&estop));
        let browser = Arc::new(
            BrowserController::with_environment(
                cfg.data_dir.join("browser"),
                Arc::clone(&estop),
                discover_chrome(),
                system_dialog_open,
            )
            .with_native_helper(crate::browser_runtime::websnap_helper()),
        );
        let init_partner_ws_id = active_ws_id.clone();
        let account_vault = AccountVault::open(&cfg.data_dir)
            .map_err(|e| format!("open_account_vault:{}:{}", e.code(), e.message()))?;
        let effective_hosts = account_vault.effective_allowlisted_hosts();
        for host in &effective_hosts {
            kernel_store.allow_host(host.clone());
        }
        if let Ok(Some(raw_custom)) = kernel_store.get_custom_api_profile_json() {
            if let Ok(profile) = serde_json::from_str::<CustomApiProfileConfig>(&raw_custom) {
                if let Ok(valid_host) = validate_custom_api_host(&profile.target_host) {
                    kernel_store.allow_host(valid_host);
                }
            }
        }
        let mut quota_registry = AsyncQuotaRegistry::default();
        if let Ok(Some(raw_usage)) = kernel_store.get_ordinary_chat_usage_json() {
            if let Ok(stats) = serde_json::from_str::<OrdinaryChatUsageStats>(&raw_usage) {
                quota_registry.hydrate_ordinary_chat_usage(stats);
            }
        }
        for acct in account_vault.list_accounts() {
            let fp = compute_stable_identity_fingerprint(
                acct.vendor.as_str(),
                &acct.slot_id,
                &acct.profile_dir,
            );
            quota_registry.bind_account_identity_with_vendor(
                acct.slot_id,
                acct.vendor.as_str(),
                fp,
            );
        }
        let checkpoint_ledger = workbench_runtime::open_checkpoint_ledger(&cfg.data_dir);
        let ignored_backups = IgnoredBackups::open(&cfg.data_dir);
        let state = Arc::new(Self {
            workspace_root: safe_workspace.as_path().to_path_buf(),
            host_policy: Mutex::new(crate::host_access::Policy::load(&cfg.data_dir)),
            local_log: crate::operation_log::LocalLog::start(&cfg.data_dir),
            data_dir: cfg.data_dir,
            web_dir: cfg.web_dir,
            hyperdive_bin: cfg.hyperdive_bin,
            estop,
            kernel_store: Arc::new(Mutex::new(kernel_store)),
            action_wal: Arc::new(Mutex::new(action_wal)),
            recovered_on_startup: recovered_on_startup.clone(),
            base_boundary,
            active_freeze: Arc::new(Mutex::new(None)),
            memory_store: Arc::new(Mutex::new(memory_store)),
            orchestrator: Arc::new(Mutex::new(PartnerOrchestrator::default())),
            session_projection: Arc::new(Mutex::new(projection)),
            active_workspace_id: Arc::new(Mutex::new(active_ws_id)),
            active_thread_id: Arc::new(Mutex::new(active_thr_id)),
            active_turn_cancel: Arc::new(Mutex::new(None)),
            chat_turns: ChatTurns::default(),
            chat_rounds: ChatRounds::default(),
            loop_config: Arc::new(Mutex::new(LoopControlConfig::default())),
            queue_recovery_on_startup: queue_recovery_on_startup.clone(),
            push_history: Arc::new(Mutex::new(Vec::new())),
            model_gateway: Arc::new(Mutex::new(ModelGateway::new(effective_hosts))),
            live_adapters: Arc::new(Mutex::new(BTreeMap::new())),
            account_vault: Arc::new(Mutex::new(account_vault)),
            quota_registry: Arc::new(Mutex::new(quota_registry)),
            hyperdive,
            pty_host,
            checkpoint_ledger: Arc::new(Mutex::new(checkpoint_ledger)),
            ignored_backups,
            questions_open: AtomicUsize::new(0),
            voice,
            browser,
            preview: PreviewRuntime::default(),
            control_port: AtomicU16::new(0),
            arena: ArenaRuntime::default(),
            desktop_gate: DesktopGate::default(),
            capsule,
            logins: crate::account_login_runtime::AccountLogins::default(),
            event_tx,
            control_tx,
            emit_order: Arc::new(Mutex::new(())),
            pty_tx,
            seq_counter: AtomicU64::new(latest_persisted_seq.saturating_add(1)),
            shutting_down: AtomicBool::new(false),
            undone_scopes: Mutex::new(BTreeSet::new()),
            bearer_token: cfg.bearer_token,
        });
        let voice_events = Arc::downgrade(&state);
        state.voice.attach_event_sink(move |payload| {
            if let Some(state) = voice_events.upgrade() {
                state.emit_push("voice_engine_state", payload);
            }
        });
        if !recovered_on_startup.is_empty() {
            state.emit_push_in_lane(
                OutboxLane::Control,
                "kernel_unresolved_updated",
                json!({
                    "recovered_on_startup": recovered_on_startup,
                    "auto_replay": false
                }),
            );
        }
        if !queue_recovery_on_startup.paused_after_crash.is_empty() {
            state.emit_push_in_lane(
                OutboxLane::Control,
                "queue_recovery_paused",
                json!({
                    "paused_after_crash": queue_recovery_on_startup.paused_after_crash,
                    "completed_from_history": queue_recovery_on_startup.completed_from_history,
                    "auto_replay": false
                }),
            );
        }
        state.hydrate_partner_for_workspace(&init_partner_ws_id);
        state.sync_workspace_governance(&init_partner_ws_id);
        desktop_gate::register_estop_release_hook(&state);
        workbench_runtime::spawn_checkpoint_expiry(&state);
        Ok(state)
    }

    pub fn blocked_loopback_ports(&self) -> Vec<u16> {
        let mut ports = self.preview.blocked_ports();
        let ctrl = self.control_port.load(Ordering::SeqCst);
        if ctrl != 0 && !ports.contains(&ctrl) {
            ports.push(ctrl);
        }
        ports
    }

    pub fn workspace_freeze_status(&self) -> WorkspaceFreezeStatus {
        match self.active_freeze.lock() {
            Ok(guard) => match &*guard {
                Some(active) => WorkspaceFreezeStatus {
                    active: true,
                    boundary_dir: Some(active.boundary_dir.display().to_string()),
                    acquired_at_ms: Some(active.acquired_at_ms),
                },
                None => WorkspaceFreezeStatus {
                    active: false,
                    boundary_dir: None,
                    acquired_at_ms: None,
                },
            },
            Err(_) => WorkspaceFreezeStatus {
                active: false,
                boundary_dir: None,
                acquired_at_ms: None,
            },
        }
    }

    pub fn verify_workspace_target(
        &self,
        ws_root: &Path,
        raw_target: &Path,
        is_unlink_or_move_source: bool,
    ) -> Result<(), FreezeError> {
        let candidate = if raw_target.is_absolute() {
            raw_target.to_path_buf()
        } else {
            ws_root.join(raw_target)
        };
        self.workspace_boundary(ws_root)?
            .verify_write_target(&candidate, is_unlink_or_move_source)?;
        if let Ok(guard) = self.active_freeze.lock() {
            if let Some(ref active) = *guard {
                active
                    .boundary
                    .verify_write_target(&candidate, is_unlink_or_move_source)?;
            }
        }
        Ok(())
    }

    pub fn sync_wal_mirror(&self, id: &ActionId) {
        let stored = self
            .kernel_store
            .lock()
            .ok()
            .and_then(|s| s.get_intent(id).ok().flatten());
        let epoch = self
            .kernel_store
            .lock()
            .ok()
            .and_then(|s| s.current_epoch().ok());
        if let Ok(mut wal) = self.action_wal.lock() {
            if let Some(ep) = epoch {
                wal.set_current_epoch(ep);
            }
            if let Some(rec) = stored {
                wal.upsert_persisted_record(rec.into());
            }
        }
    }

    pub fn verify_token(&self, headers: &HeaderMap, query_token: Option<&str>) -> bool {
        if let Some(raw) = headers.get("authorization").and_then(|v| v.to_str().ok()) {
            if let Some(provided) = raw.strip_prefix("Bearer ") {
                if constant_time_eq(provided.as_bytes(), self.bearer_token.as_bytes()) {
                    return true;
                }
            }
        }
        if let Some(q) = query_token {
            return constant_time_eq(q.as_bytes(), self.bearer_token.as_bytes());
        }
        false
    }

    pub fn emit_push(&self, event_type: &str, payload: Value) -> StudioPushEvent {
        self.emit_push_in_lane(OutboxLane::Telemetry, event_type, payload)
    }

    pub fn emit_push_in_lane(
        &self,
        lane: OutboxLane,
        event_type: &str,
        payload: Value,
    ) -> StudioPushEvent {
        crate::event_stream::emit(self, lane, event_type, payload)
    }

    pub(crate) fn announce_queue(&self, ws_id: &str, thr_id: &str, action: &str, queue_id: &str) {
        self.emit_push(
            "thread_queue_updated",
            json!({"workspace_id": ws_id, "thread_id": thr_id, "action": action, "queue_id": queue_id}),
        );
    }

    pub fn active_scope(&self) -> (String, String) {
        let ws = self
            .active_workspace_id
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let thr = self
            .active_thread_id
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        (ws, thr)
    }

    pub fn hydrate_projection_for_scope(&self, workspace_id: &str, thread_id: &str) {
        let (msgs, queue_ids) = self
            .kernel_store
            .lock()
            .map(|s| {
                (
                    s.list_messages(workspace_id, thread_id).unwrap_or_default(),
                    s.list_thread_queue(workspace_id, thread_id)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|q| q.queue_id)
                        .collect::<Vec<_>>(),
                )
            })
            .unwrap_or_default();
        if let Ok(mut proj) = self.session_projection.lock() {
            proj.hydrate_from_persisted(
                workspace_id,
                thread_id,
                msgs.iter().map(stored_to_session_msg).collect(),
                queue_ids,
            );
        }
    }

    pub fn hydrate_partner_for_workspace(&self, workspace_id: &str) {
        let saved_json = self
            .kernel_store
            .lock()
            .ok()
            .and_then(|s| s.get_partner_workspace_state(workspace_id).ok().flatten());
        if let Ok(mut orch) = self.orchestrator.lock() {
            if let Some(snap) = saved_json
                .as_deref()
                .and_then(|raw| serde_json::from_str::<PartnerStateSnapshot>(raw).ok())
            {
                orch.restore_from_snapshot(snap);
            } else {
                *orch = PartnerOrchestrator::default();
            }
        }
    }

    pub fn persist_partner_for_workspace(&self, workspace_id: &str) -> Result<(), String> {
        let snap = self
            .orchestrator
            .lock()
            .map(|o| o.snapshot())
            .map_err(|_| "orchestrator_lock_poisoned".to_string())?;
        let raw = serde_json::to_string(&snap).map_err(|e| format!("serialize_partner:{e}"))?;
        let mut store = self
            .kernel_store
            .lock()
            .map_err(|_| "kernel_store_lock_poisoned".to_string())?;
        store
            .save_partner_workspace_state(workspace_id, &raw, now_epoch_ms())
            .map_err(|e| format!("save_partner_state:{e}"))
    }

    pub fn workspace_root_for(&self, workspace_id: &str) -> Result<PathBuf, String> {
        // RATIONALE: SN-BUG-010 — an unresolved workspace must fail, never fall back to the startup project.
        let root = self
            .kernel_store
            .lock()
            .map_err(|_| "kernel_store_lock_poisoned".to_string())?
            .get_workspace(workspace_id)
            .map_err(|e| e.to_string())?
            .map(|w| PathBuf::from(w.root_path))
            .ok_or_else(|| format!("workspace_not_found:{workspace_id}"))?;
        validate_safe_workspace_dir(&root)?;
        if !root.is_dir() {
            return Err(format!("workspace_dir_missing:{}", root.display()));
        }
        // Security invariant: every turn and every Git call starts here, so the project's repository is on record before a model has worked in it.
        repo_identity::remember(&root, &repository_runtime::records_file(&self.data_dir));
        repository_runtime::auto_record_initial_identity(&root, &self.data_dir);
        Ok(root)
    }

    pub fn active_workspace_root(&self) -> Result<PathBuf, String> {
        self.workspace_root_for(&self.active_scope().0)
    }

    pub(crate) fn workspace_boundary(&self, ws_root: &Path) -> Result<FreezeBoundary, FreezeError> {
        if ws_root == self.workspace_root {
            return Ok(self.base_boundary.clone());
        }
        FreezeBoundary::acquire(ws_root, generate_owner_token_hex()?)
    }

    pub(crate) fn memory_repo_id_for(&self, workspace_id: &str) -> Result<String, String> {
        let workspaces = self
            .kernel_store
            .lock()
            .map_err(|_| "kernel_store_lock_poisoned".to_string())?
            .list_workspaces()
            .map_err(|e| e.to_string())?;
        let current = workspaces
            .iter()
            .find(|w| w.workspace_id == workspace_id)
            .ok_or_else(|| format!("workspace_not_found:{workspace_id}"))?;
        let name = workspace_repo_id(Path::new(&current.root_path));
        // RATIONALE: the oldest project keeps the bare folder name so existing memories stay reachable.
        let owner = workspaces
            .iter()
            .filter(|w| workspace_repo_id(Path::new(&w.root_path)) == name)
            .min_by_key(|w| (w.created_at_ms, w.workspace_id.as_str()));
        if owner.is_some_and(|w| w.workspace_id == workspace_id) {
            Ok(name)
        } else {
            Ok(format!("{name}@{workspace_id}"))
        }
    }

    pub fn sync_workspace_governance(&self, workspace_id: &str) {
        let now = now_epoch_ms();
        let Ok(ws_root) = self.workspace_root_for(workspace_id) else {
            return;
        };

        if let Ok(disk_skills) = load_workspace_skills_from_dir(&ws_root, now) {
            if let Ok(mut store) = self.kernel_store.lock() {
                for mut sk in disk_skills {
                    if let Ok(Some(existing)) = store.get_governed_skill(workspace_id, &sk.skill_id)
                    {
                        let same_body = existing.approved_body_sha256.as_deref()
                            == Some(sk.body_sha256.as_str());
                        if same_body && existing.status == "enabled" {
                            sk.status = SkillGovernanceState::Enabled;
                            sk.approved_body_sha256 = existing.approved_body_sha256;
                        } else if (existing.status == "disabled" || existing.status == "rejected")
                            && existing.body_sha256 == sk.body_sha256
                        {
                            sk.status = SkillGovernanceState::parse(&existing.status);
                        }
                        sk.created_at_ms = existing.created_at_ms;
                    }
                    let _ =
                        store.upsert_governed_skill(&governed_skill_to_stored(workspace_id, &sk));
                }
            }
        }

        let enabled_packs: Vec<MethodPackV1> = self
            .kernel_store
            .lock()
            .map(|s| {
                s.list_governed_method_packs(workspace_id)
                    .unwrap_or_default()
            })
            .unwrap_or_default()
            .into_iter()
            .filter(|p| {
                !p.is_builtin
                    && p.status == "enabled"
                    && p.approved_body_sha256.as_deref() == Some(p.body_sha256.as_str())
            })
            .filter_map(|p| serde_json::from_str::<MethodPackV1>(&p.pack_json).ok())
            .collect();
        if let Ok(mut orch) = self.orchestrator.lock() {
            for pack in enabled_packs {
                let _ = orch.register_method_pack(pack);
            }
        }
    }

    pub fn valid_roles_and_tools(
        &self,
    ) -> (
        std::collections::BTreeSet<String>,
        std::collections::BTreeSet<String>,
    ) {
        let roles = self
            .orchestrator
            .lock()
            .map(|o| {
                o.roster()
                    .iter()
                    .map(|b| b.id.as_str().to_string())
                    .collect()
            })
            .unwrap_or_default();
        let tools = KNOWN_TOOL_IDS.iter().map(|t| (*t).to_string()).collect();
        (roles, tools)
    }

    pub fn always_on_policy_text(&self, workspace_id: &str) -> String {
        self.workspace_root_for(workspace_id)
            .ok()
            .and_then(|root| fs::read_to_string(root.join("policies/AGENTS.md")).ok())
            .unwrap_or_default()
    }

    pub fn trigger_control_stop(&self, reason: &str) -> StudioPushEvent {
        // CONCURRENCY: avoid blocking control-lane stop on busy daemon/adapter mutexes.
        if let Ok(mut act) = self.active_turn_cancel.try_lock() {
            if let Some(ctrl) = act.take() {
                ctrl.cancel_flag.store(true, Ordering::SeqCst);
                if let Ok(mut proj) = self.session_projection.try_lock() {
                    let _ = proj.cancel_active_or_queued(
                        &ctrl.workspace_id,
                        &ctrl.thread_id,
                        Some(&ctrl.request_id),
                        Some(true),
                    );
                }
            }
        }
        self.chat_turns.stop_discarded();
        self.voice.stop_speaking(ACTIVE_REQUEST_TARGET);
        let adapters: Vec<Arc<PersistentStdioModelAdapter>> = self
            .live_adapters
            .try_lock()
            .map(|map| map.values().cloned().collect())
            .unwrap_or_default();
        for adapter in adapters {
            adapter.terminate_active_group();
        }
        self.emit_push_in_lane(
            OutboxLane::Control,
            "control_stop",
            json!({
                "reason": reason,
                "estop_engaged": self.estop.is_engaged(),
                "estop_epoch": self.estop.current_epoch()
            }),
        )
    }

    pub fn shutdown_live_adapters(&self) {
        if let Ok(mut map) = self.live_adapters.lock() {
            for adapter in map.values() {
                adapter.shutdown();
            }
            map.clear();
        }
        let _ = self.hyperdive.stop_daemon();
        self.pty_host.close_all();
        self.voice.shutdown();
        // Close only the active browser in a live Studio session. Permanent shutdown also joins its workers.
        if self.shutting_down.load(Ordering::SeqCst) {
            self.browser.shutdown();
        } else {
            self.browser.close();
        }
    }
}

#[derive(Debug)]
pub struct StudioServerHandle {
    pub local_addr: SocketAddr,
    shutdown_tx: Option<oneshot::Sender<()>>,
    state: Arc<StudioAppState>,
}

impl StudioServerHandle {
    pub fn shutdown(mut self) {
        self.state.shutting_down.store(true, Ordering::SeqCst);
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        // CONCURRENCY: the process may end right after this returns, so the sign-in programs are ended here and not in the background cleanup.
        self.state.logins.end_all();
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct AuthQuery {
    pub(crate) token: Option<String>,
    #[serde(default)]
    last_seq: u64,
}

#[derive(Debug, Deserialize)]
struct MemorySearchQuery {
    q: Option<String>,
    token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ChatSendBody {
    text: String,
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    thread_id: Option<String>,
    #[serde(default)]
    turn_epoch: Option<u64>,
    #[serde(default)]
    claim_token: Option<String>,
    #[serde(default)]
    bot_id: Option<String>,
    #[serde(default)]
    target_bot_ids: Vec<String>,
    #[serde(default)]
    bot_source: Option<String>,
    #[serde(default)]
    chain_hop: u32,
    #[serde(default)]
    reply_to_message_id: Option<String>,
    #[serde(default)]
    question_id: Option<String>,
    #[serde(default)]
    quoted_question_snapshot: Option<String>,
    #[serde(default)]
    selected_choice: Option<String>,
    #[serde(default = "default_channel")]
    channel: String,
    #[serde(default = "default_assist")]
    assist: PartnerAssistSelection,
    #[serde(default = "default_provider")]
    provider: String,
    #[serde(default = "default_model")]
    model_id: String,
    #[serde(default)]
    account_slot: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    unattended: bool,
    #[serde(default)]
    root_task_id: Option<String>,
    #[serde(default)]
    estimated_cost_units: Option<u64>,
    #[serde(default)]
    auto_speak: bool,
    #[serde(default)]
    attachments: Vec<String>,
    #[serde(default)]
    follow_bot_binding: bool,
}

impl ChatSendBody {
    fn into_ask(self, text: String) -> ChatAsk {
        ChatAsk {
            text,
            target_bot_ids: self.target_bot_ids,
            bot_id: self.bot_id,
            bot_source: self.bot_source,
            chain_hop: self.chain_hop,
            reply_to_message_id: self.reply_to_message_id,
            question_id: self.question_id,
            quoted_question_snapshot: self.quoted_question_snapshot,
            selected_choice: self.selected_choice,
            channel: self.channel,
            assist: self.assist,
            provider: self.provider,
            model_id: self.model_id,
            account_slot: self.account_slot,
            effort: self.effort,
            unattended: self.unattended,
            root_task_id: self.root_task_id,
            estimated_cost_units: self.estimated_cost_units,
            auto_speak: self.auto_speak,
            attachments: self.attachments,
            claim_token: self.claim_token,
            expected_epoch: self.turn_epoch,
            follow_bot_binding: self.follow_bot_binding,
            follows_user_message: false,
        }
    }
}

fn default_channel() -> String {
    "text".to_string()
}

pub(crate) fn default_provider() -> String {
    "auto".to_string()
}

pub(crate) fn default_model() -> String {
    String::new()
}

pub(crate) fn default_assist() -> PartnerAssistSelection {
    PartnerAssistSelection::verbatim_only()
}

#[derive(Debug, Deserialize)]
struct MemoryAddBody {
    item_id: String,
    entity_key: String,
    body: String,
    #[serde(default = "default_mem_kind")]
    kind: String,
    #[serde(default)]
    supersedes_item_id: Option<String>,
}

fn default_mem_kind() -> String {
    "verified_fact".to_string()
}

#[derive(Debug, Deserialize)]
struct MemoryUnsayBody {
    item_id: String,
    #[serde(default = "default_unsay_reason")]
    reason: String,
}

fn default_unsay_reason() -> String {
    "user_requested_delete".to_string()
}

#[derive(Debug, Serialize)]
struct BootstrapPayload {
    schema_version: u32,
    north_star_mission: &'static str,
    product_verdict: &'static str,
    release_auth: &'static str,
    workspace_root: String,
    repo_id: String,
    estop_engaged: bool,
    estop_epoch: u64,
    current_lease_epoch: u64,
    recovered_on_startup: Vec<String>,
    unresolved_intents: Vec<StoredIntent>,
    workspace_freeze: WorkspaceFreezeStatus,
    roster: Vec<BotProfile>,
    known_tools: Vec<String>,
    team_default_bot: String,
    billing_policy: String,
    active_overlay: Option<ModelOverlay>,
    partner_state: PartnerStateSnapshot,
    method_packs: Vec<MethodPackV1>,
    approvals: Vec<ApprovalTicket>,
    governed_skills: Vec<GovernedSkill>,
    governed_method_packs: Vec<GovernedMethodPack>,
    context_bill: ContextBillReport,
    official_clis: OfficialCliInventory,
    accounts: Vec<AccountSlotView>,
    passive_cli_invocations: u64,
    voice_assets: ExternalVoiceAssets,
    hyperdive_isolated: bool,
    hyperdive_bin_available: bool,
    hyperdive_halted: bool,
    hyperdive_settings: desktop_gate::HyperDiveSettings,
    active_workspace_id: String,
    active_thread_id: String,
    active_turn_epoch: u64,
    turn_busy: bool,
    workspaces: Vec<StoredWorkspace>,
    threads: Vec<StoredThread>,
    thread_queue: Vec<StoredQueueItem>,
    queue_recovery_on_startup: QueueRecoveryReport,
    messages: Vec<StudioMessage>,
    latest_seq: u64,
}

pub fn build_studio_router(state: Arc<StudioAppState>) -> Router {
    Router::new()
        .merge(crate::host_access::routes())
        .merge(crate::operation_log::routes())
        .merge(loop_control::routes())
        .merge(workbench_runtime::routes())
        .merge(repository_runtime::routes())
        .merge(crate::storage_runtime::routes())
        .merge(arena_runtime::routes())
        .merge(crate::project_center_runtime::routes())
        .merge(crate::efficiency_runtime::routes())
        .merge(crate::desktop_permissions::routes())
        .merge(crate::account_login_runtime::routes())
        .merge(crate::shell_identity::routes())
        .merge(crate::schedule_runtime::routes())
        .merge(crate::schedule_advice::routes())
        .merge(crate::quit_readiness::routes())
        .merge(voice_runtime::routes())
        .merge(browser_runtime::routes())
        .merge(desktop_gate::routes())
        .merge(preview_runtime::routes())
        .merge(crate::capsule_runtime::routes())
        .route("/", get(serve_index))
        .route("/assets/{*path}", get(serve_asset))
        .route("/api/health", get(api_health))
        .route("/api/bootstrap", get(api_bootstrap))
        .route("/api/kernel/unresolved", get(api_kernel_unresolved))
        .route(
            "/api/kernel/unresolved/resolve",
            post(api_kernel_unresolved_resolve),
        )
        .route(
            "/api/kernel/budget",
            get(api_kernel_budget_list).post(api_kernel_budget_set),
        )
        .route("/api/kernel/outbox", get(api_kernel_outbox))
        .route("/api/kernel/egress", get(api_kernel_egress_status))
        .route("/api/kernel/egress/check", post(api_kernel_egress_check))
        .route("/api/kernel/events", get(api_kernel_events))
        .route("/api/kernel/control/stop", post(api_kernel_control_stop))
        .route(
            "/api/workspace/freeze",
            get(api_workspace_freeze_status).post(api_workspace_freeze),
        )
        .route("/api/workspace/unfreeze", post(api_workspace_unfreeze))
        .route("/api/workspace/write", post(api_workspace_write))
        .route(
            "/api/workspaces",
            get(api_workspaces_list).post(api_workspaces_create),
        )
        .route("/api/workspaces/switch", post(api_workspaces_switch))
        .route(
            "/api/threads",
            get(api_threads_list).post(api_threads_create),
        )
        .route("/api/threads/{thread_id}/select", post(api_thread_select))
        .route("/api/threads/{thread_id}/update", post(api_thread_update))
        .route(
            "/api/threads/{thread_id}",
            axum::routing::delete(api_thread_delete),
        )
        .route(
            "/api/threads/{thread_id}/permission-mode",
            post(api_thread_permission_mode_set),
        )
        .route("/api/bots", get(api_bots_list).post(api_bots_create))
        .route(
            "/api/bots/{bot_id}",
            axum::routing::put(api_bots_update).delete(api_bots_delete),
        )
        .route("/api/approvals", get(api_approvals_list))
        .route("/api/approvals/request", post(api_approvals_request))
        .route(
            "/api/approvals/{approval_id}/allow_once",
            post(api_approvals_allow_once),
        )
        .route(
            "/api/approvals/{approval_id}/allow_always",
            post(api_approvals_allow_always_forbidden),
        )
        .route(
            "/api/approvals/{approval_id}/reject",
            post(api_approvals_reject),
        )
        .route("/api/skills", get(api_skills_list))
        .route("/api/skills/stage", post(api_skills_stage))
        .route("/api/skills/context-bill", get(api_skills_context_bill))
        .route("/api/skills/{skill_id}/approve", post(api_skills_approve))
        .route("/api/skills/{skill_id}/disable", post(api_skills_disable))
        .route("/api/method-packs/governed", get(api_method_packs_governed))
        .route("/api/method-packs/stage", post(api_method_packs_stage))
        .route(
            "/api/method-packs/{pack_id}/approve",
            post(api_method_packs_approve),
        )
        .route(
            "/api/method-packs/{pack_id}/disable",
            post(api_method_packs_disable),
        )
        .route("/api/threads/{thread_id}/fork", post(api_thread_fork))
        .route(
            "/api/threads/{thread_id}/messages/{message_id}/edit",
            post(api_thread_message_edit),
        )
        .route(
            "/api/threads/{thread_id}/messages/{message_id}/regenerate",
            post(api_thread_message_regenerate),
        )
        .route("/api/chat/send", post(api_chat_send))
        .route(
            "/api/workspace/files",
            get(attachments_runtime::api_workspace_files),
        )
        .route(
            "/api/attachments",
            post(attachments_runtime::api_attachments_upload).layer(
                axum::extract::DefaultBodyLimit::max(attachments_runtime::MAX_ATTACHMENT_BYTES + 1),
            ),
        )
        .route(
            "/api/attachments/{attachment_id}",
            get(attachments_runtime::api_attachment_get),
        )
        .route(
            "/api/gateway/policy",
            get(api_gateway_policy_get).post(api_gateway_policy_set),
        )
        .route(
            "/api/gateway/verify-receipt",
            post(api_gateway_verify_receipt),
        )
        .route(
            "/api/gateway/custom-api",
            get(api_gateway_custom_api_get).post(api_gateway_custom_api_set),
        )
        .route(
            "/api/accounts",
            get(api_accounts_list).post(api_accounts_create),
        )
        .route(
            "/api/accounts/{slot_id}",
            axum::routing::delete(api_accounts_delete),
        )
        .route(
            "/api/accounts/{slot_id}/refresh-models",
            post(api_accounts_refresh_models),
        )
        .route("/api/quota", get(api_quota_get))
        .route("/api/quota/ingest", post(api_quota_ingest))
        .route("/api/quota/refresh", post(api_quota_refresh))
        .route(
            "/api/gateway/attribute-failure",
            post(api_gateway_attribute_failure),
        )
        .route("/api/partner/state", get(api_partner_state))
        .route("/api/partner/method-packs", get(api_partner_method_packs))
        .route("/api/partner/preferences", post(api_partner_preferences))
        .route(
            "/api/partner/proposals/reject",
            post(api_partner_reject_proposal),
        )
        .route("/api/partner/decisions", post(api_partner_record_decision))
        .route(
            "/api/partner/decisions/pivot",
            post(api_partner_pivot_decision),
        )
        .route(
            "/api/partner/approvals/grant",
            post(api_partner_grant_approval),
        )
        .route(
            "/api/partner/approvals/consume",
            post(api_partner_consume_approval),
        )
        .route(
            "/api/partner/verifier-override",
            post(api_partner_verifier_override),
        )
        .route(
            "/api/partner/roster/upgrade-legacy",
            post(api_partner_upgrade_legacy_roster),
        )
        .route("/api/chat/group-turn", post(api_chat_group_turn))
        .route("/api/chat/side-note", post(crate::side_note::api_side_note))
        .route("/api/chat/cancel", post(api_chat_cancel))
        .route(
            "/api/routing/team-default",
            get(api_routing_team_default_get).post(api_routing_team_default_set),
        )
        .route(
            "/api/threads/{thread_id}/group-mode",
            post(api_thread_group_mode),
        )
        .route(
            "/api/threads/{thread_id}/handoff/confirm",
            post(api_thread_handoff_confirm),
        )
        .route(
            "/api/threads/{thread_id}/handoff/dismiss",
            post(api_thread_handoff_dismiss),
        )
        .route(
            "/api/chat/queue",
            get(api_chat_queue_list).post(api_chat_queue_add),
        )
        .route(
            "/api/chat/queue/{queue_id}",
            axum::routing::delete(api_chat_queue_cancel),
        )
        .route(
            "/api/chat/queue/{queue_id}/dispatch",
            post(api_chat_queue_dispatch),
        )
        .route("/api/chat/steer", post(api_chat_steer))
        .route("/api/hyperdive/doctor", get(api_hyperdive_doctor))
        .route("/api/hyperdive/status", get(api_hyperdive_status))
        .route("/api/hyperdive/start", post(api_hyperdive_start))
        .route("/api/hyperdive/stop", post(api_hyperdive_stop))
        .route(
            "/api/hyperdive/front-window",
            get(api_hyperdive_front_window),
        )
        .route("/api/hyperdive/observe", post(api_hyperdive_observe))
        .route("/api/pty/spawn", post(api_pty_spawn))
        .route("/api/pty/write", post(api_pty_write))
        .route("/api/pty/raw-input", post(api_pty_raw_input))
        .route("/api/pty/read", get(api_pty_read))
        .route("/api/pty/close", post(api_pty_close))
        .route("/api/memory/search", get(api_memory_search))
        .route("/api/memory/add", post(api_memory_add))
        .route("/api/memory/unsay", post(api_memory_unsay))
        .route("/api/memory/export", post(api_memory_export))
        .route(
            "/api/memory/overview",
            get(memory_runtime::api_memory_overview),
        )
        .route(
            "/api/memory/recall-trace",
            get(memory_runtime::api_memory_recall_trace),
        )
        .route("/api/memory/trust", post(memory_runtime::api_memory_trust))
        .route(
            "/api/memory/cross-repo",
            post(memory_runtime::api_memory_cross_repo),
        )
        .route(
            "/api/memory/import",
            post(memory_runtime::api_memory_import),
        )
        .route("/api/git/status", get(api_git_status))
        .route("/api/git/checkpoint", post(api_git_checkpoint))
        .route("/api/git/undo", post(api_git_undo))
        .route("/api/review/verify", post(api_review_verify))
        .route(
            "/api/review/run-cross-vendor",
            post(review_runtime::api_review_run_cross_vendor),
        )
        .route("/api/review/ledger", get(review_runtime::api_review_ledger))
        .route(
            "/api/review/auto",
            get(crate::auto_review::api_auto_review_get)
                .post(crate::auto_review::api_auto_review_set),
        )
        .route(
            "/api/review/auto/run-now",
            post(crate::auto_review::api_auto_review_run_now),
        )
        .route("/mcp", post(mcp_runtime::api_mcp_server))
        .route("/api/mcp/token", get(mcp_runtime::api_mcp_token))
        .route(
            "/api/mcp/confirmations",
            get(mcp_runtime::api_mcp_confirmations),
        )
        .route(
            "/api/mcp/memory-writes",
            get(mcp_runtime::api_mcp_memory_writes),
        )
        .route(
            "/api/mcp/memory/proposals",
            get(mcp_runtime::api_mcp_memory_proposals),
        )
        .route(
            "/api/mcp/memory/proposals/approve",
            post(mcp_runtime::api_mcp_memory_proposal_approve),
        )
        .route(
            "/api/mcp/memory/proposals/reject",
            post(mcp_runtime::api_mcp_memory_proposal_reject),
        )
        .route(
            "/api/mcp/upstreams",
            post(mcp_runtime::api_mcp_upstream_register),
        )
        .route(
            "/api/mcp/upstreams/call",
            post(mcp_runtime::api_mcp_upstream_call),
        )
        .route(
            "/api/mcp/upstreams/confirm",
            post(mcp_runtime::api_mcp_upstream_confirm),
        )
        .route(
            "/api/mcp/upstreams/revoke",
            post(mcp_runtime::api_mcp_upstream_revoke),
        )
        .route(
            "/api/preview/target",
            get(preview_runtime::api_preview_target),
        )
        .route(
            "/api/workspace/source",
            get(preview_runtime::api_workspace_source),
        )
        .route("/api/signing/status", get(api_signing_status))
        .route("/ws", get(api_ws))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::operation_log::observe,
        ))
        .layer(axum::middleware::from_fn(crate::free_workers::keep))
        .with_state(state)
}

pub async fn spawn_studio_server(
    bind: LoopbackBindAddr,
    state: Arc<StudioAppState>,
) -> Result<StudioServerHandle, String> {
    let listener = TcpListener::bind(bind.addr())
        .await
        .map_err(|e| format!("bind_loopback_failed:{e}"))?;
    let local_addr = listener
        .local_addr()
        .map_err(|e| format!("local_addr_failed:{e}"))?;
    state
        .control_port
        .store(local_addr.port(), Ordering::SeqCst);
    state.browser.block_control_port(local_addr.port());
    crate::capsule_runtime::follow_hyperdive(&state, local_addr.port());
    crate::auto_review::resume_waits(&state);
    let router = build_studio_router(state.clone());
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let handle_state = Arc::clone(&state);
    let (preview_stop, preview_stopped) = oneshot::channel::<()>();
    // RATIONALE: the studio works without previews, so a failed preview port is reported by /api/preview/target instead of stopping startup.
    let _ = preview_runtime::spawn_preview_server(
        Arc::clone(&state),
        local_addr.port(),
        preview_stopped,
    )
    .await;

    tokio::spawn(async move {
        let _preview_stop = preview_stop;
        let server = axum::serve(listener, router).with_graceful_shutdown(async {
            let _ = shutdown_rx.await;
        });
        let _ = server.await;
        state.shutdown_live_adapters();
    });

    Ok(StudioServerHandle {
        local_addr,
        shutdown_tx: Some(shutdown_tx),
        state: handle_state,
    })
}

async fn api_health(State(state): State<Arc<StudioAppState>>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "estop_engaged": state.estop.is_engaged(),
        "estop_epoch": state.estop.current_epoch(),
        "product_verdict": "UNVERIFIED",
        "release_auth": "CONDITIONS_NOT_MET"
    }))
}

async fn api_bootstrap(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (roster, partner_state, method_packs) = state
        .orchestrator
        .lock()
        .map(|o| {
            (
                o.roster().to_vec(),
                o.snapshot(),
                o.list_method_packs().into_iter().cloned().collect(),
            )
        })
        .unwrap_or_else(|_| {
            let def = PartnerOrchestrator::default();
            (
                def.roster().to_vec(),
                def.snapshot(),
                def.list_method_packs().into_iter().cloned().collect(),
            )
        });
    let (active_workspace_id, active_thread_id) = state.active_scope();
    let (active_turn_epoch, turn_busy) = state
        .session_projection
        .lock()
        .map(|p| (p.state().active_turn_epoch, p.is_busy()))
        .unwrap_or((1, false));
    let active_root_display = state
        .active_workspace_root()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let active_repo_id = state
        .memory_repo_id_for(&active_workspace_id)
        .unwrap_or_default();
    let latest_seq = state.seq_counter.load(Ordering::SeqCst).saturating_sub(1);
    let hyperdive_bin_available = state.hyperdive_bin.as_ref().is_some_and(|p| p.is_file());
    let (
        current_lease_epoch,
        team_default_bot,
        billing_policy,
        active_overlay,
        unresolved_intents,
        workspaces,
        threads,
        messages,
        thread_queue,
        approvals,
        governed_skills,
        governed_method_packs,
    ) = state
        .kernel_store
        .lock()
        .map(|s| {
            let overlay = s
                .get_active_model_overlay_json()
                .ok()
                .flatten()
                .and_then(|raw| serde_json::from_str::<ModelOverlay>(&raw).ok());
            let now = now_epoch_ms();
            let raw_approvals = s
                .list_approval_tickets(&active_workspace_id, &active_thread_id)
                .unwrap_or_default()
                .into_iter()
                .map(|t| stored_to_approval_ticket(t, now))
                .collect::<Vec<_>>();
            let raw_skills = s
                .list_governed_skills(&active_workspace_id)
                .unwrap_or_default()
                .into_iter()
                .filter_map(available_governed_skill)
                .collect::<Vec<_>>();
            let raw_packs = s
                .list_governed_method_packs(&active_workspace_id)
                .unwrap_or_default()
                .into_iter()
                .filter_map(stored_to_governed_method_pack)
                .collect::<Vec<_>>();
            (
                s.current_epoch().map_or(1, |e| e.0),
                s.get_team_default_bot()
                    .unwrap_or_else(|_| "partner".to_string()),
                s.get_billing_policy()
                    .unwrap_or_else(|_| "subscription_only".to_string()),
                overlay,
                s.list_unresolved_or_unknown().unwrap_or_default(),
                s.list_workspaces().unwrap_or_default(),
                s.list_threads(&active_workspace_id, false)
                    .unwrap_or_default(),
                s.list_messages(&active_workspace_id, &active_thread_id)
                    .unwrap_or_default()
                    .into_iter()
                    .map(StudioMessage::from)
                    .collect::<Vec<_>>(),
                s.list_thread_queue(&active_workspace_id, &active_thread_id)
                    .unwrap_or_default(),
                raw_approvals,
                raw_skills,
                raw_packs,
            )
        })
        .unwrap_or((
            1,
            "partner".to_string(),
            "subscription_only".to_string(),
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ));
    let (valid_roles, valid_tools) = state.valid_roles_and_tools();
    let always_on = state.always_on_policy_text(&active_workspace_id);
    let assembled_skills = governed_skills
        .iter()
        .filter(|s| s.status == SkillGovernanceState::Enabled)
        .map(|s| s.body.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    let assembled_ctx = if assembled_skills.is_empty() {
        always_on.clone()
    } else {
        format!("{always_on}\n\n{assembled_skills}")
    };
    let context_bill = evaluate_context_bill(
        &always_on,
        &governed_skills,
        &valid_roles,
        &valid_tools,
        &assembled_ctx,
    );

    let (accounts, passive_cli_invocations) = state
        .account_vault
        .lock()
        .map(|v| (v.list_accounts(), v.external_cli_invocations()))
        .unwrap_or_default();
    let payload = BootstrapPayload {
            schema_version: 1,
            north_star_mission: "让每个人都能以尽可能少的资源，借助人类共同积累的智慧和持续进步的 AI，把自己的想法变成现实，并始终拥有决定自己未来的权利。",
            product_verdict: "UNVERIFIED",
            release_auth: "CONDITIONS_NOT_MET",
            workspace_root: active_root_display,
            repo_id: active_repo_id,
            estop_engaged: state.estop.is_engaged(),
            estop_epoch: state.estop.current_epoch(),
            current_lease_epoch,
            recovered_on_startup: state.recovered_on_startup.clone(),
            unresolved_intents,
            workspace_freeze: state.workspace_freeze_status(),
            roster,
            known_tools: KNOWN_TOOL_IDS.iter().map(|t| (*t).to_string()).collect(),
            team_default_bot,
            billing_policy,
            active_overlay,
            partner_state,
            method_packs,
            approvals,
            governed_skills,
            governed_method_packs,
            context_bill,
            official_clis: OfficialCliInventory::discover(),
            accounts,
            passive_cli_invocations,
            voice_assets: ExternalVoiceAssets::discover(),
        hyperdive_isolated: true,
        hyperdive_bin_available,
        hyperdive_halted: state.desktop_gate.is_halted(),
        hyperdive_settings: desktop_gate::load_hyperdive_settings(&state),
        active_workspace_id,
        active_thread_id,
        active_turn_epoch,
        turn_busy,
        workspaces,
        threads,
        thread_queue,
        queue_recovery_on_startup: state.queue_recovery_on_startup.clone(),
        messages,
        latest_seq,
    };
    Json(payload).into_response()
}

async fn api_chat_send(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<ChatSendBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let trimmed = body.text.trim().to_string();
    if trimmed.is_empty() && body.attachments.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "empty_prompt"})),
        )
            .into_response();
    }
    if state.estop.is_engaged() {
        return (
            StatusCode::CONFLICT,
            Json(json!({"error": "estop_engaged", "estop_epoch": state.estop.current_epoch()})),
        )
            .into_response();
    }
    let (active_ws_id, active_thr_id) = state.active_scope();
    if let Some(ref req_ws) = body.workspace_id {
        if req_ws != &active_ws_id {
            return (
                StatusCode::CONFLICT,
                Json(json!({
                    "ok": false,
                    "error": "scope_mismatch",
                    "expected_workspace_id": active_ws_id,
                    "got_workspace_id": req_ws
                })),
            )
                .into_response();
        }
    }
    if let Some(ref req_thr) = body.thread_id {
        if req_thr != &active_thr_id {
            return (
                StatusCode::CONFLICT,
                Json(json!({
                    "ok": false,
                    "error": "scope_mismatch",
                    "expected_thread_id": active_thr_id,
                    "got_thread_id": req_thr
                })),
            )
                .into_response();
        }
    }
    let work = execute_chat_turn(
        Arc::clone(&state),
        active_ws_id.clone(),
        active_thr_id.clone(),
        body.into_ask(trimmed),
        TurnRole::default(),
    );
    chat_queue::round(&state, &active_ws_id, &active_thr_id, work).await
}

const IMAGE_ONLY_PROMPT: &str = "（用户只发来图片，没有写文字。）";

pub(crate) struct TurnCheck<'a> {
    pub(crate) ws_id: &'a str,
    pub(crate) thr_id: &'a str,
    pub(crate) text: &'a str,
    pub(crate) provider: &'a str,
    pub(crate) model_id: &'a str,
    pub(crate) account_slot: Option<&'a str>,
    pub(crate) effort: Option<&'a str>,
    pub(crate) unattended: bool,
    pub(crate) root_task_id: Option<&'a str>,
    pub(crate) est_units: u64,
    pub(crate) attachment_ids: &'a [String],
    pub(crate) target_bots: &'a [String],
}

pub(crate) struct TurnReady {
    pub(crate) effort: ReasoningEffort,
    account_slot: Option<String>,
    pub(crate) resolved_slot: Option<(AccountSlotRecord, BTreeMap<String, String>)>,
    pub(crate) provider: String,
    pub(crate) model_id: String,
    attachments: Vec<AttachmentMeta>,
    auto_routed: bool,
}

// Security invariant: a refusal caused by what the client asked for is decided here, and callers that delete messages or stop a running reply must pass this first.
pub(crate) fn check_turn(
    state: &Arc<StudioAppState>,
    check: &TurnCheck<'_>,
) -> Result<TurnReady, Response> {
    if let Some(unknown) = check.target_bots.iter().map(|b| b.trim()).find(|b| {
        !state
            .orchestrator
            .lock()
            .map(|o| o.roster().iter().any(|r| r.id.as_str() == *b))
            .unwrap_or(false)
    }) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": format!("unknown_bot:{unknown}")})),
        )
            .into_response());
    }
    if let Some(root_str) = check.root_task_id {
        if let Ok(root_id) = TaskId::try_new(root_str.to_string()) {
            if let Ok(store) = state.kernel_store.lock() {
                if let Ok(Some(budget)) = store.get_budget(&root_id) {
                    if budget.spent_units.saturating_add(check.est_units) > budget.limit_units {
                        drop(store);
                        if check.unattended {
                            loop_control::stop_thread(
                                state,
                                &loop_scope(
                                    state,
                                    check.ws_id,
                                    check.thr_id,
                                    check.unattended,
                                    check.provider,
                                    check.model_id,
                                    check.account_slot,
                                ),
                                "budget_exhausted",
                            );
                        }
                        return Err((
                            StatusCode::CONFLICT,
                            Json(json!({
                                "ok": false,
                                "error": "root_budget_exhausted",
                                "root_task_id": root_str,
                                "limit_units": budget.limit_units,
                                "spent_units": budget.spent_units,
                                "requested_units": check.est_units
                            })),
                        )
                            .into_response());
                    }
                }
            }
        }
    }
    let effort_str = check.effort.unwrap_or("low");
    let mut parsed_effort = match parse_effort_for_context(effort_str, check.unattended) {
        Ok(e) => e,
        Err(err) => {
            return Err((
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "ok": false,
                    "error": err.code(),
                    "detail": format!("{err:?}")
                })),
            )
                .into_response());
        }
    };
    let mut clean_slot = check
        .account_slot
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let mut requested_provider = check.provider.trim().to_string();
    let mut resolved_model_id = check.model_id.trim().to_string();
    if requested_provider == "local_partner" {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({
                "ok": false,
                "error": "provider_unsupported",
                "provider": "local_partner"
            })),
        )
            .into_response());
    }
    let mut auto_routed = false;
    if clean_slot.is_none() && (requested_provider.is_empty() || requested_provider == "auto") {
        let Some(chosen) =
            crate::schedule_runtime::resolve_auto_route(state, parsed_effort, check.unattended)
        else {
            return Err((
                StatusCode::CONFLICT,
                Json(json!({
                    "ok": false,
                    "error": "no_model_configured"
                })),
            )
                .into_response());
        };
        requested_provider = chosen.provider;
        clean_slot = Some(chosen.account_slot);
        resolved_model_id = chosen.model_id;
        parsed_effort = chosen.effort;
        auto_routed = true;
    }
    let resolved_slot = if let Some(ref slot_id) = clean_slot {
        let lookup = state.account_vault.lock().ok().and_then(|v| {
            v.get_record(slot_id).map(|rec| {
                let _ = v.ensure_isolated_keychain_unlocked(&rec);
                let iso_env = v.isolation_env_for(&rec);
                (rec, iso_env)
            })
        });
        let Some((rec, iso_env)) = lookup else {
            return Err((
                StatusCode::NOT_FOUND,
                Json(json!({
                    "ok": false,
                    "error": "account_slot_not_found",
                    "account_slot": slot_id
                })),
            )
                .into_response());
        };
        if resolved_model_id.is_empty() {
            if let Some(first) = rec.discovered_models.first() {
                resolved_model_id = first.model_id.clone();
            } else if let Some(ref custom) = rec.custom_api {
                resolved_model_id = custom.model_id.trim().to_string();
            }
        }
        if let Ok(quota) = state.quota_registry.lock() {
            if let SlotDispatchDecision::StrictWait {
                account_slot,
                reason,
                reset_epoch_ms,
            } = quota.evaluate_slot_dispatch(
                &rec.slot_id,
                Some(resolved_model_id.as_str()).filter(|m| !m.is_empty()),
                now_epoch_ms(),
            ) {
                return Err((
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(json!({
                        "ok": false,
                        "error": "strict_wait_quota_exhausted",
                        "account_slot": account_slot,
                        "reason": reason,
                        "reset_epoch_ms": reset_epoch_ms,
                        "switched_slot": false,
                        "switched_model": false
                    })),
                )
                    .into_response());
            }
        }
        Some((rec, iso_env))
    } else {
        None
    };
    let effective_provider = resolved_slot
        .as_ref()
        .map(|(rec, _)| rec.vendor.provider_key().to_string())
        .unwrap_or(requested_provider);
    if !matches!(
        effective_provider.as_str(),
        "codex_app_server"
            | "antigravity_acp"
            | "gemini_cli"
            | "claude_stream_json"
            | "custom_api"
            | "official_rest_api"
    ) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({
                "ok": false,
                "error": "provider_unsupported",
                "provider": effective_provider
            })),
        )
            .into_response());
    }
    // Security invariant: attachments are resolved against the provider that will really run; an image the channel cannot take is refused, never dropped.
    let attachments =
        attachments_runtime::prepare_attachments(state, check.attachment_ids, &effective_provider)?;
    if matches!(
        effective_provider.as_str(),
        "codex_app_server" | "antigravity_acp" | "gemini_cli" | "claude_stream_json"
    ) {
        let live_env: BTreeMap<String, String> = std::env::vars().collect();
        if let Err(err) = scan_payload_for_secrets(check.text, &live_env) {
            return Err((
                StatusCode::FORBIDDEN,
                Json(json!({
                    "ok": false,
                    "error": "egress_blocked",
                    "detail": format!("{err:?}")
                })),
            )
                .into_response());
        }
    }
    Ok(TurnReady {
        effort: parsed_effort,
        account_slot: clean_slot,
        resolved_slot,
        provider: effective_provider,
        model_id: resolved_model_id,
        attachments,
        auto_routed,
    })
}

#[derive(Debug, Default)]
struct TurnRole {
    group_mode: Option<GroupChatMode>,
    blind_user_history: Option<Vec<String>>,
}

pub(crate) struct RoutedTurn {
    pub(crate) route: TurnRoute,
    permission_mode: PermissionMode,
}

pub(crate) fn route_turn(
    state: &StudioAppState,
    ws_id: &str,
    thr_id: &str,
    ask: &ChatAsk,
    group_mode: Option<GroupChatMode>,
    before_seq: Option<u64>,
) -> Result<RoutedTurn, Response> {
    let roster = state
        .orchestrator
        .lock()
        .map(|o| o.roster().to_vec())
        .unwrap_or_default();
    let (thread_meta, thread_permission_mode, last_assistant_bot, team_default_bot) = {
        let Ok(store) = state.kernel_store.lock() else {
            return Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "kernel_store_lock_poisoned"})),
            )
                .into_response());
        };
        let thr = match store.get_thread(ws_id, thr_id) {
            Ok(Some(t)) => t,
            Ok(None) => {
                return Err((
                    StatusCode::NOT_FOUND,
                    Json(json!({"ok": false, "error": "thread_not_found"})),
                )
                    .into_response());
            }
            Err(err) => {
                return Err((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"ok": false, "error": err.to_string()})),
                )
                    .into_response());
            }
        };
        // RATIONALE: an edited message is routed as if the replies after it were already gone, because they are by the time it is answered.
        let last_asst = match before_seq {
            None => store.find_last_assistant_bot(ws_id, thr_id).ok().flatten(),
            Some(seq) => store
                .list_messages(ws_id, thr_id)
                .unwrap_or_default()
                .into_iter()
                .rev()
                .find(|m| m.seq < seq && m.role == "assistant")
                .map(|m| m.bot_id),
        };
        let default_bot = store
            .get_team_default_bot()
            .unwrap_or_else(|_| "partner".to_string());
        let write_granted: Vec<String> =
            serde_json::from_str(&thr.write_granted_json).unwrap_or_default();
        let pair_hops: BTreeMap<String, u32> =
            serde_json::from_str(&thr.pair_hops_json).unwrap_or_default();
        let group_mode = group_mode
            .or_else(|| GroupChatMode::parse(&thr.group_mode))
            .unwrap_or(GroupChatMode::Mentions);
        let perm_mode = PermissionMode::parse(&thr.permission_mode).unwrap_or_default();
        let channel_kind = if bot_binding::is_direct(&thr.channel_kind, ask) {
            "direct".to_string()
        } else {
            thr.channel_kind.clone()
        };
        (
            ThreadRoutingMeta {
                channel_kind,
                active_bot_id: thr.active_bot_id,
                has_explicit_owner: thr.has_explicit_owner,
                write_granted,
                group_mode,
                bot_hops_total: thr.bot_hops_total,
                pair_hops,
            },
            perm_mode,
            last_asst,
            default_bot,
        )
    };

    let entrypoint = TurnEntrypoint::parse(&ask.channel);
    let direct_hint = if thread_meta.channel_kind == "direct" {
        ask.bot_id.as_deref()
    } else {
        None
    };
    let route = match resolve_turn(&RoutingInput {
        thread_id: thr_id,
        entrypoint,
        text: &ask.text,
        explicit_targets: &ask.target_bot_ids,
        meta: &thread_meta,
        last_assistant_bot: last_assistant_bot.as_deref(),
        team_default: &team_default_bot,
        roster: &roster,
        bot_source: ask.bot_source.as_deref(),
        chain_hop: ask.chain_hop,
        direct_bot_id: direct_hint,
    }) {
        Ok(r) => r,
        Err(err) => {
            let status = match err {
                RouteError::ChainHopExceeded { .. }
                | RouteError::TotalBotHopsExceeded { .. }
                | RouteError::PairBotHopsExceeded { .. } => StatusCode::CONFLICT,
                _ => StatusCode::BAD_REQUEST,
            };
            return Err(
                (status, Json(json!({"ok": false, "error": err.to_string()}))).into_response(),
            );
        }
    };
    Ok(RoutedTurn {
        route,
        permission_mode: thread_permission_mode,
    })
}

async fn execute_chat_turn(
    state: Arc<StudioAppState>,
    ws_id: String,
    thr_id: String,
    ask: ChatAsk,
    role: TurnRole,
) -> Response {
    let RoutedTurn {
        route,
        permission_mode: thread_permission_mode,
    } = match route_turn(&state, &ws_id, &thr_id, &ask, role.group_mode, None) {
        Ok(routed) => routed,
        Err(resp) => return resp,
    };
    let bot_id = route.bots[0].clone();
    let model = match bot_binding::model_for_bot(&state, &bot_id, &ask) {
        Ok(model) => model,
        Err(resp) => return resp,
    };
    let TurnReady {
        effort: parsed_effort,
        account_slot: clean_slot,
        resolved_slot,
        provider: effective_provider,
        model_id,
        attachments: turn_attachments,
        auto_routed,
    } = match bot_binding::check_bot_turn(&state, &ws_id, &thr_id, &ask, &model) {
        Ok(ready) => ready,
        Err(resp) => return resp,
    };
    let model_source = model.source();
    let blind_user_history = role.blind_user_history;
    let ChatAsk {
        text: trimmed,
        bot_source,
        reply_to_message_id,
        question_id,
        quoted_question_snapshot,
        selected_choice,
        channel,
        assist,
        unattended,
        root_task_id,
        estimated_cost_units,
        auto_speak,
        claim_token,
        expected_epoch,
        follows_user_message,
        ..
    } = ask;
    let persist_user_msg = !follows_user_message;
    let clean_root_task_id = root_task_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let est_units = estimated_cost_units.unwrap_or(1).max(1);
    let msg_provider = Some(effective_provider.clone());
    let author_model = model_id.trim().to_string();
    let msg_account_label = resolved_slot.as_ref().map(|(rec, _)| rec.label.clone());

    let roster = state
        .orchestrator
        .lock()
        .map(|o| o.roster().to_vec())
        .unwrap_or_default();
    let turn_scope = loop_scope(
        &state,
        &ws_id,
        &thr_id,
        unattended,
        &effective_provider,
        &model_id,
        clean_slot.as_deref(),
    );
    let pre_turn = match loop_control::gate_turn(&state, &turn_scope) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let route_source_str = route.source.as_str().to_string();
    let effective_exec_gate = if thread_permission_mode == PermissionMode::Plan {
        studio_orchestrator::group_routing::ExecutionModeGate::PlanReadOnly
    } else {
        route.execution_mode
    };
    let exec_mode_str = effective_exec_gate.as_str().to_string();
    let read_only_forced = route.read_only_forced || thread_permission_mode == PermissionMode::Plan;

    let req_seq = state.seq_counter.fetch_add(1, Ordering::SeqCst);
    let assistant_id = format!("a-{req_seq}");
    let turn_channel = if channel == "voice" {
        TurnChannel::VoiceCall
    } else {
        TurnChannel::TextChat
    };
    let bound_epoch = {
        let Ok(mut proj) = state.session_projection.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "session_projection_poisoned"})),
            )
                .into_response();
        };
        match proj.begin_active_turn(&ws_id, &thr_id, &assistant_id, expected_epoch, turn_channel) {
            Ok(ep) => ep,
            Err(err) => {
                return (
                    StatusCode::CONFLICT,
                    Json(
                        json!({"ok": false, "error": format!("stale_or_mismatched_turn:{err:?}")}),
                    ),
                )
                    .into_response();
            }
        }
    };
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let turn_stop = state.chat_turns.begin(&cancel_flag);
    if let Ok(mut slot) = state.active_turn_cancel.lock() {
        *slot = Some(ActiveTurnControl {
            workspace_id: ws_id.clone(),
            thread_id: thr_id.clone(),
            request_id: assistant_id.clone(),
            provider: effective_provider.clone(),
            cancel_flag: Arc::clone(&cancel_flag),
        });
    }

    let now = now_epoch_ms();
    if let Ok(mut store) = state.kernel_store.lock() {
        let wg_json = serde_json::to_string(&route.updated_write_granted)
            .unwrap_or_else(|_| "[]".to_string());
        let ph_json =
            serde_json::to_string(&route.updated_pair_hops).unwrap_or_else(|_| "{}".to_string());
        let _ = store.update_thread_routing_state(
            &ws_id,
            &thr_id,
            &route.updated_owner,
            route.updated_has_explicit_owner,
            &wg_json,
            route.updated_bot_hops_total,
            &ph_json,
            now,
        );
    }
    state.emit_push(
        "thread_updated",
        json!({
            "workspace_id": ws_id,
            "thread_id": thr_id,
            "active_bot_id": route.updated_owner,
            "route_source": route_source_str,
            "execution_mode": exec_mode_str,
            "read_only_forced": read_only_forced
        }),
    );

    let bot_name = roster
        .iter()
        .find(|b| b.id.as_str() == bot_id)
        .map(|b| b.display_name.clone())
        .unwrap_or_else(|| "搭档".to_string());

    let user_msg: Option<StudioMessage> = if persist_user_msg {
        let u_id = format!("u-{req_seq}-{}", now % 100_000);
        let stored_u = state.kernel_store.lock().ok().and_then(|mut s| {
            s.append_message(&NewStoredMessage {
                message_id: u_id,
                workspace_id: ws_id.clone(),
                thread_id: thr_id.clone(),
                role: "user".to_string(),
                bot_id: bot_id.clone(),
                bot_name: "你".to_string(),
                content: trimmed.clone(),
                channel: channel.clone(),
                attachments_json: attachments_runtime::attachments_json(&turn_attachments),
                model_requested: model_id.clone(),
                model_confirmed: None,
                effort_requested: parsed_effort.as_str().to_string(),
                effort_confirmed: None,
                receipt_confirmation: "user_input".to_string(),
                route_source: route_source_str.clone(),
                execution_mode: exec_mode_str.clone(),
                read_only_forced,
                reply_to_message_id: reply_to_message_id.clone(),
                question_id: question_id.clone(),
                quoted_question_snapshot: quoted_question_snapshot.clone(),
                selected_choice: selected_choice.clone(),
                bot_source: bot_source.clone(),
                handoff_json: None,
                activity_steps_json: "[]".to_string(),
                assist_summary_json: None,
                claim_token: claim_token.clone(),
                latency_ms: 0,
                created_at_ms: now,
                provider: None,
                account_label: None,
            })
            .ok()
        });
        let Some(u) = stored_u.map(StudioMessage::from) else {
            clear_active_turn_if_match(&state, &assistant_id);
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "persist_user_message_failed"})),
            )
                .into_response();
        };
        state.emit_push("chat_message", json!(u));
        Some(u)
    } else {
        None
    };

    let plan = state.orchestrator.lock().ok().map(|o| {
        let matched_pack_id = if bot_id == "partner"
            && !assist.execute_verbatim
            && (assist.recommend_workflow
                || assist.convert_to_professional_spec
                || assist.guided_clarification)
        {
            o.search_method_packs(&trimmed)
                .into_iter()
                .next()
                .map(|p| p.id.clone())
        } else {
            None
        };
        o.plan_turn(
            &trimmed,
            ExecutionIntentKind::ExplicitActionRequest,
            assist.clone(),
            matched_pack_id.as_deref(),
        )
    });
    let assist_json = plan.as_ref().and_then(|p| serde_json::to_value(p).ok());

    state.emit_push_in_lane(
        OutboxLane::Audit,
        "run_started",
        json!({
            "message_id": assistant_id,
            "workspace_id": ws_id,
            "thread_id": thr_id,
            "bot_id": bot_id,
            "provider": effective_provider,
            "model_source": model_source,
            "channel": channel,
            "route_source": route_source_str,
            "execution_mode": exec_mode_str,
            "read_only_forced": read_only_forced
        }),
    );
    let blind_context_applied = blind_user_history.is_some();
    let restored_checkpoint = if blind_context_applied {
        None
    } else {
        loop_control::pending_checkpoint(&state, &ws_id, &thr_id)
    };
    let turn_root = state.workspace_root_for(&ws_id).ok();
    let turn_freeze = state
        .active_freeze
        .lock()
        .ok()
        .map(|g| g.as_ref().map(|a| a.boundary.clone()));
    let turn_access = match (turn_root.as_deref(), turn_freeze) {
        (Some(root), Some(freeze)) => decide_access(
            &AccessInput {
                gate: effective_exec_gate,
                read_only_forced,
                blind: blind_context_applied,
                unattended,
                mode: thread_permission_mode,
                provider: &effective_provider,
            },
            root,
            freeze.as_ref(),
        ),
        _ => TurnAccess::ReadOnly,
    };
    let prompt_with_citation = match quoted_question_snapshot
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(quoted) => {
            let answer_body = if trimmed.is_empty() {
                selected_choice.as_deref().unwrap_or(IMAGE_ONLY_PROMPT)
            } else {
                &trimmed
            };
            format!("[引用你上一个问题] {quoted}\n[用户回复] {answer_body}")
        }
        None => {
            if trimmed.is_empty() {
                IMAGE_ONLY_PROMPT.to_string()
            } else {
                trimmed.clone()
            }
        }
    };
    state.local_log.prompt(
        blind_user_history.as_ref().map(Vec::len),
        restored_checkpoint.is_some(),
    );
    let host_access = if !unattended
        && !blind_context_applied
        && turn_access != TurnAccess::ReadOnly
        && state.active_freeze.lock().is_ok_and(|g| g.is_none())
    {
        state.host_policy.lock().ok().map(|p| {
            p.bind(
                json!([
                    ws_id,
                    turn_root,
                    bot_id,
                    effective_provider,
                    resolved_slot.as_ref().map(|(r, _)| &r.slot_id)
                ])
                .to_string(),
            )
        })
    } else {
        None
    };
    let mut routed_prompt = build_routed_prompt(
        &prompt_with_citation,
        effective_exec_gate,
        read_only_forced,
        blind_user_history.as_deref(),
    );
    if let Some(a) = &host_access {
        let policy = match a.mode {
            crate::host_access::Mode::Ask => "超出项目时主动提交单次申请。",
            crate::host_access::Mode::Remember => {
                "常规操作按已确认的范围复用授权，其余提交单次申请。"
            }
            crate::host_access::Mode::Full => {
                "用户已开启完全访问。由本机授权器决定执行，无需在聊天中再次询问。"
            }
        };
        let route = if effective_provider == "codex_app_server" {
            "通过官方逐项审批协议发起，项目外写入、启动应用或联网命令可使用 require_escalated。"
        } else {
            "项目外常规文档用 Studio write_project_file 或 edit_project_file 和完整路径。启动浏览器等应用可直接用 Studio run_command 执行 open -a Safari 等，无需开启屏幕共享。需要联网或跨项目时 run_command 传 host_access=true。"
        };
        let project = match (&turn_access, a.mode) {
            (_, crate::host_access::Mode::Full) => "本轮交互式操作由 Studio 按完全访问授权执行。",
            (TurnAccess::AskFirst, _) => "项目内写入逐次审阅。",
            _ => "项目内常规操作可直接进行。",
        };
        let local = if effective_provider == "codex_app_server" {
            "项目内编辑可用 apply_patch。"
        } else {
            "编辑项目请通过已注册的 Studio 文件和命令工具。"
        };
        routed_prompt=format!(
            "[PERMISSION_MODE={}] [FILE_ACCESS={}] {project}{local}\n[STUDIO_HOST_ACCESS] {policy}{route}仅按用户目标使用。保留任务停止、敏感信息和受保护路径限制。被拒后不得绕过。以实际回执为准。\n{routed_prompt}",
            thread_permission_mode.as_str(),crate::turn_access::access_label(&turn_access));
    } else {
        routed_prompt = format!(
            "[PERMISSION_MODE={}] {}\n{}\n\n{routed_prompt}",
            thread_permission_mode.as_str(),
            match thread_permission_mode {
                PermissionMode::Plan =>
                    "当前会话为 Plan 只读规划模式，禁止执行文件写入或命令副作用。",
                PermissionMode::Ask =>
                    "当前会话为 Ask 逐次审阅模式，写操作必须经人工 Allow Once 单次批准。",
                PermissionMode::Auto =>
                    "当前会话为 Auto 边界自动模式，仍受 FreezeBoundary 与 BashGuard 硬约束。",
            },
            access_prompt(&turn_access, &effective_provider)
        );
    }
    if let Some(bot_prof) = roster.iter().find(|b| b.id.as_str() == bot_id) {
        if !bot_prof.system_instructions.trim().is_empty() {
            routed_prompt = format!(
                "[BOT_INSTRUCTIONS role={}]\n{}\n[/BOT_INSTRUCTIONS]\n\n{routed_prompt}",
                bot_id,
                bot_prof.system_instructions.trim()
            );
        }
    }
    if !blind_context_applied {
        let partner_ctx = state
            .orchestrator
            .lock()
            .ok()
            .map(|o| o.build_turn_prompt_context(&bot_id, plan.as_ref()))
            .unwrap_or_default();
        if !partner_ctx.trim().is_empty() {
            routed_prompt = format!("{partner_ctx}\n\n{routed_prompt}");
        }
    }
    // RATIONALE: the upstream conversation still remembers the undone edits, so the next turn must be told.
    let undo_scope = checkpoint_scope_key(&ws_id, &thr_id);
    let undo_notice = !blind_context_applied
        && state
            .undone_scopes
            .lock()
            .is_ok_and(|undone| undone.contains(&undo_scope));
    if undo_notice {
        routed_prompt = format!("{UNDO_NOTICE}\n\n{routed_prompt}");
    }
    if let Some(ref cp) = restored_checkpoint {
        routed_prompt = format!("{}\n\n{routed_prompt}", cp.prompt_block);
    }
    let (valid_roles, valid_tools) = state.valid_roles_and_tools();
    let always_on = state.always_on_policy_text(&ws_id);
    let ws_skills: Vec<GovernedSkill> = state
        .kernel_store
        .lock()
        .map(|s| s.list_governed_skills(&ws_id).unwrap_or_default())
        .unwrap_or_default()
        .into_iter()
        .filter_map(available_governed_skill)
        .collect();
    let (fenced_skills, _) =
        build_fenced_skill_context(&bot_id, &ws_skills, &always_on, &valid_roles, &valid_tools);
    if !fenced_skills.is_empty() {
        routed_prompt = format!("{fenced_skills}\n\n{routed_prompt}");
    }
    let memory_route = format!(
        "{effective_provider}|{}|{model_id}",
        clean_slot.as_deref().unwrap_or_default()
    );
    let memory_injection = memory_runtime::inject_for_turn(
        &state,
        &ws_id,
        &thr_id,
        &trimmed,
        &memory_route,
        blind_context_applied,
    );
    if let Some((_, ref outcome)) = memory_injection {
        if let Some(ref block) = outcome.block {
            routed_prompt = memory_runtime::prepend_block(block, &routed_prompt);
        }
        state.emit_push_in_lane(
            OutboxLane::Audit,
            "memory_injected",
            memory_runtime::injection_event(&assistant_id, &ws_id, &thr_id, outcome),
        );
    }
    let memory_scope = memory_injection.map(|(scope, _)| scope);
    state.emit_push_in_lane(
        OutboxLane::Audit,
        "route_selected",
        json!({
            "message_id": assistant_id,
            "workspace_id": ws_id,
            "thread_id": thr_id,
            "bot_id": bot_id,
            "route_source": route_source_str,
            "execution_mode": exec_mode_str,
            "read_only_forced": read_only_forced,
            "handoff_protocol_attached": true,
            "blind_context_applied": blind_context_applied,
            "routing_llm_calls": 0,
            "provider": effective_provider,
            "model_requested": model_id,
            "effort_requested": parsed_effort.as_str(),
            "account_slot": clean_slot,
            "model_source": model_source
        }),
    );
    state.emit_push(
        "chat_stream_start",
        json!({
            "message_id": assistant_id,
            "workspace_id": ws_id,
            "thread_id": thr_id,
            "bot_id": bot_id,
            "bot_name": bot_name,
            "route_source": route_source_str,
            "execution_mode": exec_mode_str,
            "read_only_forced": read_only_forced,
            "model_requested": model_id,
            "effort_requested": parsed_effort.as_str(),
            "account_slot": clean_slot,
            "model_source": model_source,
            "channel": channel
        }),
    );

    let t0 = std::time::Instant::now();
    let state_for_stream = Arc::clone(&state);
    let stream_msg_id = assistant_id.clone();
    let stream_ws_id = ws_id.clone();
    let stream_thr_id = thr_id.clone();
    let exec_ws_id = ws_id.clone();
    let provider_owned = effective_provider.clone();
    let model_owned = model_id.clone();
    let resolved_slot_owned = resolved_slot.clone();
    let turn_images_owned = attachments_runtime::turn_images(&state, &turn_attachments);
    let effort_owned = parsed_effort;
    let cancel_for_stream = Arc::clone(&cancel_flag);
    let routed_prompt_owned = routed_prompt.clone();
    let write_scope = (
        ws_id.clone(),
        thr_id.clone(),
        bot_id.clone(),
        assistant_id.clone(),
    );
    let cancel_for_writes = Arc::clone(&cancel_flag);
    let watchdog = pre_turn.unattended_deadline_ms.map(|deadline| {
        loop_control::spawn_unattended_watchdog(&state, &turn_scope, &assistant_id, deadline)
    });

    let dt_provider_owned = effective_provider.clone();
    let dt_slot_owned = clean_slot.clone();
    let dt_account_label_owned = msg_account_label.clone();
    let dt_model_owned = model_id.clone();
    let dt_effort_owned = parsed_effort.as_str().to_string();

    let (
        reply_text,
        model_confirmed,
        confirmation_label,
        turn_receipt,
        sentences_streamed,
        activity_steps,
        context_usage,
        workspace_change,
    ) = tokio::task::spawn_blocking(move || {
        // J4: Attach HyperDive status/task/stop handlers whenever the turn is non-blind so
        // persistent ACP sessions discover & authorize HyperDive dynamically at call time
        // (turning HyperDive ON mid-chat works immediately without restarting ACP; when OFF,
        // `desktop_task` refuses cleanly instead of auto-enabling screen sharing).
        let hyperdive_status_handler = if !blind_context_applied {
            let st_state = Arc::clone(&state_for_stream);
            let st_can_act = thread_permission_mode != PermissionMode::Plan
                && turn_access != TurnAccess::ReadOnly;
            let st_provider = dt_provider_owned.clone();
            let st_model = dt_model_owned.clone();
            let st_effort = dt_effort_owned.clone();
            Some(Arc::new(move || {
                let probe = st_state.hyperdive.checked_status(true);
                let running = probe.as_ref().is_ok_and(|st| st.running);
                let halted = st_state.desktop_gate.is_halted();
                let driving = st_state.desktop_gate.is_driving();
                let (availability, message) = desktop_gate::chat_bridge::chat_availability(
                    &probe,
                    st_can_act,
                    halted,
                    driving,
                    st_state.estop.is_engaged(),
                );
                Ok(json!({
                    "running": running,
                    "status_known": probe.is_ok(),
                    "availability": availability,
                    "halted": halted,
                    "driving": driving,
                    "can_execute_desktop_task": availability == "ready",
                    "bound_provider": st_provider,
                    "bound_model_id": st_model,
                    "bound_effort": st_effort,
                    "message": message
                })
                .to_string())
            })
                as studio_gateway::live_adapters::HyperDiveStatusHandler)
        } else {
            None
        };
        let desktop_handler =
            if thread_permission_mode != PermissionMode::Plan && !blind_context_applied {
                let dt_state = Arc::clone(&state_for_stream);
                let dt_ws = write_scope.0.clone();
                let dt_thr = write_scope.1.clone();
                let dt_provider = dt_provider_owned.clone();
                let dt_slot = dt_slot_owned.clone();
                let dt_account_label = dt_account_label_owned.clone();
                let dt_model = dt_model_owned.clone();
                let dt_effort = dt_effort_owned.clone();
                Some(Arc::new(move |target: &str, goal: &str| {
                    desktop_gate::chat_bridge::run_chat_desktop_task(
                        &dt_state,
                        &dt_ws,
                        &dt_thr,
                        target,
                        goal,
                        &dt_provider,
                        dt_slot.as_deref(),
                        dt_account_label.as_deref(),
                        &dt_model,
                        &dt_effort,
                    )
                    .map(|v| v.to_string())
                })
                    as studio_gateway::live_adapters::DesktopTaskHandler)
            } else {
                None
            };
        let hyperdive_stop_handler =
            if thread_permission_mode != PermissionMode::Plan && !blind_context_applied {
                let stop_state = Arc::clone(&state_for_stream);
                Some(Arc::new(move |session_id: Option<&str>| {
                    Ok(
                        desktop_gate::halt_hyperdive(&stop_state, "mcp_hyperdive_stop", session_id)
                            .to_string(),
                    )
                })
                    as studio_gateway::live_adapters::HyperDiveStopHandler)
            } else {
                None
            };
        let mut writes = TurnWriteSession::begin(
            &state_for_stream,
            (&write_scope.0, &write_scope.1),
            &write_scope.2,
            &write_scope.3,
            turn_root.unwrap_or_default(),
            turn_access,
            cancel_for_writes,
        )
        .with_host_access(host_access)
        .with_desktop_task(desktop_handler)
        .with_hyperdive_status(hyperdive_status_handler)
        .with_hyperdive_stop(hyperdive_stop_handler)
        .with_blocked_loopback_ports(state_for_stream.blocked_loopback_ports());
        let mut splitter = IncrementalSentenceSplitter::new();
        let sentences_pushed = Cell::new(0usize);
        let model_text = Cell::new(false);
        let attempt = Cell::new(0u32);
        let first_voice_delta = Cell::new(false);
        let first_voice_sentence = Cell::new(false);
        let model_clock = Cell::new(None::<std::time::Instant>);
        let push_sentence = |sentence: String| {
            let sentence_idx = sentences_pushed.replace(sentences_pushed.get() + 1);
            if auto_speak && model_text.get() && !first_voice_sentence.replace(true) {
                if let Some(start) = model_clock.get() {
                    state_for_stream.local_log.timing(
                        "first_sentence",
                        attempt.get(),
                        start.elapsed().as_millis() as u64,
                    );
                }
            }
            state_for_stream.emit_push(
                "voice_sentence_ready",
                json!({
                    "message_id": stream_msg_id,
                    "workspace_id": stream_ws_id,
                    "thread_id": stream_thr_id,
                    "sentence_idx": sentence_idx,
                    "sentence": sentence,
                    "auto_speak": auto_speak && model_text.get()
                }),
            );
        };
        let mut on_delta = |delta: &str| {
            if delta.is_empty() || cancel_for_stream.load(Ordering::SeqCst) {
                return;
            }
            if auto_speak && model_text.get() && !first_voice_delta.replace(true) {
                if let Some(start) = model_clock.get() {
                    state_for_stream.local_log.timing(
                        "first_delta",
                        attempt.get(),
                        start.elapsed().as_millis() as u64,
                    );
                }
            }
            state_for_stream.emit_push(
                "chat_stream_delta",
                json!({
                    "message_id": stream_msg_id,
                    "workspace_id": stream_ws_id,
                    "thread_id": stream_thr_id,
                    "delta": delta
                }),
            );
            for sentence in splitter.push_delta(delta) {
                if cancel_for_stream.load(Ordering::SeqCst) {
                    return;
                }
                push_sentence(sentence);
            }
        };

        let secret_env: BTreeMap<String, String> = std::env::vars().collect();
        let mut steps: Vec<ActivityStep> = Vec::new();
        let mut on_activity = |raw: &ActivityStep| {
            if cancel_for_stream.load(Ordering::SeqCst) {
                return;
            }
            let step = loop_control::redact_step(raw, &secret_env);
            state_for_stream.emit_push(
                "activity_step",
                json!({
                    "message_id": stream_msg_id,
                    "workspace_id": stream_ws_id,
                    "thread_id": stream_thr_id,
                    "step": step
                }),
            );
            match steps.iter_mut().find(|s| s.step_id == step.step_id) {
                Some(existing) => *existing = step,
                None => steps.push(step),
            }
        };
        let on_model_call = || {
            model_text.set(true);
            if auto_speak {
                attempt.set(attempt.get().saturating_add(1));
                first_voice_delta.set(false);
                first_voice_sentence.set(false);
                model_clock.set(Some(std::time::Instant::now()));
                state_for_stream.local_log.timing(
                    "model_call",
                    attempt.get(),
                    t0.elapsed().as_millis() as u64,
                );
                state_for_stream.voice.warm_serena();
            }
        };
        let mut observation = TurnObservation {
            isolated_session: blind_context_applied,
            context_usage: None,
            on_activity: &mut on_activity,
            writes: &mut writes,
            cwd_override: None,
            images: turn_images_owned,
            on_model_call: &on_model_call,
            stop: turn_stop,
        };
        let (mut reply, mut confirmed, mut label, mut rcpt) = execute_provider_streaming(
            &state_for_stream,
            &exec_ws_id,
            &routed_prompt_owned,
            &provider_owned,
            &model_owned,
            effort_owned,
            resolved_slot_owned.as_ref(),
            &mut on_delta,
            &mut observation,
        );
        if auto_routed
            && rcpt.is_none()
            && !cancel_for_stream.load(Ordering::SeqCst)
            && !state_for_stream.estop.is_engaged()
        {
            let failure_kind = classify_failure_error(&reply);
            let rate_or_quota = matches!(
                failure_kind,
                FailureAttribution::NetworkOrRateLimit | FailureAttribution::QuotaExhausted
            ) || matches!(label.as_str(), "quota_exhausted" | "rate_limited");
            if rate_or_quota {
                if let Some(failed_slot_id) = resolved_slot_owned
                    .as_ref()
                    .map(|(rec, _)| rec.slot_id.as_str())
                {
                    if let Some(fallback) = crate::schedule_runtime::select_fallback_peer_slot(
                        &state_for_stream,
                        &[failed_slot_id],
                        effort_owned,
                        unattended,
                    ) {
                        let fallback_slot =
                            state_for_stream.account_vault.lock().ok().and_then(|v| {
                                v.get_record(&fallback.account_slot).map(|rec| {
                                    let _ = v.ensure_isolated_keychain_unlocked(&rec);
                                    let iso_env = v.isolation_env_for(&rec);
                                    (rec, iso_env)
                                })
                            });
                        if let Some((fb_rec, fb_env)) = fallback_slot {
                            state_for_stream.emit_push_in_lane(
                                OutboxLane::Audit,
                                "auto_route_peer_failover",
                                json!({
                                    "message_id": stream_msg_id,
                                    "from_slot": failed_slot_id,
                                    "to_slot": fallback.account_slot,
                                    "to_provider": fallback.provider,
                                    "to_model": fallback.model_id,
                                    "reason": format!("{failure_kind:?}")
                                }),
                            );
                            observation.writes.disable_host_access();
                            let fb_pair = (fb_rec, fb_env);
                            let (r2, c2, l2, rc2) = execute_provider_streaming(
                                &state_for_stream,
                                &exec_ws_id,
                                &routed_prompt_owned,
                                &fallback.provider,
                                &fallback.model_id,
                                fallback.effort,
                                Some(&fb_pair),
                                &mut on_delta,
                                &mut observation,
                            );
                            reply = r2;
                            confirmed = c2;
                            label = l2;
                            rcpt = rc2;
                        }
                    }
                }
            }
        }
        let context_usage = observation.context_usage;
        let workspace_change = Some(writes.finish());
        for step in workspace_change
            .iter()
            .flat_map(|change| change.steps(now_epoch_ms()))
        {
            on_activity(&step);
        }
        if let Some(ref scope) = memory_scope {
            memory_runtime::finish_turn(
                &state_for_stream,
                scope,
                &stream_ws_id,
                &stream_thr_id,
                rcpt.is_some(),
                context_usage.map(|u| u.context_tokens),
            );
        }
        if !cancel_for_stream.load(Ordering::SeqCst) {
            splitter.finish().into_iter().for_each(&push_sentence);
        }
        (
            reply,
            confirmed,
            label,
            rcpt,
            sentences_pushed.get(),
            steps,
            context_usage,
            workspace_change,
        )
    })
    .await
    .unwrap_or_else(|e| {
        (
            format!("流式执行任务异常中止：{e}"),
            None,
            "unconfirmed".to_string(),
            None,
            0,
            Vec::new(),
            None,
            None,
        )
    });
    let latency_ms = t0.elapsed().as_millis() as u64;
    if let Some(handle) = watchdog {
        handle.abort();
    }

    clear_active_turn_if_match(&state, &assistant_id);
    // CONCURRENCY: discard cancelled, steered, or scope-switched replies with zero write to SQLite messages.
    if cancel_flag.load(Ordering::SeqCst) {
        if unattended && state.estop.is_engaged() {
            loop_control::stop_thread(&state, &turn_scope, "estop_engaged");
        }
        state.emit_push_in_lane(
            OutboxLane::Audit,
            "chat_turn_discarded",
            json!({
                "message_id": assistant_id,
                "workspace_id": ws_id,
                "thread_id": thr_id,
                "reason": "cancelled_or_steered"
            }),
        );
        return Json(json!({
            "ok": false,
            "discarded": true,
            "status": "cancelled_or_stale",
            "message_id": assistant_id
        }))
        .into_response();
    }

    let (display_reply, handoff_opt) = parse_handoff(&reply_text, &bot_id, &roster);
    let handoff_json = handoff_opt
        .as_ref()
        .and_then(|h| serde_json::to_string(h).ok());

    let proj_ok = state
        .session_projection
        .lock()
        .map(|mut p| {
            p.complete_active_turn(
                &ws_id,
                &thr_id,
                &assistant_id,
                bound_epoch,
                SessionMessage {
                    seq: req_seq,
                    project_id: ws_id.clone(),
                    thread_id: thr_id.clone(),
                    request_id: assistant_id.clone(),
                    channel: turn_channel,
                    speaker: bot_id.clone(),
                    text: display_reply.clone(),
                    receipt: None,
                },
            )
            .is_ok()
        })
        .unwrap_or(false);
    if !proj_ok {
        state.emit_push_in_lane(
            OutboxLane::Audit,
            "chat_turn_discarded",
            json!({
                "message_id": assistant_id,
                "workspace_id": ws_id,
                "thread_id": thr_id,
                "reason": "scope_or_epoch_changed"
            }),
        );
        return Json(json!({
            "ok": false,
            "discarded": true,
            "status": "cancelled_or_stale",
            "message_id": assistant_id
        }))
        .into_response();
    }

    let assist_summary_json = assist_json
        .as_ref()
        .and_then(|v| serde_json::to_string(v).ok());
    let effort_confirmed = turn_receipt
        .as_ref()
        .and_then(|r| r.actual_effort)
        .map(|e| e.as_str().to_string());
    let (usage_in, usage_out) = turn_receipt
        .as_ref()
        .and_then(|r| r.usage)
        .map(|u| (u.input_tokens, u.output_tokens))
        .unwrap_or((0, 0));
    if let Some(ref root_str) = clean_root_task_id {
        if let (Ok(root_id), Ok(child_id)) = (
            TaskId::try_new(root_str.clone()),
            TaskId::try_new(assistant_id.clone()),
        ) {
            let cost_units = usage_in
                .saturating_add(usage_out)
                .div_ceil(1000)
                .max(est_units);
            if let Ok(mut store) = state.kernel_store.lock() {
                if store.get_budget(&root_id).ok().flatten().is_some() {
                    let _ =
                        store.record_child_cost(&root_id, &child_id, cost_units, now_epoch_ms());
                }
            }
        }
    } else if let Ok(mut quota) = state.quota_registry.lock() {
        quota.record_ordinary_chat_usage(usage_in, usage_out);
        if let Ok(serialized) = serde_json::to_string(&quota.ordinary_chat_usage()) {
            if let Ok(mut store) = state.kernel_store.lock() {
                let _ = store.set_ordinary_chat_usage_json(&serialized);
            }
        }
    }
    let stored_assistant = state.kernel_store.lock().ok().and_then(|mut s| {
        s.append_message(&NewStoredMessage {
            message_id: assistant_id.clone(),
            workspace_id: ws_id.clone(),
            thread_id: thr_id.clone(),
            role: "assistant".to_string(),
            bot_id: bot_id.clone(),
            bot_name: bot_name.clone(),
            content: display_reply,
            channel,
            attachments_json: "[]".to_string(),
            model_requested: model_id,
            model_confirmed,
            effort_requested: parsed_effort.as_str().to_string(),
            effort_confirmed,
            receipt_confirmation: confirmation_label,
            route_source: route_source_str.clone(),
            execution_mode: exec_mode_str.clone(),
            read_only_forced,
            reply_to_message_id: reply_to_message_id.clone(),
            question_id: None,
            quoted_question_snapshot: None,
            selected_choice: None,
            bot_source: bot_source.clone(),
            handoff_json,
            activity_steps_json: serde_json::to_string(&activity_steps)
                .unwrap_or_else(|_| "[]".to_string()),
            assist_summary_json,
            claim_token,
            latency_ms,
            created_at_ms: now_epoch_ms(),
            provider: msg_provider.clone(),
            account_label: msg_account_label.clone(),
        })
        .ok()
    });
    let Some(assistant_msg) = stored_assistant.map(StudioMessage::from) else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": "persist_assistant_message_failed"})),
        )
            .into_response();
    };
    state.emit_push("chat_message", json!(assistant_msg));
    let outcome = TurnOutcome {
        label: &assistant_msg.receipt_confirmation,
        has_receipt: turn_receipt.is_some(),
        reply: &reply_text,
        steps: &activity_steps,
        usage_tokens: usage_in.saturating_add(usage_out),
        context: context_usage,
        latency_ms,
    };
    if let Some(ref cp) = restored_checkpoint {
        if !outcome.failed() {
            loop_control::consume_checkpoint(&state, &cp.checkpoint_id);
        }
    }
    if undo_notice && !outcome.failed() {
        if let Ok(mut undone) = state.undone_scopes.lock() {
            undone.remove(&undo_scope);
        }
    }
    let outcome_failed = outcome.failed();
    let loop_report = loop_control::finish_turn(&state, &turn_scope, &outcome);
    if let Some(ref proposal) = handoff_opt {
        state.emit_push_in_lane(
            OutboxLane::Audit,
            "handoff_proposed",
            json!({
                "message_id": assistant_msg.message_id,
                "workspace_id": ws_id,
                "thread_id": thr_id,
                "handoff": proposal
            }),
        );
    }
    let completed_ev = if matches!(
        assistant_msg.receipt_confirmation.as_str(),
        "mismatch_blocked"
            | "egress_blocked"
            | "billing_policy_blocked"
            | "terminal_polluted"
            | "usage_conservation_blocked"
    ) {
        "run_failed"
    } else {
        "run_completed"
    };
    state.emit_push_in_lane(
        OutboxLane::Audit,
        completed_ev,
        json!({
            "message_id": assistant_msg.message_id,
            "workspace_id": ws_id,
            "thread_id": thr_id,
            "receipt_confirmation": assistant_msg.receipt_confirmation,
            "turn_receipt": turn_receipt,
            "latency_ms": assistant_msg.latency_ms
        }),
    );
    // RATIONALE: F06-04 auto review looks at the workspace only after a turn is stored and announced; it runs in the background and cannot change this reply.
    crate::auto_review::after_turn(
        &state,
        crate::auto_review::TurnFacts {
            ws_id: ws_id.clone(),
            thr_id: thr_id.clone(),
            provider: msg_provider.clone().unwrap_or_default(),
            model_id: author_model,
            plan_mode: thread_permission_mode == PermissionMode::Plan,
            turn_ok: completed_ev == "run_completed" && turn_receipt.is_some(),
            wrote: workspace_change
                .as_ref()
                .and_then(|c| c.changed_files.as_ref())
                .is_some_and(|f| !f.is_empty()),
            base: None,
        },
    );

    let answered = !outcome_failed && loop_report.halt.is_none();
    let mut resp = Json(json!({
        "ok": true,
        "sentences_streamed": sentences_streamed,
        "turn_epoch": bound_epoch,
        "route_source": route_source_str,
        "execution_mode": exec_mode_str,
        "read_only_forced": read_only_forced,
        "handoff_protocol_attached": true,
        "blind_context_applied": blind_context_applied,
        "routing_llm_calls": 0,
        "turn_receipt": turn_receipt,
        "loop_control": {
            "pre_turn_reminders": pre_turn.reminders,
            "reminders": loop_report.reminders,
            "halt": loop_report.halt
        },
        "restored_checkpoint": restored_checkpoint.map(|cp| json!({
            "checkpoint_id": cp.checkpoint_id,
            "trust_reason": cp.trust
        })),
        "workspace_change": workspace_change,
        "partner_plan": assist_json,
        "user_message": user_msg,
        "assistant_message": assistant_msg
    }))
    .into_response();
    if answered {
        resp.extensions_mut().insert(Answered);
    }
    resp
}

#[derive(Debug, Clone)]
pub(crate) struct ChatAsk {
    pub(crate) text: String,
    pub(crate) target_bot_ids: Vec<String>,
    pub(crate) bot_id: Option<String>,
    pub(crate) bot_source: Option<String>,
    pub(crate) chain_hop: u32,
    pub(crate) reply_to_message_id: Option<String>,
    pub(crate) question_id: Option<String>,
    pub(crate) quoted_question_snapshot: Option<String>,
    pub(crate) selected_choice: Option<String>,
    pub(crate) channel: String,
    pub(crate) assist: PartnerAssistSelection,
    pub(crate) provider: String,
    pub(crate) model_id: String,
    pub(crate) account_slot: Option<String>,
    pub(crate) effort: Option<String>,
    pub(crate) unattended: bool,
    pub(crate) root_task_id: Option<String>,
    pub(crate) estimated_cost_units: Option<u64>,
    pub(crate) auto_speak: bool,
    pub(crate) attachments: Vec<String>,
    pub(crate) claim_token: Option<String>,
    pub(crate) expected_epoch: Option<u64>,
    pub(crate) follow_bot_binding: bool,
    pub(crate) follows_user_message: bool,
}

// RATIONALE: a queued or interjected message is answered by the same roles as one sent directly, so a thread in a group mode gets a whole round.
pub(crate) async fn answer_message(
    state: &Arc<StudioAppState>,
    ws_id: &str,
    thr_id: &str,
    ask: ChatAsk,
) -> Response {
    let mode = bot_binding::round_mode(state, ws_id, thr_id, &ask, None);
    let bots = match bot_binding::who_answers(state, ws_id, thr_id, &ask, None, None) {
        Ok(bots) => bots,
        Err(resp) => return resp,
    };
    if bots.len() > 1 || mode.is_some_and(bot_binding::whole_group) {
        return group_round(state, ws_id, thr_id, mode, ask).await;
    }
    execute_chat_turn(
        Arc::clone(state),
        ws_id.to_string(),
        thr_id.to_string(),
        ask,
        TurnRole::default(),
    )
    .await
}

pub(crate) fn estop_engaged_response() -> Response {
    (
        StatusCode::CONFLICT,
        Json(json!({"ok": false, "error": "estop_engaged"})),
    )
        .into_response()
}

const UNDO_NOTICE: &str = "[WORKSPACE_UNDONE] 用户刚刚撤销了之前的改动，项目文件已恢复到较早的版本，撤销点之后的对话也已作废。你记得的文件内容可能不对，回答或修改前先重新读取文件。";

pub(crate) struct TurnObservation<'a> {
    pub(crate) isolated_session: bool,
    pub(crate) context_usage: Option<ContextUsage>,
    pub(crate) on_activity: &'a mut dyn FnMut(&ActivityStep),
    pub(crate) writes: &'a mut TurnWriteSession,
    pub(crate) cwd_override: Option<(PathBuf, String)>,
    pub(crate) images: Vec<studio_gateway::live_adapters::TurnImage>,
    pub(crate) on_model_call: &'a dyn Fn(),
    pub(crate) stop: Arc<TurnStop>,
}

pub(crate) fn loop_scope(
    state: &StudioAppState,
    workspace_id: &str,
    thread_id: &str,
    unattended: bool,
    provider: &str,
    model_id: &str,
    account_slot: Option<&str>,
) -> TurnScope {
    let slot = account_slot.map(str::trim).filter(|s| !s.is_empty());
    let slot_provider = slot.and_then(|id| {
        let vault = state.account_vault.lock().ok()?;
        let record = vault.get_record(id)?;
        Some(record.vendor.provider_key().to_string())
    });
    TurnScope {
        workspace_id: workspace_id.to_string(),
        thread_id: thread_id.to_string(),
        unattended,
        route: format!(
            "{}|{model_id}|{}",
            slot_provider.as_deref().unwrap_or(provider),
            slot.unwrap_or("-")
        ),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_provider_streaming(
    state: &Arc<StudioAppState>,
    workspace_id: &str,
    routed_prompt: &str,
    provider: &str,
    model_id: &str,
    effort: ReasoningEffort,
    resolved_slot: Option<&(
        studio_gateway::account_vault::AccountSlotRecord,
        BTreeMap<String, String>,
    )>,
    on_delta: &mut dyn FnMut(&str),
    observation: &mut TurnObservation<'_>,
) -> (String, Option<String>, String, Option<TurnReceipt>) {
    let ws_root = match state.workspace_root_for(workspace_id) {
        Ok(root) => root,
        Err(detail) => {
            let msg = format!("当前项目目录不可用（{detail}）；未派发任何模型请求。");
            on_delta(&msg);
            return (msg, None, "unconfirmed".to_string(), None);
        }
    };
    if !observation.images.is_empty()
        && !matches!(
            provider,
            "codex_app_server" | "claude_stream_json" | "antigravity_acp" | "gemini_cli"
        )
    {
        let msg =
            format!("当前通道 `{provider}` 不支持图片输入；未发送任何请求，图片也没有被静默丢弃。");
        on_delta(&msg);
        return (msg, None, "images_unsupported".to_string(), None);
    }
    let cli = OfficialCliInventory::discover();
    let slot_env = resolved_slot
        .map(|(_, env_map)| env_map.clone())
        .unwrap_or_default();
    let slot_key_suffix = resolved_slot
        .map(|(rec, _)| format!("slot:{}", rec.slot_id))
        .unwrap_or_default();
    match provider {
        "official_rest_api" | "custom_api" => {
            let policy = state
                .kernel_store
                .lock()
                .ok()
                .and_then(|s| s.get_billing_policy().ok())
                .and_then(|r| BillingPolicy::parse(&r))
                .unwrap_or(BillingPolicy::SubscriptionOnly);
            let resolved_profile = if let Some((rec, _)) = resolved_slot {
                rec.custom_api.clone().map(|p| (p, rec.profile_dir.clone()))
            } else {
                state
                    .kernel_store
                    .lock()
                    .ok()
                    .and_then(|s| s.get_custom_api_profile_json().ok().flatten())
                    .and_then(|raw| serde_json::from_str::<CustomApiProfileConfig>(&raw).ok())
                    .map(|profile| {
                        let dir = custom_api_profile_dir(&state.data_dir, &profile.slot_id);
                        (profile, dir)
                    })
            };
            let is_local = resolved_profile
                .as_ref()
                .is_some_and(|(p, _)| is_local_loopback_host(&p.target_host));
            if !is_local {
                if let Err(GatewayError::BillingPolicyViolation) =
                    enforce_billing_policy(policy, ProviderProtocol::OfficialRestApi, true)
                {
                    let msg = "当前费用策略禁止调用付费 API（默认仅订阅通道），未产生任何外部请求或额外费用。".to_string();
                    on_delta(&msg);
                    return (msg, None, "billing_policy_blocked".to_string(), None);
                }
            }
            let Some((profile, profile_dir)) = resolved_profile else {
                let msg = if resolved_slot.is_some() {
                    "所选账号槽缺少 custom_api 配置；未产生任何外部请求。".to_string()
                } else {
                    "尚未配置自定义/官方付费 API 隔离槽位（请通过 /api/gateway/custom-api 或账号槽配置 0600 密钥与白名单端点）；未产生任何外部请求。".to_string()
                };
                on_delta(&msg);
                return (msg, None, "unconfirmed".to_string(), None);
            };
            if let Err(reason) =
                validate_endpoint_matches_host(&profile.endpoint_url, &profile.target_host)
            {
                let msg = format!("出站端点校验拦截：{reason}；未产生任何外部请求。");
                on_delta(&msg);
                return (msg, None, "egress_blocked".to_string(), None);
            }
            let live_env: BTreeMap<String, String> = std::env::vars().collect();
            let egress_seq = match state.kernel_store.lock() {
                Ok(mut store) => match store.record_egress_before_send_with_policy(
                    "custom_api_sse",
                    &profile.target_host,
                    policy.as_str(),
                    routed_prompt,
                    &live_env,
                    now_epoch_ms(),
                ) {
                    Ok(rcpt) => rcpt.seq,
                    Err(err) => {
                        let msg = format!("出站脱敏与白名单网关拦截：{err:?}");
                        on_delta(&msg);
                        return (msg, None, "egress_blocked".to_string(), None);
                    }
                },
                Err(_) => {
                    let msg = "kernel_store_lock_poisoned".to_string();
                    on_delta(&msg);
                    return (msg, None, "egress_blocked".to_string(), None);
                }
            };
            state.emit_push_in_lane(
                OutboxLane::Audit,
                "model_called",
                json!({
                    "slot": profile.slot_id,
                    "host": profile.target_host,
                    "billing_policy": policy.as_str(),
                    "model_requested": model_id,
                    "effort_requested": effort.as_str(),
                    "egress_seq": egress_seq
                }),
            );
            let adapter = CustomApiSseAdapter::new_configured(
                profile.clone(),
                profile_dir,
                Some(Arc::clone(&state.estop)),
            );
            let req = TurnRequest {
                turn_id: next_turn_id(),
                session_id: "studio-main".to_string(),
                prompt: routed_prompt.to_string(),
                selection: LockedModelSelection {
                    account_slot: profile.slot_id.clone(),
                    provider: ProviderProtocol::OfficialRestApi,
                    model_id: model_id.to_string(),
                    effort,
                    billing_policy: policy,
                    allow_elastic_escalation: false,
                },
                overlay: None,
                target_host: profile.target_host.clone(),
            };
            (observation.on_model_call)();
            let res = adapter
                .start_turn_stoppable(&req, &observation.stop, on_delta)
                .map_err(GatewayError::AdapterError)
                .and_then(|raw| {
                    let rcpt = verify_turn_receipt(&req.turn_id, &req.selection, &raw)?;
                    Ok((raw.text_chunks.join(""), rcpt))
                });
            format_adapter_outcome(res)
        }
        "gemini_cli" => {
            if let Some(bin) = cli.gemini.binary_path {
                let pool_key = if slot_key_suffix.is_empty() {
                    "gemini_default".to_string()
                } else {
                    slot_key_suffix.clone()
                };
                let res = run_cached_stdio_adapter(
                    state,
                    &pool_key,
                    StdioProviderConfig::gemini_acp(pool_key.clone(), bin, ws_root.clone(), None)
                        .with_extra_env(slot_env),
                    ProviderProtocol::AcpOfficial,
                    model_id,
                    effort,
                    routed_prompt,
                    "generativelanguage.googleapis.com",
                    on_delta,
                    observation,
                );
                return format_adapter_outcome(res);
            }
            let msg = "未检测到官方 `gemini` CLI，未发生静默降级或自动切换模型。请安装官方 Gemini CLI，或切换到其他已接入账号 / 自定义 API。".to_string();
            on_delta(&msg);
            (msg, None, "unconfirmed".to_string(), None)
        }
        "claude_stream_json" => {
            if let Some(bin) = cli.claude.binary_path {
                let pool_key = if slot_key_suffix.is_empty() {
                    "claude_default".to_string()
                } else {
                    slot_key_suffix.clone()
                };
                let res = run_cached_stdio_adapter(
                    state,
                    &pool_key,
                    StdioProviderConfig::claude_stream_json(
                        pool_key.clone(),
                        bin,
                        ws_root.clone(),
                        None,
                    )
                    .with_extra_env(slot_env),
                    ProviderProtocol::ClaudeBidirectionalStream,
                    model_id,
                    effort,
                    routed_prompt,
                    "api.anthropic.com",
                    on_delta,
                    observation,
                );
                return format_adapter_outcome(res);
            }
            let msg = "未检测到官方 `claude` CLI，未发生静默降级或自动切换模型。请安装官方 Claude Code CLI，或切换到其他已接入账号 / 自定义 API。".to_string();
            on_delta(&msg);
            (msg, None, "unconfirmed".to_string(), None)
        }
        "codex_app_server" => {
            if let Some(bin) = cli.codex.binary_path {
                let pool_key = if slot_key_suffix.is_empty() {
                    "codex_default".to_string()
                } else {
                    slot_key_suffix.clone()
                };
                let res = run_cached_stdio_adapter(
                    state,
                    &pool_key,
                    StdioProviderConfig::codex_app_server(
                        pool_key.clone(),
                        bin,
                        ws_root.clone(),
                        None,
                    )
                    .with_extra_env(slot_env),
                    ProviderProtocol::CodexAppServer,
                    model_id,
                    effort,
                    routed_prompt,
                    "chatgpt.com",
                    on_delta,
                    observation,
                );
                return format_adapter_outcome(res);
            }
            let msg = "未检测到官方 Codex CLI，未发生静默降级或自动切换模型。请安装官方 Codex，或切换到其他已接入账号 / 自定义 API。".to_string();
            on_delta(&msg);
            (msg, None, "unconfirmed".to_string(), None)
        }
        "antigravity_acp" => {
            if let Some(bin) = cli.agy_acp.binary_path {
                let pool_key = if slot_key_suffix.is_empty() {
                    "agy_default".to_string()
                } else {
                    slot_key_suffix.clone()
                };
                let res = run_cached_stdio_adapter(
                    state,
                    &pool_key,
                    StdioProviderConfig::agy_acp(pool_key.clone(), bin, ws_root.clone(), None)
                        .with_extra_env(slot_env),
                    ProviderProtocol::AcpOfficial,
                    model_id,
                    effort,
                    routed_prompt,
                    "antigravity.google",
                    on_delta,
                    observation,
                );
                return format_adapter_outcome(res);
            }
            let msg = "未检测到官方 `agy` CLI，未发生静默降级或自动切换模型。请确认 `agy acp` 可用，或切换到其他已接入账号 / 自定义 API。".to_string();
            on_delta(&msg);
            (msg, None, "unconfirmed".to_string(), None)
        }
        _ => {
            let msg = format!(
                "不支持的模型通道 `{provider}`；请先在「设置 → 账号与 API」接入账号或配置自定义/本地模型 API。"
            );
            on_delta(&msg);
            (msg, None, "unsupported_provider".to_string(), None)
        }
    }
}
static TURN_SEQ: AtomicU64 = AtomicU64::new(0);

fn next_turn_id() -> String {
    let seq = TURN_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("turn-{}-{seq}", now_epoch_ms())
}

fn tagged_adapters(
    state: &StudioAppState,
    tag: &str,
) -> Vec<(String, Arc<PersistentStdioModelAdapter>)> {
    let suffix = format!(":{tag}");
    state
        .live_adapters
        .lock()
        .map(|map| {
            map.iter()
                .filter(|(key, _)| key.ends_with(&suffix))
                .map(|(key, adapter)| (key.clone(), Arc::clone(adapter)))
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn stop_isolated_adapters(state: &StudioAppState, tag: &str) {
    for (_, adapter) in tagged_adapters(state, tag) {
        adapter.terminate_active_group();
    }
}

pub(crate) fn release_isolated_adapters(state: &StudioAppState, tag: &str) {
    for (key, adapter) in tagged_adapters(state, tag) {
        adapter.terminate_active_group();
        if let Ok(mut map) = state.live_adapters.lock() {
            map.remove(&key);
        }
        if let Ok(mut gw) = state.model_gateway.lock() {
            gw.remove_account_pool(&key);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_cached_stdio_adapter(
    state: &Arc<StudioAppState>,
    key: &str,
    cfg: StdioProviderConfig,
    protocol: ProviderProtocol,
    model_id: &str,
    effort: ReasoningEffort,
    prompt: &str,
    target_host: &str,
    on_delta: &mut dyn FnMut(&str),
    observation: &mut TurnObservation<'_>,
) -> Result<(String, TurnReceipt), GatewayError> {
    if observation.stop.is_stopped() {
        return Err(GatewayError::AdapterError(TURN_STOPPED.to_string()));
    }
    let quota_slot = key.strip_prefix("slot:").unwrap_or(key).to_string();
    // Security invariant: a blind review or an arena contestant runs in its own adapter, launched in its own directory.
    let blind_key;
    let (key, cfg) = match observation.cwd_override.clone() {
        Some((dir, tag)) => {
            blind_key = format!("{key}:{tag}");
            let mut cfg = cfg;
            cfg.working_dir = dir;
            cfg.account_slot = blind_key.clone();
            if observation.writes.access() != TurnAccess::ReadOnly {
                cfg = cfg.with_studio_writes();
            }
            (blind_key.as_str(), cfg)
        }
        None => (key, cfg.with_studio_writes()),
    };
    let live_env: BTreeMap<String, String> = std::env::vars().collect();
    let (billing_policy, active_overlay) = state
        .kernel_store
        .lock()
        .ok()
        .map(|s| {
            let pol = s
                .get_billing_policy()
                .ok()
                .and_then(|r| BillingPolicy::parse(&r))
                .unwrap_or(BillingPolicy::SubscriptionOnly);
            let ov = s
                .get_active_model_overlay_json()
                .ok()
                .flatten()
                .and_then(|raw| serde_json::from_str::<ModelOverlay>(&raw).ok())
                .filter(|o| o.model_version_pin == model_id);
            (pol, ov)
        })
        .unwrap_or((BillingPolicy::SubscriptionOnly, None));

    let (adapter, adapter_replaced) = {
        let mut map = state
            .live_adapters
            .lock()
            .map_err(|_| GatewayError::AdapterError("adapter_pool_lock_poisoned".to_string()))?;
        // CONCURRENCY: an adapter process keeps its launch directory, so a project change must replace it.
        let moved = map
            .get(key)
            .is_some_and(|a| a.working_dir() != cfg.working_dir.as_path());
        // RATIONALE: an emergency stop empties this map but not the gateway pool; without a new pool entry the conversation to resume would be set on one adapter and the turn sent through another.
        let replaced = moved || !map.contains_key(key);
        if moved {
            if let Some(stale) = map.remove(key) {
                stale.terminate_active_group();
            }
        }
        let adapter = map
            .entry(key.to_string())
            .or_insert_with(|| {
                Arc::new(PersistentStdioModelAdapter::with_estop(
                    cfg,
                    Arc::clone(&state.estop),
                ))
            })
            .clone();
        (adapter, replaced)
    };

    let (active_ws, active_thr) = state.active_scope();
    let upstream_session_key = format!("{protocol:?}:{key}");
    let resume_sid = state.kernel_store.lock().ok().and_then(|s| {
        let thr = s.get_thread(&active_ws, &active_thr).ok().flatten()?;
        let map: serde_json::Map<String, Value> =
            serde_json::from_str(&thr.upstream_session_json).ok()?;
        map.get(&upstream_session_key)
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    });
    // Security invariant: a blind reviewer must not see other roles through a shared upstream session.
    let resume_sid = resume_sid.filter(|_| !observation.isolated_session);
    state.local_log.context(
        "before",
        observation.isolated_session,
        adapter_replaced,
        resume_sid.as_deref(),
        None,
    );
    adapter.set_resume_session_id(resume_sid.clone());

    let req = TurnRequest {
        turn_id: next_turn_id(),
        session_id: "studio-main".to_string(),
        prompt: prompt.to_string(),
        selection: LockedModelSelection {
            account_slot: key.to_string(),
            provider: protocol,
            model_id: model_id.to_string(),
            effort,
            billing_policy,
            allow_elastic_escalation: false,
        },
        overlay: active_overlay,
        target_host: target_host.to_string(),
    };

    // CONCURRENCY: hold model_gateway mutex only during prepare/finalize, never while streaming adapter I/O.
    let (prepared_adapter, mem_egress_seq, dispatched_req) = {
        let mut gw = state
            .model_gateway
            .lock()
            .map_err(|_| GatewayError::AdapterError("model_gateway_lock_poisoned".to_string()))?;
        // CONCURRENCY: a replaced adapter must also replace the gateway pool, or the old launch directory keeps serving turns.
        if adapter_replaced || !gw.has_pool(key) {
            gw.register_account_pool(key.to_string(), protocol, false, adapter);
        }
        gw.prepare_dispatch(&req, &live_env)?
    };

    // Security invariant: the receipt covers images by content hash, so an attachment never leaves without a trace.
    let mut egress_payload = dispatched_req.prompt.clone();
    for image in &observation.images {
        egress_payload.push_str(&format!("\n[image {} sha256:{}]", image.mime, image.sha256));
    }
    let egress_seq = {
        let mut store = state
            .kernel_store
            .lock()
            .map_err(|_| GatewayError::AdapterError("kernel_store_lock_poisoned".to_string()))?;
        let rcpt = store
            .record_egress_before_send_with_policy(
                "model_gateway",
                target_host,
                billing_policy.as_str(),
                &egress_payload,
                &live_env,
                now_epoch_ms(),
            )
            .map_err(|e| GatewayError::EgressDenied(format!("{e:?}")))?;
        rcpt.seq
    };
    state.emit_push_in_lane(
        OutboxLane::Audit,
        "model_called",
        json!({
            "slot": key,
            "host": target_host,
            "billing_policy": billing_policy.as_str(),
            "model_requested": model_id,
            "egress_seq": egress_seq
        }),
    );

    prepared_adapter.set_turn_images(
        &dispatched_req.turn_id,
        std::mem::take(&mut observation.images),
    );
    (observation.on_model_call)();
    let access = observation.writes.access();
    let on_activity = &mut *observation.on_activity;
    let saving = observation.stop.saving();
    let streamed = prepared_adapter.start_turn_writing(
        &dispatched_req,
        &access,
        &observation.stop,
        &mut *on_delta,
        on_activity,
        &mut *observation.writes,
    );
    observation.context_usage = prepared_adapter.last_context_usage();
    let readings: Vec<_> = prepared_adapter
        .take_rate_limit_events()
        .iter()
        .flat_map(read_stream_pools)
        .collect();
    if !readings.is_empty() {
        let vendor = match protocol {
            ProviderProtocol::CodexAppServer => "codex",
            ProviderProtocol::ClaudeBidirectionalStream => "claude",
            ProviderProtocol::AcpOfficial => "antigravity",
            ProviderProtocol::OfficialRestApi => "custom_api",
        };
        let stored = state.quota_registry.lock().map_or(0, |mut quota| {
            quota.ingest_readings(
                &quota_slot,
                vendor,
                QuotaSignalSource::StreamPush,
                readings,
                now_epoch_ms(),
            )
        });
        if stored > 0 {
            state.emit_push(
                "quota_updated",
                json!({"slot_id": quota_slot, "source": "stream_push"}),
            );
        }
    }
    let raw = match streamed {
        Ok(r) => r,
        Err(err_text) if err_text == TURN_STOPPED => {
            if let Some(sid) = observation.stop.conversation() {
                if !observation.isolated_session {
                    let key = &upstream_session_key;
                    remember_upstream_session(state, &active_ws, &active_thr, key, &sid);
                }
            }
            return Err(GatewayError::AdapterError(err_text));
        }
        Err(err_text) => {
            if err_text == UPSTREAM_SESSION_UNAVAILABLE {
                forget_upstream_session(state, &active_ws, &active_thr, &upstream_session_key);
            }
            let attribution = classify_failure_error(&err_text);
            let decision =
                evaluate_failure_attribution(attribution, &req.selection, 0, None, target_host);
            state.emit_push_in_lane(
                OutboxLane::Audit,
                "failure_attributed",
                json!({
                    "slot": key,
                    "host": target_host,
                    "attribution": decision.attribution,
                    "disposition": decision.disposition,
                    "consumes_handoff_budget": decision.consumes_handoff_budget,
                    "escalated": decision.escalated,
                    "reason": decision.reason
                }),
            );
            return Err(GatewayError::AdapterError(err_text));
        }
    };
    let verified = {
        let mut gw = state
            .model_gateway
            .lock()
            .map_err(|_| GatewayError::AdapterError("model_gateway_lock_poisoned".to_string()))?;
        gw.finalize_verified_turn(&req, raw, mem_egress_seq)?
    };
    state.local_log.context(
        "receipt",
        observation.isolated_session,
        adapter_replaced,
        resume_sid.as_deref(),
        Some(&verified.upstream_session_id),
    );
    if !observation.isolated_session {
        let sid = &verified.upstream_session_id;
        remember_upstream_session(state, &active_ws, &active_thr, &upstream_session_key, sid);
    }
    drop(saving);
    let mut text = verified.text_chunks.join("");
    if text.trim().is_empty() && prepared_adapter.last_turn_refused_changes() {
        text = match (prepared_adapter.writes_through_studio(), &access) {
            (false, _) => LOOK_ONLY_NOTE,
            (true, TurnAccess::ReadOnly) => READ_ONLY_TURN_NOTE,
            (true, _) => NOTHING_WRITTEN_NOTE,
        }
        .to_string();
        on_delta(&text);
    }
    Ok((text, verified.receipt))
}

fn remember_upstream_session(state: &StudioAppState, ws: &str, thr: &str, key: &str, sid: &str) {
    if sid.trim().is_empty() {
        return;
    }
    let Ok(mut store) = state.kernel_store.lock() else {
        return;
    };
    let mut map = store
        .get_thread(ws, thr)
        .ok()
        .flatten()
        .and_then(|t| {
            serde_json::from_str::<serde_json::Map<String, Value>>(&t.upstream_session_json).ok()
        })
        .unwrap_or_default();
    map.insert(key.to_string(), Value::String(sid.to_string()));
    let raw = Value::Object(map).to_string();
    let _ = store.update_thread_upstream_session(ws, thr, &raw, now_epoch_ms());
}

fn forget_upstream_session(state: &StudioAppState, ws: &str, thr: &str, key: &str) {
    let Ok(mut store) = state.kernel_store.lock() else {
        return;
    };
    let Ok(Some(thread)) = store.get_thread(ws, thr) else {
        return;
    };
    let mut map: serde_json::Map<String, Value> =
        serde_json::from_str(&thread.upstream_session_json).unwrap_or_default();
    if map.remove(key).is_some() {
        let raw = Value::Object(map).to_string();
        let _ = store.update_thread_upstream_session(ws, thr, &raw, now_epoch_ms());
    }
}

const LOOK_ONLY_NOTE: &str =
    "模型想修改文件或运行命令，但这里只让它看和回答，所以没有执行，也没有给出文字回复。";
const CONVERSATION_GONE_NOTE: &str = "Claude 已经找不到这个话题之前的会话，可能是被它自己清理了。请把这条消息再发一次，会从新会话开始；Claude 看不到更早的内容，需要时请把要点写进消息里。";
const READ_ONLY_TURN_NOTE: &str = "模型想修改文件或运行命令，但本轮是只读的，所以没有执行，也没有给出文字回复。需要改文件时，请把权限模式换成逐次审阅或边界自动，并选择可改文件的角色，再发一次。";
const NOTHING_WRITTEN_NOTE: &str = "模型想修改文件或运行命令，但没有执行，也没有给出文字回复。原因在这条回复的工作记录里。这个通道不能运行命令，需要时请换用 Codex。";

fn acp_failure_text(code: &str) -> Option<&'static str> {
    Some(match code.split(':').next().unwrap_or_default() {
        "acp_sandbox_unavailable" | "acp_sandbox_refused_to_start" => {
            "只读沙箱没能启动，所以没有运行这个模型通道，也没有改成不受限制地运行。请重启 Studio 再试，或换用 Codex、Claude。"
        }
        "acp_sandbox_unsupported_launcher" => {
            "这个模型的启动程序是脚本包装，只读沙箱管不住它，所以没有运行。请用官方方式重新安装 Antigravity 或 Gemini 后再试。"
        }
        "acp_sandbox_unsafe_path" => {
            "项目或配置目录的路径里有只读沙箱处理不了的字符，所以没有运行。请改名后再试。"
        }
        "acp_sandbox_prepare_failed" => {
            "只读沙箱需要的目录没有准备好，所以没有运行。请检查磁盘空间和用户目录的权限后再试。"
        }
        "acp_sandbox_blocked_startup" => {
            "这个模型启动时要运行别的命令，被只读沙箱拦下了，会话没有打开。请检查项目和用户的 .gemini/settings.json，去掉 tools.discoveryCommand 之类的启动命令后再试。"
        }
        "acp_write_tools_unavailable" => {
            "Studio 代为保存文件的本机服务没能启动，所以没有运行这个模型。请重启 Studio 再试，或换用 Codex、Claude。"
        }
        "acp_model_switch_refused" => {
            "厂商程序没有接受切换到所选模型的请求，所以这条消息没有发送，也没有改用别的模型。请在设置里刷新这个账号的模型列表，重新选一个模型后再试。"
        }
        "acp_sign_in_needed" => {
            "这个模型没有登录，或登录已失效。Antigravity 可以在设置的账号页登录，Gemini 请在终端运行一次 gemini 完成登录，然后再试。存在系统钥匙串里的 Gemini API key 在只读沙箱里用不了，请改用 Google 账号登录。"
        }
        _ => return None,
    })
}

fn format_adapter_outcome(
    res: Result<(String, TurnReceipt), GatewayError>,
) -> (String, Option<String>, String, Option<TurnReceipt>) {
    match res {
        Ok((text, receipt)) => {
            let label = match receipt.confirmation {
                ReceiptConfirmation::Confirmed => "confirmed".to_string(),
                ReceiptConfirmation::Unconfirmed => "unconfirmed".to_string(),
            };
            (text, receipt.actual_model.clone(), label, Some(receipt))
        }
        Err(GatewayError::BillingPolicyViolation) => (
            "当前费用策略禁止调用该通道，未发送请求。".to_string(),
            None,
            "billing_policy_blocked".to_string(),
            None,
        ),
        Err(GatewayError::EgressDenied(reason)) => (
            format!("出站脱敏与白名单网关拦截：{reason}"),
            None,
            "egress_blocked".to_string(),
            None,
        ),
        Err(GatewayError::EmptyReportedModel) => (
            "上游返回空白模型回执，已按安全铁律拒收。".to_string(),
            None,
            "mismatch_blocked".to_string(),
            None,
        ),
        Err(GatewayError::ConflictingFrameModels {
            init_model,
            answer_model,
        }) => (
            format!("检测到 init 帧模型 `{init_model}` 与 answer 帧模型 `{answer_model}` 自相矛盾，已拒收。"),
            Some(answer_model),
            "mismatch_blocked".to_string(),
            None,
        ),
        Err(GatewayError::SilentDowngradeDetected { expected, actual }) => (
            format!("检测到上游返回模型/槽位 `{actual}` 与用户锁定值 `{expected}` 不一致，已拒收（禁止静默降级）。"),
            Some(actual),
            "mismatch_blocked".to_string(),
            None,
        ),
        Err(GatewayError::TerminalPollutionRejected { reason, .. }) => (
            format!("本轮触发终态污染铁律（C01）：检测到拒绝/中止/协议错误帧 `{reason}`，即使后续收到 completed 也永久判败。"),
            None,
            "terminal_polluted".to_string(),
            None,
        ),
        Err(GatewayError::UsageConservationViolation { reason, .. }) => (
            format!("本轮触发用量守恒校验拦截（C05）：`{reason}`，已保留已知成本并拒收异常结果。"),
            None,
            "usage_conservation_blocked".to_string(),
            None,
        ),
        Err(GatewayError::AdapterError(code)) if code == CLAUDE_EXITED_SILENTLY => (
            "Claude 程序没有返回任何内容就退出了。Studio 需要支持受限模式（--restricted）的版本，请更新 Claude Code 后再试。".to_string(),
            None,
            "unconfirmed".to_string(),
            None,
        ),
        Err(GatewayError::AdapterError(code)) if code == UPSTREAM_SESSION_UNAVAILABLE => (
            CONVERSATION_GONE_NOTE.to_string(),
            None,
            "unconfirmed".to_string(),
            None,
        ),
        Err(GatewayError::AdapterError(code)) if acp_failure_text(&code).is_some() => (
            acp_failure_text(&code).unwrap_or_default().to_string(),
            None,
            "unconfirmed".to_string(),
            None,
        ),
        Err(err) => (
            format!("官方协议通道返回错误（未静默切换模型，未自动重试）：{err:?}"),
            None,
            "unconfirmed".to_string(),
            None,
        ),
    }
}

async fn api_hyperdive_doctor(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let Some(ref bin) = state.hyperdive_bin else {
        return Json(json!({
            "ok": false,
            "isolated_process": true,
            "error": "hyperdive_binary_not_configured"
        }))
        .into_response();
    };
    if !bin.is_file() {
        return Json(json!({
            "ok": false,
            "isolated_process": true,
            "error": format!("hyperdive_binary_missing:{}", bin.display())
        }))
        .into_response();
    }
    match Command::new(bin).arg("doctor").output() {
        Ok(out) if out.status.success() => {
            let parsed: Value = serde_json::from_slice(&out.stdout)
                .unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&out.stdout)}));
            Json(json!({"ok": true, "isolated_process": true, "doctor": parsed})).into_response()
        }
        Ok(out) => Json(json!({
            "ok": false,
            "isolated_process": true,
            "error": String::from_utf8_lossy(&out.stderr).to_string()
        }))
        .into_response(),
        Err(err) => Json(json!({
            "ok": false,
            "isolated_process": true,
            "error": err.to_string()
        }))
        .into_response(),
    }
}

#[derive(Debug, Deserialize, Default)]
struct PtySpawnBody {
    #[serde(default)]
    interactive: bool,
}

#[derive(Debug, Deserialize)]
struct PtyRawInputBody {
    session_id: String,
    data: String,
}

#[derive(Debug, Deserialize)]
struct PtyWriteBody {
    session_id: String,
    command: String,
    #[serde(default)]
    execution_mode: Option<String>,
    #[serde(default = "default_guard_available")]
    guard_available: bool,
    #[serde(default)]
    approval_id: Option<String>,
    #[serde(default)]
    action_id: Option<String>,
    #[serde(default)]
    task_id: Option<String>,
    #[serde(default)]
    root_task_id: Option<String>,
    #[serde(default)]
    estimated_cost_units: u64,
}

fn default_guard_available() -> bool {
    true
}

#[derive(Debug, Deserialize)]
struct PtyCloseBody {
    session_id: String,
}

#[derive(Debug, Deserialize)]
struct PtyReadQuery {
    session_id: String,
    #[serde(default)]
    after_seq: u64,
    token: Option<String>,
}

async fn api_hyperdive_status(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let st = state.hyperdive.status();
    Json(json!({ "ok": true, "session": st })).into_response()
}

async fn api_hyperdive_start(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    if state.estop.is_engaged() {
        return (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "error": "estop_engaged"})),
        )
            .into_response();
    }
    match state.hyperdive.start_daemon() {
        Ok(st) => {
            state.desktop_gate.clear_halt();
            let _ = state.hyperdive.reset_stop_with_human_confirmation(true);
            if headers
                .get("x-hyperdive-intent")
                .is_some_and(|h| h == "user-enable")
                && desktop_gate::load_hyperdive_settings(&state).safety_policy
                    == "confirm_high_risk"
            {
                let (project, thread) = state.active_scope();
                let _ = state.desktop_gate.grant_session_lease(
                    &project,
                    &thread,
                    state.estop.current_epoch(),
                    now_epoch_ms(),
                );
            }
            state.emit_push("hyperdive_state", json!(st));
            state.capsule.notify_changed();
            Json(json!({ "ok": true, "session": st })).into_response()
        }
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

async fn api_hyperdive_stop(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let _ = desktop_gate::halt_hyperdive(&state, "user_disabled", None);
    let _ = state.hyperdive.stop_daemon();
    let st = state.hyperdive.status();
    state.emit_push("hyperdive_state", json!(st));
    Json(json!({ "ok": true, "session": st })).into_response()
}

#[derive(Debug, Deserialize)]
struct HyperDiveObserveBody {
    #[serde(default)]
    include_image: bool,
    #[serde(default)]
    include_ocr: bool,
}

async fn api_hyperdive_front_window(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    match state.hyperdive.front_window() {
        Ok(win) => Json(json!({ "ok": true, "front_window": win })).into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

async fn api_hyperdive_observe(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<HyperDiveObserveBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    if state.estop.is_engaged() {
        return (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "error": "estop_engaged"})),
        )
            .into_response();
    }
    match state
        .hyperdive
        .observe_safe_frame(body.include_image, body.include_ocr)
    {
        Ok(frame) => Json(json!({ "ok": true, "frame": frame })).into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

async fn api_pty_spawn(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    body: axum::body::Bytes,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    if state.estop.is_engaged() {
        return (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "error": "estop_engaged"})),
        )
            .into_response();
    }
    let parsed: PtySpawnBody = if body.is_empty() || body.as_ref() == b"null" {
        PtySpawnBody::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(b) => b,
            Err(err) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "ok": false, "error": format!("invalid_body:{err}") })),
                )
                    .into_response();
            }
        }
    };
    let ws_root = match active_workspace_root_or_response(&state) {
        Ok(root) => root,
        Err(resp) => return resp,
    };
    let spawned = if parsed.interactive {
        state.pty_host.spawn_interactive_session(ws_root)
    } else {
        state.pty_host.spawn_session(ws_root)
    };
    match spawned {
        Ok(info) => Json(json!({ "ok": true, "session": info })).into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": format!("{err:?}") })),
        )
            .into_response(),
    }
}

async fn api_pty_raw_input(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<PtyRawInputBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    if state.estop.is_engaged() {
        return (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "error": "estop_engaged"})),
        )
            .into_response();
    }
    let ws_root = match active_workspace_root_or_response(&state) {
        Ok(root) => root,
        Err(resp) => return resp,
    };
    if let Some(session_cwd) = state.pty_host.session_cwd(&body.session_id) {
        if session_cwd != ws_root {
            return (
                StatusCode::CONFLICT,
                Json(json!({
                    "ok": false,
                    "error": "pty_session_workspace_mismatch",
                    "session_cwd": session_cwd.display().to_string()
                })),
            )
                .into_response();
        }
    }
    match state
        .pty_host
        .write_raw_human_input(&body.session_id, &body.data)
    {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": format!("{err:?}") })),
        )
            .into_response(),
    }
}

async fn api_pty_write(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<PtyWriteBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    if state.estop.is_engaged() {
        return (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "error": "estop_engaged"})),
        )
            .into_response();
    }
    let exec_mode = match body.execution_mode.as_deref() {
        Some("unattended") => ExecutionMode::Unattended,
        _ => ExecutionMode::Interactive,
    };
    let availability = if body.guard_available {
        GuardAvailability::Available
    } else {
        GuardAvailability::Unavailable
    };
    let active_boundary = state
        .active_freeze
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|a| a.boundary.clone()));
    let ws_root = match active_workspace_root_or_response(&state) {
        Ok(root) => root,
        Err(resp) => return resp,
    };
    if let Some(session_cwd) = state.pty_host.session_cwd(&body.session_id) {
        if session_cwd != ws_root {
            return (
                StatusCode::CONFLICT,
                Json(json!({
                    "ok": false,
                    "error": "pty_session_workspace_mismatch",
                    "session_cwd": session_cwd.display().to_string()
                })),
            )
                .into_response();
        }
    }
    let ws_boundary = match state.workspace_boundary(&ws_root) {
        Ok(b) => b,
        Err(err) => {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({
                    "ok": false,
                    "error": "freeze_boundary_violation",
                    "detail": format!("{err:?}")
                })),
            )
                .into_response();
        }
    };
    let boundary_ref = active_boundary.as_ref().unwrap_or(&ws_boundary);

    // Security invariant: hard BashGuard blocks (HIGH / Deny / unavailable) reject before any approval ticket is created.
    let guard_report = evaluate_bash_command(
        &body.command,
        &ws_root,
        Some(boundary_ref),
        exec_mode,
        availability,
    );
    if guard_report.decision == GuardDecision::Deny
        || (guard_report.polarity == SafetyPolarity::High
            && availability == GuardAvailability::Available)
    {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "ok": false,
                "error": "blocked_by_bash_guard",
                "reason": guard_report.reasons.join("; ")
            })),
        )
            .into_response();
    }
    let pty_payload = serde_json::to_string(&json!({
        "session_id": body.session_id,
        "command": body.command
    }))
    .unwrap_or_else(|_| "{}".to_string());
    if let Err(resp) = enforce_thread_permission_gate(
        &state,
        "pty_exec",
        &format!(
            "执行命令：{}",
            body.command.chars().take(80).collect::<String>()
        ),
        &pty_payload,
        body.approval_id.as_deref(),
    ) {
        return resp;
    }

    if let Some(ref raw_aid) = body.action_id {
        state.emit_push_in_lane(
            OutboxLane::Audit,
            "tool_requested",
            json!({"tool": "pty_write", "action_id": raw_aid}),
        );
        let intent_params = SideEffectIntentParams {
            action_id: raw_aid.clone(),
            task_id: body
                .task_id
                .clone()
                .unwrap_or_else(|| format!("pty-{}", body.session_id)),
            root_task_id: body
                .root_task_id
                .clone()
                .unwrap_or_else(|| "root-pty".to_string()),
            lease_epoch: None,
            expires_at_ms: None,
            estimated_cost_units: body.estimated_cost_units,
            permission: CapabilityGrant::WorkspaceWrite,
            payload_digest_input: format!("pty_write|{}|{}", body.session_id, body.command),
        };
        let action_id = match begin_wal_side_effect(&state, &intent_params) {
            Ok(id) => id,
            Err(resp) => {
                state.emit_push_in_lane(
                    OutboxLane::Audit,
                    "tool_completed",
                    json!({"tool": "pty_write", "action_id": raw_aid, "ok": false, "error_code": "wal_rejected"}),
                );
                return resp;
            }
        };
        state.emit_push_in_lane(
            OutboxLane::Audit,
            "tool_validated",
            json!({"tool": "pty_write", "action_id": action_id.as_str()}),
        );
        let write_res = state.pty_host.write_command_with_policy(
            &body.session_id,
            &body.command,
            Some(boundary_ref),
            exec_mode,
            availability,
        );
        return match write_res {
            Ok(()) => {
                finish_wal_side_effect_ok(
                    &state,
                    &action_id,
                    &intent_params.root_task_id,
                    &intent_params.task_id,
                    intent_params.estimated_cost_units,
                );
                state.emit_push_in_lane(
                    OutboxLane::Audit,
                    "tool_completed",
                    json!({"tool": "pty_write", "action_id": action_id.as_str(), "ok": true}),
                );
                Json(json!({ "ok": true, "action_id": action_id.as_str() })).into_response()
            }
            Err(PtyHostError::CommandBlockedByBashGuard(reason)) => {
                finish_wal_side_effect_err(&state, &action_id, &reason);
                state.emit_push_in_lane(
                    OutboxLane::Audit,
                    "tool_completed",
                    json!({"tool": "pty_write", "action_id": action_id.as_str(), "ok": false, "error_code": "blocked_by_bash_guard"}),
                );
                (
                    StatusCode::FORBIDDEN,
                    Json(
                        json!({ "ok": false, "error": "blocked_by_bash_guard", "reason": reason }),
                    ),
                )
                    .into_response()
            }
            Err(err) => {
                let err_str = format!("{err:?}");
                finish_wal_side_effect_err(&state, &action_id, &err_str);
                state.emit_push_in_lane(
                    OutboxLane::Audit,
                    "tool_completed",
                    json!({"tool": "pty_write", "action_id": action_id.as_str(), "ok": false, "error_code": "pty_write_failed"}),
                );
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "ok": false, "error": err_str })),
                )
                    .into_response()
            }
        };
    }

    state.emit_push_in_lane(
        OutboxLane::Audit,
        "tool_requested",
        json!({"tool": "pty_write", "action_id": Value::Null}),
    );
    match state.pty_host.write_command_with_policy(
        &body.session_id,
        &body.command,
        Some(boundary_ref),
        exec_mode,
        availability,
    ) {
        Ok(()) => {
            state.emit_push_in_lane(
                OutboxLane::Audit,
                "tool_validated",
                json!({"tool": "pty_write", "action_id": Value::Null}),
            );
            state.emit_push_in_lane(
                OutboxLane::Audit,
                "tool_completed",
                json!({"tool": "pty_write", "action_id": Value::Null, "ok": true}),
            );
            Json(json!({ "ok": true })).into_response()
        }
        Err(PtyHostError::CommandBlockedByBashGuard(reason)) => {
            state.emit_push_in_lane(
                OutboxLane::Audit,
                "tool_completed",
                json!({"tool": "pty_write", "action_id": Value::Null, "ok": false, "error_code": "blocked_by_bash_guard"}),
            );
            (
                StatusCode::FORBIDDEN,
                Json(json!({ "ok": false, "error": "blocked_by_bash_guard", "reason": reason })),
            )
                .into_response()
        }
        Err(err) => {
            state.emit_push_in_lane(
                OutboxLane::Audit,
                "tool_completed",
                json!({"tool": "pty_write", "action_id": Value::Null, "ok": false, "error_code": "pty_write_failed"}),
            );
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": format!("{err:?}") })),
            )
                .into_response()
        }
    }
}

async fn api_pty_read(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<PtyReadQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    if let Err(resp) = pty_session_guard(&state, &q.session_id) {
        return *resp;
    }
    match state.pty_host.read_since(&q.session_id, q.after_seq) {
        Ok((chunks, latest_seq, alive)) => Json(json!({
            "ok": true,
            "chunks": chunks,
            "latest_seq": latest_seq,
            "alive": alive
        }))
        .into_response(),
        Err(err) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": format!("{err:?}") })),
        )
            .into_response(),
    }
}

async fn api_pty_close(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<PtyCloseBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    if let Err(resp) = pty_session_guard(&state, &body.session_id) {
        return *resp;
    }
    let closed = state.pty_host.close_session(&body.session_id);
    Json(json!({ "ok": true, "closed": closed })).into_response()
}

async fn api_memory_search(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<MemorySearchQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let repo_id = match active_memory_repo_or_response(&state) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let query = q.q.unwrap_or_default();
    let Ok(mut store) = state.memory_store.lock() else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": "memory_lock_poisoned"})),
        )
            .into_response();
    };
    if query.trim().is_empty() {
        match store.list_active_items_for_repo(&repo_id, now_epoch_ms()) {
            Ok(items) => Json(json!({"ok": true, "items": items})).into_response(),
            Err(err) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error": err.to_string()})),
            )
                .into_response(),
        }
    } else {
        match store.recall(&repo_id, &query, now_epoch_ms()) {
            Ok(out) => Json(json!({
                "ok": true,
                "hard_vetoes": out.hard_vetoes,
                "user_rules": out.user_rules,
                "items": out.matched_facts
            }))
            .into_response(),
            Err(err) => (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": err.to_string()})),
            )
                .into_response(),
        }
    }
}

async fn api_memory_add(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<MemoryAddBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let kind = match body.kind.as_str() {
        "user_rule" => MemoryRecordKind::UserRule,
        "hard_veto" => MemoryRecordKind::HardVeto,
        "preference" => MemoryRecordKind::Preference,
        "owner_card" => MemoryRecordKind::OwnerCard,
        _ => MemoryRecordKind::VerifiedFact,
    };
    let repo_id = match active_memory_repo_or_response(&state) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let Ok(mut store) = state.memory_store.lock() else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": "memory_lock_poisoned"})),
        )
            .into_response();
    };
    let input = MemoryItemInput {
        item_id: body.item_id,
        repo_id,
        kind,
        entity_key: body.entity_key,
        body: body.body,
        source_ref: "studio-ui".to_string(),
        expires_at_ms: None,
        supersedes_item_id: body
            .supersedes_item_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
    };
    match store.write_item(&input, &BTreeMap::new(), now_epoch_ms()) {
        Ok(()) => {
            state.emit_push_in_lane(
                OutboxLane::Audit,
                "memory_written",
                json!({"action": "upsert", "item_id": input.item_id}),
            );
            drop(store);
            let mirror = memory_runtime::sync_mirror(&state, &state.active_scope().0);
            state.emit_push(
                "memory_updated",
                json!({"action": "upsert", "item_id": input.item_id}),
            );
            Json(json!({"ok": true, "item_id": input.item_id, "mirror": mirror})).into_response()
        }
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": err.to_string()})),
        )
            .into_response(),
    }
}

async fn api_memory_unsay(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<MemoryUnsayBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let repo_id = match active_memory_repo_or_response(&state) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let Ok(mut store) = state.memory_store.lock() else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": "memory_lock_poisoned"})),
        )
            .into_response();
    };
    match store.unsay_or_delete(&repo_id, &body.item_id, &body.reason, now_epoch_ms()) {
        Ok(audit) => {
            drop(store);
            crate::mcp_runtime::erase_deleted_text(&state, &body.item_id);
            let mirror = memory_runtime::sync_mirror(&state, &state.active_scope().0);
            state.emit_push(
                "memory_updated",
                json!({"action": "unsay", "item_id": audit.item_id}),
            );
            Json(json!({"ok": true, "audit": audit, "mirror": mirror})).into_response()
        }
        Err(err) => (
            StatusCode::NOT_FOUND,
            Json(json!({"ok": false, "error": err.to_string()})),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize, Default)]
struct MemoryExportBody {
    #[serde(default)]
    share_scope: Option<String>,
}

async fn api_memory_export(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    body: axum::body::Bytes,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let repo_id = match active_memory_repo_or_response(&state) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let parsed_body: MemoryExportBody = if body.is_empty() || body.as_ref() == b"null" {
        MemoryExportBody::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(b) => b,
            Err(err) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "ok": false, "error": format!("invalid_body:{err}") })),
                )
                    .into_response();
            }
        }
    };
    let share_scope = match parsed_body.share_scope.as_deref().map(str::trim) {
        Some("private_local_backup") => ExportShareScope::PrivateLocalBackup,
        Some("public_contribution_opt_in") => ExportShareScope::PublicContributionOptIn,
        _ => ExportShareScope::CrossPlatformPortable,
    };
    let export_dir = state
        .data_dir
        .join(format!("portable-export-{}", now_epoch_ms()));
    let active_decisions: Vec<String> = state
        .orchestrator
        .lock()
        .map(|o| {
            o.active_decisions()
                .into_iter()
                .map(|d| format!("{} (r{}): {}", d.decision_id, d.revision, d.summary))
                .collect()
        })
        .unwrap_or_default();
    let approved_packs: Vec<MethodPackV1> = state
        .kernel_store
        .lock()
        .map(|s| {
            s.list_governed_method_packs(&state.active_scope().0)
                .unwrap_or_default()
        })
        .unwrap_or_default()
        .into_iter()
        .filter_map(stored_to_governed_method_pack)
        .filter(|g| !g.is_builtin && g.status == SkillGovernanceState::Enabled)
        .map(|g| g.pack)
        .collect();
    let live_env: BTreeMap<String, String> = std::env::vars().collect();
    let Ok(store) = state.memory_store.lock() else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": "memory_lock_poisoned"})),
        )
            .into_response();
    };
    let req = ExportRequest {
        repo_id: &repo_id,
        active_decisions,
        method_packs: approved_packs,
        share_scope,
        env_vars: &live_env,
        dest_dir: &export_dir,
        now_ms: now_epoch_ms(),
    };
    match export_portable_bundle(&store, req) {
        Ok(manifest) => Json(json!({
            "ok": true,
            "export_dir": export_dir.display().to_string(),
            "manifest": manifest
        }))
        .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": format!("{err:?}")})),
        )
            .into_response(),
    }
}

async fn api_git_status(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let ws_root = match active_workspace_root_or_response(&state) {
        Ok(root) => root,
        Err(resp) => return resp,
    };
    let ask = |args: &[&str]| workbench_runtime::git_or_reason(&ws_root, args);
    let asked = ask(&["rev-parse", "--abbrev-ref", "HEAD"]).and_then(|branch| {
        let head = ask(&["rev-parse", "--short=12", "HEAD"])?;
        Ok((branch, head, ask(&["status", "--short"])?))
    });
    let (branch, head, status) = match asked {
        Ok(asked) => asked,
        Err(resp) => return resp,
    };
    let or = |said: &str, missing: &str| match said.trim() {
        "" => missing.to_string(),
        said => said.to_string(),
    };
    let (branch, head) = (or(&branch, "detached"), or(&head, "unknown"));
    let dirty_files: Vec<String> = status.lines().map(str::to_string).collect();
    Json(json!({
        "ok": true,
        "branch": branch,
        "head": head,
        "dirty_count": dirty_files.len(),
        "dirty_files": dirty_files
    }))
    .into_response()
}

#[derive(Debug, Deserialize, Default)]
struct GitCheckpointBody {
    #[serde(default)]
    checkpoint_id: Option<String>,
}

async fn api_git_checkpoint(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<GitCheckpointBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let cp_id = body
        .checkpoint_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("cp-{}", now_epoch_ms()));
    let (active_ws_id, active_thr_id) = state.active_scope();
    let ws_root = match state.workspace_root_for(&active_ws_id) {
        Ok(root) => root,
        Err(detail) => {
            return (
                StatusCode::CONFLICT,
                Json(
                    json!({"ok": false, "error": "active_workspace_unavailable", "detail": detail}),
                ),
            )
                .into_response();
        }
    };
    let dialogue_seq = state
        .kernel_store
        .lock()
        .ok()
        .and_then(|s| s.latest_message_seq(&active_ws_id, &active_thr_id).ok())
        .unwrap_or(0);
    let Ok(mut ledger) = state.checkpoint_ledger.lock() else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": "checkpoint_lock_poisoned"})),
        )
            .into_response();
    };
    match ledger.capture_manual_checkpoint(
        &ws_root,
        cp_id,
        dialogue_seq,
        checkpoint_scope_key(&active_ws_id, &active_thr_id),
    ) {
        Ok(cp) => {
            state.emit_push("git_checkpoint_created", json!(cp));
            Json(json!({"ok": true, "checkpoint": cp})).into_response()
        }
        Err(GitUndoError::ForeignGitLockPresent(lock)) => (
            StatusCode::CONFLICT,
            Json(json!({
                "ok": false,
                "error": "foreign_git_lock_present",
                "lock_path": lock.display().to_string()
            })),
        )
            .into_response(),
        Err(err) => {
            let (status, code) = workbench_runtime::git_trouble(&err).map_or_else(
                || (StatusCode::BAD_REQUEST, format!("{err:?}")),
                |(status, code)| (status, code.to_string()),
            );
            (status, Json(json!({"ok": false, "error": code}))).into_response()
        }
    }
}

#[derive(Debug, Deserialize)]
struct GitUndoBody {
    checkpoint_id: String,
    #[serde(default)]
    approval_id: Option<String>,
    #[serde(default)]
    action_id: Option<String>,
    #[serde(default)]
    task_id: Option<String>,
    #[serde(default)]
    root_task_id: Option<String>,
    #[serde(default)]
    lease_epoch: Option<u64>,
    #[serde(default)]
    expires_at_ms: Option<u64>,
    #[serde(default)]
    estimated_cost_units: u64,
}

async fn api_git_undo(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<GitUndoBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    if state.estop.is_engaged() {
        return (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "error": "estop_engaged"})),
        )
            .into_response();
    }

    let (active_ws_id, active_thr_id) = state.active_scope();
    let ws_root = match state.workspace_root_for(&active_ws_id) {
        Ok(root) => root,
        Err(detail) => {
            return (
                StatusCode::CONFLICT,
                Json(
                    json!({"ok": false, "error": "active_workspace_unavailable", "detail": detail}),
                ),
            )
                .into_response();
        }
    };
    let (cp_preview, ledger_owner) = match state.checkpoint_ledger.lock() {
        Ok(ledger) => (
            ledger
                .list_checkpoints()
                .into_iter()
                .find(|c| c.checkpoint_id == body.checkpoint_id),
            ledger.owner().to_string(),
        ),
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "checkpoint_lock_poisoned"})),
            )
                .into_response();
        }
    };
    if let Some(ref cp) = cp_preview {
        if cp.undo_state == "interrupted" {
            return (
                StatusCode::CONFLICT,
                Json(workbench_runtime::interrupted_view(
                    cp,
                    &ledger_owner,
                    &ws_root,
                )),
            )
                .into_response();
        }
        if cp.consumed {
            return (
                StatusCode::CONFLICT,
                Json(json!({
                    "ok": false,
                    "error": "stale_checkpoint_already_consumed",
                    "checkpoint_id": body.checkpoint_id
                })),
            )
                .into_response();
        }
        if cp.dialogue_scope != checkpoint_scope_key(&active_ws_id, &active_thr_id) {
            return (
                StatusCode::CONFLICT,
                Json(json!({
                    "ok": false,
                    "error": "checkpoint_scope_mismatch",
                    "checkpoint_id": body.checkpoint_id
                })),
            )
                .into_response();
        }
        for rel in &cp.tracked_paths {
            // OS-INVARIANT: restore replaces the leaf without following it, so the parent directory is the write target.
            let write_dir = Path::new(rel).parent().unwrap_or_else(|| Path::new(""));
            if let Err(err) =
                state.verify_workspace_target(&ws_root, &ws_root.join(write_dir), false)
            {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "ok": false,
                        "error": "freeze_boundary_violation",
                        "path": rel,
                        "detail": format!("{err:?}")
                    })),
                )
                    .into_response();
            }
        }
    }

    let undo_payload = serde_json::to_string(&json!({
        "checkpoint_id": body.checkpoint_id
    }))
    .unwrap_or_else(|_| "{}".to_string());
    if let Err(resp) = enforce_thread_permission_gate(
        &state,
        "git_undo",
        &format!("撤销检查点：{}", body.checkpoint_id),
        &undo_payload,
        body.approval_id.as_deref(),
    ) {
        return resp;
    }

    let intent_params = SideEffectIntentParams {
        action_id: body
            .action_id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("git-undo:{}", body.checkpoint_id)),
        task_id: body
            .task_id
            .clone()
            .unwrap_or_else(|| format!("task-git-undo-{}", body.checkpoint_id)),
        root_task_id: body
            .root_task_id
            .clone()
            .unwrap_or_else(|| "root-git-undo".to_string()),
        lease_epoch: body.lease_epoch,
        expires_at_ms: body.expires_at_ms,
        estimated_cost_units: body.estimated_cost_units,
        permission: CapabilityGrant::WorkspaceWrite,
        payload_digest_input: format!("git_undo|{}", body.checkpoint_id),
    };
    state.emit_push_in_lane(
        OutboxLane::Audit,
        "tool_requested",
        json!({"tool": "git_undo", "action_id": intent_params.action_id}),
    );
    let action_id = match begin_wal_side_effect(&state, &intent_params) {
        Ok(id) => id,
        Err(resp) => {
            state.emit_push_in_lane(
                OutboxLane::Audit,
                "tool_completed",
                json!({"tool": "git_undo", "action_id": intent_params.action_id, "ok": false, "error_code": "wal_rejected"}),
            );
            return resp;
        }
    };
    state.emit_push_in_lane(
        OutboxLane::Audit,
        "tool_validated",
        json!({"tool": "git_undo", "action_id": action_id.as_str()}),
    );

    let Ok(mut ledger) = state.checkpoint_ledger.lock() else {
        finish_wal_side_effect_err(&state, &action_id, "checkpoint_lock_poisoned");
        state.emit_push_in_lane(
            OutboxLane::Audit,
            "tool_completed",
            json!({"tool": "git_undo", "action_id": action_id.as_str(), "ok": false, "error_code": "checkpoint_lock_poisoned"}),
        );
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": "checkpoint_lock_poisoned"})),
        )
            .into_response();
    };
    let store_ref = Arc::clone(&state.kernel_store);
    let undone = workbench_runtime::checkpoints_from(&ledger, &body.checkpoint_id);
    let res = ledger.undo_checkpoint_once(&ws_root, &body.checkpoint_id, |target_seq| {
        let mut store = store_ref
            .lock()
            .map_err(|_| "kernel_store_lock_poisoned".to_string())?;
        store
            .rollback_thread_messages_after_seq(&active_ws_id, &active_thr_id, target_seq)
            .map_err(|e| e.to_string())?;
        Ok(())
    });
    drop(ledger);

    match res {
        Ok(receipt) => {
            let ignored = state.ignored_backups.restore(&ws_root, &undone);
            state.hydrate_projection_for_scope(&active_ws_id, &active_thr_id);
            if let Ok(mut undone) = state.undone_scopes.lock() {
                undone.insert(checkpoint_scope_key(&active_ws_id, &active_thr_id));
            }
            finish_wal_side_effect_ok(
                &state,
                &action_id,
                &intent_params.root_task_id,
                &intent_params.task_id,
                intent_params.estimated_cost_units,
            );
            state.emit_push_in_lane(
                OutboxLane::Audit,
                "tool_completed",
                json!({"tool": "git_undo", "action_id": action_id.as_str(), "ok": true}),
            );
            let remaining_messages = state
                .kernel_store
                .lock()
                .ok()
                .and_then(|s| s.list_messages(&active_ws_id, &active_thr_id).ok())
                .map_or(0, |v| v.len());
            state.emit_push(
                "git_checkpoint_undone",
                json!({
                    "action_id": action_id.as_str(),
                    "receipt": receipt,
                    "remaining_messages": remaining_messages
                }),
            );
            Json(json!({
                "ok": true,
                "action_id": action_id.as_str(),
                "receipt": receipt,
                "ignored": ignored,
                "remaining_messages": remaining_messages
            }))
            .into_response()
        }
        Err(GitUndoError::UnknownCheckpoint(id)) => {
            finish_wal_side_effect_err(&state, &action_id, "unknown_checkpoint");
            state.emit_push_in_lane(
                OutboxLane::Audit,
                "tool_completed",
                json!({"tool": "git_undo", "action_id": action_id.as_str(), "ok": false, "error_code": "unknown_checkpoint"}),
            );
            (
                StatusCode::NOT_FOUND,
                Json(json!({"ok": false, "error": "unknown_checkpoint", "checkpoint_id": id})),
            )
                .into_response()
        }
        Err(GitUndoError::StaleCheckpointAlreadyConsumed(id)) => {
            finish_wal_side_effect_err(&state, &action_id, "stale_checkpoint_already_consumed");
            state.emit_push_in_lane(
                OutboxLane::Audit,
                "tool_completed",
                json!({"tool": "git_undo", "action_id": action_id.as_str(), "ok": false, "error_code": "stale_checkpoint_already_consumed"}),
            );
            (
                StatusCode::CONFLICT,
                Json(json!({"ok": false, "error": "stale_checkpoint_already_consumed", "checkpoint_id": id})),
            )
                .into_response()
        }
        Err(GitUndoError::ForeignGitLockPresent(lock)) => {
            finish_wal_side_effect_err(&state, &action_id, "foreign_git_lock_present");
            state.emit_push_in_lane(
                OutboxLane::Audit,
                "tool_completed",
                json!({"tool": "git_undo", "action_id": action_id.as_str(), "ok": false, "error_code": "foreign_git_lock_present"}),
            );
            (
                StatusCode::CONFLICT,
                Json(json!({
                    "ok": false,
                    "error": "foreign_git_lock_present",
                    "lock_path": lock.display().to_string()
                })),
            )
                .into_response()
        }
        Err(err) => {
            let err_str = format!("{err:?}");
            let code = workbench_runtime::undo_error_code(&err);
            finish_wal_side_effect_err(&state, &action_id, &err_str);
            state.emit_push_in_lane(
                OutboxLane::Audit,
                "tool_completed",
                json!({"tool": "git_undo", "action_id": action_id.as_str(), "ok": false, "error_code": code}),
            );
            // RATIONALE: a restarted checkpoint that cannot be trusted is a refusal (409) with a stable code; nothing was written.
            let status = if code == "git_undo_failed" {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::CONFLICT
            };
            (
                status,
                Json(json!({"ok": false, "error": code, "detail": err_str})),
            )
                .into_response()
        }
    }
}

pub(crate) struct SideEffectIntentParams {
    pub(crate) action_id: String,
    pub(crate) task_id: String,
    pub(crate) root_task_id: String,
    pub(crate) lease_epoch: Option<u64>,
    pub(crate) expires_at_ms: Option<u64>,
    pub(crate) estimated_cost_units: u64,
    pub(crate) permission: CapabilityGrant,
    pub(crate) payload_digest_input: String,
}

pub(crate) fn begin_wal_side_effect(
    state: &Arc<StudioAppState>,
    params: &SideEffectIntentParams,
) -> Result<ActionId, Response> {
    let action_id = ActionId::try_new(params.action_id.clone()).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response()
    })?;
    let task_id = TaskId::try_new(params.task_id.clone()).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response()
    })?;
    let root_task_id = TaskId::try_new(params.root_task_id.clone()).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response()
    })?;
    let now = now_epoch_ms();
    let payload_sha256 = sha256_hex(params.payload_digest_input.as_bytes());
    let estop_engaged = state.estop.is_engaged();
    if estop_engaged {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "error": "estop_engaged"})),
        )
            .into_response());
    }

    let bundle_id = workspace_repo_id(&active_workspace_root_or_response(state)?);
    let mut store = state.kernel_store.lock().map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": "kernel_store_lock_poisoned"})),
        )
            .into_response()
    })?;
    let current_epoch = store.current_epoch().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": e.to_string()})),
        )
            .into_response()
    })?;
    let intent = ActionIntent {
        action_id: action_id.clone(),
        task_id,
        intent_revision: 1,
        lease_epoch: params.lease_epoch.map_or(current_epoch, LeaseEpoch),
        target: TargetIdentity {
            pid: std::process::id(),
            process_start_time_us: 0,
            window_id: 0,
            bundle_id,
        },
        permission: params.permission,
        expires_at_ms: params
            .expires_at_ms
            .unwrap_or_else(|| now.saturating_add(60_000)),
        payload_sha256,
    };

    let map_kernel_err = |err: KernelStoreError| -> Response {
        match err {
            KernelStoreError::Transition(IntentTransitionError::AutoReplayForbidden(st)) => (
                StatusCode::CONFLICT,
                Json(json!({
                    "ok": false,
                    "error": "auto_replay_forbidden",
                    "existing_state": format!("{st:?}")
                })),
            )
                .into_response(),
            KernelStoreError::Transition(IntentTransitionError::ConflictingPayloadDigest) => (
                StatusCode::CONFLICT,
                Json(json!({"ok": false, "error": "conflicting_payload_digest"})),
            )
                .into_response(),
            KernelStoreError::Transition(IntentTransitionError::StaleLeaseEpoch {
                expected,
                got,
            }) => (
                StatusCode::CONFLICT,
                Json(json!({
                    "ok": false,
                    "error": "stale_lease_epoch",
                    "expected": expected.0,
                    "got": got.0
                })),
            )
                .into_response(),
            KernelStoreError::Transition(IntentTransitionError::IntentExpired {
                now_ms,
                expires_at_ms,
            }) => (
                StatusCode::CONFLICT,
                Json(json!({
                    "ok": false,
                    "error": "intent_expired",
                    "now_ms": now_ms,
                    "expires_at_ms": expires_at_ms
                })),
            )
                .into_response(),
            KernelStoreError::BudgetExhausted {
                root_task_id,
                limit_units,
                spent_units,
                requested_units,
            } => (
                StatusCode::CONFLICT,
                Json(json!({
                    "ok": false,
                    "error": "root_budget_exhausted",
                    "root_task_id": root_task_id,
                    "limit_units": limit_units,
                    "spent_units": spent_units,
                    "requested_units": requested_units
                })),
            )
                .into_response(),
            KernelStoreError::EstopEngaged => (
                StatusCode::CONFLICT,
                Json(json!({"ok": false, "error": "estop_engaged"})),
            )
                .into_response(),
            other => (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": other.to_string()})),
            )
                .into_response(),
        }
    };

    store
        .propose_intent(intent, &root_task_id, now)
        .map_err(&map_kernel_err)?;
    store
        .authorize_intent(&action_id, now)
        .map_err(&map_kernel_err)?;
    store
        .prepare_intent(&action_id, now)
        .map_err(&map_kernel_err)?;
    // CRASH-RECOVERY: persist Dispatching with WAL fsync BEFORE releasing lock for physical side effect.
    store
        .begin_dispatching(&action_id, now, params.estimated_cost_units, estop_engaged)
        .map_err(&map_kernel_err)?;
    drop(store);
    state.sync_wal_mirror(&action_id);
    Ok(action_id)
}

pub(crate) fn finish_wal_side_effect_ok(
    state: &Arc<StudioAppState>,
    action_id: &ActionId,
    root_task_id: &str,
    task_id: &str,
    cost_units: u64,
) {
    let now = now_epoch_ms();
    if let Ok(mut store) = state.kernel_store.lock() {
        let _ = store.mark_dispatched(action_id, now);
        let _ = store.mark_verified(action_id, now);
        if cost_units > 0 {
            if let (Ok(root), Ok(child)) = (TaskId::try_new(root_task_id), TaskId::try_new(task_id))
            {
                if store.get_budget(&root).ok().flatten().is_some() {
                    let _ = store.record_child_cost(&root, &child, cost_units, now);
                }
            }
        }
    }
    state.sync_wal_mirror(action_id);
}

pub(crate) fn finish_wal_side_effect_err(
    state: &Arc<StudioAppState>,
    action_id: &ActionId,
    reason: &str,
) {
    let now = now_epoch_ms();
    if let Ok(mut store) = state.kernel_store.lock() {
        let _ = store.mark_failed(action_id, reason, now);
    }
    state.sync_wal_mirror(action_id);
}

async fn api_kernel_unresolved(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let Ok(store) = state.kernel_store.lock() else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": "kernel_store_lock_poisoned"})),
        )
            .into_response();
    };
    let intents = store.list_unresolved_or_unknown().unwrap_or_default();
    let outbox_pending = store.list_pending_outbox(100).unwrap_or_default();
    let current_lease_epoch = store.current_epoch().map_or(1, |e| e.0);
    Json(json!({
        "ok": true,
        "current_lease_epoch": current_lease_epoch,
        "recovered_on_startup": state.recovered_on_startup,
        "intents": intents,
        "outbox_pending_count": outbox_pending.len()
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct ResolveUnresolvedBody {
    action_id: String,
    resolution: String,
    #[serde(default)]
    reason: Option<String>,
}

async fn api_kernel_unresolved_resolve(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<ResolveUnresolvedBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let Ok(action_id) = ActionId::try_new(body.action_id.clone()) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "invalid_action_id"})),
        )
            .into_response();
    };
    let now = now_epoch_ms();
    let reason = body
        .reason
        .unwrap_or_else(|| "human_disposition".to_string());
    let outcome = {
        let Ok(mut store) = state.kernel_store.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "kernel_store_lock_poisoned"})),
            )
                .into_response();
        };
        let current = store.get_intent(&action_id).ok().flatten();
        if let Some(ref cur) = current {
            if cur.state != ActionState::Unknown {
                return (
                    StatusCode::CONFLICT,
                    Json(json!({
                        "ok": false,
                        "error": "only_unknown_intent_can_be_resolved",
                        "current_state": format!("{:?}", cur.state)
                    })),
                )
                    .into_response();
            }
        }
        match body.resolution.as_str() {
            "verified" => store.mark_verified(&action_id, now),
            "failed" => store.mark_failed(&action_id, &reason, now),
            "unresolved" => store.mark_unresolved_for_human(&action_id, &reason, now),
            _ => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({
                        "ok": false,
                        "error": "invalid_resolution",
                        "allowed": ["verified", "failed", "unresolved"]
                    })),
                )
                    .into_response();
            }
        }
    };
    match outcome {
        Ok(ev) => {
            state.sync_wal_mirror(&action_id);
            let remaining = state
                .kernel_store
                .lock()
                .ok()
                .and_then(|s| s.list_unresolved_or_unknown().ok())
                .unwrap_or_default();
            state.emit_push(
                "kernel_unresolved_updated",
                json!({
                    "resolved_action_id": action_id.as_str(),
                    "resolution": body.resolution,
                    "remaining_count": remaining.len()
                }),
            );
            Json(json!({
                "ok": true,
                "action_id": action_id.as_str(),
                "resolution": body.resolution,
                "event_seq": ev.seq,
                "remaining_intents": remaining
            }))
            .into_response()
        }
        Err(KernelStoreError::Transition(IntentTransitionError::UnknownActionId)) => (
            StatusCode::NOT_FOUND,
            Json(json!({"ok": false, "error": "unknown_action_id"})),
        )
            .into_response(),
        Err(err) => (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "error": err.to_string()})),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct BudgetSetBody {
    root_task_id: String,
    limit_units: u64,
}

async fn api_kernel_budget_list(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let budgets: Vec<BudgetSnapshot> = state
        .kernel_store
        .lock()
        .ok()
        .and_then(|s| s.list_budgets().ok())
        .unwrap_or_default();
    Json(json!({ "ok": true, "budgets": budgets })).into_response()
}

async fn api_kernel_budget_set(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<BudgetSetBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let Ok(root_id) = TaskId::try_new(body.root_task_id.clone()) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "invalid_root_task_id"})),
        )
            .into_response();
    };
    let Ok(mut store) = state.kernel_store.lock() else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": "kernel_store_lock_poisoned"})),
        )
            .into_response();
    };
    match store.set_root_budget(&root_id, body.limit_units) {
        Ok(()) => {
            let snap = store.get_budget(&root_id).ok().flatten();
            Json(json!({ "ok": true, "budget": snap })).into_response()
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn api_kernel_outbox(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let pending: Vec<OutboxEntry> = state
        .kernel_store
        .lock()
        .ok()
        .and_then(|s| s.list_pending_outbox(200).ok())
        .unwrap_or_default();
    Json(json!({ "ok": true, "pending": pending })).into_response()
}

async fn api_workspace_freeze_status(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    Json(json!({
        "ok": true,
        "freeze": state.workspace_freeze_status()
    }))
    .into_response()
}

#[derive(Debug, Deserialize, Default)]
struct WorkspaceFreezeBody {
    #[serde(default)]
    boundary_dir: Option<String>,
    #[serde(default)]
    owner_token: Option<String>,
}

async fn api_workspace_freeze(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<WorkspaceFreezeBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let ws_root = match active_workspace_root_or_response(&state) {
        Ok(root) => root,
        Err(resp) => return resp,
    };
    let raw_dir = match body.boundary_dir.filter(|s| !s.trim().is_empty()) {
        Some(raw) => {
            let p = PathBuf::from(&raw);
            if p.is_absolute() {
                p
            } else {
                ws_root.join(p)
            }
        }
        None => ws_root.clone(),
    };
    if let Err(err) = validate_safe_workspace_dir(&raw_dir) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"ok": false, "error": err})),
        )
            .into_response();
    }
    if let Err(err) = state
        .workspace_boundary(&ws_root)
        .and_then(|b| b.verify_write_target(&raw_dir, false))
    {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "ok": false,
                "error": "freeze_dir_outside_workspace",
                "detail": format!("{err:?}")
            })),
        )
            .into_response();
    }
    let token = match body.owner_token.filter(|t| !t.trim().is_empty()) {
        Some(t) => t,
        None => match generate_owner_token_hex() {
            Ok(t) => t,
            Err(err) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"ok": false, "error": format!("{err:?}")})),
                )
                    .into_response();
            }
        },
    };
    let boundary = match FreezeBoundary::acquire(&raw_dir, token.clone()) {
        Ok(b) => b,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": format!("{err:?}")})),
            )
                .into_response();
        }
    };
    let acquired_at_ms = now_epoch_ms();
    let boundary_physical = boundary.boundary_physical().to_path_buf();
    let Ok(mut guard) = state.active_freeze.lock() else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": "freeze_lock_poisoned"})),
        )
            .into_response();
    };
    if guard.is_some() {
        return (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "error": "workspace_already_frozen_release_first"})),
        )
            .into_response();
    }
    *guard = Some(ActiveWorkspaceFreeze {
        boundary,
        boundary_dir: boundary_physical.clone(),
        acquired_at_ms,
    });
    drop(guard);

    if let Ok(mut store) = state.kernel_store.lock() {
        let _ = store.enqueue_outbox(
            "workspace-freeze",
            OutboxLane::Control,
            "workspace.frozen",
            &json!({"boundary_dir": boundary_physical.display().to_string()}).to_string(),
            acquired_at_ms,
        );
    }
    let status = state.workspace_freeze_status();
    state.emit_push("workspace_freeze_state", json!(status));
    Json(json!({
        "ok": true,
        "freeze": status,
        "owner_token": token
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct WorkspaceUnfreezeBody {
    owner_token: String,
}

async fn api_workspace_unfreeze(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<WorkspaceUnfreezeBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let Ok(mut guard) = state.active_freeze.lock() else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": "freeze_lock_poisoned"})),
        )
            .into_response();
    };
    let Some(ref active) = *guard else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"ok": false, "error": "workspace_not_frozen"})),
        )
            .into_response();
    };
    if let Err(err) = active.boundary.release(&body.owner_token) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "ok": false,
                "error": "owner_token_mismatch",
                "detail": format!("{err:?}")
            })),
        )
            .into_response();
    }
    *guard = None;
    drop(guard);
    let status = state.workspace_freeze_status();
    state.emit_push("workspace_freeze_state", json!(status));
    Json(json!({ "ok": true, "freeze": status })).into_response()
}

#[derive(Debug, Deserialize)]
struct WorkspaceWriteBody {
    path: String,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    is_unlink_or_move_source: bool,
    #[serde(default)]
    approval_id: Option<String>,
    #[serde(default)]
    action_id: Option<String>,
    #[serde(default)]
    task_id: Option<String>,
    #[serde(default)]
    root_task_id: Option<String>,
    #[serde(default)]
    lease_epoch: Option<u64>,
    #[serde(default)]
    expires_at_ms: Option<u64>,
    #[serde(default)]
    estimated_cost_units: u64,
}

async fn api_workspace_write(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<WorkspaceWriteBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    if state.estop.is_engaged() {
        return (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "error": "estop_engaged"})),
        )
            .into_response();
    }
    let ws_root = match active_workspace_root_or_response(&state) {
        Ok(root) => root,
        Err(resp) => return resp,
    };
    let raw_target = Path::new(&body.path);
    let intent_action_id = body
        .action_id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("ws-write-{}", now_epoch_ms()));
    state.emit_push_in_lane(
        OutboxLane::Audit,
        "tool_requested",
        json!({"tool": "workspace_write", "action_id": intent_action_id}),
    );
    if let Err(err) =
        state.verify_workspace_target(&ws_root, raw_target, body.is_unlink_or_move_source)
    {
        state.emit_push_in_lane(
            OutboxLane::Audit,
            "tool_completed",
            json!({"tool": "workspace_write", "action_id": intent_action_id, "ok": false, "error_code": "freeze_boundary_violation"}),
        );
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "ok": false,
                "error": "freeze_boundary_violation",
                "path": body.path,
                "detail": format!("{err:?}")
            })),
        )
            .into_response();
    }

    let write_payload = serde_json::to_string(&json!({
        "path": body.path,
        "content": body.content,
        "is_unlink_or_move_source": body.is_unlink_or_move_source
    }))
    .unwrap_or_else(|_| "{}".to_string());
    if let Err(resp) = enforce_thread_permission_gate(
        &state,
        "workspace_write",
        &format!(
            "{} {}",
            if body.is_unlink_or_move_source && body.content.is_none() {
                "删除文件"
            } else {
                "写入文件"
            },
            body.path
        ),
        &write_payload,
        body.approval_id.as_deref(),
    ) {
        return resp;
    }

    let intent_params = SideEffectIntentParams {
        action_id: intent_action_id.clone(),
        task_id: body
            .task_id
            .clone()
            .unwrap_or_else(|| "task-workspace-write".to_string()),
        root_task_id: body
            .root_task_id
            .clone()
            .unwrap_or_else(|| "root-workspace-write".to_string()),
        lease_epoch: body.lease_epoch,
        expires_at_ms: body.expires_at_ms,
        estimated_cost_units: body.estimated_cost_units,
        permission: CapabilityGrant::WorkspaceWrite,
        payload_digest_input: format!(
            "ws_write|{}|{}|{}",
            body.path,
            body.is_unlink_or_move_source,
            body.content.as_deref().unwrap_or("")
        ),
    };
    let action_id = match begin_wal_side_effect(&state, &intent_params) {
        Ok(id) => id,
        Err(resp) => {
            state.emit_push_in_lane(
                OutboxLane::Audit,
                "tool_completed",
                json!({"tool": "workspace_write", "action_id": intent_action_id, "ok": false, "error_code": "wal_rejected"}),
            );
            return resp;
        }
    };
    state.emit_push_in_lane(
        OutboxLane::Audit,
        "tool_validated",
        json!({"tool": "workspace_write", "action_id": action_id.as_str()}),
    );

    let full_target = if raw_target.is_absolute() {
        raw_target.to_path_buf()
    } else {
        ws_root.join(raw_target)
    };
    let io_res = if body.is_unlink_or_move_source && body.content.is_none() {
        fs::remove_file(&full_target)
    } else {
        if let Some(parent) = full_target.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                finish_wal_side_effect_err(&state, &action_id, &e.to_string());
                state.emit_push_in_lane(
                    OutboxLane::Audit,
                    "tool_completed",
                    json!({"tool": "workspace_write", "action_id": action_id.as_str(), "ok": false, "error_code": "io_mkdir_failed"}),
                );
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"ok": false, "error": e.to_string()})),
                )
                    .into_response();
            }
        }
        fs::write(&full_target, body.content.as_deref().unwrap_or(""))
    };

    match io_res {
        Ok(()) => {
            finish_wal_side_effect_ok(
                &state,
                &action_id,
                &intent_params.root_task_id,
                &intent_params.task_id,
                intent_params.estimated_cost_units,
            );
            state.emit_push_in_lane(
                OutboxLane::Audit,
                "tool_completed",
                json!({"tool": "workspace_write", "action_id": action_id.as_str(), "ok": true}),
            );
            state.emit_push(
                "workspace_file_mutated",
                json!({
                    "action_id": action_id.as_str(),
                    "path": body.path,
                    "unlink": body.is_unlink_or_move_source && body.content.is_none()
                }),
            );
            Json(json!({
                "ok": true,
                "action_id": action_id.as_str(),
                "path": full_target.display().to_string()
            }))
            .into_response()
        }
        Err(err) => {
            finish_wal_side_effect_err(&state, &action_id, &err.to_string());
            state.emit_push_in_lane(
                OutboxLane::Audit,
                "tool_completed",
                json!({"tool": "workspace_write", "action_id": action_id.as_str(), "ok": false, "error_code": "io_write_failed"}),
            );
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": err.to_string()})),
            )
                .into_response()
        }
    }
}

#[derive(Debug, Deserialize)]
struct ReviewVerifyBody {
    author_vendor: String,
    #[serde(default)]
    changed_prod_lines: usize,
    #[serde(default)]
    touches_security_or_seam: bool,
    #[serde(default)]
    allow_same_vendor_advisory: bool,
    findings: Vec<ReviewFinding>,
}

async fn api_review_verify(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<ReviewVerifyBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let ws_root = match active_workspace_root_or_response(&state) {
        Ok(root) => root,
        Err(resp) => return resp,
    };
    let mode = select_review_mode(body.changed_prod_lines, body.touches_security_or_seam);
    match verify_findings_against_disk_with_options(
        &ws_root,
        &body.author_vendor,
        mode,
        &body.findings,
        body.allow_same_vendor_advisory,
    ) {
        Ok(batch) => {
            state.emit_push_in_lane(
                OutboxLane::Audit,
                "evaluation_completed",
                json!({
                    "mode": batch.mode,
                    "same_vendor_advisory": batch.same_vendor_advisory,
                    "advisory_stamp": batch.advisory_stamp,
                    "accepted_count": batch.accepted.len(),
                    "dropped_count": batch.dropped_hallucinations.len(),
                    "ok": true
                }),
            );
            Json(json!({
                "ok": true,
                "mode": batch.mode,
                "same_vendor_advisory": batch.same_vendor_advisory,
                "advisory_stamp": batch.advisory_stamp,
                "accepted": batch.accepted,
                "dropped_hallucinations": batch.dropped_hallucinations
            }))
            .into_response()
        }
        Err(ReviewGateError::SameVendorReviewNotHeterogeneous {
            author_vendor,
            reviewer_vendor,
        }) => {
            state.emit_push_in_lane(
                OutboxLane::Audit,
                "evaluation_completed",
                json!({
                    "mode": mode,
                    "accepted_count": 0,
                    "dropped_count": 0,
                    "ok": false,
                    "error_code": "same_vendor_review_not_heterogeneous"
                }),
            );
            (
                StatusCode::CONFLICT,
                Json(json!({
                    "ok": false,
                    "error": "same_vendor_review_not_heterogeneous",
                    "author_vendor": author_vendor,
                    "reviewer_vendor": reviewer_vendor
                })),
            )
                .into_response()
        }
        Err(err) => {
            state.emit_push_in_lane(
                OutboxLane::Audit,
                "evaluation_completed",
                json!({
                    "mode": mode,
                    "accepted_count": 0,
                    "dropped_count": 0,
                    "ok": false,
                    "error_code": "review_verify_failed"
                }),
            );
            (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": format!("{err:?}")})),
            )
                .into_response()
        }
    }
}

async fn api_signing_status(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let output = Command::new("/usr/bin/security")
        .args(["find-identity", "-v", "-p", "codesigning"])
        .output()
        .ok();
    let stdout = output
        .as_ref()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    let has_valid_identity =
        !stdout.contains("0 valid identities found") && !stdout.trim().is_empty();
    Json(json!({
        "ok": true,
        "has_valid_codesigning_identity": has_valid_identity,
        "signature_trusted": false,
        "summary": stdout.lines().take(5).collect::<Vec<_>>()
    }))
    .into_response()
}

async fn api_kernel_egress_status(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let Ok(store) = state.kernel_store.lock() else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": "kernel_store_lock_poisoned"})),
        )
            .into_response();
    };
    match store.verify_egress_chain() {
        Ok(verified_count) => {
            let receipts = store.list_egress_receipts(100).unwrap_or_default();
            Json(json!({
                "ok": true,
                "chain_valid": true,
                "verified_count": verified_count,
                "receipts": receipts
            }))
            .into_response()
        }
        Err(KernelStoreError::EgressChainTampered { seq }) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "ok": false,
                "chain_valid": false,
                "error": "egress_chain_tampered",
                "seq": seq
            })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "ok": false,
                "chain_valid": false,
                "error": err.to_string()
            })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct EgressCheckBody {
    sink: String,
    host: String,
    payload: String,
    #[serde(default = "default_policy_mode")]
    policy_mode: String,
}

fn default_policy_mode() -> String {
    "subscription_only".to_string()
}

async fn api_kernel_egress_check(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<EgressCheckBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let live_env: BTreeMap<String, String> = std::env::vars().collect();
    let Ok(mut store) = state.kernel_store.lock() else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": "kernel_store_lock_poisoned"})),
        )
            .into_response();
    };
    match store.record_egress_before_send_with_policy(
        &body.sink,
        &body.host,
        &body.policy_mode,
        &body.payload,
        &live_env,
        now_epoch_ms(),
    ) {
        Ok(receipt) => Json(json!({
            "ok": true,
            "receipt": receipt
        }))
        .into_response(),
        Err(err) => (
            StatusCode::FORBIDDEN,
            Json(json!({
                "ok": false,
                "error": "egress_blocked",
                "detail": err.to_string()
            })),
        )
            .into_response(),
    }
}

async fn api_kernel_events(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let Ok(store) = state.kernel_store.lock() else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": "kernel_store_lock_poisoned"})),
        )
            .into_response();
    };
    let events = store
        .studio_events_since(q.last_seq, 500)
        .unwrap_or_default();
    let latest_seq = store.latest_studio_event_seq().unwrap_or(0);
    Json(json!({
        "ok": true,
        "latest_seq": latest_seq,
        "events": events
    }))
    .into_response()
}

#[derive(Debug, Deserialize, Default)]
struct ControlStopBody {
    #[serde(default = "default_control_stop_reason")]
    reason: String,
}

fn default_control_stop_reason() -> String {
    "user_control_stop".to_string()
}

async fn api_kernel_control_stop(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    body: Option<Json<ControlStopBody>>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let reason = body
        .map(|Json(b)| b.reason)
        .unwrap_or_else(default_control_stop_reason);
    let ev = state.trigger_control_stop(&reason);
    Json(json!({
        "ok": true,
        "lane": "control",
        "event": ev
    }))
    .into_response()
}

async fn api_ws(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    ws.on_upgrade(move |socket| crate::event_stream::serve(socket, state, q.last_seq))
        .into_response()
}

async fn serve_index(State(state): State<Arc<StudioAppState>>) -> Response {
    let Some(ref web_dir) = state.web_dir else {
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><title>AK Studio Next</title></head><body><h1>AK Studio Next Server Running</h1></body></html>",
        )
            .into_response();
    };
    let mut resp = serve_safe_file(web_dir, "index.html");
    if let Some(policy) = state.preview.frame_policy() {
        resp.headers_mut()
            .insert(header::CONTENT_SECURITY_POLICY, policy);
    }
    resp
}

async fn serve_asset(
    State(state): State<Arc<StudioAppState>>,
    AxumPath(rel): AxumPath<String>,
) -> Response {
    let Some(ref web_dir) = state.web_dir else {
        return StatusCode::NOT_FOUND.into_response();
    };
    serve_safe_file(web_dir, &format!("assets/{rel}"))
}

fn serve_safe_file(web_dir: &Path, rel: &str) -> Response {
    let rel_path = Path::new(rel);
    for comp in rel_path.components() {
        if !matches!(comp, Component::Normal(_)) {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    let Ok(canon_root) = fs::canonicalize(web_dir) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let candidate = canon_root.join(rel_path);
    let Ok(canon_file) = fs::canonicalize(&candidate) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !canon_file.starts_with(&canon_root) || !canon_file.is_file() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(bytes) = fs::read(&canon_file) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let mime = match canon_file.extension().and_then(|e| e.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("json") => "application/json; charset=utf-8",
        Some("png") => "image/png",
        _ => "application/octet-stream",
    };
    ([(header::CONTENT_TYPE, mime)], bytes).into_response()
}

fn clear_active_turn_if_match(state: &Arc<StudioAppState>, request_id: &str) {
    if let Ok(mut slot) = state.active_turn_cancel.lock() {
        if slot.as_ref().is_some_and(|c| c.request_id == request_id) {
            *slot = None;
        }
    }
}

fn deterministic_workspace_id(root: &Path) -> String {
    let canon = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let digest = sha256_hex(canon.to_string_lossy().as_bytes());
    format!("ws-{}", &digest[..12])
}

fn stored_to_session_msg(m: &StoredMessage) -> SessionMessage {
    SessionMessage {
        seq: m.seq,
        project_id: m.workspace_id.clone(),
        thread_id: m.thread_id.clone(),
        request_id: m.message_id.clone(),
        channel: if m.channel == "voice" {
            TurnChannel::VoiceCall
        } else {
            TurnChannel::TextChat
        },
        speaker: m.bot_id.clone(),
        text: m.content.clone(),
        receipt: None,
    }
}

pub(crate) fn switch_scope_and_emit(
    state: &Arc<StudioAppState>,
    workspace_id: &str,
    thread_id: &str,
) -> u64 {
    if let Ok(mut slot) = state.active_turn_cancel.lock() {
        if let Some(ctrl) = slot.take() {
            ctrl.cancel_flag.store(true, Ordering::SeqCst);
        }
    }
    state.chat_turns.stop_discarded();
    if let Ok(mut ws) = state.active_workspace_id.lock() {
        *ws = workspace_id.to_string();
    }
    if let Ok(mut thr) = state.active_thread_id.lock() {
        *thr = thread_id.to_string();
    }
    if let Ok(mut store) = state.kernel_store.lock() {
        let _ = store.set_active_scope(workspace_id, thread_id);
    }
    state.hydrate_projection_for_scope(workspace_id, thread_id);
    let epoch = state
        .session_projection
        .lock()
        .map(|p| p.state().active_turn_epoch)
        .unwrap_or(1);
    state.emit_push_in_lane(
        OutboxLane::Control,
        "scope_switched",
        json!({
            "workspace_id": workspace_id,
            "thread_id": thread_id,
            "turn_epoch": epoch
        }),
    );
    epoch
}

async fn api_workspaces_list(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (active_ws, active_thr) = state.active_scope();
    let workspaces = state
        .kernel_store
        .lock()
        .ok()
        .and_then(|s| s.list_workspaces().ok())
        .unwrap_or_default();
    Json(json!({
        "ok": true,
        "active_workspace_id": active_ws,
        "active_thread_id": active_thr,
        "workspaces": workspaces
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct WorkspaceRegisterBody {
    root_path: String,
    #[serde(default)]
    display_name: Option<String>,
}

async fn api_workspaces_create(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<WorkspaceRegisterBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let path = PathBuf::from(body.root_path.trim());
    let safe = match validate_safe_workspace_dir(&path) {
        Ok(s) => s,
        Err(err) => {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({"ok": false, "error": err})),
            )
                .into_response();
        }
    };
    if !safe.as_path().is_dir() {
        let missing = format!("workspace_dir_missing:{}", safe.as_path().display());
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": missing})),
        )
            .into_response();
    }
    let ws_id = deterministic_workspace_id(safe.as_path());
    let display = body
        .display_name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| workspace_repo_id(safe.as_path()));
    let now = now_epoch_ms();
    let Ok(mut store) = state.kernel_store.lock() else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": "kernel_store_lock_poisoned"})),
        )
            .into_response();
    };
    let ws = match store.upsert_workspace(
        &ws_id,
        &safe.as_path().display().to_string(),
        &display,
        now,
    ) {
        Ok(w) => w,
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": err.to_string()})),
            )
                .into_response();
        }
    };
    let default_thr = format!("thr-main-{}", ws.workspace_id);
    if store
        .get_thread(&ws.workspace_id, &default_thr)
        .ok()
        .flatten()
        .is_none()
    {
        let _ = store.create_thread(
            &ws.workspace_id,
            &default_thr,
            "team",
            "默认会话",
            "partner",
            now,
        );
    }
    Json(json!({
        "ok": true,
        "workspace": ws,
        "default_thread_id": default_thr
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct WorkspaceSwitchBody {
    workspace_id: String,
    #[serde(default)]
    thread_id: Option<String>,
}

async fn api_workspaces_switch(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<WorkspaceSwitchBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (target_ws, target_thr, threads, messages, queue) = {
        let Ok(mut store) = state.kernel_store.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "kernel_store_lock_poisoned"})),
            )
                .into_response();
        };
        let Some(ws) = store.get_workspace(&body.workspace_id).ok().flatten() else {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({"ok": false, "error": "workspace_not_found"})),
            )
                .into_response();
        };
        if let Err(err) = validate_safe_workspace_dir(Path::new(&ws.root_path)) {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({"ok": false, "error": err})),
            )
                .into_response();
        }
        let mut threads = store
            .list_threads(&ws.workspace_id, false)
            .unwrap_or_default();
        if threads.is_empty() {
            let tid = format!("thr-main-{}", ws.workspace_id);
            if let Ok(t) = store.create_thread(
                &ws.workspace_id,
                &tid,
                "team",
                "默认会话",
                "partner",
                now_epoch_ms(),
            ) {
                threads.push(t);
            }
        }
        let thr_id = body
            .thread_id
            .filter(|id| threads.iter().any(|t| &t.thread_id == id))
            .unwrap_or_else(|| threads[0].thread_id.clone());
        let msgs: Vec<StudioMessage> = store
            .list_messages(&ws.workspace_id, &thr_id)
            .unwrap_or_default()
            .into_iter()
            .map(StudioMessage::from)
            .collect();
        let queue = store
            .list_thread_queue(&ws.workspace_id, &thr_id)
            .unwrap_or_default();
        (ws, thr_id, threads, msgs, queue)
    };
    let turn_epoch = switch_scope_and_emit(&state, &target_ws.workspace_id, &target_thr);
    state.hydrate_partner_for_workspace(&target_ws.workspace_id);
    state.sync_workspace_governance(&target_ws.workspace_id);
    Json(json!({
        "ok": true,
        "workspace": target_ws,
        "active_workspace_id": target_ws.workspace_id,
        "repo_id": state.memory_repo_id_for(&target_ws.workspace_id).unwrap_or_default(),
        "active_thread_id": target_thr,
        "active_turn_epoch": turn_epoch,
        "threads": threads,
        "messages": messages,
        "thread_queue": queue
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct ThreadsQuery {
    token: Option<String>,
    workspace_id: Option<String>,
    #[serde(default)]
    include_archived: bool,
}

async fn api_threads_list(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<ThreadsQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (active_ws, active_thr) = state.active_scope();
    let ws_id = q.workspace_id.unwrap_or(active_ws);
    let threads = state
        .kernel_store
        .lock()
        .ok()
        .and_then(|s| s.list_threads(&ws_id, q.include_archived).ok())
        .unwrap_or_default();
    Json(json!({
        "ok": true,
        "workspace_id": ws_id,
        "active_thread_id": active_thr,
        "threads": threads
    }))
    .into_response()
}

#[derive(Debug, Deserialize, Default)]
struct ThreadCreateBody {
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    channel_kind: Option<String>,
    #[serde(default)]
    active_bot_id: Option<String>,
    #[serde(default)]
    select: bool,
}

async fn api_threads_create(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<ThreadCreateBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (active_ws, _) = state.active_scope();
    let ws_id = body.workspace_id.unwrap_or(active_ws);
    let now = now_epoch_ms();
    let seq = state.seq_counter.fetch_add(1, Ordering::SeqCst);
    let thr_id = format!("thr-{seq}-{}", now % 100_000);
    let title = body
        .title
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("新话题 #{seq}"));
    let ch_kind = body.channel_kind.unwrap_or_else(|| "team".to_string());
    let bot_id = body.active_bot_id.unwrap_or_else(|| "partner".to_string());
    let thread = match state.kernel_store.lock() {
        Ok(mut store) => match store.create_thread(&ws_id, &thr_id, &ch_kind, &title, &bot_id, now)
        {
            Ok(t) => t,
            Err(err) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"ok": false, "error": err.to_string()})),
                )
                    .into_response();
            }
        },
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "kernel_store_lock_poisoned"})),
            )
                .into_response();
        }
    };
    let turn_epoch = if body.select {
        Some(switch_scope_and_emit(&state, &ws_id, &thread.thread_id))
    } else {
        state.emit_push(
            "thread_updated",
            json!({"workspace_id": ws_id, "thread": thread}),
        );
        None
    };
    Json(json!({
        "ok": true,
        "thread": thread,
        "active_turn_epoch": turn_epoch
    }))
    .into_response()
}

async fn api_thread_select(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(thread_id): AxumPath<String>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (active_ws, _) = state.active_scope();
    let (thread, messages, queue) = {
        let Ok(store) = state.kernel_store.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "kernel_store_lock_poisoned"})),
            )
                .into_response();
        };
        let Some(t) = store.get_thread(&active_ws, &thread_id).ok().flatten() else {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({"ok": false, "error": "thread_not_found"})),
            )
                .into_response();
        };
        let msgs: Vec<StudioMessage> = store
            .list_messages(&active_ws, &thread_id)
            .unwrap_or_default()
            .into_iter()
            .map(StudioMessage::from)
            .collect();
        let queue = store
            .list_thread_queue(&active_ws, &thread_id)
            .unwrap_or_default();
        (t, msgs, queue)
    };
    let turn_epoch = switch_scope_and_emit(&state, &active_ws, &thread.thread_id);
    Json(json!({
        "ok": true,
        "active_workspace_id": active_ws,
        "active_thread_id": thread.thread_id,
        "active_turn_epoch": turn_epoch,
        "thread": thread,
        "messages": messages,
        "thread_queue": queue
    }))
    .into_response()
}

#[derive(Debug, Deserialize, Default)]
struct ThreadUpdateBody {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    pinned: Option<bool>,
    #[serde(default)]
    archived: Option<bool>,
    #[serde(default)]
    active_bot_id: Option<String>,
}

async fn api_thread_update(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(thread_id): AxumPath<String>,
    Json(body): Json<ThreadUpdateBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (active_ws, _) = state.active_scope();
    let updated = state.kernel_store.lock().ok().and_then(|mut s| {
        s.update_thread(
            &active_ws,
            &thread_id,
            body.title
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty()),
            body.pinned,
            body.archived,
            body.active_bot_id.as_deref(),
            now_epoch_ms(),
        )
        .ok()
        .flatten()
    });
    let Some(thread) = updated else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"ok": false, "error": "thread_not_found"})),
        )
            .into_response();
    };
    state.emit_push(
        "thread_updated",
        json!({"workspace_id": active_ws, "thread": thread}),
    );
    Json(json!({"ok": true, "thread": thread})).into_response()
}

async fn api_thread_delete(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(thread_id): AxumPath<String>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (active_ws, active_thr) = state.active_scope();
    let (deleted, next_thr) = {
        let Ok(mut store) = state.kernel_store.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "kernel_store_lock_poisoned"})),
            )
                .into_response();
        };
        let ok = store.delete_thread(&active_ws, &thread_id).unwrap_or(false);
        let fallback = if ok && active_thr == thread_id {
            let mut rem = store.list_threads(&active_ws, false).unwrap_or_default();
            if rem.is_empty() {
                let tid = format!("thr-main-{active_ws}");
                if let Ok(t) = store.create_thread(
                    &active_ws,
                    &tid,
                    "team",
                    "默认会话",
                    "partner",
                    now_epoch_ms(),
                ) {
                    rem.push(t);
                }
            }
            Some(rem[0].thread_id.clone())
        } else {
            None
        };
        (ok, fallback)
    };
    if !deleted {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"ok": false, "error": "thread_not_found"})),
        )
            .into_response();
    }
    // RATIONALE: a deleted thread takes its checkpoints and their protecting refs with it.
    // CONCURRENCY: records are removed under the ledger lock; the git ref deletion runs on a blocking thread after the lock is released, so the async handler and other ledger users are not held up.
    let cleanup = state.checkpoint_ledger.lock().ok().map(|mut ledger| {
        ledger
            .forget_scope_deferred(&checkpoint_scope_key(&active_ws, &thread_id))
            .1
    });
    if let Some(cleanup) = cleanup.filter(|c| !c.is_empty()) {
        let _ = tokio::task::spawn_blocking(move || cleanup.run()).await;
    }
    if let Some(ref nt) = next_thr {
        let _ = switch_scope_and_emit(&state, &active_ws, nt);
    } else {
        state.emit_push(
            "thread_updated",
            json!({"workspace_id": active_ws, "deleted_thread_id": thread_id}),
        );
    }
    Json(json!({
        "ok": true,
        "deleted": true,
        "active_thread_id": next_thr.unwrap_or(active_thr)
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct ThreadForkBody {
    message_id: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    select: bool,
}

async fn api_thread_fork(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(thread_id): AxumPath<String>,
    Json(body): Json<ThreadForkBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (active_ws, _) = state.active_scope();
    let seq = state.seq_counter.fetch_add(1, Ordering::SeqCst);
    let now = now_epoch_ms();
    let new_tid = format!("thr-fork-{seq}-{}", now % 100_000);
    let title = body
        .title
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("分支话题 #{seq}"));
    let (forked, copied_msgs) = {
        let Ok(mut store) = state.kernel_store.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "kernel_store_lock_poisoned"})),
            )
                .into_response();
        };
        let Some(t) = store
            .fork_thread_at_message(
                &active_ws,
                &thread_id,
                &body.message_id,
                &new_tid,
                &title,
                now,
            )
            .ok()
            .flatten()
        else {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({"ok": false, "error": "source_thread_or_message_not_found"})),
            )
                .into_response();
        };
        let msgs: Vec<StudioMessage> = store
            .list_messages(&active_ws, &t.thread_id)
            .unwrap_or_default()
            .into_iter()
            .map(StudioMessage::from)
            .collect();
        (t, msgs)
    };
    if body.select {
        let _ = switch_scope_and_emit(&state, &active_ws, &forked.thread_id);
    } else {
        state.emit_push(
            "thread_updated",
            json!({"workspace_id": active_ws, "thread": forked}),
        );
    }
    Json(json!({
        "ok": true,
        "thread": forked,
        "messages": copied_msgs
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct MessageEditBody {
    text: String,
    #[serde(default)]
    attachments: Option<Vec<String>>,
    #[serde(default)]
    bot_id: Option<String>,
    #[serde(default)]
    target_bot_ids: Vec<String>,
    #[serde(default = "default_channel")]
    channel: String,
    #[serde(default = "default_assist")]
    assist: PartnerAssistSelection,
    #[serde(default = "default_provider")]
    provider: String,
    #[serde(default = "default_model")]
    model_id: String,
    #[serde(default)]
    account_slot: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    unattended: bool,
    #[serde(default)]
    root_task_id: Option<String>,
    #[serde(default)]
    estimated_cost_units: Option<u64>,
    #[serde(default)]
    auto_speak: bool,
    #[serde(default)]
    follow_bot_binding: bool,
}

async fn api_thread_message_edit(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath((thread_id, message_id)): AxumPath<(String, String)>,
    Json(body): Json<MessageEditBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    if state.estop.is_engaged() {
        return (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "error": "estop_engaged"})),
        )
            .into_response();
    }
    let trimmed = body.text.trim().to_string();
    let (active_ws, active_thr) = state.active_scope();
    if active_thr != thread_id {
        return (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "error": "scope_mismatch"})),
        )
            .into_response();
    }
    // RATIONALE: an edit keeps the original attachments unless the client sends a new list.
    let original = state.kernel_store.lock().ok().and_then(|s| {
        s.get_message(&active_ws, &thread_id, &message_id)
            .ok()
            .flatten()
    });
    let edit_attachment_ids: Vec<String> = match body.attachments {
        Some(ids) => ids,
        None => original
            .as_ref()
            .map(|m| {
                attachments_runtime::parse_attachments_json(&m.attachments_json)
                    .into_iter()
                    .map(|a| a.attachment_id)
                    .collect()
            })
            .unwrap_or_default(),
    };
    if trimmed.is_empty() && edit_attachment_ids.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "empty_prompt"})),
        )
            .into_response();
    }
    let ask = ChatAsk {
        text: trimmed,
        target_bot_ids: body.target_bot_ids,
        bot_id: body.bot_id,
        bot_source: None,
        chain_hop: 0,
        reply_to_message_id: None,
        question_id: None,
        quoted_question_snapshot: None,
        selected_choice: None,
        channel: body.channel,
        assist: body.assist,
        provider: body.provider,
        model_id: body.model_id,
        account_slot: body.account_slot,
        effort: body.effort,
        unattended: body.unattended,
        root_task_id: body.root_task_id,
        estimated_cost_units: body.estimated_cost_units,
        auto_speak: body.auto_speak,
        attachments: edit_attachment_ids,
        claim_token: None,
        expected_epoch: None,
        follow_bot_binding: body.follow_bot_binding,
        follows_user_message: false,
    };
    let before_seq = original.map(|m| m.seq);
    if let Err(resp) =
        bot_binding::who_answers(&state, &active_ws, &thread_id, &ask, None, before_seq)
            .and_then(|bots| bot_binding::check_bots(&state, &active_ws, &thread_id, &ask, &bots))
    {
        return resp;
    }
    let truncated = state.kernel_store.lock().ok().and_then(|mut s| {
        s.truncate_thread_from_message(&active_ws, &thread_id, &message_id, true)
            .ok()
            .flatten()
    });
    if truncated.is_none() {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"ok": false, "error": "message_not_found"})),
        )
            .into_response();
    }
    state.hydrate_projection_for_scope(&active_ws, &thread_id);
    let work = answer_message(&state, &active_ws, &thread_id, ask);
    chat_queue::round(&state, &active_ws, &thread_id, work).await
}

#[derive(Debug, Deserialize, Default)]
struct MessageRegenerateBody {
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    model_id: Option<String>,
    #[serde(default)]
    account_slot: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    unattended: bool,
    #[serde(default)]
    assist: Option<PartnerAssistSelection>,
    #[serde(default)]
    auto_speak: bool,
    #[serde(default)]
    follow_bot_binding: bool,
}

async fn api_thread_message_regenerate(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath((thread_id, message_id)): AxumPath<(String, String)>,
    body: Option<Json<MessageRegenerateBody>>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    if state.estop.is_engaged() {
        return (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "error": "estop_engaged"})),
        )
            .into_response();
    }
    let (active_ws, active_thr) = state.active_scope();
    if active_thr != thread_id {
        return (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "error": "scope_mismatch"})),
        )
            .into_response();
    }
    let opts = body.map(|Json(b)| b).unwrap_or_default();
    if opts.model_id.is_none() {
        let scope = loop_scope(
            &state,
            &active_ws,
            &thread_id,
            true,
            &opts.provider.clone().unwrap_or_else(default_provider),
            &default_model(),
            opts.account_slot.as_deref(),
        );
        if let Some(resp) = loop_control::halted_response(&state, &scope) {
            return resp;
        }
    }
    let (user_ctx, target) = {
        let Ok(store) = state.kernel_store.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "kernel_store_lock_poisoned"})),
            )
                .into_response();
        };
        let Some(target) = store
            .get_message(&active_ws, &thread_id, &message_id)
            .ok()
            .flatten()
        else {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({"ok": false, "error": "message_not_found"})),
            )
                .into_response();
        };
        let include_target = target.role == "assistant";
        let msgs_before: Vec<StoredMessage> = store
            .list_messages(&active_ws, &thread_id)
            .unwrap_or_default()
            .into_iter()
            .filter(|m| {
                if include_target {
                    m.seq < target.seq
                } else {
                    m.seq <= target.seq
                }
            })
            .collect();
        let Some(last_user) = msgs_before.into_iter().rev().find(|m| m.role == "user") else {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": "no_preceding_user_message"})),
            )
                .into_response();
        };
        (last_user, target)
    };
    let regen_attachment_ids: Vec<String> =
        attachments_runtime::parse_attachments_json(&user_ctx.attachments_json)
            .into_iter()
            .map(|a| a.attachment_id)
            .collect();
    let include_target = target.role == "assistant";
    // RATIONALE: a message that names two roles has a reply from each. Regenerating one of them asks that role again, and only a role the user named himself, so the retry grants nothing new.
    let asked_bots = if include_target
        && target.route_source == RouteSource::Explicit.as_str()
        && target.bot_source.is_none()
    {
        vec![target.bot_id]
    } else {
        Vec::new()
    };
    let ask = ChatAsk {
        text: user_ctx.content,
        target_bot_ids: asked_bots,
        bot_id: Some(user_ctx.bot_id),
        bot_source: None,
        chain_hop: 0,
        reply_to_message_id: None,
        question_id: None,
        quoted_question_snapshot: None,
        selected_choice: None,
        channel: user_ctx.channel,
        assist: opts.assist.unwrap_or_else(default_assist),
        provider: opts.provider.unwrap_or_else(default_provider),
        model_id: opts.model_id.unwrap_or(user_ctx.model_requested),
        account_slot: opts.account_slot,
        effort: opts.effort.or(Some(user_ctx.effort_requested)),
        unattended: opts.unattended,
        root_task_id: None,
        estimated_cost_units: None,
        auto_speak: opts.auto_speak,
        attachments: regen_attachment_ids,
        claim_token: None,
        expected_epoch: None,
        follow_bot_binding: opts.follow_bot_binding,
        follows_user_message: true,
    };
    let before_seq = Some(target.seq);
    let answering = if include_target {
        route_turn(&state, &active_ws, &thread_id, &ask, None, before_seq)
            .map(|routed| routed.route.bots.into_iter().take(1).collect())
    } else {
        bot_binding::who_answers(&state, &active_ws, &thread_id, &ask, None, before_seq)
    };
    if let Err(resp) = answering.and_then(|bots: Vec<String>| {
        bot_binding::check_bots(&state, &active_ws, &thread_id, &ask, &bots)
    }) {
        return resp;
    }
    if let Ok(mut store) = state.kernel_store.lock() {
        let _ =
            store.truncate_thread_from_message(&active_ws, &thread_id, &message_id, include_target);
    }
    state.hydrate_projection_for_scope(&active_ws, &thread_id);
    let work = async {
        if include_target {
            execute_chat_turn(
                Arc::clone(&state),
                active_ws.clone(),
                thread_id.clone(),
                ask,
                TurnRole::default(),
            )
            .await
        } else {
            answer_message(&state, &active_ws, &thread_id, ask).await
        }
    };
    chat_queue::round(&state, &active_ws, &thread_id, work).await
}

#[derive(Debug, Deserialize, Default)]
struct ChatCancelBody {
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    thread_id: Option<String>,
    #[serde(default)]
    request_id: Option<String>,
}

async fn api_chat_cancel(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    body: Option<Json<ChatCancelBody>>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let opts = body.map(|Json(b)| b).unwrap_or_default();
    let (active_ws, active_thr) = state.active_scope();
    let ws_id = opts.workspace_id.unwrap_or(active_ws);
    let thr_id = opts.thread_id.unwrap_or(active_thr);
    let active_ctrl = state.active_turn_cancel.lock().ok().and_then(|mut slot| {
        if let Some(ref c) = *slot {
            if c.workspace_id == ws_id
                && c.thread_id == thr_id
                && (opts.request_id.is_none() || opts.request_id.as_deref() == Some(&c.request_id))
            {
                c.cancel_flag.store(true, Ordering::SeqCst);
                return slot.take();
            }
        }
        None
    });
    let stops = state.chat_turns.stop_discarded();
    let clean_interrupt = match active_ctrl {
        Some(_) => Some(chat_turns::all_ended(stops).await),
        None => None,
    };
    let outcome = state
        .session_projection
        .lock()
        .map(|mut p| {
            p.cancel_active_or_queued(
                &ws_id,
                &thr_id,
                opts.request_id
                    .as_deref()
                    .or_else(|| active_ctrl.as_ref().map(|c| c.request_id.as_str())),
                clean_interrupt,
            )
        })
        .unwrap_or(CancelOutcome::StopUnknown);
    let turn_epoch = state
        .session_projection
        .lock()
        .map(|p| p.state().active_turn_epoch)
        .unwrap_or(1);
    let (transition, final_state) = match outcome {
        CancelOutcome::Cancelled => ("stopping->cancelled", "cancelled"),
        CancelOutcome::Stopping => ("stopping", "stopping"),
        CancelOutcome::StopUnknown => ("stopping->stop_unknown", "stop_unknown"),
    };
    state.emit_push_in_lane(
        OutboxLane::Control,
        "chat_cancelled",
        json!({
            "workspace_id": ws_id,
            "thread_id": thr_id,
            "transition": transition,
            "final_state": final_state,
            "turn_epoch": turn_epoch
        }),
    );
    Json(json!({
        "ok": true,
        "transition": transition,
        "final_state": final_state,
        "turn_epoch": turn_epoch
    }))
    .into_response()
}

async fn api_chat_queue_list(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (active_ws, active_thr) = state.active_scope();
    let items = state
        .kernel_store
        .lock()
        .ok()
        .and_then(|s| s.list_thread_queue(&active_ws, &active_thr).ok())
        .unwrap_or_default();
    Json(json!({
        "ok": true,
        "workspace_id": active_ws,
        "thread_id": active_thr,
        "items": items
    }))
    .into_response()
}

async fn api_chat_queue_add(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<ChatSendBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let trimmed = body.text.trim().to_string();
    if trimmed.is_empty() && body.attachments.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "empty_prompt"})),
        )
            .into_response();
    }
    let (active_ws, active_thr) = state.active_scope();
    let ws_id = body.workspace_id.clone().unwrap_or(active_ws);
    let thr_id = body.thread_id.clone().unwrap_or(active_thr);
    let seq = state.seq_counter.fetch_add(1, Ordering::SeqCst);
    let now = now_epoch_ms();
    let queue_id = format!("q-{seq}-{}", now % 100_000);
    let assist_value = serde_json::to_value(&body.assist).unwrap_or_else(|_| json!({}));
    let assist_json = chat_queue::encode_assist_with_budget(
        &assist_value,
        body.root_task_id.as_deref(),
        body.estimated_cost_units,
        body.unattended,
    );
    let ask = body.into_ask(trimmed);
    let claim_token = ask
        .claim_token
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("claim-{queue_id}"));
    let queued_metas = match chat_queue::attachments_for(&state, &ws_id, &thr_id, &ask) {
        Ok(metas) => metas,
        Err(resp) => return resp,
    };
    let item = match state.kernel_store.lock() {
        Ok(mut store) => match store.enqueue_thread_item(&NewQueueItem {
            queue_id: queue_id.clone(),
            workspace_id: ws_id.clone(),
            thread_id: thr_id.clone(),
            claim_token,
            prompt: ask.text,
            bot_id: ask.bot_id.unwrap_or_default(),
            channel: ask.channel,
            provider: ask.provider,
            model_id: ask.model_id,
            assist_json,
            auto_speak: ask.auto_speak,
            created_at_ms: now,
            attachments_json: attachments_runtime::attachments_json(&queued_metas),
            target_bot_ids: ask.target_bot_ids,
            account_slot: ask.account_slot,
            effort: ask.effort,
            follow_bot_binding: ask.follow_bot_binding,
        }) {
            Ok(it) => it,
            Err(err) => {
                return (
                    StatusCode::CONFLICT,
                    Json(json!({"ok": false, "error": err.to_string()})),
                )
                    .into_response();
            }
        },
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "kernel_store_lock_poisoned"})),
            )
                .into_response();
        }
    };
    if let Ok(mut proj) = state.session_projection.lock() {
        proj.queue_request(&item.queue_id);
    }
    state.announce_queue(&ws_id, &thr_id, "enqueued", &item.queue_id);
    // CONCURRENCY: read after the item is stored. A reply that ended in between finds the item itself, and otherwise the window learns here that nothing is left to wait for.
    Json(json!({"ok": true, "item": item, "idle": state.chat_rounds.idle()})).into_response()
}

async fn api_chat_queue_cancel(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(queue_id): AxumPath<String>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (active_ws, active_thr) = state.active_scope();
    let cancelled = state
        .kernel_store
        .lock()
        .ok()
        .and_then(|mut s| {
            s.cancel_queue_item(&active_ws, &active_thr, &queue_id, now_epoch_ms())
                .ok()
        })
        .unwrap_or(false);
    if !cancelled {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"ok": false, "error": "queue_item_not_found_or_not_cancellable"})),
        )
            .into_response();
    }
    if let Ok(mut proj) = state.session_projection.lock() {
        let _ = proj.cancel_active_or_queued(&active_ws, &active_thr, Some(&queue_id), Some(true));
    }
    state.announce_queue(&active_ws, &active_thr, "cancelled", &queue_id);
    Json(json!({"ok": true, "cancelled": true})).into_response()
}

async fn api_chat_queue_dispatch(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(queue_id): AxumPath<String>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (active_ws, active_thr) = state.active_scope();
    if let Some(resp) = chat_queue::refusal(&state, &active_ws, &active_thr) {
        return resp;
    }
    if let Some(resp) = chat_queue::cannot_be_sent(&state, &queue_id) {
        return resp;
    }
    let Some(item) = chat_queue::claim(&state, &active_ws, &active_thr, &queue_id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"ok": false, "error": "queue_item_not_claimable"})),
        )
            .into_response();
    };
    // RATIONALE: "send now" while a reply is running means the same as an interjection; two turns side by side would throw the running reply away unseen.
    let _ = end_running_reply(&state, &active_ws, &active_thr).await;
    // CRASH-RECOVERY: the turn runs on its own, so a window closed half way cannot leave the item claimed for good.
    let sent = tokio::spawn(async move {
        let work = chat_queue::deliver(&state, item);
        chat_queue::round(&state, &active_ws, &active_thr, work).await
    });
    sent.await.unwrap_or_else(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": "queue_dispatch_failed"})),
        )
            .into_response()
    })
}

async fn end_running_reply(state: &Arc<StudioAppState>, ws_id: &str, thr_id: &str) -> SteerOutcome {
    let probe_id = format!("steer-{}", state.seq_counter.load(Ordering::SeqCst));
    let outcome = state
        .session_projection
        .lock()
        .map(|mut p| p.steer_turn(ws_id, thr_id, &probe_id, state.estop.is_engaged()))
        .unwrap_or(SteerOutcome::Indeterminate {
            reason: "session_projection_poisoned".to_string(),
        });
    if !matches!(outcome, SteerOutcome::Steered { .. }) {
        return outcome;
    }
    if let Ok(mut slot) = state.active_turn_cancel.lock() {
        if let Some(old) = slot.take() {
            old.cancel_flag.store(true, Ordering::SeqCst);
        }
    }
    // CONCURRENCY: the reply steered away from is ended first, like a stop. A vendor program handles one turn at a time, so the new message would otherwise wait until the old turn is done, while that turn could go on changing files. The next turn resumes the same vendor conversation.
    chat_turns::all_ended(state.chat_turns.stop_discarded()).await;
    outcome
}

async fn api_chat_steer(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<ChatSendBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let trimmed = body.text.trim().to_string();
    if trimmed.is_empty() && body.attachments.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "empty_prompt"})),
        )
            .into_response();
    }
    let (active_ws, active_thr) = state.active_scope();
    let ws_id = body.workspace_id.clone().unwrap_or(active_ws);
    let thr_id = body.thread_id.clone().unwrap_or(active_thr);
    let ask = ChatAsk {
        claim_token: None,
        expected_epoch: None,
        ..body.into_ask(trimmed)
    };
    if let Err(resp) = bot_binding::who_answers(&state, &ws_id, &thr_id, &ask, None, None)
        .and_then(|bots| bot_binding::check_bots(&state, &ws_id, &thr_id, &ask, &bots))
    {
        return resp;
    }
    let steer_outcome = end_running_reply(&state, &ws_id, &thr_id).await;
    let new_turn_epoch = match steer_outcome {
        SteerOutcome::Steered { new_turn_epoch } => new_turn_epoch,
        SteerOutcome::Refused { reason } => {
            return (
                StatusCode::CONFLICT,
                Json(json!({"ok": false, "outcome": "refused", "reason": reason})),
            )
                .into_response();
        }
        SteerOutcome::Indeterminate { reason } => {
            return (
                StatusCode::CONFLICT,
                Json(json!({"ok": false, "outcome": "indeterminate", "reason": reason})),
            )
                .into_response();
        }
    };
    let ask = ChatAsk {
        expected_epoch: Some(new_turn_epoch),
        ..ask
    };
    let work = answer_message(&state, &ws_id, &thr_id, ask);
    chat_queue::round(&state, &ws_id, &thr_id, work).await
}

#[derive(Debug, Deserialize)]
struct TeamDefaultBotBody {
    role_id: String,
}

async fn api_routing_team_default_get(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let current = state
        .kernel_store
        .lock()
        .ok()
        .and_then(|s| s.get_team_default_bot().ok())
        .unwrap_or_else(|| "partner".to_string());
    Json(json!({
        "ok": true,
        "team_default_bot": current,
        "writable_roles_allowed": false
    }))
    .into_response()
}

async fn api_routing_team_default_set(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<TeamDefaultBotBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let roster = state
        .orchestrator
        .lock()
        .map(|o| o.roster().to_vec())
        .unwrap_or_default();
    if let Err(err) = validate_team_default_role(body.role_id.trim(), &roster) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": err.to_string()})),
        )
            .into_response();
    }
    let role_id = body.role_id.trim().to_string();
    if let Ok(mut store) = state.kernel_store.lock() {
        if let Err(err) = store.set_team_default_bot(&role_id) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": err.to_string()})),
            )
                .into_response();
        }
    }
    state.emit_push(
        "routing_default_updated",
        json!({"team_default_bot": role_id}),
    );
    Json(json!({"ok": true, "team_default_bot": role_id})).into_response()
}

#[derive(Debug, Deserialize)]
struct GroupModeBody {
    group_mode: String,
}

async fn api_thread_group_mode(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(thread_id): AxumPath<String>,
    Json(body): Json<GroupModeBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let Some(mode) = GroupChatMode::parse(body.group_mode.trim()) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "invalid_group_mode"})),
        )
            .into_response();
    };
    let (active_ws, _) = state.active_scope();
    let updated = state.kernel_store.lock().ok().and_then(|mut s| {
        s.update_thread_group_mode(&active_ws, &thread_id, mode.as_str(), now_epoch_ms())
            .ok()
            .flatten()
    });
    let Some(thread) = updated else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"ok": false, "error": "thread_not_found"})),
        )
            .into_response();
    };
    state.emit_push(
        "thread_updated",
        json!({"workspace_id": active_ws, "thread_id": thread_id, "group_mode": mode.as_str()}),
    );
    Json(json!({"ok": true, "thread": thread})).into_response()
}

#[derive(Debug, Clone, Deserialize)]
struct HandoffActionBody {
    message_id: String,
    #[serde(default = "default_provider")]
    provider: String,
    #[serde(default = "default_model")]
    model_id: String,
    #[serde(default)]
    account_slot: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    unattended: bool,
    #[serde(default = "default_assist")]
    assist: PartnerAssistSelection,
    #[serde(default)]
    follow_bot_binding: bool,
}

impl HandoffActionBody {
    fn into_ask(self, prompt: String, to_role: String) -> ChatAsk {
        ChatAsk {
            text: prompt,
            target_bot_ids: vec![to_role],
            bot_id: None,
            bot_source: None,
            chain_hop: 0,
            reply_to_message_id: Some(self.message_id),
            question_id: None,
            quoted_question_snapshot: None,
            selected_choice: None,
            channel: "text".to_string(),
            assist: self.assist,
            provider: self.provider,
            model_id: self.model_id,
            account_slot: self.account_slot,
            effort: self.effort,
            unattended: self.unattended,
            root_task_id: None,
            estimated_cost_units: None,
            auto_speak: false,
            attachments: Vec::new(),
            claim_token: None,
            expected_epoch: None,
            follow_bot_binding: self.follow_bot_binding,
            follows_user_message: true,
        }
    }
}

fn handoff_prompt(store: &KernelStore, msg: &StoredMessage, proposal: &HandoffProposal) -> String {
    store
        .list_messages(&msg.workspace_id, &msg.thread_id)
        .unwrap_or_default()
        .into_iter()
        .rev()
        .find(|m| m.seq < msg.seq && m.role == "user")
        .map(|m| m.content)
        .unwrap_or_else(|| proposal.reason.clone())
}

async fn api_thread_handoff_confirm(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(thread_id): AxumPath<String>,
    Json(body): Json<HandoffActionBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    if state.estop.is_engaged() {
        return (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "error": "estop_engaged"})),
        )
            .into_response();
    }
    let (active_ws, active_thr) = state.active_scope();
    if active_thr != thread_id {
        return (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "error": "scope_mismatch"})),
        )
            .into_response();
    }
    let pending = state.kernel_store.lock().ok().and_then(|s| {
        let thread = s.get_thread(&active_ws, &thread_id).ok().flatten()?;
        let msg = s
            .get_message(&active_ws, &thread_id, &body.message_id)
            .ok()
            .flatten()?;
        let proposal: HandoffProposal = serde_json::from_str(msg.handoff_json.as_deref()?).ok()?;
        let prompt = handoff_prompt(&s, &msg, &proposal);
        (proposal.status == "pending").then_some((thread, proposal, prompt))
    });
    if let Some((thread, proposal, prompt)) = pending {
        let ask = body.clone().into_ask(prompt, proposal.to_role.clone());
        let bots = &ask.target_bot_ids;
        if let Err(resp) = bot_binding::halted_for(&state, &active_ws, &thread_id, &ask, bots) {
            return resp;
        }
        if let Err(code) = loop_control::validate_handoff_proposal(
            &state,
            PermissionMode::parse(&thread.permission_mode).unwrap_or_default(),
            GroupChatMode::parse(&thread.group_mode),
            thread.bot_hops_total,
            &proposal,
        ) {
            return (
                StatusCode::CONFLICT,
                Json(json!({"ok": false, "error": code})),
            )
                .into_response();
        }
        // RATIONALE: a confirmed handoff cannot be confirmed again, so a refusal has to come before the status changes.
        if let Err(resp) = bot_binding::check_bots(&state, &active_ws, &thread_id, &ask, bots) {
            return resp;
        }
    }
    let (handoff, preceding_prompt) = {
        let Ok(mut store) = state.kernel_store.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "kernel_store_lock_poisoned"})),
            )
                .into_response();
        };
        let Some(msg) = store
            .get_message(&active_ws, &thread_id, &body.message_id)
            .ok()
            .flatten()
        else {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({"ok": false, "error": "message_not_found"})),
            )
                .into_response();
        };
        let Some(mut proposal) = msg
            .handoff_json
            .as_deref()
            .and_then(|s| serde_json::from_str::<HandoffProposal>(s).ok())
        else {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({"ok": false, "error": "handoff_not_found"})),
            )
                .into_response();
        };
        if proposal.status != "pending" {
            return (
                StatusCode::CONFLICT,
                Json(json!({"ok": false, "error": "handoff_already_resolved", "status": proposal.status})),
            )
                .into_response();
        }
        proposal.status = "confirmed".to_string();
        let next_json = serde_json::to_string(&proposal).unwrap_or_default();
        let _ = store.update_message_handoff_json(
            &active_ws,
            &thread_id,
            &body.message_id,
            Some(&next_json),
        );
        let preceding = handoff_prompt(&store, &msg, &proposal);
        (proposal, preceding)
    };
    state.emit_push(
        "thread_updated",
        json!({"workspace_id": active_ws, "thread_id": thread_id, "handoff_message_id": body.message_id, "handoff_status": "confirmed"}),
    );
    let work = execute_chat_turn(
        Arc::clone(&state),
        active_ws.clone(),
        thread_id.clone(),
        body.into_ask(preceding_prompt, handoff.to_role),
        TurnRole::default(),
    );
    chat_queue::round(&state, &active_ws, &thread_id, work).await
}

async fn api_thread_handoff_dismiss(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(thread_id): AxumPath<String>,
    Json(body): Json<HandoffActionBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (active_ws, _) = state.active_scope();
    let updated = {
        let Ok(mut store) = state.kernel_store.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "kernel_store_lock_poisoned"})),
            )
                .into_response();
        };
        let Some(msg) = store
            .get_message(&active_ws, &thread_id, &body.message_id)
            .ok()
            .flatten()
        else {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({"ok": false, "error": "message_not_found"})),
            )
                .into_response();
        };
        let Some(mut proposal) = msg
            .handoff_json
            .as_deref()
            .and_then(|s| serde_json::from_str::<HandoffProposal>(s).ok())
        else {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({"ok": false, "error": "handoff_not_found"})),
            )
                .into_response();
        };
        if proposal.status != "pending" {
            return (
                StatusCode::CONFLICT,
                Json(json!({"ok": false, "error": "handoff_already_resolved", "status": proposal.status})),
            )
                .into_response();
        }
        proposal.status = "dismissed".to_string();
        let next_json = serde_json::to_string(&proposal).unwrap_or_default();
        let _ = store.update_message_handoff_json(
            &active_ws,
            &thread_id,
            &body.message_id,
            Some(&next_json),
        );
        proposal
    };
    state.emit_push(
        "thread_updated",
        json!({"workspace_id": active_ws, "thread_id": thread_id, "handoff_message_id": body.message_id, "handoff_status": "dismissed"}),
    );
    Json(json!({"ok": true, "handoff": updated})).into_response()
}

#[derive(Debug, Deserialize)]
struct GroupTurnBody {
    text: String,
    #[serde(default)]
    attachments: Vec<String>,
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    thread_id: Option<String>,
    #[serde(default)]
    group_mode: Option<String>,
    #[serde(default)]
    target_bot_ids: Vec<String>,
    #[serde(default)]
    bot_source: Option<String>,
    #[serde(default)]
    chain_hop: u32,
    #[serde(default = "default_channel")]
    channel: String,
    #[serde(default = "default_assist")]
    assist: PartnerAssistSelection,
    #[serde(default = "default_provider")]
    provider: String,
    #[serde(default = "default_model")]
    model_id: String,
    #[serde(default)]
    account_slot: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    unattended: bool,
    #[serde(default)]
    root_task_id: Option<String>,
    #[serde(default)]
    estimated_cost_units: Option<u64>,
    #[serde(default)]
    auto_speak: bool,
    #[serde(default)]
    follow_bot_binding: bool,
}

async fn api_chat_group_turn(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<GroupTurnBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    if state.estop.is_engaged() {
        return (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "error": "estop_engaged"})),
        )
            .into_response();
    }
    let trimmed = body.text.trim().to_string();
    if trimmed.is_empty() && body.attachments.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "empty_prompt"})),
        )
            .into_response();
    }
    let (active_ws, active_thr) = state.active_scope();
    if body.workspace_id.as_ref().is_some_and(|w| *w != active_ws)
        || body.thread_id.as_ref().is_some_and(|t| *t != active_thr)
    {
        return (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "error": "scope_mismatch"})),
        )
            .into_response();
    }
    let mode = match body.group_mode.as_deref().map(str::trim) {
        Some(raw) => match GroupChatMode::parse(raw) {
            Some(m) => Some(m),
            None => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"ok": false, "error": "invalid_group_mode"})),
                )
                    .into_response();
            }
        },
        None => None,
    };
    let ask = ChatAsk {
        text: trimmed,
        target_bot_ids: body.target_bot_ids,
        bot_id: None,
        bot_source: body.bot_source,
        chain_hop: body.chain_hop,
        reply_to_message_id: None,
        question_id: None,
        quoted_question_snapshot: None,
        selected_choice: None,
        channel: body.channel,
        assist: body.assist,
        provider: body.provider,
        model_id: body.model_id,
        account_slot: body.account_slot,
        effort: body.effort,
        unattended: body.unattended,
        root_task_id: body.root_task_id,
        estimated_cost_units: body.estimated_cost_units,
        auto_speak: body.auto_speak,
        attachments: body.attachments,
        claim_token: None,
        expected_epoch: None,
        follow_bot_binding: body.follow_bot_binding,
        follows_user_message: false,
    };
    let work = group_round(&state, &active_ws, &active_thr, mode, ask);
    chat_queue::round(&state, &active_ws, &active_thr, work).await
}

async fn group_round(
    state: &Arc<StudioAppState>,
    ws_id: &str,
    thr_id: &str,
    mode: Option<GroupChatMode>,
    ask: ChatAsk,
) -> Response {
    let roster = state
        .orchestrator
        .lock()
        .map(|o| o.roster().to_vec())
        .unwrap_or_default();
    let history = match state.kernel_store.lock() {
        Ok(store) => store.list_messages(ws_id, thr_id).unwrap_or_default(),
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "kernel_store_lock_poisoned"})),
            )
                .into_response();
        }
    };
    let mode = bot_binding::round_mode(state, ws_id, thr_id, &ask, mode).unwrap_or_default();
    let targets = match bot_binding::who_answers(state, ws_id, thr_id, &ask, Some(mode), None) {
        Ok(bots) => bots,
        Err(resp) => return resp,
    };
    if let Err(resp) = bot_binding::check_bots(state, ws_id, thr_id, &ask, &targets) {
        return resp;
    }

    let pass_explicit_for_single = match mode {
        GroupChatMode::Mentions => {
            !ask.target_bot_ids.is_empty()
                || !studio_orchestrator::group_routing::parse_explicit_mentions(&ask.text, &roster)
                    .is_empty()
        }
        _ => true,
    };

    let mut results = Vec::with_capacity(targets.len());
    let mut all_answered = true;
    let mut blind_context_kept = 0usize;
    let mut blind_context_stripped = 0usize;
    for (idx, target) in targets.iter().enumerate() {
        let (kept, stripped) =
            filter_context_for_blind_independent(target, mode, &history, |m| m.role == "user");
        blind_context_kept = kept.len();
        blind_context_stripped += stripped;
        let blind_history = if mode == GroupChatMode::Independent {
            Some(
                kept.iter()
                    .map(|m| m.content.clone())
                    .collect::<Vec<String>>(),
            )
        } else {
            None
        };
        let per_turn_explicit = if pass_explicit_for_single {
            vec![target.clone()]
        } else {
            Vec::new()
        };
        let resp = execute_chat_turn(
            Arc::clone(state),
            ws_id.to_string(),
            thr_id.to_string(),
            ChatAsk {
                target_bot_ids: per_turn_explicit,
                bot_id: None,
                expected_epoch: ask.expected_epoch.filter(|_| idx == 0),
                claim_token: ask.claim_token.clone().filter(|_| idx == 0),
                follows_user_message: ask.follows_user_message || idx > 0,
                ..ask.clone()
            },
            TurnRole {
                group_mode: Some(mode),
                blind_user_history: blind_history,
            },
        )
        .await;
        let status = resp.status();
        all_answered &= resp.extensions().get::<Answered>().is_some();
        let bytes = axum::body::to_bytes(resp.into_body(), 4 * 1024 * 1024)
            .await
            .unwrap_or_default();
        let val: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({"ok": false}));
        if !status.is_success() {
            return (status, Json(val)).into_response();
        }
        let stopped = val["discarded"] == true;
        results.push(val);
        // RATIONALE: one stop ends the whole round, or the next role would start answering right after it.
        if stopped {
            break;
        }
    }

    let mut resp = Json(json!({
        "ok": true,
        "group_mode": mode.as_str(),
        "targets": targets,
        "blind_context_count": blind_context_kept,
        "blind_context_stripped": blind_context_stripped,
        "builder_verdicts_stripped": mode == GroupChatMode::Independent,
        "routing_llm_calls": 0,
        "results": results
    }))
    .into_response();
    if all_answered {
        resp.extensions_mut().insert(Answered);
    }
    resp
}

pub(crate) fn active_workspace_root_or_response(
    state: &Arc<StudioAppState>,
) -> Result<PathBuf, Response> {
    state.active_workspace_root().map_err(|detail| {
        (
            StatusCode::CONFLICT,
            Json(json!({
                "ok": false,
                "error": "active_workspace_unavailable",
                "detail": detail
            })),
        )
            .into_response()
    })
}

fn active_memory_repo_or_response(state: &Arc<StudioAppState>) -> Result<String, Response> {
    let fail = |detail: String| {
        (
            StatusCode::CONFLICT,
            Json(json!({
                "ok": false,
                "error": "active_workspace_unavailable",
                "detail": detail
            })),
        )
            .into_response()
    };
    let repo_id = state
        .memory_repo_id_for(&state.active_scope().0)
        .map_err(fail)?;
    state
        .memory_store
        .lock()
        .map_err(|_| "memory_lock_poisoned".to_string())
        .and_then(|mut store| {
            store
                .ensure_repo_trust(&repo_id, RepoTrustState::ReadWrite)
                .map_err(|e| e.to_string())
        })
        .map_err(fail)?;
    Ok(repo_id)
}

pub(crate) fn checkpoint_scope_key(workspace_id: &str, thread_id: &str) -> String {
    format!("{workspace_id}/{thread_id}")
}

fn workspace_repo_id(root: &Path) -> String {
    root.file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("studio-workspace")
        .to_string()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub(crate) fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

async fn api_partner_state(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (ws_id, _) = state.active_scope();
    let (snap, packs) = state
        .orchestrator
        .lock()
        .map(|o| {
            (
                o.snapshot(),
                o.list_method_packs()
                    .into_iter()
                    .cloned()
                    .collect::<Vec<_>>(),
            )
        })
        .unwrap_or_else(|_| {
            let d = PartnerOrchestrator::default();
            (
                d.snapshot(),
                d.list_method_packs()
                    .into_iter()
                    .cloned()
                    .collect::<Vec<_>>(),
            )
        });
    Json(json!({
        "ok": true,
        "workspace_id": ws_id,
        "partner_state": snap,
        "method_packs": packs
    }))
    .into_response()
}

async fn api_partner_method_packs(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<MemorySearchQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let query = q.q.unwrap_or_default();
    let packs: Vec<MethodPackV1> = state
        .orchestrator
        .lock()
        .map(|o| o.search_method_packs(&query).into_iter().cloned().collect())
        .unwrap_or_default();
    Json(json!({
        "ok": true,
        "query": query,
        "auto_applied": false,
        "packs": packs
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct PartnerHabitInput {
    key: String,
    value: String,
}

#[derive(Debug, Deserialize)]
struct PartnerPreferencesBody {
    #[serde(default)]
    suggestions_muted: Option<bool>,
    #[serde(default)]
    personalization_enabled: Option<bool>,
    #[serde(default)]
    upsert_habit: Option<PartnerHabitInput>,
    #[serde(default)]
    delete_habit: Option<String>,
}

async fn api_partner_preferences(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<PartnerPreferencesBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (ws_id, _) = state.active_scope();
    let snap = {
        let Ok(mut orch) = state.orchestrator.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "orchestrator_lock_poisoned"})),
            )
                .into_response();
        };
        if let Some(m) = body.suggestions_muted {
            orch.set_suggestions_muted(m);
        }
        if let Some(p) = body.personalization_enabled {
            orch.set_personalization_enabled(p);
        }
        if let Some(h) = body.upsert_habit {
            if !h.key.trim().is_empty() {
                orch.upsert_habit(h.key.trim(), h.value.trim());
            }
        }
        if let Some(k) = body.delete_habit {
            let _ = orch.delete_habit(k.trim());
        }
        orch.snapshot()
    };
    if let Err(err) = state.persist_partner_for_workspace(&ws_id) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": err})),
        )
            .into_response();
    }
    state.emit_push(
        "partner_state_updated",
        json!({"workspace_id": ws_id, "partner_state": snap}),
    );
    Json(json!({"ok": true, "partner_state": snap})).into_response()
}

#[derive(Debug, Deserialize)]
struct RejectProposalBody {
    proposal_key: String,
    #[serde(default = "default_reject_reason")]
    reason: String,
}

fn default_reject_reason() -> String {
    "user_declined".to_string()
}

async fn api_partner_reject_proposal(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<RejectProposalBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    if body.proposal_key.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "empty_proposal_key"})),
        )
            .into_response();
    }
    let (ws_id, _) = state.active_scope();
    let (rec, snap) = {
        let Ok(mut orch) = state.orchestrator.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "orchestrator_lock_poisoned"})),
            )
                .into_response();
        };
        let r = orch.reject_proposal(body.proposal_key.trim(), body.reason.trim(), now_epoch_ms());
        (r, orch.snapshot())
    };
    if let Err(err) = state.persist_partner_for_workspace(&ws_id) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": err})),
        )
            .into_response();
    }
    state.emit_push(
        "partner_state_updated",
        json!({"workspace_id": ws_id, "partner_state": snap}),
    );
    Json(json!({"ok": true, "rejected": rec, "partner_state": snap})).into_response()
}

#[derive(Debug, Deserialize)]
struct DecisionRecordBody {
    decision_id: String,
    summary: String,
}

async fn api_partner_record_decision(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<DecisionRecordBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    if body.decision_id.trim().is_empty() || body.summary.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "empty_decision_fields"})),
        )
            .into_response();
    }
    let (ws_id, _) = state.active_scope();
    let (rec, snap) = {
        let Ok(mut orch) = state.orchestrator.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "orchestrator_lock_poisoned"})),
            )
                .into_response();
        };
        let r = orch.record_user_decision(body.decision_id.trim(), body.summary.trim());
        (r, orch.snapshot())
    };
    if let Err(err) = state.persist_partner_for_workspace(&ws_id) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": err})),
        )
            .into_response();
    }
    state.emit_push(
        "partner_state_updated",
        json!({"workspace_id": ws_id, "partner_state": snap}),
    );
    Json(json!({"ok": true, "decision": rec, "partner_state": snap})).into_response()
}

#[derive(Debug, Deserialize)]
struct DecisionPivotBody {
    old_decision_id: String,
    new_decision_id: String,
    new_summary: String,
}

async fn api_partner_pivot_decision(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<DecisionPivotBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    if body.new_decision_id.trim().is_empty() || body.new_summary.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "empty_pivot_fields"})),
        )
            .into_response();
    }
    let (ws_id, _) = state.active_scope();
    let (rec, invalidated_ids, snap) = {
        let Ok(mut orch) = state.orchestrator.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "orchestrator_lock_poisoned"})),
            )
                .into_response();
        };
        let (r, inv) = orch.pivot_decision_with_cascade(
            body.old_decision_id.trim(),
            body.new_decision_id.trim(),
            body.new_summary.trim(),
        );
        (r, inv, orch.snapshot())
    };
    if let Err(err) = state.persist_partner_for_workspace(&ws_id) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": err})),
        )
            .into_response();
    }
    state.emit_push(
        "partner_state_updated",
        json!({"workspace_id": ws_id, "partner_state": snap, "invalidated_approvals": invalidated_ids}),
    );
    Json(json!({
        "ok": true,
        "decision": rec,
        "invalidated_approval_ids": invalidated_ids,
        "partner_state": snap
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct ApprovalGrantBody {
    #[serde(default = "default_human_actor")]
    actor_role: String,
    approval_id: String,
    scope: String,
}

fn default_human_actor() -> String {
    "human".to_string()
}

async fn api_partner_grant_approval(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<ApprovalGrantBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    if body.approval_id.trim().is_empty() || body.scope.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "empty_approval_fields"})),
        )
            .into_response();
    }
    let (ws_id, _) = state.active_scope();
    let (rec, snap) = {
        let Ok(mut orch) = state.orchestrator.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "orchestrator_lock_poisoned"})),
            )
                .into_response();
        };
        match orch.grant_single_use_approval(
            body.actor_role.trim(),
            body.approval_id.trim(),
            body.scope.trim(),
            now_epoch_ms(),
        ) {
            Ok(r) => (r, orch.snapshot()),
            Err(PartnerError::ApprovalBypassForbidden) => {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({"ok": false, "error": "can_self_approve_locked_false"})),
                )
                    .into_response();
            }
            Err(err) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"ok": false, "error": format!("{err:?}")})),
                )
                    .into_response();
            }
        }
    };
    if let Err(err) = state.persist_partner_for_workspace(&ws_id) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": err})),
        )
            .into_response();
    }
    state.emit_push(
        "partner_state_updated",
        json!({"workspace_id": ws_id, "partner_state": snap}),
    );
    Json(json!({"ok": true, "approval": rec, "partner_state": snap})).into_response()
}

#[derive(Debug, Deserialize)]
struct ApprovalConsumeBody {
    approval_id: String,
    scope: String,
}

async fn api_partner_consume_approval(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<ApprovalConsumeBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (ws_id, _) = state.active_scope();
    let (rec, snap) = {
        let Ok(mut orch) = state.orchestrator.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "orchestrator_lock_poisoned"})),
            )
                .into_response();
        };
        match orch.consume_single_use_approval(
            body.approval_id.trim(),
            body.scope.trim(),
            now_epoch_ms(),
        ) {
            Ok(r) => (r, orch.snapshot()),
            Err(PartnerError::ApprovalNotFound(id)) => {
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({"ok": false, "error": "approval_not_found", "approval_id": id})),
                )
                    .into_response();
            }
            Err(PartnerError::ApprovalInvalidatedByPivot(id)) => {
                return (
                    StatusCode::CONFLICT,
                    Json(json!({"ok": false, "error": "invalidated_by_pivot", "approval_id": id})),
                )
                    .into_response();
            }
            Err(PartnerError::ApprovalAlreadyConsumed(id)) => {
                return (
                    StatusCode::CONFLICT,
                    Json(json!({"ok": false, "error": "approval_already_consumed", "approval_id": id})),
                )
                    .into_response();
            }
            Err(PartnerError::ApprovalScopeMismatch { expected, got }) => {
                return (
                    StatusCode::CONFLICT,
                    Json(json!({
                        "ok": false,
                        "error": "approval_scope_mismatch",
                        "expected": expected,
                        "got": got
                    })),
                )
                    .into_response();
            }
            Err(err) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"ok": false, "error": format!("{err:?}")})),
                )
                    .into_response();
            }
        }
    };
    if let Err(err) = state.persist_partner_for_workspace(&ws_id) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": err})),
        )
            .into_response();
    }
    state.emit_push(
        "partner_state_updated",
        json!({"workspace_id": ws_id, "partner_state": snap}),
    );
    Json(json!({"ok": true, "approval": rec, "partner_state": snap})).into_response()
}

#[derive(Debug, Deserialize)]
struct VerifierOverrideBody {
    actor_role: String,
    verdict: String,
}

async fn api_partner_verifier_override(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<VerifierOverrideBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let _ = body.verdict;
    let err = state.orchestrator.lock().ok().and_then(|o| {
        o.assert_cannot_override_verifier(body.actor_role.trim())
            .err()
    });
    let _ = err;
    (
        StatusCode::FORBIDDEN,
        Json(json!({"ok": false, "error": "can_override_verifier_locked_false"})),
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
struct LegacyRosterUpgradeBody {
    bots: Vec<BotProfile>,
}

async fn api_partner_upgrade_legacy_roster(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<LegacyRosterUpgradeBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (ws_id, _) = state.active_scope();
    let (roster, snap) = {
        let Ok(mut orch) = state.orchestrator.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "orchestrator_lock_poisoned"})),
            )
                .into_response();
        };
        let upgraded = orch.upgrade_and_replace_roster(body.bots);
        (upgraded, orch.snapshot())
    };
    if let Err(err) = state.persist_partner_for_workspace(&ws_id) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": err})),
        )
            .into_response();
    }
    state.emit_push(
        "partner_state_updated",
        json!({"workspace_id": ws_id, "partner_state": snap}),
    );
    Json(json!({"ok": true, "roster": roster, "partner_state": snap})).into_response()
}

async fn api_gateway_policy_get(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (billing_policy, active_overlay) = state
        .kernel_store
        .lock()
        .ok()
        .map(|s| {
            let pol = s
                .get_billing_policy()
                .unwrap_or_else(|_| "subscription_only".to_string());
            let ov = s
                .get_active_model_overlay_json()
                .ok()
                .flatten()
                .and_then(|raw| serde_json::from_str::<ModelOverlay>(&raw).ok());
            (pol, ov)
        })
        .unwrap_or_else(|| ("subscription_only".to_string(), None));
    Json(json!({
        "ok": true,
        "billing_policy": billing_policy,
        "active_overlay": active_overlay,
        "allowlisted_hosts": official_allowlisted_hosts()
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct GatewayPolicySetBody {
    #[serde(default)]
    billing_policy: Option<String>,
    #[serde(default)]
    overlay: Option<ModelOverlay>,
    #[serde(default)]
    clear_overlay: bool,
}

async fn api_gateway_policy_set(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<GatewayPolicySetBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let parsed_policy = match body.billing_policy.as_deref() {
        Some(raw) => match BillingPolicy::parse(raw) {
            Some(p) => Some(p),
            None => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"ok": false, "error": "invalid_billing_policy"})),
                )
                    .into_response();
            }
        },
        None => None,
    };
    if let Some(ref ov) = body.overlay {
        if let Err(err) = ov.validate() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": err})),
            )
                .into_response();
        }
    }
    let (billing_policy, active_overlay) = {
        let Ok(mut store) = state.kernel_store.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "kernel_store_lock_poisoned"})),
            )
                .into_response();
        };
        if let Some(p) = parsed_policy {
            if let Err(err) = store.set_billing_policy(p.as_str()) {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"ok": false, "error": err.to_string()})),
                )
                    .into_response();
            }
        }
        if body.clear_overlay {
            let _ = store.set_active_model_overlay_json(None);
        } else if let Some(ref ov) = body.overlay {
            if let Ok(raw) = serde_json::to_string(ov) {
                let _ = store.set_active_model_overlay_json(Some(&raw));
            }
        }
        let pol = store
            .get_billing_policy()
            .unwrap_or_else(|_| "subscription_only".to_string());
        let ov = store
            .get_active_model_overlay_json()
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<ModelOverlay>(&raw).ok());
        (pol, ov)
    };
    state.emit_push(
        "gateway_policy_updated",
        json!({"billing_policy": billing_policy, "active_overlay": active_overlay}),
    );
    Json(json!({
        "ok": true,
        "billing_policy": billing_policy,
        "active_overlay": active_overlay
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct GatewayVerifyReceiptBody {
    turn_id: String,
    selection: LockedModelSelection,
    #[serde(default)]
    overlay: Option<ModelOverlay>,
    target_host: String,
    #[serde(default)]
    supports_paid_api: bool,
    raw_output: RawAdapterTurnOutput,
}

async fn api_gateway_verify_receipt(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<GatewayVerifyReceiptBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    if let Some(ref ov) = body.overlay {
        if let Err(err) = ov.validate() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": err})),
            )
                .into_response();
        }
        if ov.model_version_pin != body.selection.model_id {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": "overlay_model_pin_mismatch"})),
            )
                .into_response();
        }
    }
    if let Err(GatewayError::BillingPolicyViolation) = enforce_billing_policy(
        body.selection.billing_policy,
        body.selection.provider,
        body.supports_paid_api,
    ) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"ok": false, "error": "billing_policy_violation"})),
        )
            .into_response();
    }
    let allowlist = official_allowlisted_hosts();
    if !allowlist.iter().any(|h| h == &body.target_host) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"ok": false, "error": "egress_host_not_allowlisted"})),
        )
            .into_response();
    }
    match verify_turn_receipt(&body.turn_id, &body.selection, &body.raw_output) {
        Ok(receipt) => Json(json!({"ok": true, "receipt": receipt})).into_response(),
        Err(GatewayError::EmptyReportedModel) => (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "error": "empty_reported_model"})),
        )
            .into_response(),
        Err(GatewayError::ConflictingFrameModels {
            init_model,
            answer_model,
        }) => (
            StatusCode::CONFLICT,
            Json(json!({
                "ok": false,
                "error": "conflicting_frame_models",
                "init_model": init_model,
                "answer_model": answer_model
            })),
        )
            .into_response(),
        Err(GatewayError::SilentDowngradeDetected { expected, actual }) => (
            StatusCode::CONFLICT,
            Json(json!({
                "ok": false,
                "error": "silent_downgrade_detected",
                "expected": expected,
                "actual": actual
            })),
        )
            .into_response(),
        Err(GatewayError::TerminalPollutionRejected {
            reason,
            known_usage,
        }) => (
            StatusCode::CONFLICT,
            Json(json!({
                "ok": false,
                "error": "terminal_pollution_rejected",
                "reason": reason,
                "known_usage": known_usage
            })),
        )
            .into_response(),
        Err(GatewayError::UsageConservationViolation {
            reason,
            known_usage,
        }) => (
            StatusCode::CONFLICT,
            Json(json!({
                "ok": false,
                "error": "usage_conservation_violation",
                "reason": reason,
                "known_usage": known_usage
            })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": format!("{err:?}")})),
        )
            .into_response(),
    }
}

fn custom_api_profile_dir(data_dir: &Path, slot_id: &str) -> PathBuf {
    let sanitized: String = slot_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    let safe_slot = if sanitized.is_empty() {
        "default".to_string()
    } else {
        sanitized
    };
    data_dir.join("profiles").join("custom_api").join(safe_slot)
}

#[derive(Deserialize)]
struct CustomApiSetBody {
    slot_id: String,
    dialect: String,
    endpoint_url: String,
    target_host: String,
    model_id: String,
    api_key: Option<String>,
}

async fn api_gateway_custom_api_get(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let stored = state
        .kernel_store
        .lock()
        .ok()
        .and_then(|s| s.get_custom_api_profile_json().ok().flatten())
        .and_then(|raw| serde_json::from_str::<CustomApiProfileConfig>(&raw).ok());
    let Some(profile) = stored else {
        return Json(json!({
            "configured": false,
            "has_key": false,
            "key_file_mode": Value::Null,
            "profile": Value::Null
        }))
        .into_response();
    };
    let profile_dir = custom_api_profile_dir(&state.data_dir, &profile.slot_id);
    let mode = api_key_file_mode(&profile_dir).map(|m| format!("{m:04o}"));
    let has_key = mode.is_some();
    Json(json!({
        "configured": true,
        "has_key": has_key,
        "key_file_mode": mode,
        "profile": {
            "slot_id": profile.slot_id,
            "dialect": profile.dialect.as_str(),
            "endpoint_url": profile.endpoint_url,
            "target_host": profile.target_host,
            "model_id": profile.model_id
        }
    }))
    .into_response()
}

async fn api_gateway_custom_api_set(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<CustomApiSetBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let Some(dialect) = CustomApiDialect::parse(&body.dialect) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "invalid_custom_api_dialect"})),
        )
            .into_response();
    };
    let slot_id = body.slot_id.trim();
    let endpoint_url = body.endpoint_url.trim();
    let target_host = body.target_host.trim();
    let model_id = body.model_id.trim();
    if slot_id.is_empty()
        || endpoint_url.is_empty()
        || target_host.is_empty()
        || model_id.is_empty()
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "missing_custom_api_field"})),
        )
            .into_response();
    }
    let validated_host = match validate_custom_api_host(target_host) {
        Ok(h) => h,
        Err(err) => {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({"ok": false, "error": err})),
            )
                .into_response();
        }
    };
    if let Err(err) = validate_endpoint_matches_host(endpoint_url, &validated_host) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"ok": false, "error": err})),
        )
            .into_response();
    }
    let profile = CustomApiProfileConfig {
        slot_id: slot_id.to_string(),
        dialect,
        endpoint_url: endpoint_url.to_string(),
        target_host: validated_host.clone(),
        model_id: model_id.to_string(),
    };
    let profile_dir = custom_api_profile_dir(&state.data_dir, &profile.slot_id);
    if let Some(ref raw_key) = body.api_key {
        if !raw_key.trim().is_empty() {
            if let Err(err) = write_isolated_api_key(&profile_dir, raw_key) {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"ok": false, "error": err})),
                )
                    .into_response();
            }
        }
    }
    let Ok(serialized) = serde_json::to_string(&profile) else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": "serialize_profile_failed"})),
        )
            .into_response();
    };
    if let Ok(mut store) = state.kernel_store.lock() {
        store.allow_host(validated_host);
        if let Err(err) = store.set_custom_api_profile_json(Some(&serialized)) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": format!("{err:?}")})),
            )
                .into_response();
        }
    } else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": "kernel_store_lock_poisoned"})),
        )
            .into_response();
    }
    let mode = api_key_file_mode(&profile_dir).map(|m| format!("{m:04o}"));
    let has_key = mode.is_some();
    Json(json!({
        "ok": true,
        "has_key": has_key,
        "key_file_mode": mode,
        "profile": {
            "slot_id": profile.slot_id,
            "dialect": profile.dialect.as_str(),
            "endpoint_url": profile.endpoint_url,
            "target_host": profile.target_host,
            "model_id": profile.model_id
        }
    }))
    .into_response()
}

pub(crate) fn account_vault_error_response(err: AccountVaultError) -> Response {
    let status = match err {
        AccountVaultError::SlotNotFound(_) => StatusCode::NOT_FOUND,
        AccountVaultError::DuplicateSlotId(_) | AccountVaultError::RefreshRunning(_) => {
            StatusCode::CONFLICT
        }
        AccountVaultError::EgressHostNotAllowlisted(_) | AccountVaultError::SymlinkForbidden(_) => {
            StatusCode::FORBIDDEN
        }
        AccountVaultError::OfficialCliMissing(_) => StatusCode::SERVICE_UNAVAILABLE,
        AccountVaultError::ModelDiscoveryUnsupported(_) => StatusCode::NOT_IMPLEMENTED,
        AccountVaultError::InvalidSlotId(_)
        | AccountVaultError::InvalidCustomApi(_)
        | AccountVaultError::LoginNotApplicable(_)
        | AccountVaultError::LoginNeedsTerminal(_)
        | AccountVaultError::QueryUnsupported(_) => StatusCode::BAD_REQUEST,
        AccountVaultError::Io(_)
        | AccountVaultError::Serialize(_)
        | AccountVaultError::ProbeFailed(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (
        status,
        Json(json!({
            "ok": false,
            "error": err.code(),
            "detail": err.message()
        })),
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
struct CreateAccountBody {
    slot_id: String,
    #[serde(default)]
    label: String,
    vendor: String,
    #[serde(default)]
    use_default_host_home: bool,
    #[serde(default)]
    dialect: Option<String>,
    #[serde(default)]
    endpoint_url: Option<String>,
    #[serde(default)]
    target_host: Option<String>,
    #[serde(default)]
    model_id: Option<String>,
    #[serde(default)]
    api_key: Option<String>,
}

async fn api_accounts_list(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (logins, login_checks) = state.logins.overview();
    let Ok(vault) = state.account_vault.lock() else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": "account_vault_lock_poisoned"})),
        )
            .into_response();
    };
    Json(json!({
        "ok": true,
        "accounts": vault.list_accounts(),
        "logins": logins,
        "login_checks": login_checks,
        "external_cli_invocations": vault.external_cli_invocations()
    }))
    .into_response()
}

async fn api_accounts_create(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<CreateAccountBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let Some(vendor) = AccountVendor::parse(&body.vendor) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "invalid_account_vendor"})),
        )
            .into_response();
    };
    let custom_api = if vendor == AccountVendor::CustomApi {
        let Some(d_raw) = body.dialect.as_deref() else {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": "missing_custom_api_dialect"})),
            )
                .into_response();
        };
        let Some(dialect) = CustomApiDialect::parse(d_raw) else {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": "invalid_custom_api_dialect"})),
            )
                .into_response();
        };
        let endpoint_url = body.endpoint_url.unwrap_or_default().trim().to_string();
        let target_host = body.target_host.unwrap_or_default().trim().to_string();
        let model_id = body.model_id.unwrap_or_default().trim().to_string();
        if endpoint_url.is_empty() || target_host.is_empty() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": "missing_custom_api_field"})),
            )
                .into_response();
        }
        Some(CustomApiProfileConfig {
            slot_id: body.slot_id.trim().to_string(),
            dialect,
            endpoint_url,
            target_host,
            model_id,
        })
    } else {
        None
    };
    let req = CreateAccountRequest {
        slot_id: body.slot_id.trim().to_string(),
        label: body.label,
        vendor,
        use_default_host_home: body.use_default_host_home,
        custom_api,
        api_key: body.api_key,
    };
    let created = {
        let Ok(mut vault) = state.account_vault.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "account_vault_lock_poisoned"})),
            )
                .into_response();
        };
        vault.create_account(req, now_epoch_ms())
    };
    match created {
        Ok(account) => {
            if let Some(ref custom) = account.custom_api {
                if let Ok(mut store) = state.kernel_store.lock() {
                    store.allow_host(custom.target_host.clone());
                }
            }
            if let Ok(mut quota) = state.quota_registry.lock() {
                let fp = compute_stable_identity_fingerprint(
                    account.vendor.as_str(),
                    &account.slot_id,
                    &account.profile_dir,
                );
                quota.bind_account_identity_with_vendor(
                    account.slot_id.clone(),
                    account.vendor.as_str(),
                    fp,
                );
            }
            state.emit_push(
                "accounts_updated",
                json!({"action": "created", "slot_id": account.slot_id}),
            );
            Json(json!({"ok": true, "account": account})).into_response()
        }
        Err(err) => account_vault_error_response(err),
    }
}

async fn api_accounts_delete(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(slot_id): AxumPath<String>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let state_bg = Arc::clone(&state);
    let slot_bg = slot_id.clone();
    let removed = tokio::task::spawn_blocking(move || {
        // CONCURRENCY: no sign-in runs or can start for this account until its directory is gone.
        let _closed = state_bg
            .logins
            .sessions
            .close_account(&slot_bg)
            .map_err(login_refusal_response)?;
        let removed = state_bg
            .account_vault
            .lock()
            .map_err(|_| AccountVaultError::Io("account_vault_lock_poisoned".to_string()))
            .and_then(|mut vault| vault.delete_account(&slot_bg))
            .map_err(account_vault_error_response)?;
        if removed {
            state_bg.logins.forget(&slot_bg);
            if let Ok(mut quota) = state_bg.quota_registry.lock() {
                quota.forget_account(&slot_bg);
            }
            let pool_key = format!("slot:{slot_bg}");
            let adapter = state_bg
                .live_adapters
                .lock()
                .ok()
                .and_then(|adapters| adapters.get(&pool_key).cloned());
            if let Some(adapter) = adapter {
                adapter.shutdown();
            }
            release_slot_adapter(&state_bg, &slot_bg);
        }
        Ok::<bool, Response>(removed)
    })
    .await;
    match removed {
        Ok(Ok(true)) => {}
        Ok(Ok(false)) => return refuse(StatusCode::NOT_FOUND, "account_slot_not_found"),
        Ok(Err(response)) => return response,
        Err(_) => {
            return refuse(
                StatusCode::INTERNAL_SERVER_ERROR,
                "account_delete_task_failed",
            )
        }
    }
    state.emit_push(
        "accounts_updated",
        json!({"action": "deleted", "slot_id": slot_id}),
    );
    Json(json!({"ok": true, "deleted": true, "slot_id": slot_id})).into_response()
}

async fn api_accounts_refresh_models(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(slot_id): AxumPath<String>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let inventory = OfficialCliInventory::discover();
    let state_bg = Arc::clone(&state);
    let slot_bg = slot_id.clone();
    let res = tokio::task::spawn_blocking(move || {
        let vault = || {
            let poisoned = || AccountVaultError::Io("account_vault_lock_poisoned".to_string());
            state_bg.account_vault.lock().map_err(|_| poisoned())
        };
        // CONCURRENCY: the vault is not held while the vendor program or remote API answers; accounts, quota and chat all need it.
        let (probe, custom_egress) = {
            let v = vault()?;
            let custom_egress = v.custom_api_models_egress_target(&slot_bg);
            let probe = v.prepare_model_refresh(&slot_bg, &inventory, None)?;
            (probe, custom_egress)
        };
        if let Some((target_host, models_url)) = custom_egress {
            let env_vars: BTreeMap<String, String> = std::env::vars().collect();
            let mut store = state_bg
                .kernel_store
                .lock()
                .map_err(|_| AccountVaultError::Io("kernel_store_lock_poisoned".to_string()))?;
            store
                .record_egress_before_send(
                    "custom_api_models",
                    &target_host,
                    &models_url,
                    &env_vars,
                    now_epoch_ms(),
                )
                .map_err(|e| AccountVaultError::EgressHostNotAllowlisted(format!("{e:?}")))?;
        }
        let models = probe.run_with_estop(MODEL_LIST_LIMIT, Some(Arc::clone(&state_bg.estop)))?;
        let mut vault = vault()?;
        vault.store_models(&probe, &models, now_epoch_ms())?;
        Ok::<_, AccountVaultError>((models, vault.external_cli_invocations()))
    })
    .await;
    match res {
        Ok(Ok((models, invocations))) => {
            state.emit_push(
                "accounts_updated",
                json!({"action": "models_refreshed", "slot_id": slot_id}),
            );
            Json(json!({
                "ok": true,
                "slot_id": slot_id,
                "models": models,
                "external_cli_invocations": invocations
            }))
            .into_response()
        }
        Ok(Err(err)) => account_vault_error_response(err),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": "refresh_task_join_failed", "detail": err.to_string()})),
        )
            .into_response(),
    }
}

async fn api_quota_get(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let accounts = state
        .account_vault
        .lock()
        .map(|v| v.list_accounts())
        .unwrap_or_default();
    let Ok(quota) = state.quota_registry.lock() else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": "quota_registry_lock_poisoned"})),
        )
            .into_response();
    };
    let snapshot = quota.build_hierarchy(&accounts, now_epoch_ms());
    Json(json!({
        "ok": true,
        "quota": snapshot
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct QuotaIngestBody {
    account_slot: String,
    vendor: String,
    pool_id: String,
    #[serde(default)]
    pool_label: String,
    source: String,
    before_identity_hash: String,
    after_identity_hash: String,
    #[serde(default)]
    remaining_percent: Option<u8>,
    #[serde(default)]
    reset_epoch_ms: Option<u64>,
    #[serde(default)]
    observed_at_ms: Option<u64>,
    #[serde(default)]
    estimated_tokens_used: u64,
}

async fn api_quota_ingest(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<QuotaIngestBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let Some(source) = QuotaSignalSource::parse(&body.source) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "invalid_quota_source"})),
        )
            .into_response();
    };
    let signal = QuotaPoolSignal {
        account_slot: body.account_slot.trim().to_string(),
        vendor: body.vendor.trim().to_ascii_lowercase(),
        pool_id: body.pool_id.trim().to_string(),
        pool_label: body.pool_label.trim().to_string(),
        source,
        before_identity_hash: body.before_identity_hash.trim().to_string(),
        after_identity_hash: body.after_identity_hash.trim().to_string(),
        remaining_percent: body.remaining_percent,
        reset_epoch_ms: body.reset_epoch_ms,
        observed_at_ms: body.observed_at_ms.unwrap_or_else(now_epoch_ms),
        estimated_tokens_used: body.estimated_tokens_used,
    };
    let res = {
        let Ok(mut quota) = state.quota_registry.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "quota_registry_lock_poisoned"})),
            )
                .into_response();
        };
        quota.ingest_pool_signal(signal.clone())
    };
    match res {
        Ok(()) => {
            state.emit_push(
                "quota_updated",
                json!({
                    "slot_id": signal.account_slot,
                    "pool_id": signal.pool_id,
                    "source": signal.source.as_str()
                }),
            );
            Json(json!({"ok": true, "slot_id": signal.account_slot, "pool_id": signal.pool_id}))
                .into_response()
        }
        Err(QuotaUpdateError::SandwichIdentityDrift {
            slot,
            before_hash,
            after_hash,
        }) => (
            StatusCode::CONFLICT,
            Json(json!({
                "ok": false,
                "error": "sandwich_identity_drift",
                "slot": slot,
                "before_hash": before_hash,
                "after_hash": after_hash
            })),
        )
            .into_response(),
        Err(QuotaUpdateError::CrossAccountIdentityMismatch {
            slot,
            expected_hash,
            got_hash,
        }) => (
            StatusCode::CONFLICT,
            Json(json!({
                "ok": false,
                "error": "cross_account_identity_mismatch",
                "slot": slot,
                "expected_hash": expected_hash,
                "got_hash": got_hash
            })),
        )
            .into_response(),
        Err(QuotaUpdateError::StaleTimestamp) => (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "error": "stale_quota_timestamp"})),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct QuotaRefreshBody {
    slot_id: String,
    #[serde(default)]
    force: bool,
}

async fn api_quota_refresh(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<QuotaRefreshBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let slot_id = body.slot_id.trim().to_string();
    let inventory = OfficialCliInventory::discover();
    let prepared = match state.account_vault.lock() {
        Ok(vault) => vault.prepare_quota_query(&slot_id, &inventory),
        Err(_) => {
            return refuse(
                StatusCode::INTERNAL_SERVER_ERROR,
                "account_vault_lock_poisoned",
            )
        }
    };
    let command = match prepared {
        Ok(command) => command,
        Err(err) => return account_vault_error_response(err),
    };
    let now = now_epoch_ms();
    let gate = {
        let Ok(mut quota) = state.quota_registry.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "quota_registry_lock_poisoned"})),
            )
                .into_response();
        };
        quota.try_begin_single_flight_refresh(&slot_id, now, body.force)
    };
    match gate {
        RefreshGateDecision::AcquireSingleFlight => {
            let state_bg = Arc::clone(&state);
            tokio::task::spawn_blocking(move || {
                let answer = query_official_quota(&command, &state_bg.estop);
                let outcome = answer.as_ref().map(|_| ()).map_err(|reason| *reason);
                {
                    // CONCURRENCY: the vault stays locked while the answer is stored, so an account deleted meanwhile does not come back.
                    let Ok(vault) = state_bg.account_vault.lock() else {
                        return;
                    };
                    if vault.get_record(&command.slot_id).is_none() {
                        return;
                    }
                    if let Ok(mut quota) = state_bg.quota_registry.lock() {
                        let now = now_epoch_ms();
                        quota.finish_single_flight_refresh(&command.slot_id, outcome, now);
                        if let Ok(readings) = answer {
                            quota.ingest_readings(
                                &command.slot_id,
                                command.vendor.as_str(),
                                QuotaSignalSource::OfficialCliRefresh,
                                readings,
                                now,
                            );
                        }
                    }
                }
                state_bg.emit_push(
                    "quota_updated",
                    json!({
                        "slot_id": command.slot_id,
                        "source": "official_cli_refresh",
                        "healthy": outcome.is_ok()
                    }),
                );
            });
            (
                StatusCode::ACCEPTED,
                Json(json!({
                    "ok": true,
                    "status": "scheduled",
                    "slot_id": slot_id,
                    "sync_chat_blocking_ms": 0
                })),
            )
                .into_response()
        }
        RefreshGateDecision::CoalescedInFlight => Json(json!({
            "ok": true,
            "status": "coalesced_in_flight",
            "slot_id": slot_id,
            "sync_chat_blocking_ms": 0
        }))
        .into_response(),
        RefreshGateDecision::WithinHealthyTtl { retry_after_ms } => Json(json!({
            "ok": true,
            "status": "within_healthy_ttl",
            "slot_id": slot_id,
            "retry_after_ms": retry_after_ms,
            "sync_chat_blocking_ms": 0
        }))
        .into_response(),
        RefreshGateDecision::InFailureBackoff { retry_after_ms } => Json(json!({
            "ok": true,
            "status": "in_failure_backoff",
            "slot_id": slot_id,
            "retry_after_ms": retry_after_ms,
            "sync_chat_blocking_ms": 0
        }))
        .into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct AttributeFailureBody {
    error_text: String,
    #[serde(default)]
    attribution: Option<FailureAttribution>,
    selection: LockedModelSelection,
    #[serde(default)]
    remaining_budget_units: u64,
    #[serde(default)]
    avoid_vendor_hard_filter: Option<String>,
    #[serde(default = "default_candidate_vendor")]
    candidate_vendor: String,
}

fn default_candidate_vendor() -> String {
    "openai".to_string()
}

async fn api_gateway_attribute_failure(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<AttributeFailureBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let attr = body
        .attribution
        .unwrap_or_else(|| classify_failure_error(&body.error_text));
    let decision = evaluate_failure_attribution(
        attr,
        &body.selection,
        body.remaining_budget_units,
        body.avoid_vendor_hard_filter.as_deref(),
        &body.candidate_vendor,
    );
    Json(json!({
        "ok": true,
        "decision": decision
    }))
    .into_response()
}

pub(crate) fn approval_ticket_to_stored(t: &ApprovalTicket) -> StoredApprovalTicket {
    StoredApprovalTicket {
        approval_id: t.approval_id.clone(),
        workspace_id: t.workspace_id.clone(),
        thread_id: t.thread_id.clone(),
        bot_id: t.bot_id.clone(),
        tool_name: t.tool_name.clone(),
        summary: t.summary.clone(),
        payload_json: t.payload_json.clone(),
        payload_sha256: t.payload_sha256.clone(),
        status: t.status.as_str().to_string(),
        created_at_ms: t.created_at_ms,
        expires_at_ms: t.expires_at_ms,
        decided_at_ms: t.decided_at_ms,
        decision_reason: t.decision_reason.clone(),
    }
}

pub(crate) fn stored_to_approval_ticket(s: StoredApprovalTicket, now_ms: u64) -> ApprovalTicket {
    let mut status = ApprovalTicketStatus::parse(&s.status);
    if status == ApprovalTicketStatus::Pending && now_ms >= s.expires_at_ms {
        status = ApprovalTicketStatus::Expired;
    }
    ApprovalTicket {
        approval_id: s.approval_id,
        workspace_id: s.workspace_id,
        thread_id: s.thread_id,
        bot_id: s.bot_id,
        tool_name: s.tool_name,
        summary: s.summary,
        payload_json: s.payload_json,
        payload_sha256: s.payload_sha256,
        status,
        created_at_ms: s.created_at_ms,
        expires_at_ms: s.expires_at_ms,
        decided_at_ms: s.decided_at_ms,
        decision_reason: s.decision_reason,
    }
}

fn governed_skill_to_stored(workspace_id: &str, sk: &GovernedSkill) -> StoredGovernedSkill {
    StoredGovernedSkill {
        workspace_id: workspace_id.to_string(),
        skill_id: sk.skill_id.clone(),
        title: sk.title.clone(),
        applies_to_json: serde_json::to_string(&sk.applies_to).unwrap_or_else(|_| "[]".to_string()),
        requires_tools_json: serde_json::to_string(&sk.requires_tools)
            .unwrap_or_else(|_| "[]".to_string()),
        body: sk.body.clone(),
        body_sha256: sk.body_sha256.clone(),
        referenced_in_index: sk.referenced_in_index,
        status: sk.status.as_str().to_string(),
        source_path: sk.source_path.clone(),
        approved_body_sha256: sk.approved_body_sha256.clone(),
        created_at_ms: sk.created_at_ms,
        updated_at_ms: sk.updated_at_ms,
    }
}

fn available_governed_skill(s: StoredGovernedSkill) -> Option<GovernedSkill> {
    (!skill_is_retired(&s.skill_id)).then(|| stored_to_governed_skill(s))
}

fn stored_to_governed_skill(s: StoredGovernedSkill) -> GovernedSkill {
    let applies_to: Vec<String> = serde_json::from_str(&s.applies_to_json).unwrap_or_default();
    let requires_tools: Vec<String> =
        serde_json::from_str(&s.requires_tools_json).unwrap_or_default();
    GovernedSkill {
        skill_id: s.skill_id,
        title: s.title,
        applies_to,
        requires_tools,
        body: s.body,
        body_sha256: s.body_sha256,
        referenced_in_index: s.referenced_in_index,
        status: SkillGovernanceState::parse(&s.status),
        source_path: s.source_path,
        approved_body_sha256: s.approved_body_sha256,
        created_at_ms: s.created_at_ms,
        updated_at_ms: s.updated_at_ms,
    }
}

pub(crate) fn governed_method_pack_to_stored(
    workspace_id: &str,
    mp: &GovernedMethodPack,
) -> StoredGovernedMethodPack {
    StoredGovernedMethodPack {
        workspace_id: workspace_id.to_string(),
        pack_id: mp.pack.id.clone(),
        pack_json: serde_json::to_string(&mp.pack).unwrap_or_else(|_| "{}".to_string()),
        body_sha256: mp.body_sha256.clone(),
        is_builtin: mp.is_builtin,
        status: mp.status.as_str().to_string(),
        approved_body_sha256: mp.approved_body_sha256.clone(),
        created_at_ms: mp.created_at_ms,
        updated_at_ms: mp.updated_at_ms,
    }
}

fn stored_to_governed_method_pack(s: StoredGovernedMethodPack) -> Option<GovernedMethodPack> {
    let pack: MethodPackV1 = serde_json::from_str(&s.pack_json).ok()?;
    Some(GovernedMethodPack {
        pack,
        body_sha256: s.body_sha256,
        is_builtin: s.is_builtin,
        status: SkillGovernanceState::parse(&s.status),
        approved_body_sha256: s.approved_body_sha256,
        created_at_ms: s.created_at_ms,
        updated_at_ms: s.updated_at_ms,
    })
}

pub(crate) fn active_thread_permission_and_bot(
    state: &Arc<StudioAppState>,
) -> (String, String, PermissionMode, String) {
    let (ws_id, thr_id) = state.active_scope();
    let (mode, bot) = state
        .kernel_store
        .lock()
        .ok()
        .and_then(|s| s.get_thread(&ws_id, &thr_id).ok().flatten())
        .map(|t| {
            (
                PermissionMode::parse(&t.permission_mode).unwrap_or_default(),
                t.active_bot_id,
            )
        })
        .unwrap_or((PermissionMode::Auto, "partner".to_string()));
    (ws_id, thr_id, mode, bot)
}

pub(crate) fn consume_approval_ticket(
    state: &StudioAppState,
    (ws_id, thr_id): (&str, &str),
    tool_name: &str,
    payload_json: &str,
    approval_id: &str,
) -> Result<(), (StatusCode, String)> {
    let internal = |e: String| (StatusCode::INTERNAL_SERVER_ERROR, e);
    let now = now_epoch_ms();
    let mut store = state
        .kernel_store
        .lock()
        .map_err(|_| internal("kernel_store_lock_poisoned".to_string()))?;
    let raw = store
        .get_approval_ticket(approval_id)
        .map_err(|e| internal(e.to_string()))?
        .ok_or_else(|| (StatusCode::NOT_FOUND, "approval_not_found".to_string()))?;
    let consumed = StudioApprovalBroker::verify_consume_for_execution(
        &stored_to_approval_ticket(raw, now),
        ws_id,
        thr_id,
        tool_name,
        &sha256_hex(payload_json.as_bytes()),
        now,
    )
    .map_err(|e| (StatusCode::CONFLICT, e.to_string()))?;
    let won = store
        .update_approval_ticket_status(
            approval_id,
            "approved_once",
            "consumed",
            now,
            Some("consumed_by_execution"),
        )
        .map_err(|e| internal(e.to_string()))?;
    if !won {
        return Err((
            StatusCode::CONFLICT,
            "approval_already_consumed".to_string(),
        ));
    }
    drop(store);
    state.emit_push_in_lane(
        OutboxLane::Control,
        "approval_updated",
        json!({"approval": consumed}),
    );
    Ok(())
}

pub(crate) fn enforce_thread_permission_gate(
    state: &Arc<StudioAppState>,
    tool_name: &str,
    summary: &str,
    payload_json: &str,
    approval_id: Option<&str>,
) -> Result<(), Response> {
    let (ws_id, thr_id, mode, bot_id) = active_thread_permission_and_bot(state);
    match mode {
        PermissionMode::Plan => Err((
            StatusCode::FORBIDDEN,
            Json(json!({
                "ok": false,
                "written": false,
                "error": "permission_mode_plan_readonly",
                "permission_mode": "plan",
                "tool_name": tool_name
            })),
        )
            .into_response()),
        PermissionMode::Auto => Ok(()),
        PermissionMode::Ask => {
            let now = now_epoch_ms();
            let Some(aid) = approval_id.map(str::trim).filter(|s| !s.is_empty()) else {
                let seq = state.seq_counter.fetch_add(1, Ordering::SeqCst);
                let ticket = StudioApprovalBroker::create_ticket(
                    format!("apr-{seq}-{now}"),
                    ws_id.clone(),
                    thr_id.clone(),
                    bot_id,
                    tool_name,
                    summary,
                    payload_json,
                    None,
                    now,
                );
                if let Ok(mut store) = state.kernel_store.lock() {
                    if let Err(err) =
                        store.insert_approval_ticket(&approval_ticket_to_stored(&ticket))
                    {
                        return Err((
                            StatusCode::INTERNAL_SERVER_ERROR,
                            Json(json!({"ok": false, "written": false, "error": err.to_string()})),
                        )
                            .into_response());
                    }
                }
                state.emit_push_in_lane(
                    OutboxLane::Control,
                    "approval_requested",
                    json!({"approval": ticket}),
                );
                return Err((
                    StatusCode::ACCEPTED,
                    Json(json!({
                        "ok": false,
                        "written": false,
                        "status": "approval_required",
                        "approval": ticket
                    })),
                )
                    .into_response());
            };
            consume_approval_ticket(state, (&ws_id, &thr_id), tool_name, payload_json, aid).map_err(
                |(status, error)| {
                    (
                        status,
                        Json(json!({"ok": false, "written": false, "error": error})),
                    )
                        .into_response()
                },
            )
        }
    }
}

#[derive(Debug, Deserialize)]
struct PermissionModeBody {
    permission_mode: String,
}

async fn api_thread_permission_mode_set(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(thread_id): AxumPath<String>,
    Json(body): Json<PermissionModeBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let Some(mode) = PermissionMode::parse(&body.permission_mode) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "invalid_permission_mode"})),
        )
            .into_response();
    };
    let (ws_id, _) = state.active_scope();
    let updated = state.kernel_store.lock().ok().and_then(|mut s| {
        s.update_thread_permission_mode(&ws_id, &thread_id, mode.as_str(), now_epoch_ms())
            .ok()
            .flatten()
    });
    let Some(thr) = updated else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"ok": false, "error": "thread_not_found"})),
        )
            .into_response();
    };
    state.emit_push(
        "thread_updated",
        json!({
            "workspace_id": ws_id,
            "thread_id": thread_id,
            "permission_mode": thr.permission_mode
        }),
    );
    Json(json!({"ok": true, "thread": thr})).into_response()
}

#[derive(Debug, Deserialize)]
struct BotUpsertBody {
    id: String,
    display_name: String,
    #[serde(default)]
    avatar: Option<String>,
    #[serde(default)]
    can_delegate: bool,
    #[serde(default)]
    can_self_approve: bool,
    #[serde(default)]
    can_override_verifier: bool,
    #[serde(default)]
    appearance: Option<BotAppearance3D>,
    #[serde(default)]
    system_instructions: String,
    #[serde(default)]
    bound_provider: Option<String>,
    #[serde(default)]
    bound_account_slot: Option<String>,
    #[serde(default)]
    bound_model_id: Option<String>,
    #[serde(default)]
    bound_effort: Option<String>,
    #[serde(default)]
    allowed_tools: Vec<String>,
    #[serde(default)]
    writes_files: bool,
}

fn bot_body_to_profile(body: BotUpsertBody, is_builtin: bool) -> Result<BotProfile, String> {
    let role_id = RoleId::try_new(body.id.trim()).map_err(|e| e.to_string())?;
    Ok(BotProfile {
        id: role_id,
        display_name: body.display_name,
        avatar: body.avatar,
        is_builtin,
        can_delegate: body.can_delegate,
        can_self_approve: body.can_self_approve,
        can_override_verifier: body.can_override_verifier,
        assist_defaults: None,
        appearance: body.appearance,
        system_instructions: body.system_instructions,
        bound_provider: body.bound_provider.filter(|s| !s.trim().is_empty()),
        bound_account_slot: body.bound_account_slot.filter(|s| !s.trim().is_empty()),
        bound_model_id: body.bound_model_id.filter(|s| !s.trim().is_empty()),
        bound_effort: body.bound_effort.filter(|s| !s.trim().is_empty()),
        allowed_tools: body.allowed_tools,
        writes_files: body.writes_files,
    })
}

fn map_bot_crud_err(err: BotCrudError) -> Response {
    let status = match err {
        BotCrudError::PrivilegeEscalationForbidden | BotCrudError::BuiltinDeleteForbidden(_) => {
            StatusCode::FORBIDDEN
        }
        BotCrudError::BotAlreadyExists(_) => StatusCode::CONFLICT,
        BotCrudError::BotNotFound(_) => StatusCode::NOT_FOUND,
        _ => StatusCode::BAD_REQUEST,
    };
    (status, Json(json!({"ok": false, "error": err.to_string()}))).into_response()
}

async fn api_bots_list(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let roster = state
        .orchestrator
        .lock()
        .map(|o| o.roster().to_vec())
        .unwrap_or_default();
    Json(json!({
        "ok": true,
        "bots": roster,
        "known_tools": KNOWN_TOOL_IDS
    }))
    .into_response()
}

async fn api_bots_create(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<BotUpsertBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let profile = match bot_body_to_profile(body, false) {
        Ok(p) => p,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": err})),
            )
                .into_response();
        }
    };
    let (ws_id, _) = state.active_scope();
    let (created, roster) = {
        let Ok(mut orch) = state.orchestrator.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "orchestrator_lock_poisoned"})),
            )
                .into_response();
        };
        match orch.create_custom_bot(profile) {
            Ok(b) => (b, orch.roster().to_vec()),
            Err(err) => return map_bot_crud_err(err),
        }
    };
    if let Err(err) = state.persist_partner_for_workspace(&ws_id) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": err})),
        )
            .into_response();
    }
    state.emit_push(
        "bots_updated",
        json!({"workspace_id": ws_id, "bots": roster}),
    );
    (
        StatusCode::CREATED,
        Json(json!({"ok": true, "bot": created, "bots": roster})),
    )
        .into_response()
}

async fn api_bots_update(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(bot_id): AxumPath<String>,
    Json(mut body): Json<BotUpsertBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    body.id = bot_id;
    let profile = match bot_body_to_profile(body, false) {
        Ok(p) => p,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": err})),
            )
                .into_response();
        }
    };
    let (ws_id, _) = state.active_scope();
    let (updated, roster) = {
        let Ok(mut orch) = state.orchestrator.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "orchestrator_lock_poisoned"})),
            )
                .into_response();
        };
        match orch.update_bot(profile) {
            Ok(b) => (b, orch.roster().to_vec()),
            Err(err) => return map_bot_crud_err(err),
        }
    };
    if let Err(err) = state.persist_partner_for_workspace(&ws_id) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": err})),
        )
            .into_response();
    }
    state.emit_push(
        "bots_updated",
        json!({"workspace_id": ws_id, "bots": roster}),
    );
    Json(json!({"ok": true, "bot": updated, "bots": roster})).into_response()
}

async fn api_bots_delete(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(bot_id): AxumPath<String>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (ws_id, _) = state.active_scope();
    let (deleted, roster) = {
        let Ok(mut orch) = state.orchestrator.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "orchestrator_lock_poisoned"})),
            )
                .into_response();
        };
        match orch.delete_custom_bot(&bot_id) {
            Ok(b) => (b, orch.roster().to_vec()),
            Err(err) => return map_bot_crud_err(err),
        }
    };
    if let Err(err) = state.persist_partner_for_workspace(&ws_id) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": err})),
        )
            .into_response();
    }
    state.emit_push(
        "bots_updated",
        json!({"workspace_id": ws_id, "bots": roster}),
    );
    Json(json!({"ok": true, "deleted": deleted, "bots": roster})).into_response()
}

async fn api_approvals_list(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (ws_id, thr_id) = state.active_scope();
    let now = now_epoch_ms();
    let approvals: Vec<ApprovalTicket> = state
        .kernel_store
        .lock()
        .map(|s| s.list_approval_tickets(&ws_id, &thr_id).unwrap_or_default())
        .unwrap_or_default()
        .into_iter()
        .map(|t| stored_to_approval_ticket(t, now))
        .collect();
    Json(json!({"ok": true, "workspace_id": ws_id, "thread_id": thr_id, "approvals": approvals}))
        .into_response()
}

#[derive(Debug, Deserialize)]
struct ApprovalRequestBody {
    tool_name: String,
    summary: String,
    #[serde(default)]
    payload_json: String,
    #[serde(default)]
    bot_id: Option<String>,
    #[serde(default)]
    ttl_ms: Option<u64>,
}

async fn api_approvals_request(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<ApprovalRequestBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (ws_id, thr_id, _, active_bot) = active_thread_permission_and_bot(&state);
    let now = now_epoch_ms();
    let seq = state.seq_counter.fetch_add(1, Ordering::SeqCst);
    let payload = if body.payload_json.is_empty() {
        "{}".to_string()
    } else {
        body.payload_json
    };
    let ticket = StudioApprovalBroker::create_ticket(
        format!("apr-{seq}-{now}"),
        ws_id,
        thr_id,
        body.bot_id.unwrap_or(active_bot),
        body.tool_name,
        body.summary,
        payload,
        body.ttl_ms,
        now,
    );
    if let Ok(mut store) = state.kernel_store.lock() {
        if let Err(err) = store.insert_approval_ticket(&approval_ticket_to_stored(&ticket)) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": err.to_string()})),
            )
                .into_response();
        }
    }
    state.emit_push_in_lane(
        OutboxLane::Control,
        "approval_requested",
        json!({"approval": ticket}),
    );
    (
        StatusCode::CREATED,
        Json(json!({"ok": true, "approval": ticket})),
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
struct ApprovalDecisionBody {
    #[serde(default = "default_human_actor")]
    actor_role: String,
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    thread_id: Option<String>,
    #[serde(default)]
    allow_always: bool,
    #[serde(default)]
    reason: String,
}

fn map_approval_err(err: ApprovalBrokerError) -> Response {
    let status = match err {
        ApprovalBrokerError::NotFound(_) => StatusCode::NOT_FOUND,
        ApprovalBrokerError::AllowAlwaysForbidden | ApprovalBrokerError::SelfApproveForbidden => {
            StatusCode::FORBIDDEN
        }
        _ => StatusCode::CONFLICT,
    };
    (
        status,
        Json(json!({"ok": false, "written": false, "error": err.to_string()})),
    )
        .into_response()
}

async fn api_approvals_allow_once(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(approval_id): AxumPath<String>,
    Json(body): Json<ApprovalDecisionBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (active_ws, active_thr) = state.active_scope();
    let now = now_epoch_ms();
    let updated = {
        let Ok(mut store) = state.kernel_store.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "kernel_store_lock_poisoned"})),
            )
                .into_response();
        };
        let raw = match store.get_approval_ticket(&approval_id) {
            Ok(Some(t)) => t,
            Ok(None) => return map_approval_err(ApprovalBrokerError::NotFound(approval_id)),
            Err(e) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"ok": false, "error": e.to_string()})),
                )
                    .into_response();
            }
        };
        let ticket = stored_to_approval_ticket(raw, now);
        let decided = match StudioApprovalBroker::decide_allow_once(
            &ticket,
            body.actor_role.trim(),
            &active_ws,
            &active_thr,
            body.workspace_id.as_deref(),
            body.thread_id.as_deref(),
            body.allow_always,
            state.estop.is_engaged(),
            now,
        ) {
            Ok(t) => t,
            Err(err) => {
                if err == ApprovalBrokerError::Expired {
                    let _ = store.update_approval_ticket_status(
                        &approval_id,
                        "pending",
                        "expired",
                        now,
                        Some("ttl_expired"),
                    );
                }
                return map_approval_err(err);
            }
        };
        let cas_ok = store
            .update_approval_ticket_status(
                &approval_id,
                "pending",
                "approved_once",
                now,
                decided.decision_reason.as_deref(),
            )
            .unwrap_or(false);
        if !cas_ok {
            return map_approval_err(ApprovalBrokerError::AlreadyDecided("changed".to_string()));
        }
        decided
    };
    state.emit_push_in_lane(
        OutboxLane::Control,
        "approval_updated",
        json!({"approval": updated}),
    );
    Json(json!({"ok": true, "approval": updated})).into_response()
}

async fn api_approvals_allow_always_forbidden(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(_approval_id): AxumPath<String>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    map_approval_err(ApprovalBrokerError::AllowAlwaysForbidden)
}

async fn api_approvals_reject(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(approval_id): AxumPath<String>,
    Json(body): Json<ApprovalDecisionBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (active_ws, active_thr) = state.active_scope();
    let now = now_epoch_ms();
    let updated = {
        let Ok(mut store) = state.kernel_store.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "kernel_store_lock_poisoned"})),
            )
                .into_response();
        };
        let raw = match store.get_approval_ticket(&approval_id) {
            Ok(Some(t)) => t,
            Ok(None) => return map_approval_err(ApprovalBrokerError::NotFound(approval_id)),
            Err(e) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"ok": false, "error": e.to_string()})),
                )
                    .into_response();
            }
        };
        let ticket = stored_to_approval_ticket(raw, now);
        let decided = match StudioApprovalBroker::decide_reject(
            &ticket,
            &active_ws,
            &active_thr,
            body.workspace_id.as_deref(),
            body.thread_id.as_deref(),
            &body.reason,
            now,
        ) {
            Ok(t) => t,
            Err(err) => return map_approval_err(err),
        };
        let cas_ok = store
            .update_approval_ticket_status(
                &approval_id,
                "pending",
                "rejected",
                now,
                decided.decision_reason.as_deref(),
            )
            .unwrap_or(false);
        if !cas_ok {
            return map_approval_err(ApprovalBrokerError::AlreadyDecided("changed".to_string()));
        }
        decided
    };
    state.emit_push_in_lane(
        OutboxLane::Control,
        "approval_updated",
        json!({"approval": updated, "written": false}),
    );
    Json(json!({"ok": true, "written": false, "approval": updated})).into_response()
}

fn build_workspace_context_bill(
    state: &Arc<StudioAppState>,
    workspace_id: &str,
    skills: &[GovernedSkill],
) -> ContextBillReport {
    let (valid_roles, valid_tools) = state.valid_roles_and_tools();
    let always_on = state.always_on_policy_text(workspace_id);
    let assembled_skills = skills
        .iter()
        .filter(|s| s.status == SkillGovernanceState::Enabled)
        .map(|s| s.body.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    let assembled = if assembled_skills.is_empty() {
        always_on.clone()
    } else {
        format!("{always_on}\n\n{assembled_skills}")
    };
    evaluate_context_bill(&always_on, skills, &valid_roles, &valid_tools, &assembled)
}

async fn api_skills_list(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (ws_id, _) = state.active_scope();
    state.sync_workspace_governance(&ws_id);
    let skills: Vec<GovernedSkill> = state
        .kernel_store
        .lock()
        .map(|s| s.list_governed_skills(&ws_id).unwrap_or_default())
        .unwrap_or_default()
        .into_iter()
        .filter_map(available_governed_skill)
        .collect();
    let context_bill = build_workspace_context_bill(&state, &ws_id, &skills);
    Json(json!({
        "ok": true,
        "workspace_id": ws_id,
        "skills": skills,
        "context_bill": context_bill
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct StageSkillBody {
    skill_id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    applies_to: Vec<String>,
    #[serde(default)]
    requires_tools: Vec<String>,
    body: String,
    #[serde(default = "default_true")]
    referenced_in_index: bool,
}

fn default_true() -> bool {
    true
}

async fn api_skills_stage(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(body): Json<StageSkillBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    if skill_is_retired(&body.skill_id) {
        return (
            StatusCode::GONE,
            Json(json!({"ok": false, "error": "skill_retired"})),
        )
            .into_response();
    }
    if body.skill_id.trim().is_empty() || body.body.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "empty_skill_fields"})),
        )
            .into_response();
    }
    let (ws_id, _) = state.active_scope();
    let now = now_epoch_ms();
    let trimmed_body = body.body.trim().to_string();
    let skill = GovernedSkill {
        skill_id: body.skill_id.trim().to_string(),
        title: if body.title.trim().is_empty() {
            body.skill_id.trim().to_string()
        } else {
            body.title.trim().to_string()
        },
        applies_to: body.applies_to,
        requires_tools: body.requires_tools,
        body_sha256: sha256_hex(trimmed_body.as_bytes()),
        body: trimmed_body,
        referenced_in_index: body.referenced_in_index,
        status: SkillGovernanceState::Staged,
        source_path: None,
        approved_body_sha256: None,
        created_at_ms: now,
        updated_at_ms: now,
    };
    if let Ok(mut store) = state.kernel_store.lock() {
        if let Err(err) = store.upsert_governed_skill(&governed_skill_to_stored(&ws_id, &skill)) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": err.to_string()})),
            )
                .into_response();
        }
    }
    let all_skills: Vec<GovernedSkill> = state
        .kernel_store
        .lock()
        .map(|s| s.list_governed_skills(&ws_id).unwrap_or_default())
        .unwrap_or_default()
        .into_iter()
        .filter_map(available_governed_skill)
        .collect();
    let (valid_roles, valid_tools) = state.valid_roles_and_tools();
    let always_on = state.always_on_policy_text(&ws_id);
    let bill_report = evaluate_context_bill(
        &always_on,
        std::slice::from_ref(&skill),
        &valid_roles,
        &valid_tools,
        &format!("{always_on}\n\n{}", skill.body),
    );
    state.emit_push(
        "skills_updated",
        json!({"workspace_id": ws_id, "skills": all_skills}),
    );
    (
        StatusCode::CREATED,
        Json(json!({"ok": true, "skill": skill, "bill_report": bill_report})),
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
struct ApproveBody {
    #[serde(default = "default_human_actor")]
    actor_role: String,
    confirmed_body_sha256: String,
}

async fn api_skills_approve(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(skill_id): AxumPath<String>,
    Json(body): Json<ApproveBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (ws_id, _) = state.active_scope();
    let all_skills: Vec<GovernedSkill> = state
        .kernel_store
        .lock()
        .map(|s| s.list_governed_skills(&ws_id).unwrap_or_default())
        .unwrap_or_default()
        .into_iter()
        .filter_map(available_governed_skill)
        .collect();
    let Some(target) = all_skills.iter().find(|s| s.skill_id == skill_id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"ok": false, "error": "skill_not_found"})),
        )
            .into_response();
    };
    let others_enabled: Vec<GovernedSkill> = all_skills
        .iter()
        .filter(|s| s.status == SkillGovernanceState::Enabled && s.skill_id != skill_id)
        .cloned()
        .collect();
    let (valid_roles, valid_tools) = state.valid_roles_and_tools();
    let always_on = state.always_on_policy_text(&ws_id);
    let (approved, bill_report) = match approve_governed_skill(
        target,
        body.actor_role.trim(),
        body.confirmed_body_sha256.trim(),
        &valid_roles,
        &valid_tools,
        &always_on,
        &others_enabled,
        now_epoch_ms(),
    ) {
        Ok(res) => res,
        Err(GovernanceError::SelfApproveForbidden) => {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({"ok": false, "error": "bot_self_approve_forbidden"})),
            )
                .into_response();
        }
        Err(GovernanceError::FullBodyReviewRequired) => {
            return (
                StatusCode::CONFLICT,
                Json(json!({"ok": false, "error": "full_body_sha256_mismatch"})),
            )
                .into_response();
        }
        Err(GovernanceError::ContextBillViolation(violations)) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "ok": false,
                    "error": "context_bill_violation",
                    "violations": violations
                })),
            )
                .into_response();
        }
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": err.to_string()})),
            )
                .into_response();
        }
    };
    if let Ok(mut store) = state.kernel_store.lock() {
        let _ = store.upsert_governed_skill(&governed_skill_to_stored(&ws_id, &approved));
    }
    let refreshed: Vec<GovernedSkill> = state
        .kernel_store
        .lock()
        .map(|s| s.list_governed_skills(&ws_id).unwrap_or_default())
        .unwrap_or_default()
        .into_iter()
        .filter_map(available_governed_skill)
        .collect();
    state.emit_push(
        "skills_updated",
        json!({"workspace_id": ws_id, "skills": refreshed}),
    );
    Json(json!({
        "ok": true,
        "skill": approved,
        "skills": refreshed,
        "context_bill": bill_report
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
struct DisableBody {
    #[serde(default)]
    rejected: bool,
}

async fn api_skills_disable(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(skill_id): AxumPath<String>,
    Json(body): Json<DisableBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (ws_id, _) = state.active_scope();
    let updated = {
        let Ok(mut store) = state.kernel_store.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "kernel_store_lock_poisoned"})),
            )
                .into_response();
        };
        let Some(raw) = store.get_governed_skill(&ws_id, &skill_id).ok().flatten() else {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({"ok": false, "error": "skill_not_found"})),
            )
                .into_response();
        };
        let mut sk = stored_to_governed_skill(raw);
        sk.status = if body.rejected {
            SkillGovernanceState::Rejected
        } else {
            SkillGovernanceState::Disabled
        };
        sk.approved_body_sha256 = None;
        sk.updated_at_ms = now_epoch_ms();
        let _ = store.upsert_governed_skill(&governed_skill_to_stored(&ws_id, &sk));
        sk
    };
    let refreshed: Vec<GovernedSkill> = state
        .kernel_store
        .lock()
        .map(|s| s.list_governed_skills(&ws_id).unwrap_or_default())
        .unwrap_or_default()
        .into_iter()
        .filter_map(available_governed_skill)
        .collect();
    state.emit_push(
        "skills_updated",
        json!({"workspace_id": ws_id, "skills": refreshed}),
    );
    Json(json!({"ok": true, "skill": updated, "skills": refreshed})).into_response()
}

#[derive(Debug, Deserialize)]
struct ContextBillQuery {
    token: Option<String>,
    role_id: Option<String>,
}

async fn api_skills_context_bill(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<ContextBillQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (ws_id, _) = state.active_scope();
    let role_id = q.role_id.unwrap_or_else(|| "partner".to_string());
    let skills: Vec<GovernedSkill> = state
        .kernel_store
        .lock()
        .map(|s| s.list_governed_skills(&ws_id).unwrap_or_default())
        .unwrap_or_default()
        .into_iter()
        .filter_map(available_governed_skill)
        .collect();
    let (valid_roles, valid_tools) = state.valid_roles_and_tools();
    let always_on = state.always_on_policy_text(&ws_id);
    let (fenced_preview, report) =
        build_fenced_skill_context(&role_id, &skills, &always_on, &valid_roles, &valid_tools);
    Json(json!({
        "ok": true,
        "role_id": role_id,
        "context_bill": report,
        "fenced_preview": fenced_preview
    }))
    .into_response()
}

async fn api_method_packs_governed(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (ws_id, _) = state.active_scope();
    let packs: Vec<GovernedMethodPack> = state
        .kernel_store
        .lock()
        .map(|s| s.list_governed_method_packs(&ws_id).unwrap_or_default())
        .unwrap_or_default()
        .into_iter()
        .filter_map(stored_to_governed_method_pack)
        .collect();
    Json(json!({"ok": true, "workspace_id": ws_id, "method_packs": packs})).into_response()
}

async fn api_method_packs_stage(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    Json(pack): Json<MethodPackV1>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (ws_id, _) = state.active_scope();
    let staged = match stage_method_pack(pack, now_epoch_ms()) {
        Ok(s) => s,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": err.to_string()})),
            )
                .into_response();
        }
    };
    if let Ok(mut store) = state.kernel_store.lock() {
        let _ = store.upsert_governed_method_pack(&governed_method_pack_to_stored(&ws_id, &staged));
    }
    let all: Vec<GovernedMethodPack> = state
        .kernel_store
        .lock()
        .map(|s| s.list_governed_method_packs(&ws_id).unwrap_or_default())
        .unwrap_or_default()
        .into_iter()
        .filter_map(stored_to_governed_method_pack)
        .collect();
    state.emit_push(
        "method_packs_updated",
        json!({"workspace_id": ws_id, "method_packs": all}),
    );
    (
        StatusCode::CREATED,
        Json(json!({"ok": true, "method_pack": staged, "method_packs": all})),
    )
        .into_response()
}

async fn api_method_packs_approve(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(pack_id): AxumPath<String>,
    Json(body): Json<ApproveBody>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (ws_id, _) = state.active_scope();
    let existing = state
        .kernel_store
        .lock()
        .ok()
        .and_then(|s| s.get_governed_method_pack(&ws_id, &pack_id).ok().flatten())
        .and_then(stored_to_governed_method_pack);
    let Some(rec) = existing else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"ok": false, "error": "method_pack_not_found"})),
        )
            .into_response();
    };
    let approved = match approve_method_pack(
        &rec,
        body.actor_role.trim(),
        body.confirmed_body_sha256.trim(),
        now_epoch_ms(),
    ) {
        Ok(a) => a,
        Err(GovernanceError::SelfApproveForbidden) => {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({"ok": false, "error": "bot_self_approve_forbidden"})),
            )
                .into_response();
        }
        Err(GovernanceError::FullBodyReviewRequired) => {
            return (
                StatusCode::CONFLICT,
                Json(json!({"ok": false, "error": "full_body_sha256_mismatch"})),
            )
                .into_response();
        }
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": err.to_string()})),
            )
                .into_response();
        }
    };
    if let Ok(mut store) = state.kernel_store.lock() {
        let _ =
            store.upsert_governed_method_pack(&governed_method_pack_to_stored(&ws_id, &approved));
    }
    if let Ok(mut orch) = state.orchestrator.lock() {
        let _ = orch.register_method_pack(approved.pack.clone());
    }
    let all: Vec<GovernedMethodPack> = state
        .kernel_store
        .lock()
        .map(|s| s.list_governed_method_packs(&ws_id).unwrap_or_default())
        .unwrap_or_default()
        .into_iter()
        .filter_map(stored_to_governed_method_pack)
        .collect();
    state.emit_push(
        "method_packs_updated",
        json!({"workspace_id": ws_id, "method_packs": all}),
    );
    Json(json!({"ok": true, "method_pack": approved, "method_packs": all})).into_response()
}

async fn api_method_packs_disable(
    State(state): State<Arc<StudioAppState>>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
    AxumPath(pack_id): AxumPath<String>,
) -> Response {
    if !state.verify_token(&headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
    }
    let (ws_id, _) = state.active_scope();
    let updated = {
        let Ok(mut store) = state.kernel_store.lock() else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"ok": false, "error": "kernel_store_lock_poisoned"})),
            )
                .into_response();
        };
        let Some(rec) = store
            .get_governed_method_pack(&ws_id, &pack_id)
            .ok()
            .flatten()
            .and_then(stored_to_governed_method_pack)
        else {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({"ok": false, "error": "method_pack_not_found"})),
            )
                .into_response();
        };
        let mut next = rec;
        next.status = SkillGovernanceState::Disabled;
        next.approved_body_sha256 = None;
        next.updated_at_ms = now_epoch_ms();
        let _ = store.upsert_governed_method_pack(&governed_method_pack_to_stored(&ws_id, &next));
        next
    };
    if let Ok(mut orch) = state.orchestrator.lock() {
        orch.remove_method_pack(&pack_id);
    }
    let all: Vec<GovernedMethodPack> = state
        .kernel_store
        .lock()
        .map(|s| s.list_governed_method_packs(&ws_id).unwrap_or_default())
        .unwrap_or_default()
        .into_iter()
        .filter_map(stored_to_governed_method_pack)
        .collect();
    state.emit_push(
        "method_packs_updated",
        json!({"workspace_id": ws_id, "method_packs": all}),
    );
    Json(json!({"ok": true, "method_pack": updated, "method_packs": all})).into_response()
}
