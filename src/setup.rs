use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::domain::{KernelError, Result};
use crate::quota::ProviderSlot;

const EMBEDDED_SKILL_MD: &str = include_str!("../skills/agent-kernel/SKILL.md");

const EMBEDDED_ADAPTERS: &[(&str, &str, bool)] = &[
    (
        "codex_adapter.sh",
        include_str!("../adapters/codex_adapter.sh"),
        true,
    ),
    (
        "agy_adapter.sh",
        include_str!("../adapters/agy_adapter.sh"),
        true,
    ),
    (
        "gemini_cli_adapter.sh",
        include_str!("../adapters/gemini_cli_adapter.sh"),
        true,
    ),
    (
        "gemini_cloud_adapter.py",
        include_str!("../adapters/gemini_cloud_adapter.py"),
        true,
    ),
    (
        "openai_compat_adapter.py",
        include_str!("../adapters/openai_compat_adapter.py"),
        true,
    ),
    (
        "cli_wrapper_template.sh",
        include_str!("../adapters/cli_wrapper_template.sh"),
        true,
    ),
];

const EMBEDDED_POLICIES: &[(&str, &str)] = &[
    (
        "investigator.md",
        include_str!("../policies/investigator.md"),
    ),
    (
        "ambiguity_hunter.md",
        include_str!("../policies/ambiguity_hunter.md"),
    ),
    (
        "verifier_designer.md",
        include_str!("../policies/verifier_designer.md"),
    ),
    ("implementer.md", include_str!("../policies/implementer.md")),
    ("reviewer.md", include_str!("../policies/reviewer.md")),
];

const DEFAULT_PROVIDERS_TEMPLATE: &str = include_str!("../providers.example.toml");

#[derive(Debug, Clone)]
pub struct SetupReport {
    pub home_dir: PathBuf,
    pub providers_path: PathBuf,
    pub detected_slots: Vec<String>,
    pub gemini_cli_detected: bool,
    pub written_files: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct ResolvedAssets {
    pub config_path: PathBuf,
    pub policies_dir: PathBuf,
    pub adapters_dir: PathBuf,
}

/// Returns the portable user config home:
/// `$AGENT_KERNEL_HOME`, `$HOME/.config/agent-kernel`, `%APPDATA%/agent-kernel`,
/// or `%USERPROFILE%/.config/agent-kernel`.
pub fn default_kernel_home() -> PathBuf {
    if let Ok(custom) = std::env::var("AGENT_KERNEL_HOME") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join(".config").join("agent-kernel");
        }
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        let trimmed = appdata.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("agent-kernel");
        }
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let trimmed = profile.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join(".config").join("agent-kernel");
        }
    }
    PathBuf::from(".agent-kernel-home")
}

fn user_home_dir() -> Option<PathBuf> {
    for var in ["HOME", "USERPROFILE"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(PathBuf::from(trimmed));
            }
        }
    }
    None
}

fn which_in_path(bin_name: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| {
        if dir.join(bin_name).is_file() {
            return true;
        }
        if cfg!(windows) {
            for ext in ["exe", "cmd", "bat"] {
                if dir.join(format!("{bin_name}.{ext}")).is_file() {
                    return true;
                }
            }
        }
        false
    })
}

fn detect_codex_available() -> bool {
    if let Ok(p) = std::env::var("CODEX_BIN") {
        if !p.trim().is_empty() && Path::new(p.trim()).is_file() {
            return true;
        }
    }
    which_in_path("codex")
        || Path::new("/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex").is_file()
}

fn detect_agy_available() -> bool {
    if let Ok(p) = std::env::var("AGY_BIN") {
        if !p.trim().is_empty() && Path::new(p.trim()).is_file() {
            return true;
        }
    }
    if which_in_path("agy") {
        return true;
    }
    std::env::var("HOME")
        .map(|h| PathBuf::from(h).join(".local/bin/agy").is_file())
        .unwrap_or(false)
}

