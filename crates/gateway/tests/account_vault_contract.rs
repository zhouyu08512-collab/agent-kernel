use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use studio_gateway::account_vault::{
    AccountVault, AccountVendor, CreateAccountRequest, DiscoveredModelEntry, LoginMode,
    UpdateAccountRequest,
};
use studio_gateway::custom_api_adapter::{CustomApiDialect, CustomApiProfileConfig};
use studio_gateway::live_adapters::OfficialCliInventory;
use studio_seams::{parse_effort_for_context, ReasoningEffort, ReasoningEffortError};

fn unique_tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = PathBuf::from(format!(
        "/tmp/sn-acct-vault-{tag}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn write_mock_script(dir: &std::path::Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, body).expect("write mock");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod mock");
    path
}

// OS-INVARIANT: macOS `python3` is a launcher that starts a second program, and the sandbox refuses that, so a confined fake names the real interpreter.
fn confined_python(script: &str) -> String {
    static REAL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let real = REAL.get_or_init(|| {
        let ask = "import os,subprocess;print(subprocess.check_output(['/bin/ps','-o','comm=','-p',str(os.getpid())]).decode())";
        let out = std::process::Command::new("python3")
            .args(["-c", ask])
            .output()
            .expect("python3");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    });
    script.replacen("#!/usr/bin/env python3", &format!("#!{real}"), 1)
}

