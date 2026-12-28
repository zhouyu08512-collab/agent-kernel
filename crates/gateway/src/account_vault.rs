use crate::custom_api_adapter::{
    api_key_file_mode, derive_models_endpoint_url, discover_custom_api_models,
    is_local_loopback_host, read_isolated_api_key_checked, validate_custom_api_host,
    validate_endpoint_matches_host, write_isolated_api_key, CustomApiProfileConfig,
};
use crate::live_adapters::{
    acp_launch_args, ended_in_sandbox_failure, OfficialCliInventory, ACP_SANDBOX_REFUSED_TO_START,
};
use crate::model_gateway::official_allowlisted_hosts;
use crate::official_login::{launchable_login_modes, login_status_args, SlotCommand};
use crate::official_quota::quota_query_args;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use studio_glacier::acp_sandbox::{
    asks_for_sign_in, blocked_startup, confine, AcpVendor, ACP_SANDBOX_BLOCKED_STARTUP,
    ACP_SIGN_IN_NEEDED,
};
use studio_glacier::egress_client::scrub_child_env;
use studio_glacier::estop_controller::DirectEStopController;
use studio_glacier::freeze_boundary::generate_owner_token_hex;
use studio_glacier::process_supervisor::ProcessGroupHandle;
use studio_seams::{parse_effort_for_context, ProviderProtocol, ReasoningEffort};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountVendor {
    Codex,
    Antigravity,
    Claude,
    Gemini,
    CustomApi,
}

impl AccountVendor {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
            Self::Claude => "claude",
            Self::Gemini => "gemini",
            Self::CustomApi => "custom_api",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "codex" | "codex_app_server" => Some(Self::Codex),
            "antigravity" | "antigravity_acp" | "agy" => Some(Self::Antigravity),
            "claude" | "claude_stream_json" => Some(Self::Claude),
            "gemini" | "gemini_cli" => Some(Self::Gemini),
            "custom_api" | "official_rest_api" => Some(Self::CustomApi),
            _ => None,
        }
    }

    pub fn protocol(self) -> ProviderProtocol {
        match self {
            Self::Codex => ProviderProtocol::CodexAppServer,
            Self::Antigravity | Self::Gemini => ProviderProtocol::AcpOfficial,
            Self::Claude => ProviderProtocol::ClaudeBidirectionalStream,
            Self::CustomApi => ProviderProtocol::OfficialRestApi,
        }
    }

    pub fn provider_key(self) -> &'static str {
        match self {
            Self::Codex => "codex_app_server",
            Self::Antigravity => "antigravity_acp",
            Self::Claude => "claude_stream_json",
            Self::Gemini => "gemini_cli",
            Self::CustomApi => "custom_api",
        }
    }

    pub fn default_target_host(self) -> &'static str {
        match self {
            Self::Codex => "chatgpt.com",
            Self::Antigravity => "antigravity.google",
            Self::Claude => "api.anthropic.com",
            Self::Gemini => "generativelanguage.googleapis.com",
            Self::CustomApi => "api.openai.com",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginMode {
    Browser,
    DeviceCode,
    Terminal,
}

impl LoginMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Browser => "browser",
            Self::DeviceCode => "device_code",
            Self::Terminal => "terminal",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "browser" => Some(Self::Browser),
            "device_code" | "device" => Some(Self::DeviceCode),
            "terminal" | "cli" => Some(Self::Terminal),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredModelEntry {
    pub model_id: String,
    pub display_name: String,
    pub supported_efforts: Vec<ReasoningEffort>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<ReasoningEffort>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub effort_model_ids: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountSlotRecord {
    pub slot_id: String,
    pub label: String,
    pub vendor: AccountVendor,
    pub profile_dir: PathBuf,
    pub use_default_host_home: bool,
    pub custom_api: Option<CustomApiProfileConfig>,
    pub discovered_models: Vec<DiscoveredModelEntry>,
    pub last_models_refreshed_ms: Option<u64>,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone)]
pub struct CreateAccountRequest {
    pub slot_id: String,
    pub label: String,
    pub vendor: AccountVendor,
    pub use_default_host_home: bool,
    pub custom_api: Option<CustomApiProfileConfig>,
    pub api_key: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct UpdateAccountRequest {
    pub label: Option<String>,
    pub custom_api: Option<CustomApiProfileConfig>,
    pub api_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountSlotView {
    pub slot_id: String,
    pub label: String,
    pub vendor: AccountVendor,
    pub provider_key: String,
    pub protocol: ProviderProtocol,
    pub profile_dir: String,
    pub use_default_host_home: bool,
    pub custom_api: Option<CustomApiProfileConfig>,
    pub has_api_key: bool,
    pub key_file_mode: Option<String>,
    pub isolation_env_keys: Vec<String>,
    pub codex_config_file_store_verified: bool,
    pub isolated_keychain_ready: bool,
    pub login_modes: Vec<LoginMode>,
    pub can_check_login: bool,
    pub can_query_quota: bool,
    pub discovered_models: Vec<DiscoveredModelEntry>,
    pub last_models_refreshed_ms: Option<u64>,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfficialLoginPlan {
    pub slot_id: String,
    pub vendor: AccountVendor,
    pub mode: LoginMode,
    pub executable: Option<String>,
    pub args: Vec<String>,
    pub env_keys: Vec<String>,
    pub shell_hint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountVaultError {
    InvalidSlotId(String),
    DuplicateSlotId(String),
    SlotNotFound(String),
    InvalidCustomApi(String),
    EgressHostNotAllowlisted(String),
    LoginNotApplicable(String),
    LoginNeedsTerminal(String),
    QueryUnsupported(String),
    OfficialCliMissing(String),
    ModelDiscoveryUnsupported(String),
    SymlinkForbidden(String),
    Io(String),
    Serialize(String),
    ProbeFailed(String),
    RefreshRunning(String),
}

impl AccountVaultError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidSlotId(_) => "invalid_slot_id",
            Self::DuplicateSlotId(_) => "duplicate_slot_id",
            Self::SlotNotFound(_) => "account_slot_not_found",
            Self::InvalidCustomApi(_) => "invalid_custom_api_profile",
            Self::EgressHostNotAllowlisted(_) => "egress_host_not_allowlisted",
            Self::LoginNotApplicable(_) => "login_not_applicable",
            Self::LoginNeedsTerminal(_) => "login_needs_terminal",
            Self::QueryUnsupported(_) => "vendor_query_unsupported",
            Self::OfficialCliMissing(_) => "official_cli_missing",
            Self::ModelDiscoveryUnsupported(_) => "model_discovery_unsupported_by_cli",
            Self::SymlinkForbidden(_) => "account_vault_symlink_forbidden",
            Self::Io(_) => "account_vault_io_error",
            Self::Serialize(_) => "account_vault_serialize_error",
            Self::RefreshRunning(_) => "model_refresh_running",
            Self::ProbeFailed(why) => probe_code(why).unwrap_or("model_discovery_probe_failed"),
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::InvalidSlotId(m)
            | Self::DuplicateSlotId(m)
            | Self::SlotNotFound(m)
            | Self::InvalidCustomApi(m)
            | Self::EgressHostNotAllowlisted(m)
            | Self::LoginNotApplicable(m)
            | Self::LoginNeedsTerminal(m)
            | Self::QueryUnsupported(m)
            | Self::OfficialCliMissing(m)
            | Self::ModelDiscoveryUnsupported(m)
            | Self::SymlinkForbidden(m)
            | Self::Io(m)
            | Self::Serialize(m)
            | Self::ProbeFailed(m)
            | Self::RefreshRunning(m) => m.clone(),
        }
    }
}

/// Sensible built-in catalog fallback for Claude accounts (since Claude CLI does not expose
/// a `model/list` RPC), ensuring Claude accounts always appear in ModelPicker and Auto-route.
pub fn claude_builtin_models() -> Vec<DiscoveredModelEntry> {
    vec![
        DiscoveredModelEntry {
            model_id: "claude-sonnet-4-5".to_string(),
            display_name: "Claude Sonnet 4.5".to_string(),
            supported_efforts: vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
                ReasoningEffort::Max,
            ],
            default_effort: Some(ReasoningEffort::Medium),
            effort_model_ids: BTreeMap::new(),
        },
        DiscoveredModelEntry {
            model_id: "claude-opus-4-1".to_string(),
            display_name: "Claude Opus 4.1".to_string(),
            supported_efforts: vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
                ReasoningEffort::Max,
            ],
            default_effort: Some(ReasoningEffort::High),
            effort_model_ids: BTreeMap::new(),
        },
        DiscoveredModelEntry {
            model_id: "claude-haiku-4-5".to_string(),
            display_name: "Claude Haiku 4.5".to_string(),
            supported_efforts: vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
            ],
            default_effort: Some(ReasoningEffort::Low),
            effort_model_ids: BTreeMap::new(),
        },
    ]
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedVaultFile {
    schema_version: u32,
    accounts: Vec<AccountSlotRecord>,
}