fn detect_gemini_api_available() -> bool {
    std::env::var("GEMINI_API_KEY")
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
}

fn write_asset(path: &Path, content: &str, executable: bool, force: bool) -> Result<bool> {
    if path.exists() && !force {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| KernelError::StoreError(format!("mkdir {}: {e}", parent.display())))?;
    }
    std::fs::write(path, content)
        .map_err(|e| KernelError::StoreError(format!("write {}: {e}", path.display())))?;
    #[cfg(unix)]
    if executable {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(path)
            .map_err(|e| KernelError::StoreError(e.to_string()))?
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(path, perms)
            .map_err(|e| KernelError::StoreError(e.to_string()))?;
    }
    #[cfg(not(unix))]
    let _ = executable;
    Ok(true)
}

fn format_toml_list(items: &[&str]) -> String {
    let inner: Vec<String> = items.iter().map(|s| format!("\"{s}\"")).collect();
    format!("[{}]", inner.join(", "))
}

fn render_providers_toml(
    has_codex: bool,
    has_agy: bool,
    has_gemini_api: bool,
    has_gemini_cli: bool,
) -> String {
    if !has_codex && !has_agy && !has_gemini_api {
        return DEFAULT_PROVIDERS_TEMPLATE.to_string();
    }

    let mut out = String::new();
    out.push_str("# Auto-generated by `agent-kernel setup`\n");
    out.push_str(
        "# Edit quotas, profile_dir, or role preferences anytime without recompiling.\n\n",
    );
    out.push_str("[router]\n");
    out.push_str("max_handoffs = 2\n");
    out.push_str("max_task_token_budget = 600000\n");
    out.push_str("short_backoff_threshold_secs = 20\n");
    out.push_str("stall_timeout_secs = 180\n");
    out.push_str("reservation_ttl_secs = 60\n\n");

    if has_codex {
        out.push_str(
            r#"[[slots]]
id = "codex-local"
vendor = "openai"
model_tier = "frontier"
slot_class = "subscription"
min_jitter_ms = 800
adapter_program = "sh"
adapter_args = ["adapters/codex_adapter.sh"]
profile_dir = "~/.codex"
context_window_tokens = 200000
capabilities = ["coding", "reasoning", "architecture", "local_shell"]
max_concurrency = 1
priority_reserve_pct = 20
soft_window_hours = 5
soft_window_max_tokens = 400000

"#,
        );
    }

    if has_agy {
        out.push_str(
            r#"[[slots]]
id = "antigravity-local"
vendor = "antigravity"
model_tier = "frontier"
slot_class = "subscription"
min_jitter_ms = 800
adapter_program = "sh"
adapter_args = ["adapters/agy_adapter.sh"]
profile_dir = "~/.gemini/antigravity"
context_window_tokens = 256000
capabilities = ["coding", "investigate", "verify", "local_shell", "browser_runtime"]
max_concurrency = 2
priority_reserve_pct = 20
soft_window_hours = 5
soft_window_max_tokens = 500000

"#,
        );
    }

    if has_gemini_api {
        out.push_str(
            r#"[[slots]]
id = "gemini-cloud"
vendor = "google"
model_tier = "frontier"
slot_class = "api_payg"
adapter_program = "python3"
adapter_args = ["adapters/gemini_cloud_adapter.py"]
context_window_tokens = 1000000
capabilities = ["long_context", "investigate", "review", "ambiguity", "cloud_patch_proposal"]
max_concurrency = 6
priority_reserve_pct = 15
soft_window_hours = 24
soft_window_max_tokens = 2000000

"#,
        );
    } else if has_gemini_cli {
        out.push_str(
            "# Local `gemini` CLI was detected, but GEMINI_API_KEY is unset.\n\
             # To enable `gemini-cloud`, export GEMINI_API_KEY=... or configure ~/.gemini/settings.json\n\
             # and swap in `adapters/gemini_cli_adapter.sh`.\n\n",
        );
    }

    let mut impl_prefer: Vec<&str> = Vec::new();
    if has_codex {
        impl_prefer.push("codex-local");
    }
    if has_agy {
        impl_prefer.push("antigravity-local");
    }

    let mut read_prefer: Vec<&str> = Vec::new();
    if has_gemini_api {
        read_prefer.push("gemini-cloud");
    }
    if has_agy {
        read_prefer.push("antigravity-local");
    }
    if has_codex {
        read_prefer.push("codex-local");
    }

    let allow_sub_for_investigate = !has_gemini_api;
    let impl_pin_line = if has_codex && !has_agy {
        "mode = \"pin\"\npin = \"openai\"\n".to_string()
    } else if has_agy && !has_codex {
        "mode = \"pin\"\npin = \"antigravity\"\n".to_string()
    } else {
        "mode = \"auto\"\n".to_string()
    };

    out.push_str(&format!(
        "[roles.investigate]\n\
         mode = \"auto\"\n\
         allow_subscription_slots = {allow_sub_for_investigate}\n\
         allow_downgrade = true\n\
         required_tier = \"standard\"\n\
         prefer = {}\n\n",
        format_toml_list(&read_prefer)
    ));
    out.push_str(&format!(
        "[roles.repro]\n\
         mode = \"auto\"\n\
         allow_subscription_slots = true\n\
         allow_downgrade = true\n\
         required_tier = \"standard\"\n\
         prefer = {}\n\n",
        format_toml_list(&read_prefer)
    ));
    out.push_str(&format!(
        "[roles.implement]\n\
         {impl_pin_line}\
         failover_mode = \"peer_tier_failover\"\n\
         allow_subscription_slots = true\n\
         allow_downgrade = false\n\
         required_tier = \"frontier\"\n\
         prefer = {}\n\n",
        format_toml_list(&impl_prefer)
    ));
    out.push_str(&format!(
        "[roles.ambiguity_hunter]\n\
         mode = \"auto\"\n\
         allow_subscription_slots = true\n\
         allow_downgrade = false\n\
         required_tier = \"frontier\"\n\
         avoid_same_vendor_as = \"implement\"\n\
         prefer = {}\n\n",
        format_toml_list(&read_prefer)
    ));
    out.push_str(&format!(
        "[roles.verifier_design]\n\
         mode = \"auto\"\n\
         allow_subscription_slots = true\n\
         allow_downgrade = false\n\
         required_tier = \"frontier\"\n\
         avoid_same_vendor_as = \"implement\"\n\
         prefer = {}\n\n",
        format_toml_list(&read_prefer)
    ));
    out.push_str(&format!(
        "[roles.semantic_review]\n\
         mode = \"auto\"\n\
         allow_subscription_slots = true\n\
         allow_downgrade = false\n\
         required_tier = \"frontier\"\n\
         avoid_same_vendor_as = \"implement\"\n\
         prefer = {}\n",
        format_toml_list(&read_prefer)
    ));

    out
}