#[test]
fn contract_account_vault_positive_clean_start_zero_accounts_isolation_and_real_model_list() {
    let tmp = unique_tmp_dir("pos");
    let mut vault = AccountVault::open(&tmp).expect("open clean vault");
    assert!(vault.list_accounts().is_empty());
    assert_eq!(vault.external_cli_invocations(), 0);

    let codex_view = vault
        .create_account(
            CreateAccountRequest {
                slot_id: "codex-work".to_string(),
                label: "Codex Work".to_string(),
                vendor: AccountVendor::Codex,
                use_default_host_home: false,
                custom_api: None,
                api_key: None,
            },
            1000,
        )
        .expect("create codex");
    assert!(codex_view.codex_config_file_store_verified);
    let codex_cfg = PathBuf::from(&codex_view.profile_dir).join("config.toml");
    assert_eq!(
        fs::metadata(&codex_cfg).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(fs::read_to_string(&codex_cfg)
        .unwrap()
        .contains("cli_auth_credentials_store = \"file\""));

    let agy_view = vault
        .create_account(
            CreateAccountRequest {
                slot_id: "agy-alt".to_string(),
                label: "AGY Alt".to_string(),
                vendor: AccountVendor::Antigravity,
                use_default_host_home: false,
                custom_api: None,
                api_key: None,
            },
            1001,
        )
        .expect("create agy");
    let agy_rec = vault.get_record("agy-alt").unwrap();
    let agy_env = vault.isolation_env_for(&agy_rec);
    assert_eq!(
        agy_env.get("AGY_PROFILE").map(String::as_str),
        Some("agy-alt")
    );
    assert!(agy_env.contains_key("HOME"));
    assert!(agy_env.contains_key("GIT_CONFIG_GLOBAL"));
    assert!(agy_view
        .isolation_env_keys
        .contains(&"AGY_PROFILE".to_string()));
    #[cfg(target_os = "macos")]
    {
        assert!(agy_view.isolated_keychain_ready);
        let agy_home = PathBuf::from(agy_env.get("HOME").unwrap());
        let kc_path = agy_home.join("Library/Keychains/slot.keychain-db");
        let plist_path = agy_home.join("Library/Preferences/com.apple.security.plist");
        assert!(kc_path.is_file());
        assert!(plist_path.is_file());
        let pw_path = agy_rec.profile_dir.join("keychain_passphrase");
        assert_eq!(
            fs::metadata(&pw_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let pw_val = fs::read_to_string(&pw_path).unwrap();
        assert!(!serde_json::to_string(&agy_view)
            .unwrap()
            .contains(pw_val.trim()));
        assert!(!fs::read_to_string(tmp.join("accounts/accounts.json"))
            .unwrap()
            .contains(pw_val.trim()));

        let host_def_before = std::process::Command::new("/usr/bin/security")
            .arg("default-keychain")
            .output()
            .unwrap();
        let slot_def = std::process::Command::new("/usr/bin/security")
            .arg("default-keychain")
            .env("HOME", &agy_home)
            .output()
            .unwrap();
        assert!(slot_def.status.success());
        assert!(String::from_utf8_lossy(&slot_def.stdout).contains("slot.keychain-db"));

        let lock_res = std::process::Command::new("/usr/bin/security")
            .args(["lock-keychain", &kc_path.display().to_string()])
            .env("HOME", &agy_home)
            .status()
            .unwrap();
        assert!(lock_res.success());
        vault
            .ensure_isolated_keychain_unlocked(&agy_rec)
            .expect("unlock isolated slot.keychain-db after lock");

        let add_res = std::process::Command::new("/usr/bin/security")
            .args([
                "add-generic-password",
                "-a",
                "sn-bug-005",
                "-s",
                "antigravity-unified-test",
                "-w",
                "isolated-only-token",
                "-U",
            ])
            .env("HOME", &agy_home)
            .status()
            .unwrap();
        assert!(add_res.success());
        let dump = std::process::Command::new("/usr/bin/security")
            .args(["dump-keychain", &kc_path.display().to_string()])
            .env("HOME", &agy_home)
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&dump.stdout).contains("antigravity-unified-test"));

        let host_def_after = std::process::Command::new("/usr/bin/security")
            .arg("default-keychain")
            .output()
            .unwrap();
        assert_eq!(host_def_before.stdout, host_def_after.stdout);
    }

    let claude_view = vault
        .create_account(
            CreateAccountRequest {
                slot_id: "claude-team".to_string(),
                label: "Claude Team".to_string(),
                vendor: AccountVendor::Claude,
                use_default_host_home: false,
                custom_api: None,
                api_key: None,
            },
            1002,
        )
        .expect("create claude");
    let claude_model_ids: Vec<&str> = claude_view
        .discovered_models
        .iter()
        .map(|m| m.model_id.as_str())
        .collect();
    assert_eq!(
        claude_model_ids,
        vec!["claude-sonnet-4-5", "claude-opus-4-1", "claude-haiku-4-5"]
    );
    let claude_rec = vault.get_record("claude-team").unwrap();
    assert!(vault
        .isolation_env_for(&claude_rec)
        .contains_key("CLAUDE_CONFIG_DIR"));

    let secret = "sk-vault-super-secret-0600-key";
    let custom_view = vault
        .create_account(
            CreateAccountRequest {
                slot_id: "openai-paid".to_string(),
                label: "OpenAI Paid".to_string(),
                vendor: AccountVendor::CustomApi,
                use_default_host_home: false,
                custom_api: Some(CustomApiProfileConfig {
                    slot_id: "openai-paid".to_string(),
                    dialect: CustomApiDialect::OpenAiCompat,
                    endpoint_url: "https://api.openai.com/v1/chat/completions".to_string(),
                    target_host: "api.openai.com".to_string(),
                    model_id: "gpt-6-luna".to_string(),
                }),
                api_key: Some(secret.to_string()),
            },
            1003,
        )
        .expect("create custom_api");
    assert!(custom_view.has_api_key);
    assert_eq!(custom_view.key_file_mode.as_deref(), Some("0600"));
    assert!(!serde_json::to_string(&custom_view)
        .unwrap()
        .contains(secret));
    let manifest_raw = fs::read_to_string(tmp.join("accounts/accounts.json")).unwrap();
    assert!(!manifest_raw.contains(secret));

    assert_eq!(vault.external_cli_invocations(), 0);

    let inv = OfficialCliInventory::discover();
    let plan_browser = vault
        .plan_official_login("codex-work", LoginMode::Browser, &inv)
        .expect("browser plan");
    assert!(plan_browser.shell_hint.contains("CODEX_HOME="));
    let plan_device = vault
        .plan_official_login("codex-work", LoginMode::DeviceCode, &inv)
        .expect("device plan");
    assert!(plan_device.args.contains(&"--device-auth".to_string()));
    let plan_term = vault
        .plan_official_login("codex-work", LoginMode::Terminal, &inv)
        .expect("terminal plan");
    assert_eq!(plan_term.mode, LoginMode::Terminal);

    let agy_browser = vault
        .plan_official_login("agy-alt", LoginMode::Browser, &inv)
        .expect("agy browser plan");
    assert_eq!(agy_browser.args, vec!["login".to_string()]);
    let agy_device = vault
        .plan_official_login("agy-alt", LoginMode::DeviceCode, &inv)
        .expect("agy device plan");
    assert_eq!(
        agy_device.args,
        vec!["login".to_string(), "--no-browser".to_string()]
    );

    let codex_mock = write_mock_script(
        &tmp,
        "mock_codex_models.py",
        &format!(
            r#"#!/usr/bin/env python3
import json, os, sys
assert os.environ.get("CODEX_HOME") == {:?}
for raw in sys.stdin:
    msg = json.loads(raw)
    mid = msg.get("id")
    m = msg.get("method")
    if m == "initialize":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"ok":True}}}}), flush=True)
    elif m == "model/list":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"models":[{{"id":"gpt-6-luna","displayName":"GPT-6 Luna","supportedReasoningEfforts":["low","medium","high","max","persistent"]}}]}}}}), flush=True)