#[derive(Debug)]
pub struct AccountVault {
    root_dir: PathBuf,
    manifest_path: PathBuf,
    records: Vec<AccountSlotRecord>,
    allowlisted_hosts: Vec<String>,
    allow_custom_remote_hosts: bool,
    external_cli_invocations: Arc<AtomicU64>,
    refreshing: Arc<Mutex<BTreeSet<String>>>,
}

impl AccountVault {
    /// Opens the vault allowing user-configured HTTPS Custom API remote hosts (validated against
    /// SSRF/metadata targets) in addition to official hosts and loopback endpoints.
    pub fn open(data_dir: &Path) -> Result<Self, AccountVaultError> {
        Self::open_internal(data_dir, official_allowlisted_hosts(), true)
    }

    /// Opens the vault enforcing an explicit fixed allowlist of remote hosts.
    pub fn open_with_allowlist(
        data_dir: &Path,
        allowlisted_hosts: Vec<String>,
    ) -> Result<Self, AccountVaultError> {
        Self::open_internal(data_dir, allowlisted_hosts, false)
    }

    fn open_internal(
        data_dir: &Path,
        allowlisted_hosts: Vec<String>,
        allow_custom_remote_hosts: bool,
    ) -> Result<Self, AccountVaultError> {
        let root_dir = data_dir.join("accounts");
        fs::create_dir_all(&root_dir).map_err(|e| AccountVaultError::Io(e.to_string()))?;
        fs::set_permissions(&root_dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| AccountVaultError::Io(e.to_string()))?;
        let manifest_path = root_dir.join("accounts.json");
        let mut records = if let Ok(meta) = fs::symlink_metadata(&manifest_path) {
            if meta.file_type().is_symlink() {
                return Err(AccountVaultError::SymlinkForbidden(
                    manifest_path.display().to_string(),
                ));
            }
            let raw = fs::read_to_string(&manifest_path)
                .map_err(|e| AccountVaultError::Io(e.to_string()))?;
            let parsed: PersistedVaultFile = serde_json::from_str(&raw)
                .map_err(|e| AccountVaultError::Serialize(e.to_string()))?;
            parsed.accounts
        } else {
            Vec::new()
        };
        for rec in &mut records {
            if rec.vendor == AccountVendor::Claude && rec.discovered_models.is_empty() {
                rec.discovered_models = claude_builtin_models();
            }
        }
        Ok(Self {
            root_dir,
            manifest_path,
            records,
            allowlisted_hosts,
            allow_custom_remote_hosts,
            external_cli_invocations: Arc::new(AtomicU64::new(0)),
            refreshing: Arc::default(),
        })
    }

    /// Returns the base allowlisted hosts merged with every user-configured Custom API host
    /// persisted in this vault.
    pub fn effective_allowlisted_hosts(&self) -> Vec<String> {
        let mut out = self.allowlisted_hosts.clone();
        for rec in &self.records {
            if let Some(ref custom) = rec.custom_api {
                let host = custom.target_host.trim();
                if !host.is_empty() && !out.iter().any(|h| h.eq_ignore_ascii_case(host)) {
                    out.push(host.to_string());
                }
            }
        }
        out
    }

    fn validate_custom_host_allowed(&self, target_host: &str) -> Result<(), AccountVaultError> {
        validate_custom_api_host(target_host).map_err(AccountVaultError::InvalidCustomApi)?;
        if !self.allow_custom_remote_hosts
            && !self
                .allowlisted_hosts
                .iter()
                .any(|h| h == target_host.trim())
        {
            return Err(AccountVaultError::EgressHostNotAllowlisted(
                target_host.to_string(),
            ));
        }
        Ok(())
    }

    pub fn external_cli_invocations(&self) -> u64 {
        self.external_cli_invocations.load(Ordering::SeqCst)
    }

    pub fn list_accounts(&self) -> Vec<AccountSlotView> {
        self.records.iter().map(|r| self.to_view(r)).collect()
    }

    pub fn get_record(&self, slot_id: &str) -> Option<AccountSlotRecord> {
        self.records.iter().find(|r| r.slot_id == slot_id).cloned()
    }

    pub fn create_account(
        &mut self,
        req: CreateAccountRequest,
        now_ms: u64,
    ) -> Result<AccountSlotView, AccountVaultError> {
        validate_slot_id(&req.slot_id)?;
        if self.records.iter().any(|r| r.slot_id == req.slot_id) {
            return Err(AccountVaultError::DuplicateSlotId(req.slot_id));
        }
        let use_host_home = req.use_default_host_home && req.vendor != AccountVendor::CustomApi;
        if use_host_home
            && self
                .records
                .iter()
                .any(|r| r.vendor == req.vendor && r.use_default_host_home)
        {
            return Err(AccountVaultError::DuplicateSlotId(format!(
                "host_account_already_connected:{}",
                req.vendor.as_str()
            )));
        }
        let label = {
            let trimmed = req.label.trim();
            if trimmed.is_empty() {
                req.slot_id.clone()
            } else {
                trimmed.to_string()
            }
        };
        let profile_dir = self.root_dir.join(req.vendor.as_str()).join(&req.slot_id);
        fs::create_dir_all(&profile_dir).map_err(|e| AccountVaultError::Io(e.to_string()))?;
        fs::set_permissions(&profile_dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| AccountVaultError::Io(e.to_string()))?;

        let mut custom_api_saved = None;
        let mut initial_models = Vec::new();
        match req.vendor {
            AccountVendor::Codex => {
                if !use_host_home {
                    // Security invariant: root-table file store keeps Codex credentials inside isolated CODEX_HOME instead of global Keychain.
                    let cfg_path = profile_dir.join("config.toml");
                    write_private_file(&cfg_path, "cli_auth_credentials_store = \"file\"\n")?;
                }
            }
            AccountVendor::Antigravity => {
                if !use_host_home {
                    let iso_home = profile_dir.join("home");
                    fs::create_dir_all(&iso_home)
                        .map_err(|e| AccountVaultError::Io(e.to_string()))?;
                    fs::set_permissions(&iso_home, fs::Permissions::from_mode(0o700))
                        .map_err(|e| AccountVaultError::Io(e.to_string()))?;
                    let gitcfg = profile_dir.join("gitconfig");
                    write_private_file(&gitcfg, "[user]\n")?;
                    if let Err(err) = provision_isolated_macos_keychain(&profile_dir, &iso_home) {
                        let _ = fs::remove_dir_all(&profile_dir);
                        return Err(err);
                    }
                }
            }
            AccountVendor::Claude => {
                initial_models = claude_builtin_models();
            }
            AccountVendor::Gemini => {
                if !use_host_home {
                    if let Err(err) = provision_isolated_macos_keychain(&profile_dir, &profile_dir)
                    {
                        let _ = fs::remove_dir_all(&profile_dir);
                        return Err(err);
                    }
                }
            }
            AccountVendor::CustomApi => {
                let Some(mut profile) = req.custom_api else {
                    let _ = fs::remove_dir_all(&profile_dir);
                    return Err(AccountVaultError::InvalidCustomApi(
                        "missing_custom_api_profile".to_string(),
                    ));
                };
                profile.slot_id = req.slot_id.clone();
                if let Err(err) = self.validate_custom_host_allowed(&profile.target_host) {
                    let _ = fs::remove_dir_all(&profile_dir);
                    return Err(err);
                }
                if let Err(err) =
                    validate_endpoint_matches_host(&profile.endpoint_url, &profile.target_host)
                {
                    let _ = fs::remove_dir_all(&profile_dir);
                    return Err(AccountVaultError::InvalidCustomApi(err));
                }
                if let Some(ref raw_key) = req.api_key {
                    if !raw_key.trim().is_empty() {
                        if let Err(err) = write_isolated_api_key(&profile_dir, raw_key) {
                            let _ = fs::remove_dir_all(&profile_dir);
                            return Err(AccountVaultError::InvalidCustomApi(err));
                        }
                    }
                }
                if !profile.model_id.trim().is_empty() {
                    initial_models.push(DiscoveredModelEntry {
                        model_id: profile.model_id.trim().to_string(),
                        display_name: profile.model_id.trim().to_string(),
                        supported_efforts: vec![
                            ReasoningEffort::Low,
                            ReasoningEffort::Medium,
                            ReasoningEffort::High,
                            ReasoningEffort::Max,
                        ],
                        default_effort: None,
                        effort_model_ids: BTreeMap::new(),
                    });
                }
                custom_api_saved = Some(profile);
            }
        }

        let rec = AccountSlotRecord {
            slot_id: req.slot_id,
            label,
            vendor: req.vendor,
            profile_dir,
            use_default_host_home: use_host_home,
            custom_api: custom_api_saved,
            discovered_models: initial_models,
            last_models_refreshed_ms: None,
            created_at_ms: now_ms,
        };
        let view = self.to_view(&rec);
        self.records.push(rec);
        self.persist()?;
        Ok(view)
    }