/// Extracts portable adapters, policies, and auto-detected `providers.toml`
/// into `$AGENT_KERNEL_HOME` (or `~/.config/agent-kernel`).
pub fn run_setup(target_dir: Option<PathBuf>, force: bool) -> Result<SetupReport> {
    let custom_target = target_dir.is_some();
    let home_dir = target_dir.unwrap_or_else(default_kernel_home);
    let adapters_dir = home_dir.join("adapters");
    let policies_dir = home_dir.join("policies");
    let skill_dir = home_dir.join("skills").join("agent-kernel");
    std::fs::create_dir_all(&adapters_dir)
        .map_err(|e| KernelError::StoreError(format!("mkdir {}: {e}", adapters_dir.display())))?;
    std::fs::create_dir_all(&policies_dir)
        .map_err(|e| KernelError::StoreError(format!("mkdir {}: {e}", policies_dir.display())))?;
    std::fs::create_dir_all(&skill_dir)
        .map_err(|e| KernelError::StoreError(format!("mkdir {}: {e}", skill_dir.display())))?;

    let mut written_files = Vec::new();
    for (name, content, executable) in EMBEDDED_ADAPTERS {
        let p = adapters_dir.join(name);
        if write_asset(&p, content, *executable, force)? {
            written_files.push(p);
        }
    }
    for (name, content) in EMBEDDED_POLICIES {
        let p = policies_dir.join(name);
        if write_asset(&p, content, false, force)? {
            written_files.push(p);
        }
    }
    let skill_path = skill_dir.join("SKILL.md");
    if write_asset(&skill_path, EMBEDDED_SKILL_MD, false, force)? {
        written_files.push(skill_path);
    }

    if !custom_target {
        if let Some(home) = user_home_dir() {
            let agents_skill_dir = home.join(".agents").join("skills").join("agent-kernel");
            if std::fs::create_dir_all(&agents_skill_dir).is_ok() {
                let global_skill = agents_skill_dir.join("SKILL.md");
                if let Ok(true) = write_asset(&global_skill, EMBEDDED_SKILL_MD, false, force) {
                    written_files.push(global_skill);
                }
            }
        }
    }

    let has_codex = detect_codex_available();
    let has_agy = detect_agy_available();
    let has_gemini_api = detect_gemini_api_available();
    let has_gemini_cli = which_in_path("gemini");

    let mut detected_slots = Vec::new();
    if has_codex {
        detected_slots.push("codex-local".to_string());
    }
    if has_agy {
        detected_slots.push("antigravity-local".to_string());
    }
    if has_gemini_api {
        detected_slots.push("gemini-cloud".to_string());
    }

    let providers_path = home_dir.join("providers.toml");
    let toml_text = render_providers_toml(has_codex, has_agy, has_gemini_api, has_gemini_cli);
    if write_asset(&providers_path, &toml_text, false, force)? {
        written_files.push(providers_path.clone());
    }

    Ok(SetupReport {
        home_dir,
        providers_path,
        detected_slots,
        gemini_cli_detected: has_gemini_cli,
        written_files,
    })
}