"#,
            codex_view.profile_dir
        ),
    );
    let models = vault
        .refresh_models("codex-work", &inv, Some(&codex_mock), 2000)
        .expect("codex model/list");
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].model_id, "gpt-6-luna");
    assert_eq!(
        models[0].supported_efforts,
        vec![
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Max
        ]
    );

    let agy_mock = write_mock_script(
        &tmp,
        "mock_agy_models.py",
        &confined_python(
            r#"#!/usr/bin/env python3
import json, os, sys
assert os.environ.get("AGY_PROFILE") == "agy-alt"
for raw in sys.stdin:
    msg = json.loads(raw)
    mid = msg.get("id")
    m = msg.get("method")
    if m == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"ok":True}}), flush=True)
    elif m == "session/new":
        assert msg["params"] == {"cwd": os.getcwd(), "mcpServers": []} and not os.listdir()
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"models":{"availableModels":[{"modelId":"gemini-3-pro","name":"Gemini 3 Pro"}]}}}), flush=True)
"#,
        ),
    );
    let agy_models = vault
        .refresh_models("agy-alt", &inv, Some(&agy_mock), 2001)
        .expect("acp model/list");
    assert_eq!(agy_models[0].model_id, "gemini-3-pro");
    assert_eq!(vault.external_cli_invocations(), 2);

    assert!(vault.delete_account("codex-work").unwrap());
    assert!(vault.get_record("codex-work").is_none());

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn contract_account_vault_negative_rejects_bad_slot_duplicate_unlisted_host_and_persistent_effort()
{
    let tmp = unique_tmp_dir("neg");
    let mut vault = AccountVault::open(&tmp).expect("open vault");

    assert!(vault
        .create_account(
            CreateAccountRequest {
                slot_id: "../escape".to_string(),
                label: "bad".to_string(),
                vendor: AccountVendor::Codex,
                use_default_host_home: false,
                custom_api: None,
                api_key: None,
            },
            1000
        )
        .is_err());

    vault
        .create_account(
            CreateAccountRequest {
                slot_id: "dup-slot".to_string(),
                label: "ok".to_string(),
                vendor: AccountVendor::Codex,
                use_default_host_home: false,
                custom_api: None,
                api_key: None,
            },
            1001,
        )
        .expect("first create");
    assert!(vault
        .create_account(
            CreateAccountRequest {
                slot_id: "dup-slot".to_string(),
                label: "dup".to_string(),
                vendor: AccountVendor::Codex,
                use_default_host_home: false,
                custom_api: None,
                api_key: None,
            },
            1002
        )
        .is_err());

    // User-configured HTTPS remote hosts (e.g. OpenRouter / DeepSeek) are accepted by AccountVault::open
    // and added to effective_allowlisted_hosts(), while SSRF metadata targets and insecure http:// remain rejected.
    let openrouter = vault
        .create_account(
            CreateAccountRequest {
                slot_id: "openrouter-1".to_string(),
                label: "OpenRouter".to_string(),
                vendor: AccountVendor::CustomApi,
                use_default_host_home: false,
                custom_api: Some(CustomApiProfileConfig {
                    slot_id: "openrouter-1".to_string(),
                    dialect: CustomApiDialect::OpenAiCompat,
                    endpoint_url: "https://openrouter.ai/api/v1/chat/completions".to_string(),
                    target_host: "openrouter.ai".to_string(),
                    model_id: "anthropic/claude-sonnet-4.5".to_string(),
                }),
                api_key: Some("sk-or-test-123456".to_string()),
            },
            1002,
        )
        .expect("user-configured HTTPS custom API host allowed");
    assert_eq!(
        openrouter.custom_api.as_ref().unwrap().target_host,
        "openrouter.ai"
    );
    assert!(vault
        .effective_allowlisted_hosts()
        .iter()
        .any(|h| h == "openrouter.ai"));

    for (slot_id, endpoint_url, target_host) in [
        (
            "ssrf-aws",
            "https://169.254.169.254/latest/meta-data",
            "169.254.169.254",
        ),
        (
            "ssrf-gcp",
            "https://metadata.google.internal/v1",
            "metadata.google.internal",
        ),
        (
            "insecure-http",
            "http://api.deepseek.com/v1/chat/completions",
            "api.deepseek.com",
        ),
    ] {
        assert_eq!(
            vault
                .create_account(
                    CreateAccountRequest {
                        slot_id: slot_id.to_string(),
                        label: "bad".to_string(),
                        vendor: AccountVendor::CustomApi,
                        use_default_host_home: false,
                        custom_api: Some(CustomApiProfileConfig {
                            slot_id: slot_id.to_string(),
                            dialect: CustomApiDialect::OpenAiCompat,
                            endpoint_url: endpoint_url.to_string(),
                            target_host: target_host.to_string(),
                            model_id: "gpt-5.3-codex".to_string(),
                        }),
                        api_key: Some("sk-bad".to_string()),
                    },
                    1003,
                )
                .unwrap_err()
                .code(),
            "invalid_custom_api_profile",
            "{slot_id}"
        );
    }

    // Explicit allowlist vaults (open_with_allowlist) still reject unlisted hosts.
    let tmp_strict = unique_tmp_dir("neg-strict");
    let mut strict_vault =
        AccountVault::open_with_allowlist(&tmp_strict, vec!["api.openai.com".to_string()])
            .expect("open strict vault");
    assert_eq!(
        strict_vault
            .create_account(
                CreateAccountRequest {
                    slot_id: "bad-host".to_string(),
                    label: "evil".to_string(),
                    vendor: AccountVendor::CustomApi,
                    use_default_host_home: false,
                    custom_api: Some(CustomApiProfileConfig {
                        slot_id: "bad-host".to_string(),
                        dialect: CustomApiDialect::OpenAiCompat,
                        endpoint_url: "https://evil.example/v1/chat/completions".to_string(),
                        target_host: "evil.example".to_string(),
                        model_id: "gpt-5.3-codex".to_string(),
                    }),
                    api_key: Some("sk-evil".to_string()),
                },
                1003
            )
            .unwrap_err()
            .code(),
        "egress_host_not_allowlisted"
    );
    let _ = fs::remove_dir_all(&tmp_strict);

    assert_eq!(
        vault
            .create_account(
                CreateAccountRequest {
                    slot_id: "spoof-host".to_string(),
                    label: "spoof".to_string(),
                    vendor: AccountVendor::CustomApi,
                    use_default_host_home: false,
                    custom_api: Some(CustomApiProfileConfig {
                        slot_id: "spoof-host".to_string(),
                        dialect: CustomApiDialect::OpenAiCompat,
                        endpoint_url: "https://api.openai.com@evil.example/v1/chat/completions"
                            .to_string(),
                        target_host: "api.openai.com".to_string(),
                        model_id: "gpt-6-luna".to_string(),
                    }),
                    api_key: Some("sk-spoof".to_string()),
                },
                1004
            )
            .unwrap_err()
            .code(),
        "invalid_custom_api_profile"
    );

    vault
        .create_account(
            CreateAccountRequest {
                slot_id: "custom-no-login".to_string(),
                label: "custom".to_string(),
                vendor: AccountVendor::CustomApi,
                use_default_host_home: false,
                custom_api: Some(CustomApiProfileConfig {
                    slot_id: "custom-no-login".to_string(),
                    dialect: CustomApiDialect::OpenAiCompat,
                    endpoint_url: "https://api.openai.com/v1/chat/completions".to_string(),
                    target_host: "api.openai.com".to_string(),
                    model_id: "gpt-6-luna".to_string(),
                }),
                api_key: Some("sk-ok".to_string()),
            },
            1005,
        )
        .expect("custom ok");
    let inv = OfficialCliInventory::discover();
    assert_eq!(
        vault
            .plan_official_login("custom-no-login", LoginMode::Browser, &inv)
            .unwrap_err()
            .code(),
        "login_not_applicable"
    );

    assert_eq!(
        parse_effort_for_context("persistent", true),
        Err(ReasoningEffortError::UnattendedPersistentForbidden)
    );
    assert_eq!(
        parse_effort_for_context("persistent", false),
        Err(ReasoningEffortError::PersistentForbidden)
    );
    assert_eq!(
        parse_effort_for_context("max", true),
        Err(ReasoningEffortError::UnattendedExceedsHighCap)
    );
    assert_eq!(
        parse_effort_for_context("max", false),
        Ok(ReasoningEffort::Max)
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn contract_account_vault_negative_model_list_says_why_the_sandboxed_program_gave_nothing() {
    let tmp = unique_tmp_dir("probe-neg");
    let mut vault = AccountVault::open(&tmp).expect("open vault");
    for (slot, vendor) in [
        ("agy-x", AccountVendor::Antigravity),
        ("gem-x", AccountVendor::Gemini),
    ] {
        vault
            .create_account(
                CreateAccountRequest {
                    slot_id: slot.to_string(),
                    label: slot.to_string(),
                    vendor,
                    use_default_host_home: false,
                    custom_api: None,
                    api_key: None,
                },
                1000,
            )
            .expect("create");
    }
    let inv = OfficialCliInventory::discover();
    let answers = |error: &str| {
        confined_python(&format!(
            r#"#!/usr/bin/env python3
import json, sys
for raw in sys.stdin:
    msg = json.loads(raw)
    body = {{"result": {{}}}} if msg["method"] == "initialize" else {{"error": {error}}}
    print(json.dumps({{"jsonrpc":"2.0","id":msg["id"],**body}}), flush=True)
"#
        ))
    };
    let prompt = confined_python(
        "#!/usr/bin/env python3\nimport time\nprint('Please visit the following URL to authorize the application:', flush=True)\ntime.sleep(60)\n",
    );
    for (slot, script, code) in [
        (
            "agy-x",
            answers(r#"{"code": -32000, "message": "Authentication required"}"#),
            "acp_sign_in_needed",
        ),
        ("gem-x", prompt, "acp_sign_in_needed"),
        (
            "gem-x",
            answers(r#"{"code": -32603, "message": "spawn sh EACCES"}"#),
            "acp_sandbox_blocked_startup",
        ),
        (
            "gem-x",
            "#!/bin/sh\necho ran > ran\n".to_string(),
            "acp_sandbox_unsupported_launcher",
        ),
        (
            "agy-x",
            answers(r#"{"code": -32603, "message": "quota"}"#),
            "model_discovery_probe_failed",
        ),
    ] {
        let program = write_mock_script(&tmp, "vendor.py", &script);
        let err = vault
            .refresh_models(slot, &inv, Some(&program), 2000)
            .unwrap_err();
        assert_eq!(err.code(), code, "{err:?}");
    }
    assert!(!tmp.join("ran").exists());
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn contract_account_vault_negative_a_silent_program_is_stopped_and_a_replaced_account_keeps_its_own_list(
) {
    let tmp = unique_tmp_dir("silent");
    let mut vault = AccountVault::open(&tmp).unwrap();
    let account = |label: &str| CreateAccountRequest {
        slot_id: "work".to_string(),
        label: label.to_string(),
        vendor: AccountVendor::Codex,
        use_default_host_home: false,
        custom_api: None,
        api_key: None,
    };
    vault.create_account(account("first"), 1000).unwrap();
    let inv = OfficialCliInventory::discover();
    // RATIONALE: the helper keeps the output open, so the end of the program alone would not end the wait.
    let pids = tmp.join("pids");
    let silent = write_mock_script(
        &tmp,
        "silent.sh",
        &format!(
            "#!/bin/sh\n[ \"$1\" = warm ] && exit 0\n/bin/sleep 60 &\necho $$ $! > {}\nread line\necho '{{\"id\":1,\"result\":{{}}}}'\nwait\n",
            pids.display()
        ),
    );
    // OS-INVARIANT: macOS checks a new program the first time it runs, which can outlast the wait below on a busy machine.
    let warm = std::process::Command::new(&silent).arg("warm").status();
    assert!(warm.unwrap().success());
    let probe = vault
        .prepare_model_refresh("work", &inv, Some(&silent))
        .unwrap();
    let twice = vault.prepare_model_refresh("work", &inv, Some(&silent));
    assert_eq!(twice.unwrap_err().code(), "model_refresh_running");
    let began = std::time::Instant::now();
    let err = probe
        .run(std::time::Duration::from_millis(700))
        .unwrap_err();
    assert_eq!(err.code(), "model_list_timeout");
    let took = began.elapsed().as_millis();
    assert!((700..5000).contains(&took), "{took} ms");
    for pid in fs::read_to_string(&pids).unwrap().split_whitespace() {
        let alive = std::process::Command::new("/bin/kill")
            .args(["-0", pid])
            .output()
            .unwrap();
        assert!(!alive.status.success(), "{pid} is still running");
    }

    assert!(vault.delete_account("work").unwrap());
    let found = vec![DiscoveredModelEntry {
        model_id: "old".to_string(),
        display_name: "old".to_string(),
        supported_efforts: vec![],
        default_effort: None,
        effort_model_ids: Default::default(),
    }];
    assert_eq!(
        vault.store_models(&probe, &found, 2000).unwrap_err().code(),
        "account_slot_not_found"
    );
    vault.create_account(account("second"), 3000).unwrap();
    assert!(vault.store_models(&probe, &found, 3001).is_err());
    assert!(vault.list_accounts()[0].discovered_models.is_empty());
    drop(probe);
    assert!(vault
        .prepare_model_refresh("work", &inv, Some(&silent))
        .is_ok());
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn contract_account_vault_positive_host_default_and_update_account() {
    let tmp = unique_tmp_dir("host-upd");
    let mut vault = AccountVault::open(&tmp).expect("open vault");

    for (slot_id, vendor) in [
        ("codex-local", AccountVendor::Codex),
        ("agy-local", AccountVendor::Antigravity),
        ("claude-local", AccountVendor::Claude),
        ("gemini-local", AccountVendor::Gemini),
    ] {
        let view = vault
            .create_account(
                CreateAccountRequest {
                    slot_id: slot_id.to_string(),
                    label: format!("{slot_id} Label"),
                    vendor,
                    use_default_host_home: true,
                    custom_api: None,
                    api_key: None,
                },
                1000,
            )
            .expect("create host-default slot");
        assert!(view.use_default_host_home);
        assert!(view.isolation_env_keys.is_empty());
        assert!(!view.codex_config_file_store_verified);
        assert!(!view.isolated_keychain_ready);
        let rec = vault.get_record(slot_id).unwrap();
        assert!(vault.isolation_env_for(&rec).is_empty());
    }

    let renamed = vault
        .update_account(
            "codex-local",
            UpdateAccountRequest {
                label: Some("Primary Codex".to_string()),
                custom_api: None,
                api_key: None,
            },
        )
        .expect("rename slot");
    assert_eq!(renamed.label, "Primary Codex");

    let initial_secret = "sk-initial-0600-keep-secret";
    let rotated_secret = "sk-rotated-0600-new-secret";
    vault
        .create_account(
            CreateAccountRequest {
                slot_id: "api-1".to_string(),
                label: "API 1".to_string(),
                vendor: AccountVendor::CustomApi,
                use_default_host_home: false,
                custom_api: Some(CustomApiProfileConfig {
                    slot_id: "api-1".to_string(),
                    dialect: CustomApiDialect::OpenAiCompat,
                    endpoint_url: "https://api.openai.com/v1/chat/completions".to_string(),
                    target_host: "api.openai.com".to_string(),
                    model_id: "gpt-5.4".to_string(),
                }),
                api_key: Some(initial_secret.to_string()),
            },
            1001,
        )
        .expect("create custom api");

    let updated = vault
        .update_account(
            "api-1",
            UpdateAccountRequest {
                label: Some("API Renamed".to_string()),
                custom_api: Some(CustomApiProfileConfig {
                    slot_id: "api-1".to_string(),
                    dialect: CustomApiDialect::OpenAiCompat,
                    endpoint_url: "https://api.openai.com/v1/chat/completions".to_string(),
                    target_host: "api.openai.com".to_string(),
                    model_id: "gpt-5.4-mini".to_string(),
                }),
                api_key: None,
            },
        )
        .expect("update custom api without rotating key");
    assert_eq!(updated.label, "API Renamed");
    assert!(updated.has_api_key);
    assert_eq!(updated.key_file_mode.as_deref(), Some("0600"));
    assert_eq!(updated.discovered_models[0].model_id, "gpt-5.4-mini");
    let key_file = vault
        .get_record("api-1")
        .unwrap()
        .profile_dir
        .join("api_key");
    assert_eq!(
        fs::read_to_string(&key_file).unwrap().trim(),
        initial_secret
    );

    vault
        .update_account(
            "api-1",
            UpdateAccountRequest {
                label: None,
                custom_api: None,
                api_key: Some(rotated_secret.to_string()),
            },
        )
        .expect("rotate api key");
    assert_eq!(
        fs::read_to_string(&key_file).unwrap().trim(),
        rotated_secret
    );
    let manifest = fs::read_to_string(tmp.join("accounts/accounts.json")).unwrap();
    assert!(!manifest.contains(initial_secret) && !manifest.contains(rotated_secret));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn contract_account_vault_negative_rejects_duplicate_host_slot_and_bad_update() {
    let tmp = unique_tmp_dir("host-neg");
    let mut vault = AccountVault::open(&tmp).expect("open vault");
    vault
        .create_account(
            CreateAccountRequest {
                slot_id: "codex-local".to_string(),
                label: "Codex Local".to_string(),
                vendor: AccountVendor::Codex,
                use_default_host_home: true,
                custom_api: None,
                api_key: None,
            },
            1000,
        )
        .expect("first host slot");

    let dup_host = vault
        .create_account(
            CreateAccountRequest {
                slot_id: "codex-local-2".to_string(),
                label: "Second Local".to_string(),
                vendor: AccountVendor::Codex,
                use_default_host_home: true,
                custom_api: None,
                api_key: None,
            },
            1001,
        )
        .unwrap_err();
    assert_eq!(dup_host.code(), "duplicate_slot_id");

    assert_eq!(
        vault
            .update_account("missing-slot", UpdateAccountRequest::default())
            .unwrap_err()
            .code(),
        "account_slot_not_found"
    );

    vault
        .create_account(
            CreateAccountRequest {
                slot_id: "api-neg".to_string(),
                label: "API".to_string(),
                vendor: AccountVendor::CustomApi,
                use_default_host_home: false,
                custom_api: Some(CustomApiProfileConfig {
                    slot_id: "api-neg".to_string(),
                    dialect: CustomApiDialect::OpenAiCompat,
                    endpoint_url: "https://api.openai.com/v1/chat/completions".to_string(),
                    target_host: "api.openai.com".to_string(),
                    model_id: "gpt-5.4".to_string(),
                }),
                api_key: None,
            },
            1002,
        )
        .expect("create custom api");

    let bad_host = vault
        .update_account(
            "api-neg",
            UpdateAccountRequest {
                label: None,
                custom_api: Some(CustomApiProfileConfig {
                    slot_id: "api-neg".to_string(),
                    dialect: CustomApiDialect::OpenAiCompat,
                    endpoint_url: "https://169.254.169.254/v1/chat/completions".to_string(),
                    target_host: "169.254.169.254".to_string(),
                    model_id: "gpt-5.4".to_string(),
                }),
                api_key: None,
            },
        )
        .unwrap_err();
    assert_eq!(bad_host.code(), "invalid_custom_api_profile");

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn contract_account_vault_negative_a_saved_key_never_follows_the_account_to_another_host() {
    let tmp = unique_tmp_dir("key-host");
    let mut vault = AccountVault::open(&tmp).expect("open vault");
    let profile = |host: &str, path: &str, dialect| {
        Some(CustomApiProfileConfig {
            slot_id: "api".to_string(),
            dialect,
            endpoint_url: format!("https://{host}{path}"),
            target_host: host.to_string(),
            model_id: "m".to_string(),
        })
    };
    let openai = || {
        profile(
            "api.openai.com",
            "/v1/chat/completions",
            CustomApiDialect::OpenAiCompat,
        )
    };
    let anthropic = || {
        profile(
            "api.anthropic.com",
            "/v1/messages",
            CustomApiDialect::Anthropic,
        )
    };
    vault
        .create_account(
            CreateAccountRequest {
                slot_id: "api".to_string(),
                label: String::new(),
                vendor: AccountVendor::CustomApi,
                use_default_host_home: false,
                custom_api: openai(),
                api_key: Some("sk-first-key".to_string()),
            },
            1,
        )
        .expect("create");
    let state = |vault: &AccountVault| {
        let rec = vault.get_record("api").unwrap();
        let key = fs::read_to_string(rec.profile_dir.join("api_key")).unwrap();
        (rec.custom_api.unwrap().target_host, key)
    };
    let before = ("api.openai.com".to_string(), "sk-first-key".to_string());

    for blank in [None, Some("  ".to_string())] {
        let refused = vault
            .update_account(
                "api",
                UpdateAccountRequest {
                    label: None,
                    custom_api: anthropic(),
                    api_key: blank,
                },
            )
            .unwrap_err();
        assert_eq!(refused.code(), "invalid_custom_api_profile");
        assert_eq!(state(&vault), before);
    }

    let blocker = tmp.join("accounts/accounts.json.tmp");
    fs::create_dir(&blocker).unwrap();
    let with_key = || UpdateAccountRequest {
        label: None,
        custom_api: anthropic(),
        api_key: Some("sk-second-key".to_string()),
    };
    assert!(vault.update_account("api", with_key()).is_err());
    assert_eq!(state(&vault), before);
    fs::remove_dir(&blocker).unwrap();

    vault
        .update_account("api", with_key())
        .expect("move with key");
    assert_eq!(
        state(&vault),
        ("api.anthropic.com".to_string(), "sk-second-key".to_string())
    );
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn contract_account_vault_positive_six_tier_codex_grouped_acp_and_live_custom_api_models() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    let tmp = unique_tmp_dir("six-tier-auto");
    let mut vault = AccountVault::open_with_allowlist(&tmp, vec!["127.0.0.1".to_string()])
        .expect("open vault with loopback allowlist");
    let inv = OfficialCliInventory::discover();

    vault
        .create_account(
            CreateAccountRequest {
                slot_id: "codex-six".to_string(),
                label: "Codex Six".to_string(),
                vendor: AccountVendor::Codex,
                use_default_host_home: false,
                custom_api: None,
                api_key: None,
            },
            100,
        )
        .expect("create codex");
    let codex_mock = write_mock_script(
        &tmp,
        "codex_six.py",
        r#"#!/usr/bin/env python3
import json, sys
for raw in sys.stdin:
    msg = json.loads(raw)
    mid, m = msg.get("id"), msg.get("method")
    if m == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"ok":True}}), flush=True)
    elif m == "model/list":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"data":[
            {"id":"gpt-6-sol","displayName":"GPT-6-Sol","defaultReasoningEffort":"medium","supportedReasoningEfforts":["ultra","low","max","xhigh","high","medium","persistent"]}
        ]}}), flush=True)
"#,
    );
    let codex_models = vault
        .refresh_models("codex-six", &inv, Some(&codex_mock), 101)
        .expect("refresh codex 6 tiers");
    assert_eq!(codex_models.len(), 1);
    assert_eq!(
        codex_models[0].default_effort,
        Some(ReasoningEffort::Medium)
    );
    assert_eq!(
        codex_models[0].supported_efforts,
        vec![
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::XHigh,
            ReasoningEffort::Max,
            ReasoningEffort::Ultra,
        ]
    );

    vault
        .create_account(
            CreateAccountRequest {
                slot_id: "agy-grp".to_string(),
                label: "AGY Grouped".to_string(),
                vendor: AccountVendor::Antigravity,
                use_default_host_home: false,
                custom_api: None,
                api_key: None,
            },
            102,
        )
        .expect("create agy");
    let agy_mock = write_mock_script(
        &tmp,
        "agy_grouped.py",
        &confined_python(
            r#"#!/usr/bin/env python3
import json, sys
for raw in sys.stdin:
    msg = json.loads(raw)
    mid, m = msg.get("id"), msg.get("method")
    if m == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"ok":True}}), flush=True)
    elif m == "session/new":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"models":{"availableModels":[
            {"modelId":"gemini-4-hydrogen-low","name":"Gemini Hydrogen (Low)"},
            {"modelId":"gemini-4-hydrogen-medium","name":"Gemini Hydrogen (Medium)"},
            {"modelId":"gemini-4-hydrogen-high","name":"Gemini Hydrogen (High)"},
            {"modelId":"gemini-4-hydrogen-xhigh","name":"Gemini Hydrogen (XHigh)"},
            {"modelId":"claude-opus-4-6-thinking","name":"Claude Opus 4.6"},
            {"modelId":"gpt-5.1-codex-max","name":"GPT-5.1 Codex Max"}
        ]}}}), flush=True)