    pub fn update_account(
        &mut self,
        slot_id: &str,
        req: UpdateAccountRequest,
    ) -> Result<AccountSlotView, AccountVaultError> {
        let Some(pos) = self.records.iter().position(|r| r.slot_id == slot_id) else {
            return Err(AccountVaultError::SlotNotFound(slot_id.to_string()));
        };
        let mut next = self.records[pos].clone();
        if let Some(raw_label) = req.label {
            let trimmed = raw_label.trim();
            next.label = if trimmed.is_empty() {
                next.slot_id.clone()
            } else {
                trimmed.to_string()
            };
        }
        let mut clear_old_key = false;
        if next.vendor == AccountVendor::CustomApi {
            if let Some(mut profile) = req.custom_api {
                profile.slot_id = next.slot_id.clone();
                // Security invariant: a saved key only ever goes to the host it was entered for; moving to a remote host requires re-entering the key, and moving to a keyless local loopback host removes the old key so it never leaks locally.
                let moves = next.custom_api.as_ref().is_some_and(|old| {
                    !old.target_host
                        .trim()
                        .eq_ignore_ascii_case(profile.target_host.trim())
                });
                let has_new_key = req.api_key.as_deref().is_some_and(|k| !k.trim().is_empty());
                if moves && !has_new_key && api_key_file_mode(&next.profile_dir).is_some() {
                    if is_local_loopback_host(&profile.target_host) {
                        clear_old_key = true;
                    } else {
                        return Err(AccountVaultError::InvalidCustomApi(
                            "api_key_required_for_new_host".to_string(),
                        ));
                    }
                }
                self.validate_custom_host_allowed(&profile.target_host)?;
                if let Err(err) =
                    validate_endpoint_matches_host(&profile.endpoint_url, &profile.target_host)
                {
                    return Err(AccountVaultError::InvalidCustomApi(err));
                }
                let old_manual_id = next
                    .custom_api
                    .as_ref()
                    .map(|old| old.model_id.trim().to_string())
                    .unwrap_or_default();
                let endpoint_changed = next.custom_api.as_ref().is_some_and(|old| {
                    old.dialect != profile.dialect
                        || old.endpoint_url.trim() != profile.endpoint_url.trim()
                        || !old
                            .target_host
                            .trim()
                            .eq_ignore_ascii_case(profile.target_host.trim())
                });
                let manual_id = profile.model_id.trim().to_string();
                if endpoint_changed {
                    next.discovered_models.clear();
                    next.last_models_refreshed_ms = None;
                } else if next.last_models_refreshed_ms.is_none()
                    && !old_manual_id.is_empty()
                    && old_manual_id != manual_id
                {
                    next.discovered_models
                        .retain(|m| m.model_id != old_manual_id);
                }
                if !manual_id.is_empty() {
                    if let Some(existing_pos) = next
                        .discovered_models
                        .iter()
                        .position(|m| m.model_id == manual_id)
                    {
                        let item = next.discovered_models.remove(existing_pos);
                        next.discovered_models.insert(0, item);
                    } else {
                        next.discovered_models.insert(
                            0,
                            DiscoveredModelEntry {
                                model_id: manual_id.clone(),
                                display_name: manual_id,
                                supported_efforts: vec![
                                    ReasoningEffort::Low,
                                    ReasoningEffort::Medium,
                                    ReasoningEffort::High,
                                    ReasoningEffort::Max,
                                ],
                                default_effort: None,
                                effort_model_ids: BTreeMap::new(),
                            },
                        );
                    }
                }
                next.custom_api = Some(profile);
            }
        }
        let new_key = req
            .api_key
            .filter(|k| next.vendor == AccountVendor::CustomApi && !k.trim().is_empty());
        let old_key = read_isolated_api_key_checked(&next.profile_dir).ok();
        if let Some(raw_key) = &new_key {
            write_isolated_api_key(&next.profile_dir, raw_key)
                .map_err(AccountVaultError::InvalidCustomApi)?;
        } else if clear_old_key {
            if let Err(err) = fs::remove_file(next.profile_dir.join("api_key")) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    return Err(AccountVaultError::Io(format!(
                        "remove_api_key_failed:{err}"
                    )));
                }
            }
        }
        let previous = std::mem::replace(&mut self.records[pos], next);
        if let Err(err) = self.persist() {
            // Security invariant: when the new host is not saved, restore the previous key state so a new key never sits beside the old host and a removed key is not lost.
            if new_key.is_some() || clear_old_key {
                let restored = old_key
                    .is_some_and(|k| write_isolated_api_key(&previous.profile_dir, &k).is_ok());
                if !restored {
                    let _ = fs::remove_file(previous.profile_dir.join("api_key"));
                }
            }
            self.records[pos] = previous;
            return Err(err);
        }
        Ok(self.to_view(&self.records[pos]))
    }

    pub fn prepare_host_status_command(
        &self,
        vendor: AccountVendor,
        inventory: &OfficialCliInventory,
    ) -> Option<SlotCommand> {
        let args = login_status_args(vendor)?;
        let found = match vendor {
            AccountVendor::Codex => inventory.codex.binary_path.clone(),
            AccountVendor::Antigravity => inventory.agy_acp.binary_path.clone(),
            AccountVendor::Claude => inventory.claude.binary_path.clone(),
            AccountVendor::Gemini | AccountVendor::CustomApi => None,
        };
        let executable = found.filter(|p| p.is_file())?;
        Some(SlotCommand {
            slot_id: format!("host-{}", vendor.as_str()),
            vendor,
            executable,
            args: args.iter().map(ToString::to_string).collect(),
            env: BTreeMap::new(),
            keychain_home: None,
            profile_dir: self.root_dir.clone(),
            invocations: Arc::clone(&self.external_cli_invocations),
        })
    }

    pub fn delete_account(&mut self, slot_id: &str) -> Result<bool, AccountVaultError> {
        let Some(pos) = self.records.iter().position(|r| r.slot_id == slot_id) else {
            return Ok(false);
        };
        let removed = self.records.remove(pos);
        if removed.profile_dir.starts_with(&self.root_dir) && removed.profile_dir.exists() {
            fs::remove_dir_all(&removed.profile_dir)
                .map_err(|e| AccountVaultError::Io(e.to_string()))?;
        }
        self.persist()?;
        Ok(true)
    }

    pub fn isolation_env_for(&self, rec: &AccountSlotRecord) -> BTreeMap<String, String> {
        let mut env_map = BTreeMap::new();
        if rec.use_default_host_home {
            return env_map;
        }
        let dir_str = rec.profile_dir.display().to_string();
        match rec.vendor {
            AccountVendor::Codex => {
                env_map.insert("CODEX_HOME".to_string(), dir_str);
            }
            AccountVendor::Antigravity => {
                env_map.insert("AGY_PROFILE".to_string(), rec.slot_id.clone());
                let raw_home = rec.profile_dir.join("home");
                let iso_home = fs::canonicalize(&raw_home).unwrap_or(raw_home);
                env_map.insert("HOME".to_string(), iso_home.display().to_string());
                env_map.insert(
                    "GIT_CONFIG_GLOBAL".to_string(),
                    rec.profile_dir.join("gitconfig").display().to_string(),
                );
            }
            AccountVendor::Claude => {
                env_map.insert("CLAUDE_CONFIG_DIR".to_string(), dir_str);
            }
            AccountVendor::Gemini => {
                let iso_home =
                    fs::canonicalize(&rec.profile_dir).unwrap_or_else(|_| rec.profile_dir.clone());
                env_map.insert("GEMINI_CONFIG_DIR".to_string(), dir_str);
                env_map.insert("HOME".to_string(), iso_home.display().to_string());
            }
            AccountVendor::CustomApi => {}
        }
        env_map
    }

    pub fn plan_official_login(
        &self,
        slot_id: &str,
        mode: LoginMode,
        inventory: &OfficialCliInventory,
    ) -> Result<OfficialLoginPlan, AccountVaultError> {
        let rec = self
            .records
            .iter()
            .find(|r| r.slot_id == slot_id)
            .ok_or_else(|| AccountVaultError::SlotNotFound(slot_id.to_string()))?;
        if rec.vendor == AccountVendor::CustomApi {
            return Err(AccountVaultError::LoginNotApplicable(
                "custom_api_uses_0600_api_key_file".to_string(),
            ));
        }
        let iso_env = self.isolation_env_for(rec);
        let env_keys: Vec<String> = iso_env.keys().cloned().collect();
        let (exe_opt, args) = match (rec.vendor, mode) {
            (AccountVendor::Codex, LoginMode::DeviceCode) => (
                inventory.codex.binary_path.as_ref(),
                vec!["login".to_string(), "--device-auth".to_string()],
            ),
            (AccountVendor::Codex, _) => (
                inventory.codex.binary_path.as_ref(),
                vec!["login".to_string()],
            ),
            (AccountVendor::Antigravity, LoginMode::DeviceCode) => (
                inventory.agy_acp.binary_path.as_ref(),
                vec!["login".to_string(), "--no-browser".to_string()],
            ),
            (AccountVendor::Antigravity, _) => (
                inventory.agy_acp.binary_path.as_ref(),
                vec!["login".to_string()],
            ),
            (AccountVendor::Claude, _) => (
                inventory.claude.binary_path.as_ref(),
                vec!["auth".to_string(), "login".to_string()],
            ),
            (AccountVendor::Gemini, _) => (inventory.gemini.binary_path.as_ref(), Vec::new()),
            (AccountVendor::CustomApi, _) => unreachable!(),
        };
        let exe_str = exe_opt.map(|p| p.display().to_string());
        let env_prefix = iso_env
            .iter()
            .map(|(k, v)| format!("{k}=\"{v}\""))
            .collect::<Vec<_>>()
            .join(" ");
        let bin_label = exe_str.as_deref().unwrap_or(match rec.vendor {
            AccountVendor::Codex => "codex",
            AccountVendor::Antigravity => "agy",
            AccountVendor::Claude => "claude",
            AccountVendor::Gemini => "gemini",
            AccountVendor::CustomApi => "",
        });
        let shell_hint = format!("{env_prefix} {bin_label} {}", args.join(" "))
            .trim()
            .to_string();
        Ok(OfficialLoginPlan {
            slot_id: rec.slot_id.clone(),
            vendor: rec.vendor,
            mode,
            executable: exe_str,
            args,
            env_keys,
            shell_hint,
        })
    }

    pub fn prepare_official_login(
        &self,
        slot_id: &str,
        mode: LoginMode,
        inventory: &OfficialCliInventory,
    ) -> Result<SlotCommand, AccountVaultError> {
        let plan = self.plan_official_login(slot_id, mode, inventory)?;
        if !launchable_login_modes(plan.vendor).contains(&mode) {
            return Err(AccountVaultError::LoginNeedsTerminal(plan.shell_hint));
        }
        self.slot_command(slot_id, plan.args, inventory)
    }

    pub fn prepare_login_check(
        &self,
        slot_id: &str,
        inventory: &OfficialCliInventory,
    ) -> Result<SlotCommand, AccountVaultError> {
        self.prepare_query(slot_id, login_status_args, inventory)
    }

    pub fn prepare_quota_query(
        &self,
        slot_id: &str,
        inventory: &OfficialCliInventory,
    ) -> Result<SlotCommand, AccountVaultError> {
        self.prepare_query(slot_id, quota_query_args, inventory)
    }

    fn prepare_query(
        &self,
        slot_id: &str,
        args_for: fn(AccountVendor) -> Option<&'static [&'static str]>,
        inventory: &OfficialCliInventory,
    ) -> Result<SlotCommand, AccountVaultError> {
        let vendor = self
            .get_record(slot_id)
            .ok_or_else(|| AccountVaultError::SlotNotFound(slot_id.to_string()))?
            .vendor;
        let args = args_for(vendor)
            .ok_or_else(|| AccountVaultError::QueryUnsupported(vendor.as_str().to_string()))?;
        let args = args.iter().map(ToString::to_string).collect();
        self.slot_command(slot_id, args, inventory)
    }

    fn slot_command(
        &self,
        slot_id: &str,
        args: Vec<String>,
        inventory: &OfficialCliInventory,
    ) -> Result<SlotCommand, AccountVaultError> {
        let rec = self
            .get_record(slot_id)
            .ok_or_else(|| AccountVaultError::SlotNotFound(slot_id.to_string()))?;
        let found = match rec.vendor {
            AccountVendor::Codex => inventory.codex.binary_path.clone(),
            AccountVendor::Antigravity => inventory.agy_acp.binary_path.clone(),
            AccountVendor::Claude => inventory.claude.binary_path.clone(),
            AccountVendor::Gemini => inventory.gemini.binary_path.clone(),
            AccountVendor::CustomApi => None,
        };
        let executable = found.filter(|p| p.is_file()).ok_or_else(|| {
            AccountVaultError::OfficialCliMissing(format!(
                "official_cli_missing_for_{}",
                rec.vendor.as_str()
            ))
        })?;
        Ok(SlotCommand {
            slot_id: rec.slot_id.clone(),
            vendor: rec.vendor,
            executable,
            args,
            env: self.isolation_env_for(&rec),
            keychain_home: isolated_home_for_record(&rec),
            profile_dir: rec.profile_dir,
            invocations: Arc::clone(&self.external_cli_invocations),
        })
    }

    pub fn refresh_models(
        &mut self,
        slot_id: &str,
        inventory: &OfficialCliInventory,
        cli_override: Option<&Path>,
        now_ms: u64,
    ) -> Result<Vec<DiscoveredModelEntry>, AccountVaultError> {
        let probe = self.prepare_model_refresh(slot_id, inventory, cli_override)?;
        let models = probe.run(MODEL_LIST_LIMIT)?;
        self.store_models(&probe, &models, now_ms)?;
        Ok(models)
    }

    fn record(&self, slot_id: &str) -> Result<&AccountSlotRecord, AccountVaultError> {
        self.records
            .iter()
            .find(|r| r.slot_id == slot_id)
            .ok_or_else(|| AccountVaultError::SlotNotFound(slot_id.to_string()))
    }

    pub fn custom_api_models_egress_target(&self, slot_id: &str) -> Option<(String, String)> {
        let rec = self.get_record(slot_id)?;
        if rec.vendor != AccountVendor::CustomApi {
            return None;
        }
        let prof = rec.custom_api?;
        if !is_local_loopback_host(&prof.target_host)
            && api_key_file_mode(&rec.profile_dir).is_none()
        {
            return None;
        }
        let models_url = derive_models_endpoint_url(prof.dialect, &prof.endpoint_url).ok()?;
        Some((prof.target_host, models_url))
    }

    // CONCURRENCY: asking a vendor program can take as long as it likes, so the vault is only needed before and after: prepare here, run without the vault, then store_models.
    pub fn prepare_model_refresh(
        &self,
        slot_id: &str,
        inventory: &OfficialCliInventory,
        cli_override: Option<&Path>,
    ) -> Result<ModelProbe, AccountVaultError> {
        let rec = self.record(slot_id)?.clone();
        let query = match rec.vendor {
            AccountVendor::CustomApi => {
                let Some(prof) = rec.custom_api.clone() else {
                    return Err(AccountVaultError::InvalidCustomApi(
                        "missing_custom_api_profile".to_string(),
                    ));
                };
                ModelQuery::CustomApi {
                    profile: prof,
                    profile_dir: rec.profile_dir.clone(),
                    allowlisted_hosts: self.effective_allowlisted_hosts(),
                }
            }
            AccountVendor::Codex => {
                let exe = cli_override
                    .map(PathBuf::from)
                    .or_else(|| inventory.codex.binary_path.clone())
                    .ok_or_else(|| {
                        AccountVaultError::OfficialCliMissing("codex_cli_missing".to_string())
                    })?;
                if !exe.is_file() {
                    return Err(AccountVaultError::OfficialCliMissing(
                        exe.display().to_string(),
                    ));
                }
                ModelQuery::Codex(exe, self.isolation_env_for(&rec))
            }
            AccountVendor::Antigravity | AccountVendor::Gemini => {
                let (default_bin, acp_vendor) = if rec.vendor == AccountVendor::Antigravity {
                    (
                        inventory.agy_acp.binary_path.clone(),
                        AcpVendor::Antigravity,
                    )
                } else {
                    (inventory.gemini.binary_path.clone(), AcpVendor::Gemini)
                };
                let exe = cli_override
                    .map(PathBuf::from)
                    .or(default_bin)
                    .ok_or_else(|| {
                        AccountVaultError::OfficialCliMissing(format!(
                            "{}_cli_missing",
                            rec.vendor.as_str()
                        ))
                    })?;
                if !exe.is_file() {
                    return Err(AccountVaultError::OfficialCliMissing(
                        exe.display().to_string(),
                    ));
                }
                self.ensure_isolated_keychain_unlocked(&rec)?;
                ModelQuery::Acp(exe, acp_vendor, self.isolation_env_for(&rec))
            }
            AccountVendor::Claude => {
                // Claude CLI has no `model/list` RPC; populate from Studio's built-in Claude catalog.
                ModelQuery::ClaudeBuiltin
            }
        };
        if !lock_refreshing(&self.refreshing).insert(slot_id.to_string()) {
            return Err(AccountVaultError::RefreshRunning(slot_id.to_string()));
        }
        Ok(ModelProbe {
            slot_id: slot_id.to_string(),
            created_at_ms: rec.created_at_ms,
            query,
            started: Arc::clone(&self.external_cli_invocations),
            refreshing: Arc::clone(&self.refreshing),
        })
    }

    pub fn store_models(
        &mut self,
        probe: &ModelProbe,
        models: &[DiscoveredModelEntry],
        now_ms: u64,
    ) -> Result<(), AccountVaultError> {
        // RATIONALE: the account may have been deleted, or replaced by a new one of the same name, while the program was answering.
        let rec = self
            .records
            .iter_mut()
            .find(|r| r.slot_id == probe.slot_id && r.created_at_ms == probe.created_at_ms)
            .ok_or_else(|| AccountVaultError::SlotNotFound(probe.slot_id.clone()))?;
        rec.discovered_models = models.to_vec();
        rec.last_models_refreshed_ms = Some(now_ms);
        self.persist()
    }

    pub fn ensure_isolated_keychain_unlocked(
        &self,
        rec: &AccountSlotRecord,
    ) -> Result<(), AccountVaultError> {
        let Some(iso_home) = isolated_home_for_record(rec) else {
            return Ok(());
        };
        ensure_isolated_macos_keychain_unlocked(&rec.profile_dir, &iso_home)
    }

    fn to_view(&self, rec: &AccountSlotRecord) -> AccountSlotView {
        let key_mode = if rec.vendor == AccountVendor::CustomApi {
            api_key_file_mode(&rec.profile_dir).map(|m| format!("{m:04o}"))
        } else {
            None
        };
        let has_api_key = key_mode.is_some();
        let codex_config_file_store_verified = if rec.vendor == AccountVendor::Codex {
            fs::read_to_string(rec.profile_dir.join("config.toml"))
                .map(|t| t.contains("cli_auth_credentials_store = \"file\""))
                .unwrap_or(false)
        } else {
            false
        };
        let isolated_keychain_ready = isolated_home_for_record(rec)
            .is_some_and(|iso_home| is_isolated_macos_keychain_ready(&iso_home));
        let isolation_env_keys: Vec<String> = self.isolation_env_for(rec).into_keys().collect();
        AccountSlotView {
            slot_id: rec.slot_id.clone(),
            label: rec.label.clone(),
            vendor: rec.vendor,
            provider_key: rec.vendor.provider_key().to_string(),
            protocol: rec.vendor.protocol(),
            profile_dir: rec.profile_dir.display().to_string(),
            use_default_host_home: rec.use_default_host_home,
            custom_api: rec.custom_api.clone(),
            has_api_key,
            key_file_mode: key_mode,
            isolation_env_keys,
            codex_config_file_store_verified,
            isolated_keychain_ready,
            login_modes: launchable_login_modes(rec.vendor).to_vec(),
            can_check_login: login_status_args(rec.vendor).is_some(),
            can_query_quota: quota_query_args(rec.vendor).is_some(),
            discovered_models: rec.discovered_models.clone(),
            last_models_refreshed_ms: rec.last_models_refreshed_ms,
            created_at_ms: rec.created_at_ms,
        }
    }

    fn persist(&self) -> Result<(), AccountVaultError> {
        let payload = PersistedVaultFile {
            schema_version: 1,
            accounts: self.records.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&payload)
            .map_err(|e| AccountVaultError::Serialize(e.to_string()))?;
        let tmp_path = self.root_dir.join("accounts.json.tmp");
        {
            let mut file = OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .mode(0o600)
                .open(&tmp_path)
                .map_err(|e| AccountVaultError::Io(e.to_string()))?;
            file.write_all(&bytes)
                .map_err(|e| AccountVaultError::Io(e.to_string()))?;
            file.sync_all()
                .map_err(|e| AccountVaultError::Io(e.to_string()))?;
        }
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))
            .map_err(|e| AccountVaultError::Io(e.to_string()))?;
        fs::rename(&tmp_path, &self.manifest_path)
            .map_err(|e| AccountVaultError::Io(e.to_string()))?;
        Ok(())
    }
}