/// Resolves config, policies, and adapters in strict portable precedence:
/// `--config` -> `<repo>/.agent-kernel/providers.toml` -> `<kernel_home>/providers.toml`
/// -> `<exe_dir>/providers.example.toml` -> dev repo `providers.example.toml`.
pub fn resolve_runtime_assets(
    explicit_config: Option<&Path>,
    repo_path: &Path,
) -> Result<ResolvedAssets> {
    let home_dir = default_kernel_home();

    let config_path = if let Some(p) = explicit_config {
        if !p.exists() {
            return Err(KernelError::StoreError(format!(
                "explicit --config file does not exist: {}",
                p.display()
            )));
        }
        p.to_path_buf()
    } else {
        let repo_cfg = repo_path.join(".agent-kernel").join("providers.toml");
        let home_cfg = home_dir.join("providers.toml");
        let exe_cfg = std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|d| d.join("providers.example.toml")));
        let dev_cfg = Path::new(env!("CARGO_MANIFEST_DIR")).join("providers.example.toml");

        if repo_cfg.exists() {
            repo_cfg
        } else if home_cfg.exists() {
            home_cfg
        } else if exe_cfg.as_ref().is_some_and(|p| p.exists()) {
            exe_cfg.expect("checked exists")
        } else if dev_cfg.exists() {
            dev_cfg
        } else {
            return Err(KernelError::StoreError(
                "no providers.toml found; run `agent-kernel setup` first or pass --config <path>"
                    .into(),
            ));
        }
    };

    let config_dir = config_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| home_dir.clone());
    let dev_root = Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf();

    let policies_dir = if config_dir.join("policies").is_dir() {
        config_dir.join("policies")
    } else if home_dir.join("policies").is_dir() {
        home_dir.join("policies")
    } else if dev_root.join("policies").is_dir() {
        dev_root.join("policies")
    } else {
        config_dir.join("policies")
    };

    let adapters_dir = if config_dir.join("adapters").is_dir() {
        config_dir
    } else if home_dir.join("adapters").is_dir() {
        home_dir
    } else if dev_root.join("adapters").is_dir() {
        dev_root
    } else {
        config_dir
    };

    Ok(ResolvedAssets {
        config_path,
        policies_dir,
        adapters_dir,
    })
}

