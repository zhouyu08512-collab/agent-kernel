use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::symlink;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use studio_gateway::custom_api_adapter::{
    derive_models_endpoint_url, discover_custom_api_models, parse_custom_api_models_response,
    parse_sse_data_line, read_isolated_api_key_checked, validate_endpoint_matches_host,
    write_isolated_api_key, CustomApiDialect, CustomApiProfileConfig, CustomApiSseAdapter,
    SseParsedEvent,
};
use studio_gateway::model_gateway::{ModelRuntimeAdapter, TurnRequest};
use studio_glacier::estop_controller::DirectEStopController;
use studio_seams::{BillingPolicy, LockedModelSelection, ProviderProtocol, ReasoningEffort};

fn unique_tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = PathBuf::from(format!(
        "/tmp/sn-custom-api-{tag}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

#[test]
fn contract_custom_api_adapter_positive_streams_sse_deltas_with_0600_key_across_all_three_dialects()
{
    let tmp = unique_tmp_dir("pos");
    let key_path = write_isolated_api_key(&tmp, "sk-test-isolated-0600-key").expect("write key");
    let mode = fs::metadata(&key_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    assert_eq!(
        read_isolated_api_key_checked(&tmp).unwrap(),
        "sk-test-isolated-0600-key"
    );

    assert_eq!(
        parse_sse_data_line(
            CustomApiDialect::Anthropic,
            r#"data: {"type":"content_block_delta","delta":{"text":"hello-claude"}}"#
        ),
        Some(SseParsedEvent::TextDelta("hello-claude".to_string()))
    );
    assert_eq!(
        parse_sse_data_line(
            CustomApiDialect::GeminiApi,
            r#"data: {"candidates":[{"content":{"parts":[{"text":"hello-gemini"}]}}]}"#
        ),
        Some(SseParsedEvent::TextDelta("hello-gemini".to_string()))
    );

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("addr");
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf);
        let req_text = String::from_utf8_lossy(&buf);
        assert!(req_text.contains("Authorization: Bearer sk-test-isolated-0600-key"));
        let body = concat!(
            "data: {\"model\":\"gpt-6-luna\",\"choices\":[{\"delta\":{\"content\":\"你好，\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"SSE 流！\"}}]}\n\n",
            "data: {\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":6}}\n\n",
            "data: [DONE]\n\n"
        );
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(resp.as_bytes()).expect("write sse");
        let _ = stream.flush();
    });

    let adapter = CustomApiSseAdapter::new(
        CustomApiProfileConfig {
            slot_id: "custom-loopback".to_string(),
            dialect: CustomApiDialect::OpenAiCompat,
            endpoint_url: format!("http://{addr}/v1/chat/completions"),
            target_host: "127.0.0.1".to_string(),
            model_id: "gpt-6-luna".to_string(),
        },
        tmp.clone(),
        vec!["127.0.0.1".to_string()],
        None,
    );
    let req = TurnRequest {
        turn_id: "t-sse".to_string(),
        session_id: "s-sse".to_string(),
        prompt: "hi".to_string(),
        selection: LockedModelSelection {
            account_slot: "custom-loopback".to_string(),
            provider: ProviderProtocol::OfficialRestApi,
            model_id: "gpt-6-luna".to_string(),
            effort: ReasoningEffort::Low,
            billing_policy: BillingPolicy::AllowPaidApiOptIn,
            allow_elastic_escalation: false,
        },
        overlay: None,
        target_host: "127.0.0.1".to_string(),
    };
    let mut streamed = Vec::new();
    let out = adapter
        .start_turn_streaming(&req, &mut |d| streamed.push(d.to_string()))
        .expect("sse streaming");
    server.join().expect("server thread");
    assert_eq!(streamed, vec!["你好，".to_string(), "SSE 流！".to_string()]);
    assert_eq!(out.reported_model.as_deref(), Some("gpt-6-luna"));
    assert_eq!(out.terminal_usage.unwrap().input_tokens, 10);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn contract_custom_api_adapter_negative_blocks_subscription_policy_insecure_key_mode_and_unlisted_host(
) {
    let tmp = unique_tmp_dir("neg");
    let key_path = write_isolated_api_key(&tmp, "sk-neg-key-123").expect("write key");

    let adapter = CustomApiSseAdapter::new(
        CustomApiProfileConfig {
            slot_id: "custom-neg".to_string(),
            dialect: CustomApiDialect::OpenAiCompat,
            endpoint_url: "https://api.openai.com/v1/chat/completions".to_string(),
            target_host: "api.openai.com".to_string(),
            model_id: "gpt-6-luna".to_string(),
        },
        tmp.clone(),
        vec!["api.openai.com".to_string()],
        None,
    );
    let sub_req = TurnRequest {
        turn_id: "t-sub".to_string(),
        session_id: "s-sub".to_string(),
        prompt: "hi".to_string(),
        selection: LockedModelSelection {
            account_slot: "custom-neg".to_string(),
            provider: ProviderProtocol::OfficialRestApi,
            model_id: "gpt-6-luna".to_string(),
            effort: ReasoningEffort::Low,
            billing_policy: BillingPolicy::SubscriptionOnly,
            allow_elastic_escalation: false,
        },
        overlay: None,
        target_host: "api.openai.com".to_string(),
    };
    assert_eq!(
        adapter.start_turn(&sub_req).unwrap_err(),
        "billing_policy_violation"
    );

    let unlisted = CustomApiSseAdapter::new(
        CustomApiProfileConfig {
            slot_id: "custom-evil".to_string(),
            dialect: CustomApiDialect::OpenAiCompat,
            endpoint_url: "https://evil.example/v1/chat/completions".to_string(),
            target_host: "evil.example".to_string(),
            model_id: "gpt-6-luna".to_string(),
        },
        tmp.clone(),
        vec!["api.openai.com".to_string()],
        None,
    );
    let mut paid_req = sub_req;
    paid_req.selection.billing_policy = BillingPolicy::AllowPaidApiOptIn;
    assert!(unlisted
        .start_turn(&paid_req)
        .unwrap_err()
        .starts_with("egress_denied"));

    fs::set_permissions(&key_path, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        read_isolated_api_key_checked(&tmp).unwrap_err(),
        "api_key_insecure_permissions"
    );

    let link_dir = tmp.join("sym_profile");
    fs::create_dir_all(&link_dir).unwrap();
    let real_secret = tmp.join("real_secret");
    fs::write(&real_secret, "sk-symlink").unwrap();
    symlink(&real_secret, link_dir.join("api_key")).unwrap();
    assert_eq!(
        read_isolated_api_key_checked(&link_dir).unwrap_err(),
        "api_key_symlink_forbidden"
    );

    assert_eq!(
        validate_endpoint_matches_host(
            "https://api.openai.com@evil.example/v1/chat/completions",
            "api.openai.com"
        )
        .unwrap_err(),
        "endpoint_authority_forbidden"
    );
    assert_eq!(
        validate_endpoint_matches_host(
            "https://other.example/v1/chat/completions",
            "api.openai.com"
        )
        .unwrap_err(),
        "endpoint_host_mismatch"
    );
    let spoofed = CustomApiSseAdapter::new(
        CustomApiProfileConfig {
            slot_id: "custom-spoof".to_string(),
            dialect: CustomApiDialect::OpenAiCompat,
            endpoint_url: "https://api.openai.com@evil.example/v1/chat/completions".to_string(),
            target_host: "api.openai.com".to_string(),
            model_id: "gpt-6-luna".to_string(),
        },
        tmp.clone(),
        vec!["api.openai.com".to_string()],
        None,
    );
    assert_eq!(
        spoofed.start_turn(&paid_req).unwrap_err(),
        "endpoint_authority_forbidden"
    );
    let mismatched = CustomApiSseAdapter::new(
        CustomApiProfileConfig {
            slot_id: "custom-mismatch".to_string(),
            dialect: CustomApiDialect::OpenAiCompat,
            endpoint_url: "https://other.example/v1/chat/completions".to_string(),
            target_host: "api.openai.com".to_string(),
            model_id: "gpt-6-luna".to_string(),
        },
        tmp.clone(),
        vec!["api.openai.com".to_string()],
        None,
    );
    assert_eq!(
        mismatched.start_turn(&paid_req).unwrap_err(),
        "endpoint_host_mismatch"
    );
    assert_eq!(
        write_isolated_api_key(&tmp, "sk-line1\nheader = \"x: y\"").unwrap_err(),
        "api_key_contains_newline"
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn contract_custom_api_adapter_positive_discovers_models_across_all_three_dialects() {
    assert_eq!(
        derive_models_endpoint_url(
            CustomApiDialect::OpenAiCompat,
            "https://api.openai.com/v1/chat/completions"
        )
        .unwrap(),
        "https://api.openai.com/v1/models"
    );
    assert_eq!(
        derive_models_endpoint_url(
            CustomApiDialect::Anthropic,
            "https://api.anthropic.com/v1/messages"
        )
        .unwrap(),
        "https://api.anthropic.com/v1/models"
    );
    assert_eq!(
        derive_models_endpoint_url(
            CustomApiDialect::GeminiApi,
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-pro:streamGenerateContent"
        )
        .unwrap(),
        "https://generativelanguage.googleapis.com/v1beta/models"
    );

    let tmp = unique_tmp_dir("models-pos");
    write_isolated_api_key(&tmp, "sk-models-secret-0600").expect("write key");

    struct DialectCase<'a> {
        dialect: CustomApiDialect,
        ep_path: &'a str,
        expect_req: &'a str,
        expect_hdr: &'a str,
        body_json: &'a str,
        expected: Vec<(&'a str, &'a str)>,
    }

    let cases = vec![
        DialectCase {
            dialect: CustomApiDialect::OpenAiCompat,
            ep_path: "/v1/chat/completions",
            expect_req: "GET /v1/models ",
            expect_hdr: "Authorization: Bearer sk-models-secret-0600",
            body_json: r#"{"data":[{"id":"gpt-5.4","name":"GPT-5.4"},{"id":"gpt-5.4-mini"}]}"#,
            expected: vec![("gpt-5.4", "GPT-5.4"), ("gpt-5.4-mini", "gpt-5.4-mini")],
        },
        DialectCase {
            dialect: CustomApiDialect::Anthropic,
            ep_path: "/v1/messages",
            expect_req: "GET /v1/models ",
            expect_hdr: "x-api-key: sk-models-secret-0600",
            body_json: r#"{"data":[{"id":"claude-sonnet-4-5","display_name":"Claude Sonnet 4.5"}]}"#,
            expected: vec![("claude-sonnet-4-5", "Claude Sonnet 4.5")],
        },
        DialectCase {
            dialect: CustomApiDialect::GeminiApi,
            ep_path: "/v1beta/models",
            expect_req: "GET /v1beta/models ",
            expect_hdr: "x-goog-api-key: sk-models-secret-0600",
            body_json: r#"{"models":[{"name":"models/gemini-2.5-pro","displayName":"Gemini 2.5 Pro","supportedGenerationMethods":["generateContent"]},{"name":"models/text-embedding-004","displayName":"Embed","supportedGenerationMethods":["embedContent"]}]}"#,
            expected: vec![("gemini-2.5-pro", "Gemini 2.5 Pro")],
        },
    ];

    for DialectCase {
        dialect,
        ep_path,
        expect_req,
        expect_hdr,
        body_json,
        expected,
    } in cases
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let expect_req_s = expect_req.to_string();
        let expect_hdr_s = expect_hdr.to_string();
        let body_s = body_json.to_string();
        let check_anthropic = dialect == CustomApiDialect::Anthropic;
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).expect("read");
            let req_text = String::from_utf8_lossy(&buf[..n]);
            assert!(req_text.contains(&expect_req_s), "{req_text}");
            assert!(
                req_text
                    .to_ascii_lowercase()
                    .contains(&expect_hdr_s.to_ascii_lowercase()),
                "{req_text}"
            );
            if check_anthropic {
                assert!(
                    req_text
                        .to_ascii_lowercase()
                        .contains("anthropic-version: 2023-06-01"),
                    "{req_text}"
                );
            }
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_s}",
                body_s.len()
            );
            stream.write_all(resp.as_bytes()).expect("write");
            let _ = stream.flush();
        });
        let profile = CustomApiProfileConfig {
            slot_id: "api-live".to_string(),
            dialect,
            endpoint_url: format!("http://{addr}{ep_path}"),
            target_host: "127.0.0.1".to_string(),
            model_id: String::new(),
        };
        let got = discover_custom_api_models(
            &profile,
            &tmp,
            &["127.0.0.1".to_string()],
            Duration::from_secs(5),
            None,
        )
        .expect("discover custom api models");
        server.join().expect("join");
        let exp_owned: Vec<(String, String)> = expected
            .into_iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        assert_eq!(got, exp_owned);
    }

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn contract_custom_api_adapter_negative_model_discovery_rejects_auth_timeout_and_estop() {
    let tmp = unique_tmp_dir("models-neg");
    let remote_no_key_profile = CustomApiProfileConfig {
        slot_id: "api-nokey-remote".to_string(),
        dialect: CustomApiDialect::OpenAiCompat,
        endpoint_url: "https://api.openai.com/v1/chat/completions".to_string(),
        target_host: "api.openai.com".to_string(),
        model_id: String::new(),
    };
    assert_eq!(
        discover_custom_api_models(
            &remote_no_key_profile,
            &tmp,
            &["api.openai.com".to_string()],
            Duration::from_secs(2),
            None,
        )
        .unwrap_err(),
        "custom_api_key_missing"
    );

    let local_listener = TcpListener::bind("127.0.0.1:0").expect("bind local keyless");
    let local_addr = local_listener.local_addr().expect("addr");
    let local_srv = thread::spawn(move || {
        let (mut stream, _) = local_listener.accept().expect("accept");
        let mut buf = [0u8; 1024];
        let _ = stream.read(&mut buf);
        let req_text = String::from_utf8_lossy(&buf);
        assert!(!req_text.contains("Authorization:"));
        let body = r#"{"data":[{"id":"qwen2.5-coder:32b"}]}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes());
    });
    let local_keyless_profile = CustomApiProfileConfig {
        slot_id: "api-local-nokey".to_string(),
        dialect: CustomApiDialect::OpenAiCompat,
        endpoint_url: format!("http://{local_addr}/v1/chat/completions"),
        target_host: "127.0.0.1".to_string(),
        model_id: String::new(),
    };
    assert!(
        validate_endpoint_matches_host("http://[::1]:11434/v1/chat/completions", "::1").is_ok()
    );
    let local_models = discover_custom_api_models(
        &local_keyless_profile,
        &tmp,
        &["127.0.0.1".to_string()],
        Duration::from_secs(5),
        None,
    )
    .expect("local keyless models");
    local_srv.join().expect("join");
    assert_eq!(
        local_models,
        vec![(
            "qwen2.5-coder:32b".to_string(),
            "qwen2.5-coder:32b".to_string()
        )]
    );

    let no_key_profile = CustomApiProfileConfig {
        slot_id: "api-nokey".to_string(),
        dialect: CustomApiDialect::OpenAiCompat,
        endpoint_url: "http://127.0.0.1:9/v1/chat/completions".to_string(),
        target_host: "127.0.0.1".to_string(),
        model_id: String::new(),
    };

    write_isolated_api_key(&tmp, "sk-neg-models").expect("key");

    let estop = Arc::new(DirectEStopController::new(1));
    estop.trigger_estop("test");
    assert_eq!(
        discover_custom_api_models(
            &no_key_profile,
            &tmp,
            &["127.0.0.1".to_string()],
            Duration::from_secs(2),
            Some(estop),
        )
        .unwrap_err(),
        "estop_engaged"
    );

    assert!(discover_custom_api_models(
        &no_key_profile,
        &tmp,
        &["api.openai.com".to_string()],
        Duration::from_secs(2),
        None,
    )
    .unwrap_err()
    .starts_with("egress_denied"));

    assert_eq!(
        parse_custom_api_models_response(CustomApiDialect::OpenAiCompat, r#"{"data":[]}"#)
            .unwrap_err(),
        "custom_api_models_bad_response"
    );

    for (status_line, expect_err) in [
        ("401 Unauthorized", "custom_api_key_rejected"),
        ("429 Too Many Requests", "custom_api_rate_limited"),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let sl = status_line.to_string();
        let srv = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let resp = format!(
                "HTTP/1.1 {sl}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            );
            let _ = stream.write_all(resp.as_bytes());
        });
        let prof = CustomApiProfileConfig {
            slot_id: "api-err".to_string(),
            dialect: CustomApiDialect::OpenAiCompat,
            endpoint_url: format!("http://{addr}/v1/chat/completions"),
            target_host: "127.0.0.1".to_string(),
            model_id: String::new(),
        };
        assert_eq!(
            discover_custom_api_models(
                &prof,
                &tmp,
                &["127.0.0.1".to_string()],
                Duration::from_secs(5),
                None,
            )
            .unwrap_err(),
            expect_err
        );
        srv.join().expect("join");
    }

    let silent_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let silent_addr = silent_listener.local_addr().expect("addr");
    let silent_srv = thread::spawn(move || {
        let (_stream, _) = silent_listener.accept().expect("accept");
        thread::sleep(Duration::from_millis(1200));
    });
    let slow_prof = CustomApiProfileConfig {
        slot_id: "api-slow".to_string(),
        dialect: CustomApiDialect::OpenAiCompat,
        endpoint_url: format!("http://{silent_addr}/v1/chat/completions"),
        target_host: "127.0.0.1".to_string(),
        model_id: String::new(),
    };
    assert_eq!(
        discover_custom_api_models(
            &slow_prof,
            &tmp,
            &["127.0.0.1".to_string()],
            Duration::from_millis(450),
            None,
        )
        .unwrap_err(),
        "model_list_timeout"
    );
    silent_srv.join().expect("join");

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn contract_custom_api_adapter_negative_local_model_traffic_never_goes_through_a_proxy() {
    const CHILD: &str = "AK_TEST_LOCAL_MODEL_BEHIND_PROXY";
    const NAME: &str =
        "contract_custom_api_adapter_negative_local_model_traffic_never_goes_through_a_proxy";
    if std::env::var_os(CHILD).is_none() {
        let proxy = TcpListener::bind("127.0.0.1:0").expect("bind proxy");
        proxy.set_nonblocking(true).expect("nonblocking");
        let url = format!("http://{}", proxy.local_addr().unwrap());
        let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args(["--exact", NAME, "--nocapture"])
            .env(CHILD, "1")
            .env("http_proxy", &url)
            .env("ALL_PROXY", &url)
            .env_remove("no_proxy")
            .env_remove("NO_PROXY")
            .output()
            .expect("run child");
        assert!(
            out.status.success(),
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(proxy.accept().is_err(), "the proxy was contacted");
        return;
    }

    let tmp = unique_tmp_dir("noproxy");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind model");
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        for body in [
            r#"{"data":[{"id":"local-model"}]}"#,
            "data: {\"model\":\"local-model\",\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\ndata: [DONE]\n\n",
        ] {
            let (mut sock, _) = listener.accept().expect("local model was contacted");
            let mut buf = [0u8; 8192];
            let _ = sock.read(&mut buf);
            let _ = write!(
                sock,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    let profile = CustomApiProfileConfig {
        slot_id: "local-noproxy".to_string(),
        dialect: CustomApiDialect::OpenAiCompat,
        endpoint_url: format!("http://127.0.0.1:{port}/v1/chat/completions"),
        target_host: "127.0.0.1".to_string(),
        model_id: "local-model".to_string(),
    };
    let hosts = vec!["127.0.0.1".to_string()];
    let models = discover_custom_api_models(&profile, &tmp, &hosts, Duration::from_secs(5), None)
        .expect("model list comes from the local program");
    assert_eq!(models[0].0, "local-model");
    let adapter = CustomApiSseAdapter::new(profile, tmp.clone(), hosts, None);
    let mut text = String::new();
    let req = TurnRequest {
        turn_id: "t-noproxy".to_string(),
        session_id: "s-noproxy".to_string(),
        prompt: "private words".to_string(),
        selection: LockedModelSelection {
            account_slot: "local-noproxy".to_string(),
            provider: ProviderProtocol::OfficialRestApi,
            model_id: "local-model".to_string(),
            effort: ReasoningEffort::Low,
            billing_policy: BillingPolicy::SubscriptionOnly,
            allow_elastic_escalation: false,
        },
        overlay: None,
        target_host: "127.0.0.1".to_string(),
    };
    adapter
        .start_turn_streaming(&req, &mut |delta| text.push_str(delta))
        .expect("reply comes from the local program");
    assert_eq!(text, "hi");
    server.join().unwrap();
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn contract_custom_api_adapter_positive_anthropic_max_tokens_and_configured_remote_host_guards() {
    use studio_gateway::custom_api_adapter::{
        validate_custom_api_host, DEFAULT_ANTHROPIC_MAX_TOKENS,
    };

    let tmp = unique_tmp_dir("anth-cfg");
    write_isolated_api_key(&tmp, "sk-ant-test-0600-key").expect("key");

    let anth_prof = CustomApiProfileConfig {
        slot_id: "anth-custom".to_string(),
        dialect: CustomApiDialect::Anthropic,
        endpoint_url: "https://api.custom-anthropic-gateway.example/v1/messages".to_string(),
        target_host: "api.custom-anthropic-gateway.example".to_string(),
        model_id: "claude-sonnet-4-5".to_string(),
    };
    let req = TurnRequest {
        turn_id: "t-anth".to_string(),
        session_id: "s-anth".to_string(),
        prompt: "hello".to_string(),
        selection: LockedModelSelection {
            account_slot: "anth-custom".to_string(),
            provider: ProviderProtocol::OfficialRestApi,
            model_id: "claude-sonnet-4-5".to_string(),
            effort: ReasoningEffort::Medium,
            billing_policy: BillingPolicy::AllowPaidApiOptIn,
            allow_elastic_escalation: false,
        },
        overlay: None,
        target_host: "api.custom-anthropic-gateway.example".to_string(),
    };
    let adapter = CustomApiSseAdapter::new_configured(anth_prof.clone(), tmp.clone(), None);
    let body = adapter.build_request_body(&req);
    assert_eq!(body["max_tokens"], DEFAULT_ANTHROPIC_MAX_TOKENS);
    assert_eq!(DEFAULT_ANTHROPIC_MAX_TOKENS, 8192);

    let custom_cap = adapter.clone().with_max_tokens(16384);
    assert_eq!(custom_cap.build_request_body(&req)["max_tokens"], 16384);

    // BillingPolicy::SubscriptionOnly MUST still block configured remote hosts.
    let mut sub_req = req.clone();
    sub_req.selection.billing_policy = BillingPolicy::SubscriptionOnly;
    assert_eq!(
        adapter.start_turn(&sub_req).unwrap_err(),
        "billing_policy_violation"
    );

    // Secret scan MUST still block secrets on configured remote hosts.
    let mut leak_req = req;
    leak_req.prompt = "leak sk-proj-A1b2C3d4E5f6G7h8I9j0K1l2".to_string();
    assert!(adapter
        .start_turn(&leak_req)
        .unwrap_err()
        .starts_with("egress_denied"));

    // SSRF metadata hosts (including IPv4-mapped/compatible IPv6 & BSD inet_aton forms) are rejected.
    assert!(validate_custom_api_host("openrouter.ai").is_ok());
    assert!(validate_custom_api_host("api.deepseek.com").is_ok());
    assert!(validate_custom_api_host("127.0.0.1").is_ok());
    assert!(validate_custom_api_host("localhost").is_ok());
    for forbidden in [
        "169.254.169.254",
        "metadata.google.internal",
        "0.0.0.0",
        "::",
        "[::ffff:169.254.169.254]",
        "::ffff:a9fe:a9fe",
        "::169.254.169.254",
        "fe80::1",
        "2852039166",
        "0xa9fea9fe",
        "0251.0376.0251.0376",
        "0xa9.0xfe.0xa9.0xfe",
        "169.254.43518",
        "0177.0.0.1",
    ] {
        assert!(
            validate_custom_api_host(forbidden).is_err(),
            "SSRF host {forbidden:?} MUST be rejected"
        );
    }

    let _ = fs::remove_dir_all(&tmp);
}