fn isolated_home_for_record(rec: &AccountSlotRecord) -> Option<PathBuf> {
    if rec.use_default_host_home {
        return None;
    }
    match rec.vendor {
        AccountVendor::Antigravity => Some(rec.profile_dir.join("home")),
        AccountVendor::Gemini => Some(rec.profile_dir.clone()),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
fn isolated_keychain_paths(iso_home: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let canon = fs::canonicalize(iso_home).unwrap_or_else(|_| iso_home.to_path_buf());
    let kc_path = canon
        .join("Library")
        .join("Keychains")
        .join("slot.keychain-db");
    let plist_path = canon
        .join("Library")
        .join("Preferences")
        .join("com.apple.security.plist");
    (canon, kc_path, plist_path)
}

#[cfg(target_os = "macos")]
fn is_isolated_macos_keychain_ready(iso_home: &Path) -> bool {
    let (_canon, kc_path, plist_path) = isolated_keychain_paths(iso_home);
    let kc_ok = fs::symlink_metadata(&kc_path)
        .is_ok_and(|m| m.file_type().is_file() && !m.file_type().is_symlink());
    let plist_ok = fs::symlink_metadata(&plist_path)
        .is_ok_and(|m| m.file_type().is_file() && !m.file_type().is_symlink());
    kc_ok && plist_ok
}

#[cfg(not(target_os = "macos"))]
fn is_isolated_macos_keychain_ready(_iso_home: &Path) -> bool {
    false
}

#[cfg(target_os = "macos")]
fn run_security_stdin(iso_home: &Path, script: &str) -> Result<(), AccountVaultError> {
    let raw_env: BTreeMap<String, String> = env::vars().collect();
    let clean_env = scrub_child_env(&raw_env);
    // Security invariant: feed passphrase commands to /usr/bin/security -i via stdin so no secret enters argv or ps.
    let mut cmd = Command::new("/usr/bin/security");
    cmd.arg("-i")
        .env_clear()
        .envs(&clean_env)
        .env("HOME", iso_home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| AccountVaultError::Io(format!("spawn_security_failed:{e}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(script.as_bytes())
            .map_err(|e| AccountVaultError::Io(format!("write_security_stdin:{e}")))?;
        stdin
            .flush()
            .map_err(|e| AccountVaultError::Io(format!("flush_security_stdin:{e}")))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|e| AccountVaultError::Io(format!("wait_security_failed:{e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(AccountVaultError::Io(format!(
            "security_keychain_failed:{}:{}",
            output.status,
            stderr.trim()
        )));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn read_keychain_passphrase_checked(profile_dir: &Path) -> Result<String, AccountVaultError> {
    let pw_path = profile_dir.join("keychain_passphrase");
    let meta = fs::symlink_metadata(&pw_path)
        .map_err(|_| AccountVaultError::Io("keychain_passphrase_missing".to_string()))?;
    if meta.file_type().is_symlink() {
        return Err(AccountVaultError::SymlinkForbidden(
            pw_path.display().to_string(),
        ));
    }
    if (meta.permissions().mode() & 0o077) != 0 {
        return Err(AccountVaultError::Io(
            "keychain_passphrase_insecure_permissions".to_string(),
        ));
    }
    let raw = fs::read_to_string(&pw_path).map_err(|e| AccountVaultError::Io(e.to_string()))?;
    let trimmed = raw.trim().to_string();
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.contains('\r') {
        return Err(AccountVaultError::Io(
            "keychain_passphrase_invalid".to_string(),
        ));
    }
    Ok(trimmed)
}

#[cfg(target_os = "macos")]
fn provision_isolated_macos_keychain(
    profile_dir: &Path,
    iso_home: &Path,
) -> Result<(), AccountVaultError> {
    let (canon_home, kc_path, plist_path) = isolated_keychain_paths(iso_home);
    let kc_dir = canon_home.join("Library").join("Keychains");
    let pref_dir = canon_home.join("Library").join("Preferences");
    fs::create_dir_all(&kc_dir).map_err(|e| AccountVaultError::Io(e.to_string()))?;
    fs::set_permissions(&kc_dir, fs::Permissions::from_mode(0o700))
        .map_err(|e| AccountVaultError::Io(e.to_string()))?;
    fs::create_dir_all(&pref_dir).map_err(|e| AccountVaultError::Io(e.to_string()))?;
    fs::set_permissions(&pref_dir, fs::Permissions::from_mode(0o700))
        .map_err(|e| AccountVaultError::Io(e.to_string()))?;

    let pw = generate_owner_token_hex().map_err(|e| AccountVaultError::Io(format!("{e:?}")))?;
    write_private_file(&profile_dir.join("keychain_passphrase"), &pw)?;

    // OS-INVARIANT: use slot.keychain-db instead of login.keychain-db so SecKeychainUnlock accepts the random passphrase after sleep/reboot.
    let kc_escaped = kc_path.display().to_string().replace('"', "\\\"");
    let script = format!(
        "create-keychain -p \"{pw}\" \"{kc_escaped}\"\n\
         set-keychain-settings \"{kc_escaped}\"\n\
         default-keychain -s \"{kc_escaped}\"\n\
         list-keychains -s \"{kc_escaped}\"\n\
         unlock-keychain -p \"{pw}\" \"{kc_escaped}\"\n"
    );
    run_security_stdin(&canon_home, &script)?;
    if !kc_path.is_file() || !plist_path.is_file() {
        return Err(AccountVaultError::Io(
            "isolated_keychain_verification_failed".to_string(),
        ));
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn provision_isolated_macos_keychain(
    _profile_dir: &Path,
    _iso_home: &Path,
) -> Result<(), AccountVaultError> {
    Ok(())
}

#[cfg(target_os = "macos")]
pub(crate) fn ensure_isolated_macos_keychain_unlocked(
    profile_dir: &Path,
    iso_home: &Path,
) -> Result<(), AccountVaultError> {
    if !is_isolated_macos_keychain_ready(iso_home) {
        return provision_isolated_macos_keychain(profile_dir, iso_home);
    }
    let (canon_home, kc_path, _plist_path) = isolated_keychain_paths(iso_home);
    let pw = read_keychain_passphrase_checked(profile_dir)?;
    let kc_escaped = kc_path.display().to_string().replace('"', "\\\"");
    let script = format!("unlock-keychain -p \"{pw}\" \"{kc_escaped}\"\n");
    run_security_stdin(&canon_home, &script)
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn ensure_isolated_macos_keychain_unlocked(
    _profile_dir: &Path,
    _iso_home: &Path,
) -> Result<(), AccountVaultError> {
    Ok(())
}

fn validate_slot_id(slot_id: &str) -> Result<(), AccountVaultError> {
    if slot_id.is_empty() || slot_id.len() > 64 {
        return Err(AccountVaultError::InvalidSlotId(
            "slot_id_length_out_of_range".to_string(),
        ));
    }
    if slot_id.contains("..")
        || !slot_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(AccountVaultError::InvalidSlotId(slot_id.to_string()));
    }
    Ok(())
}

fn write_private_file(path: &Path, content: &str) -> Result<(), AccountVaultError> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(AccountVaultError::SymlinkForbidden(
                path.display().to_string(),
            ));
        }
    }
    let mut f = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| AccountVaultError::Io(e.to_string()))?;
    f.write_all(content.as_bytes())
        .map_err(|e| AccountVaultError::Io(e.to_string()))?;
    f.sync_all()
        .map_err(|e| AccountVaultError::Io(e.to_string()))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
        .map_err(|e| AccountVaultError::Io(e.to_string()))?;
    Ok(())
}

pub const MODEL_LIST_TIMEOUT: &str = "model_list_timeout";
// RATIONALE: the slowest real program needs about 15 s to start; one that is still silent after a minute will not answer.
pub const MODEL_LIST_LIMIT: Duration = Duration::from_secs(60);

fn lock_refreshing(set: &Mutex<BTreeSet<String>>) -> MutexGuard<'_, BTreeSet<String>> {
    set.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug)]
enum ModelQuery {
    CustomApi {
        profile: CustomApiProfileConfig,
        profile_dir: PathBuf,
        allowlisted_hosts: Vec<String>,
    },
    Codex(PathBuf, BTreeMap<String, String>),
    Acp(PathBuf, AcpVendor, BTreeMap<String, String>),
    ClaudeBuiltin,
}

#[derive(Debug)]
pub struct ModelProbe {
    slot_id: String,
    created_at_ms: u64,
    query: ModelQuery,
    started: Arc<AtomicU64>,
    refreshing: Arc<Mutex<BTreeSet<String>>>,
}

impl ModelProbe {
    pub fn run(&self, limit: Duration) -> Result<Vec<DiscoveredModelEntry>, AccountVaultError> {
        self.run_with_estop(limit, None)
    }

    pub fn run_with_estop(
        &self,
        limit: Duration,
        estop: Option<Arc<DirectEStopController>>,
    ) -> Result<Vec<DiscoveredModelEntry>, AccountVaultError> {
        let until = Instant::now() + limit;
        match &self.query {
            ModelQuery::CustomApi {
                profile,
                profile_dir,
                allowlisted_hosts,
            } => {
                let pairs = discover_custom_api_models(
                    profile,
                    profile_dir,
                    allowlisted_hosts,
                    limit,
                    estop,
                )
                .map_err(AccountVaultError::ProbeFailed)?;
                let mut entries: Vec<DiscoveredModelEntry> = pairs
                    .into_iter()
                    .map(|(model_id, display_name)| DiscoveredModelEntry {
                        model_id,
                        display_name,
                        supported_efforts: vec![
                            ReasoningEffort::Low,
                            ReasoningEffort::Medium,
                            ReasoningEffort::High,
                            ReasoningEffort::Max,
                        ],
                        default_effort: None,
                        effort_model_ids: BTreeMap::new(),
                    })
                    .collect();
                let manual_id = profile.model_id.trim();
                if !manual_id.is_empty() && !entries.iter().any(|e| e.model_id == manual_id) {
                    entries.insert(
                        0,
                        DiscoveredModelEntry {
                            model_id: manual_id.to_string(),
                            display_name: manual_id.to_string(),
                            supported_efforts: vec![
                                ReasoningEffort::Low,
                                ReasoningEffort::Medium,
                                ReasoningEffort::High,
                                ReasoningEffort::Max,
                            ],
                            default_effort: None,
                            effort_model_ids: BTreeMap::new(),
                        },
                    );
                }
                Ok(entries)
            }
            ModelQuery::Codex(exe, env) => {
                self.started.fetch_add(1, Ordering::SeqCst);
                probe_codex_model_list(exe, env, until)
            }
            ModelQuery::Acp(exe, vendor, env) => {
                self.started.fetch_add(1, Ordering::SeqCst);
                probe_acp_model_list(exe, *vendor, env, until)
            }
            ModelQuery::ClaudeBuiltin => Ok(claude_builtin_models()),
        }
    }
}

impl Drop for ModelProbe {
    fn drop(&mut self) {
        lock_refreshing(&self.refreshing).remove(&self.slot_id);
    }
}

// CONCURRENCY: a read from the program cannot be interrupted, so a thread reads and the caller waits only until its deadline. The thread ends when the program's output closes.
struct Answers {
    lines: Receiver<std::io::Result<String>>,
    until: Instant,
}

impl Answers {
    fn listen(
        output: impl Read + Send + 'static,
        until: Instant,
    ) -> Result<Self, AccountVaultError> {
        let (tx, lines) = mpsc::sync_channel(64);
        std::thread::Builder::new()
            .name("model-list-reader".to_string())
            .spawn(move || {
                for line in BufReader::new(output).lines() {
                    if tx.send(line).is_err() {
                        return;
                    }
                }
            })
            .map_err(|e| AccountVaultError::Io(e.to_string()))?;
        Ok(Self { lines, until })
    }

    fn next(&self) -> Result<String, AccountVaultError> {
        let left = self.until.saturating_duration_since(Instant::now());
        match self.lines.recv_timeout(left) {
            Ok(line) => line.map_err(|e| AccountVaultError::Io(e.to_string())),
            Err(RecvTimeoutError::Timeout) => Err(AccountVaultError::ProbeFailed(
                MODEL_LIST_TIMEOUT.to_string(),
            )),
            Err(RecvTimeoutError::Disconnected) => {
                Err(AccountVaultError::ProbeFailed("rpc_eof".to_string()))
            }
        }
    }
}

fn probe_codex_model_list(
    exe: &Path,
    iso_env: &BTreeMap<String, String>,
    until: Instant,
) -> Result<Vec<DiscoveredModelEntry>, AccountVaultError> {
    let raw_env: BTreeMap<String, String> = env::vars().collect();
    let clean_env = scrub_child_env(&raw_env);
    let mut cmd = Command::new(exe);
    cmd.args(["app-server", "--listen", "stdio://"])
        .env_clear()
        .envs(&clean_env)
        .envs(iso_env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut proc = ProcessGroupHandle::spawn_command(cmd, None)
        .map_err(|e| AccountVaultError::ProbeFailed(format!("spawn_codex_failed:{e}")))?;
    let res = (|| -> Result<Vec<DiscoveredModelEntry>, AccountVaultError> {
        let Some(mut stdin) = proc.take_stdin() else {
            return Err(AccountVaultError::ProbeFailed("missing_stdin".to_string()));
        };
        let Some(stdout) = proc.take_stdout() else {
            return Err(AccountVaultError::ProbeFailed("missing_stdout".to_string()));
        };
        let answers = Answers::listen(stdout, until)?;
        write_rpc_line(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "clientInfo": { "name": "studio-next", "version": "0.1.0" } }
            }),
        )?;
        let _ = read_rpc_id(&answers, 1)?;
        write_rpc_line(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "model/list",
                "params": {}
            }),
        )?;
        let resp = read_rpc_id(&answers, 2)?;
        let arr = resp
            .pointer("/result/models")
            .or_else(|| resp.pointer("/result/data"))
            .and_then(Value::as_array)
            .ok_or_else(|| {
                AccountVaultError::ProbeFailed("model_list_missing_array".to_string())
            })?;
        let mut entries = Vec::new();
        for item in arr {
            let model_id = item
                .get("id")
                .or_else(|| item.get("model"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if model_id.is_empty() {
                continue;
            }
            let display_name = item
                .get("displayName")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&model_id)
                .to_string();
            let mut efforts = Vec::new();
            if let Some(raw_efforts) = item
                .get("supportedReasoningEfforts")
                .or_else(|| item.get("supported_efforts"))
                .or_else(|| item.get("efforts"))
                .and_then(Value::as_array)
            {
                for ev in raw_efforts {
                    let s = ev
                        .as_str()
                        .or_else(|| ev.get("reasoningEffort").and_then(Value::as_str))
                        .unwrap_or("");
                    if let Ok(parsed) = parse_effort_for_context(s, false) {
                        if !efforts.contains(&parsed) {
                            efforts.push(parsed);
                        }
                    }
                }
            }
            if efforts.is_empty() {
                efforts = vec![
                    ReasoningEffort::Low,
                    ReasoningEffort::Medium,
                    ReasoningEffort::High,
                ];
            }
            efforts.sort_by_key(|e| e.rank());
            let default_effort = item
                .get("defaultReasoningEffort")
                .or_else(|| item.get("default_reasoning_level"))
                .or_else(|| item.get("default_effort"))
                .and_then(Value::as_str)
                .and_then(|s| parse_effort_for_context(s, false).ok())
                .filter(|eff| efforts.contains(eff));
            entries.push(DiscoveredModelEntry {
                model_id,
                display_name,
                supported_efforts: efforts,
                default_effort,
                effort_model_ids: BTreeMap::new(),
            });
        }
        Ok(entries)
    })();
    let _ = proc.terminate_and_reap(250);
    res
}