"#,
        ),
    );
    let agy_models = vault
        .refresh_models("agy-grp", &inv, Some(&agy_mock), 103)
        .expect("refresh grouped acp");
    assert_eq!(agy_models.len(), 3);
    assert_eq!(agy_models[0].display_name, "Gemini Hydrogen");
    assert_eq!(agy_models[0].model_id, "gemini-4-hydrogen-high");
    assert_eq!(agy_models[0].default_effort, Some(ReasoningEffort::High));
    assert_eq!(
        agy_models[0].supported_efforts,
        vec![
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::XHigh,
        ]
    );
    assert_eq!(
        agy_models[0]
            .effort_model_ids
            .get("xhigh")
            .map(String::as_str),
        Some("gemini-4-hydrogen-xhigh")
    );
    assert_eq!(agy_models[1].model_id, "claude-opus-4-6-thinking");
    assert_eq!(agy_models[2].model_id, "gpt-5.1-codex-max");
    assert_eq!(
        agy_models[2].supported_efforts,
        vec![
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ]
    );

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let body = r#"{"data":[{"id":"gpt-5.4","name":"GPT-5.4"},{"id":"gpt-5.4-mini"}]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(resp.as_bytes()).expect("write");
        }
    });

    vault
        .create_account(
            CreateAccountRequest {
                slot_id: "api-auto".to_string(),
                label: "API Auto".to_string(),
                vendor: AccountVendor::CustomApi,
                use_default_host_home: false,
                custom_api: Some(CustomApiProfileConfig {
                    slot_id: "api-auto".to_string(),
                    dialect: CustomApiDialect::OpenAiCompat,
                    endpoint_url: format!("http://{addr}/v1/chat/completions"),
                    target_host: "127.0.0.1".to_string(),
                    model_id: String::new(),
                }),
                api_key: Some("sk-loopback-auto-key".to_string()),
            },
            104,
        )
        .expect("create custom api with blank model_id");
    let fetched = vault
        .refresh_models("api-auto", &inv, None, 105)
        .expect("refresh custom api live models");
    assert_eq!(fetched.len(), 2);
    assert_eq!(fetched[0].model_id, "gpt-5.4");
    assert_eq!(fetched[1].model_id, "gpt-5.4-mini");

    vault
        .update_account(
            "api-auto",
            UpdateAccountRequest {
                label: None,
                custom_api: Some(CustomApiProfileConfig {
                    slot_id: "api-auto".to_string(),
                    dialect: CustomApiDialect::OpenAiCompat,
                    endpoint_url: format!("http://{addr}/v1/chat/completions"),
                    target_host: "127.0.0.1".to_string(),
                    model_id: "my-manual-deploy".to_string(),
                }),
                api_key: None,
            },
        )
        .expect("set manual model_id in settings");
    let merged = vault
        .refresh_models("api-auto", &inv, None, 106)
        .expect("refresh merges manual model_id with live api models");
    server.join().expect("join server");
    assert_eq!(merged.len(), 3);
    assert_eq!(merged[0].model_id, "my-manual-deploy");
    assert_eq!(merged[1].model_id, "gpt-5.4");
    assert_eq!(merged[2].model_id, "gpt-5.4-mini");

    vault
        .create_account(
            CreateAccountRequest {
                slot_id: "api-manual-clean".to_string(),
                label: "API Manual".to_string(),
                vendor: AccountVendor::CustomApi,
                use_default_host_home: false,
                custom_api: Some(CustomApiProfileConfig {
                    slot_id: "api-manual-clean".to_string(),
                    dialect: CustomApiDialect::OpenAiCompat,
                    endpoint_url: format!("http://{addr}/v1/chat/completions"),
                    target_host: "127.0.0.1".to_string(),
                    model_id: "manual-a".to_string(),
                }),
                api_key: None,
            },
            107,
        )
        .expect("create manual api account");
    let renamed = vault
        .update_account(
            "api-manual-clean",
            UpdateAccountRequest {
                label: None,
                custom_api: Some(CustomApiProfileConfig {
                    slot_id: "api-manual-clean".to_string(),
                    dialect: CustomApiDialect::OpenAiCompat,
                    endpoint_url: format!("http://{addr}/v1/chat/completions"),
                    target_host: "127.0.0.1".to_string(),
                    model_id: "manual-b".to_string(),
                }),
                api_key: None,
            },
        )
        .expect("rename manual model before refresh");
    assert_eq!(
        renamed
            .discovered_models
            .iter()
            .map(|m| m.model_id.as_str())
            .collect::<Vec<_>>(),
        vec!["manual-b"]
    );
    let cleared = vault
        .update_account(
            "api-manual-clean",
            UpdateAccountRequest {
                label: None,
                custom_api: Some(CustomApiProfileConfig {
                    slot_id: "api-manual-clean".to_string(),
                    dialect: CustomApiDialect::OpenAiCompat,
                    endpoint_url: format!("http://{addr}/v1/chat/completions"),
                    target_host: "127.0.0.1".to_string(),
                    model_id: String::new(),
                }),
                api_key: None,
            },
        )
        .expect("clear manual model before refresh");
    assert!(cleared.discovered_models.is_empty());

    let _ = fs::remove_dir_all(&tmp);
}