/// Rewrites relative adapter script paths in `ProviderSlot.adapter_args[0]` to
/// resolved absolute paths so workers spawn reliably from any working directory.
pub fn resolve_slot_adapter_paths(slots: &mut [ProviderSlot], assets: &ResolvedAssets) {
    let config_dir = assets
        .config_path
        .parent()
        .unwrap_or(&assets.adapters_dir)
        .to_path_buf();
    let home_dir = default_kernel_home();
    let dev_root = Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf();

    for slot in slots {
        if let Some(first_arg) = slot.adapter_args.first_mut() {
            let rel = PathBuf::from(&*first_arg);
            if rel.is_relative() {
                for base in [&config_dir, &assets.adapters_dir, &home_dir, &dev_root] {
                    let candidate = base.join(&rel);
                    if candidate.exists() {
                        *first_arg = candidate.display().to_string();
                        break;
                    }
                }
            }
        }
    }
}

/// Detects a sensible project test command when `--test-cmd` is omitted.
pub fn detect_default_test_cmd(repo_path: &Path) -> Option<String> {
    if repo_path.join("Cargo.toml").is_file() {
        Some("cargo test".to_string())
    } else if repo_path.join("package.json").is_file() {
        Some("npm test".to_string())
    } else if repo_path.join("go.mod").is_file() {
        Some("go test ./...".to_string())
    } else if repo_path.join("pyproject.toml").is_file() || repo_path.join("pytest.ini").is_file() {
        Some("pytest".to_string())
    } else if repo_path.join("test_calc.py").is_file() {
        Some("python3 test_calc.py".to_string())
    } else {
        None
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ProjectRegistry {
    projects: Vec<String>,
}

/// Registers a repository path in `<kernel_home>/projects.json` (most-recent first)
/// and returns the deduplicated list of registered project paths.
pub fn register_project(repo_path: &Path) -> Vec<String> {
    register_project_in(&default_kernel_home(), repo_path)
}

/// Lists known registered repositories that still exist on disk.
pub fn list_registered_projects() -> Vec<String> {
    list_registered_projects_in(&default_kernel_home())
}

pub fn register_project_in(home_dir: &Path, repo_path: &Path) -> Vec<String> {
    let canonical = repo_path
        .canonicalize()
        .unwrap_or_else(|_| repo_path.to_path_buf())
        .display()
        .to_string();
    let mut projects = list_registered_projects_in(home_dir);
    projects.retain(|p| p != &canonical);
    projects.insert(0, canonical);
    projects.truncate(20);

    let _ = std::fs::create_dir_all(home_dir);
    let registry_path = home_dir.join("projects.json");
    if let Ok(json) = serde_json::to_string_pretty(&ProjectRegistry {
        projects: projects.clone(),
    }) {
        let _ = std::fs::write(registry_path, json);
    }
    projects
}

pub fn list_registered_projects_in(home_dir: &Path) -> Vec<String> {
    let registry_path = home_dir.join("projects.json");
    let Ok(raw) = std::fs::read_to_string(registry_path) else {
        return Vec::new();
    };
    let Ok(parsed) = serde_json::from_str::<ProjectRegistry>(&raw) else {
        return Vec::new();
    };
    parsed
        .projects
        .into_iter()
        .filter(|p| Path::new(p).is_dir())
        .collect()
}