fn probe_acp_model_list(
    exe: &Path,
    vendor: AcpVendor,
    iso_env: &BTreeMap<String, String>,
    until: Instant,
) -> Result<Vec<DiscoveredModelEntry>, AccountVaultError> {
    let raw_env: BTreeMap<String, String> = env::vars().collect();
    let clean_env = scrub_child_env(&raw_env);
    let mut cmd = Command::new(exe);
    cmd.args(acp_launch_args(vendor))
        .env_clear()
        .envs(&clean_env)
        .envs(iso_env);
    let (mut cmd, scratch) =
        confine(&cmd, vendor).map_err(|e| AccountVaultError::ProbeFailed(e.to_string()))?;
    // Security invariant: the listing runs in an empty private folder, so no project's settings take part in it.
    let folder = scratch.path().display().to_string();
    cmd.current_dir(scratch.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut proc = ProcessGroupHandle::spawn_command(cmd, None)
        .map_err(|e| AccountVaultError::ProbeFailed(format!("spawn_acp_failed:{e}")))?;
    let res = (|| -> Result<Vec<DiscoveredModelEntry>, AccountVaultError> {
        let Some(mut stdin) = proc.take_stdin() else {
            return Err(AccountVaultError::ProbeFailed("missing_stdin".to_string()));
        };
        let Some(stdout) = proc.take_stdout() else {
            return Err(AccountVaultError::ProbeFailed("missing_stdout".to_string()));
        };
        let answers = Answers::listen(stdout, until)?;
        write_rpc_line(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": 1 }
            }),
        )?;
        let _ = read_rpc_id(&answers, 1)?;
        write_rpc_line(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "session/new",
                "params": { "cwd": folder, "mcpServers": [] }
            }),
        )?;
        let resp = read_rpc_id(&answers, 2)?;
        let arr = resp
            .pointer("/result/models/availableModels")
            .or_else(|| resp.pointer("/result/models"))
            .and_then(Value::as_array)
            .ok_or_else(|| {
                AccountVaultError::ProbeFailed("acp_available_models_missing".to_string())
            })?;
        let mut entries: Vec<DiscoveredModelEntry> = Vec::new();
        let mut grouped_index: BTreeMap<String, usize> = BTreeMap::new();
        for item in arr {
            let model_id = item
                .get("modelId")
                .or_else(|| item.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if model_id.is_empty() {
                continue;
            }
            let display_name = item
                .get("name")
                .or_else(|| item.get("displayName"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&model_id)
                .to_string();
            if let Some((base_slug, base_display, eff)) =
                split_acp_effort_variant(&model_id, &display_name)
            {
                if let Some(&idx) = grouped_index.get(&base_slug) {
                    let entry = &mut entries[idx];
                    if !entry.supported_efforts.contains(&eff) {
                        entry.supported_efforts.push(eff);
                        entry.supported_efforts.sort_by_key(|e| e.rank());
                    }
                    entry
                        .effort_model_ids
                        .insert(eff.as_str().to_string(), model_id);
                    let chosen = preferred_default_effort(&entry.supported_efforts);
                    entry.default_effort = Some(chosen);
                    if let Some(real_id) = entry.effort_model_ids.get(chosen.as_str()) {
                        entry.model_id = real_id.clone();
                    }
                } else {
                    let mut effort_model_ids = BTreeMap::new();
                    effort_model_ids.insert(eff.as_str().to_string(), model_id.clone());
                    grouped_index.insert(base_slug, entries.len());
                    entries.push(DiscoveredModelEntry {
                        model_id,
                        display_name: base_display,
                        supported_efforts: vec![eff],
                        default_effort: Some(eff),
                        effort_model_ids,
                    });
                }
                continue;
            }
            let mut efforts = Vec::new();
            if let Some(raw_efforts) = item
                .get("supportedReasoningEfforts")
                .or_else(|| item.get("supported_efforts"))
                .or_else(|| item.get("efforts"))
                .and_then(Value::as_array)
            {
                for ev in raw_efforts {
                    let s = ev
                        .as_str()
                        .or_else(|| ev.get("reasoningEffort").and_then(Value::as_str))
                        .unwrap_or("");
                    if let Ok(parsed) = parse_effort_for_context(s, false) {
                        if !efforts.contains(&parsed) {
                            efforts.push(parsed);
                        }
                    }
                }
            }
            if efforts.is_empty() {
                efforts = vec![
                    ReasoningEffort::Low,
                    ReasoningEffort::Medium,
                    ReasoningEffort::High,
                ];
            } else {
                efforts.sort_by_key(|e| e.rank());
            }
            let default_effort = item
                .get("defaultReasoningEffort")
                .or_else(|| item.get("default_reasoning_level"))
                .or_else(|| item.get("default_effort"))
                .and_then(Value::as_str)
                .and_then(|s| parse_effort_for_context(s, false).ok())
                .filter(|eff| efforts.contains(eff));
            entries.push(DiscoveredModelEntry {
                model_id,
                display_name,
                supported_efforts: efforts,
                default_effort,
                effort_model_ids: BTreeMap::new(),
            });
        }
        Ok(entries)
    })();
    let res = match res {
        Err(AccountVaultError::ProbeFailed(why)) if why == MODEL_LIST_TIMEOUT => {
            Err(AccountVaultError::ProbeFailed(why))
        }
        Err(_) if ended_in_sandbox_failure(&mut proc) => Err(AccountVaultError::ProbeFailed(
            ACP_SANDBOX_REFUSED_TO_START.to_string(),
        )),
        Err(AccountVaultError::ProbeFailed(why)) => {
            Err(AccountVaultError::ProbeFailed(blocked_startup(why)))
        }
        other => other,
    };
    let _ = proc.terminate_and_reap(250);
    res
}

fn preferred_default_effort(efforts: &[ReasoningEffort]) -> ReasoningEffort {
    if efforts.contains(&ReasoningEffort::High) {
        ReasoningEffort::High
    } else if efforts.contains(&ReasoningEffort::Medium) {
        ReasoningEffort::Medium
    } else {
        efforts.first().copied().unwrap_or(ReasoningEffort::Low)
    }
}

fn split_acp_effort_variant(
    model_id: &str,
    display_name: &str,
) -> Option<(String, String, ReasoningEffort)> {
    const DISPLAY_SUFFIXES: [(&str, ReasoningEffort); 7] = [
        ("(low)", ReasoningEffort::Low),
        ("(medium)", ReasoningEffort::Medium),
        ("(high)", ReasoningEffort::High),
        ("(xhigh)", ReasoningEffort::XHigh),
        ("(extra high)", ReasoningEffort::XHigh),
        ("(max)", ReasoningEffort::Max),
        ("(ultra)", ReasoningEffort::Ultra),
    ];
    const ALL_SLUG_SUFFIXES: [&str; 6] = ["-low", "-medium", "-high", "-xhigh", "-max", "-ultra"];
    // RATIONALE: bare "-max"/"-ultra" without parentheses can be standalone model names (e.g. qwen-max, gpt-5.1-codex-max), so only strip them when the display name has a parenthetical effort tag.
    const BARE_SLUG_SUFFIXES: [(&str, ReasoningEffort); 4] = [
        ("-low", ReasoningEffort::Low),
        ("-medium", ReasoningEffort::Medium),
        ("-high", ReasoningEffort::High),
        ("-xhigh", ReasoningEffort::XHigh),
    ];
    let trimmed_display = display_name.trim();
    let lower_display = trimmed_display.to_ascii_lowercase();
    let lower_id = model_id.to_ascii_lowercase();
    for (suffix, eff) in DISPLAY_SUFFIXES {
        if lower_display.ends_with(suffix) && trimmed_display.len() > suffix.len() {
            let base_disp = trimmed_display[..trimmed_display.len() - suffix.len()].trim();
            if !base_disp.is_empty() {
                let base_slug = ALL_SLUG_SUFFIXES
                    .iter()
                    .find_map(|s| {
                        (lower_id.ends_with(s) && model_id.len() > s.len())
                            .then(|| &model_id[..model_id.len() - s.len()])
                    })
                    .unwrap_or(model_id);
                return Some((base_slug.to_string(), base_disp.to_string(), eff));
            }
        }
    }
    for (suffix, eff) in BARE_SLUG_SUFFIXES {
        if lower_id.ends_with(suffix) && model_id.len() > suffix.len() {
            let base_slug = &model_id[..model_id.len() - suffix.len()];
            return Some((base_slug.to_string(), trimmed_display.to_string(), eff));
        }
    }
    None
}

fn probe_code(why: &str) -> Option<&'static str> {
    [
        "acp_sandbox_unavailable",
        "acp_sandbox_refused_to_start",
        "acp_sandbox_unsupported_launcher",
        "acp_sandbox_unsafe_path",
        "acp_sandbox_prepare_failed",
        ACP_SANDBOX_BLOCKED_STARTUP,
        ACP_SIGN_IN_NEEDED,
        MODEL_LIST_TIMEOUT,
        "custom_api_key_missing",
        "custom_api_key_rejected",
        "custom_api_rate_limited",
        "custom_api_models_http_error",
        "custom_api_models_bad_response",
        "estop_engaged",
    ]
    .into_iter()
    .find(|code| why.split(':').next() == Some(code))
}

fn write_rpc_line(stdin: &mut impl Write, val: &Value) -> Result<(), AccountVaultError> {
    let mut bytes =
        serde_json::to_vec(val).map_err(|e| AccountVaultError::Serialize(e.to_string()))?;
    bytes.push(b'\n');
    stdin
        .write_all(&bytes)
        .map_err(|e| AccountVaultError::Io(e.to_string()))?;
    stdin
        .flush()
        .map_err(|e| AccountVaultError::Io(e.to_string()))?;
    Ok(())
}

fn read_rpc_id(answers: &Answers, target_id: u64) -> Result<Value, AccountVaultError> {
    for _ in 0..64 {
        let line = answers.next()?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if asks_for_sign_in(trimmed) {
            return Err(AccountVaultError::ProbeFailed(
                ACP_SIGN_IN_NEEDED.to_string(),
            ));
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if val.get("id").and_then(Value::as_u64) == Some(target_id) {
            if let Some(err) = val.get("error") {
                return Err(AccountVaultError::ProbeFailed(format!("rpc_error:{err}")));
            }
            return Ok(val);
        }
    }
    Err(AccountVaultError::ProbeFailed(
        "rpc_response_id_not_found".to_string(),
    ))
}
