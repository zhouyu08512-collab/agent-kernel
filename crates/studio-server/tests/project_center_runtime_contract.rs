use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use studio_server::memory_runtime::inject_for_turn;
use studio_server::studio_runtime::{build_studio_router, StudioAppState, StudioServerConfig};
use tower::ServiceExt;

const TOKEN: &str = "dev707-project-center-token-123456";

struct Rig {
    base: PathBuf,
    ws: PathBuf,
    state: Arc<StudioAppState>,
    app: axum::Router,
}

impl Rig {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = PathBuf::from(format!("/tmp/sn-pc-{tag}-{}-{nanos}", std::process::id()));
        let ws = base.join("ws");
        fs::create_dir_all(ws.join("docs")).unwrap();
        for args in [
            &["init", "-q"][..],
            &["config", "user.email", "t@x"][..],
            &["config", "user.name", "T"][..],
        ] {
            Command::new("git")
                .args(args)
                .current_dir(&ws)
                .output()
                .unwrap();
        }
        fs::write(ws.join("AGENTS.md"), "agent rules\n").unwrap();
        fs::write(ws.join("docs/guide.md"), "# guide\n").unwrap();
        let state = StudioAppState::try_new(StudioServerConfig {
            workspace_root: ws.clone(),
            data_dir: base.join("data"),
            web_dir: None,
            hyperdive_bin: None,
            bearer_token: TOKEN.to_string(),
        })
        .expect("state");
        let app = build_studio_router(state.clone());
        Self {
            base,
            ws,
            state,
            app,
        }
    }

    async fn send(
        &self,
        method: &str,
        uri: &str,
        token: &str,
        body: Value,
    ) -> (StatusCode, Value, Vec<(String, String)>) {
        let resp = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(if body.is_null() {
                        String::new()
                    } else {
                        body.to_string()
                    }))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let headers = resp
            .headers()
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or_default().to_string()))
            .collect();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            headers,
        )
    }

    async fn call(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let (s, b, _) = self.send(method, uri, TOKEN, body).await;
        (s, b)
    }

    async fn save(&self, path: &str, content: &str, base: &str) -> (StatusCode, Value) {
        self.call(
            "POST",
            "/api/project-center/file",
            json!({"path": path, "content": content, "base_sha256": base}),
        )
        .await
    }

    async fn rules(&self) -> Value {
        let (st, out) = self
            .call("GET", "/api/project-center/pillar/rules", Value::Null)
            .await;
        assert_eq!(st, StatusCode::OK, "{out}");
        out["rules"].clone()
    }

    fn injected(&self, blind: bool) -> String {
        let (ws, thr) = self.state.active_scope();
        let scope = format!(
            "pc-{}-{blind}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        inject_for_turn(&self.state, &ws, &thr, &scope, "codex_app_server", blind)
            .and_then(|(_, o)| o.block)
            .unwrap_or_default()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

#[tokio::test]
async fn contract_project_center_runtime_positive_pillars_save_and_trusted_rules_inject() {
    let rig = Rig::new("pos");
    let (st, out) = rig
        .save(
            ".studio/rules/style.md",
            "# 风格\n- 提交信息写 Agent 行 walrusrule\n",
            "",
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{out}");
    let sha1 = out["sha256"].as_str().unwrap().to_string();
    let (st, read) = rig
        .call(
            "GET",
            "/api/project-center/file?path=.studio/rules/style.md",
            Value::Null,
        )
        .await;
    assert_eq!(
        (st, read["sha256"].as_str()),
        (StatusCode::OK, Some(sha1.as_str()))
    );
    assert_eq!(read["editable"], true);
    rig.save(".studio/plans/p1.md", "计划", "").await;
    fs::create_dir_all(rig.ws.join(".studio/design")).unwrap();
    fs::write(
        rig.ws.join(".studio/design/logo.svg"),
        "<svg xmlns='http://www.w3.org/2000/svg'/>",
    )
    .unwrap();

    let (_, ov) = rig
        .call("GET", "/api/project-center/overview", Value::Null)
        .await;
    assert_eq!(ov["counts"]["rules"], 2, "{ov}");
    assert_eq!(ov["counts"]["plans"], 1);
    assert_eq!(ov["counts"]["design"], 1);
    assert_eq!(ov["counts"]["docs"], 1);
    let (_, agents) = rig
        .call(
            "GET",
            "/api/project-center/file?path=AGENTS.md",
            Value::Null,
        )
        .await;
    assert_eq!(agents["editable"], false);

    let (st, _, headers) = rig
        .send(
            "GET",
            "/api/project-center/raw?path=.studio/design/logo.svg",
            TOKEN,
            Value::Null,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(headers
        .iter()
        .any(|(k, v)| k == "content-type" && v == "image/svg+xml"));
    assert!(headers
        .iter()
        .any(|(k, v)| k == "content-security-policy" && v.contains("sandbox")));

    // Per Decision A2: on a trusted repo, .studio/rules/ defaults to active automatically.
    let rules = rig.rules().await;
    assert_eq!(rules["repo_trusted"], true, "{rules}");
    assert_eq!(rules["rules_trusted"], true, "{rules}");
    assert_eq!(rules["injected"], true, "{rules}");
    let block = rig.injected(false);
    let rules_at = block.find("项目规则：").expect("rules group");
    assert!(block[rules_at..].contains("walrusrule"), "{block}");
    assert!(
        !rig.injected(true).contains("walrusrule"),
        "independent view gets no studio rules"
    );

    // Explicit opt-out disables injection until re-trusted.
    let (st, opt_out) = rig
        .call(
            "POST",
            "/api/project-center/rules/trust",
            json!({"trusted": false}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{opt_out}");
    assert_eq!(rig.rules().await["rules_trusted"], false);
    assert!(!rig.injected(false).contains("walrusrule"));

    let (st, t) = rig
        .call(
            "POST",
            "/api/project-center/rules/trust",
            json!({"trusted": true, "sha256": rules["sha256"]}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{t}");
    assert!(rig.injected(false).contains("walrusrule"));

    let (st, out) = rig
        .save(".studio/rules/style.md", "- 新规则 narwhalrule\n", &sha1)
        .await;
    assert_eq!(st, StatusCode::OK, "{out}");
    assert_eq!(
        rig.rules().await["rules_trusted"],
        true,
        "the user's own edit keeps trust"
    );
    assert!(rig.injected(false).contains("narwhalrule"));

    let (_, thr) = rig.state.active_scope();
    let (st, _) = rig
        .call(
            "POST",
            &format!("/api/threads/{thr}/permission-mode"),
            json!({"permission_mode": "plan"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, out) = rig
        .save(
            ".studio/plans/p2.md",
            "plan mode limits the model, not the user",
            "",
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{out}");
}

#[tokio::test]
async fn contract_project_center_runtime_negative_conflicts_paths_freeze_estop_and_untrusted_rules()
{
    let rig = Rig::new("neg");
    let (_, a) = rig.save(".studio/docs/a.md", "v1", "").await;
    let sha1 = a["sha256"].as_str().unwrap().to_string();
    fs::write(rig.ws.join(".studio/docs/a.md"), "outside edit").unwrap();
    let (st, c) = rig.save(".studio/docs/a.md", "mine", &sha1).await;
    assert_eq!(
        (st, c["error"].as_str()),
        (StatusCode::CONFLICT, Some("concurrent_edit_detected"))
    );
    assert_eq!(c["current"], "outside edit");
    assert_eq!(
        fs::read_to_string(rig.ws.join(".studio/docs/a.md")).unwrap(),
        "outside edit"
    );
    let (st, _) = rig
        .call("POST", "/api/project-center/file", json!({"path": ".studio/docs/a.md", "content": "mine", "base_sha256": sha1, "overwrite_sha256": "0000"}))
        .await;
    assert_eq!(
        st,
        StatusCode::CONFLICT,
        "overwrite must name the version the user saw"
    );
    let (st, ok) = rig
        .call("POST", "/api/project-center/file", json!({"path": ".studio/docs/a.md", "content": "mine", "base_sha256": sha1, "overwrite_sha256": c["current_sha256"]}))
        .await;
    assert_eq!(st, StatusCode::OK, "{ok}");
    let backup = ok["recovery_path"]
        .as_str()
        .expect("overwritten version backed up");
    assert!(
        backup.starts_with(".agent-kernel/diff-recovery/"),
        "{backup}"
    );
    assert_eq!(
        fs::read_to_string(rig.ws.join(backup)).unwrap(),
        "outside edit"
    );
    let (st, c) = rig.save(".studio/docs/new.md", "x", "").await;
    assert_eq!(st, StatusCode::OK, "{c}");
    let (st, _) = rig.save(".studio/docs/new.md", "y", "").await;
    assert_eq!(
        st,
        StatusCode::CONFLICT,
        "creating over an existing file is a conflict"
    );

    for (path, code) in [
        ("../escape.md", "invalid_path"),
        ("/etc/passwd", "invalid_path"),
        ("AGENTS.md", "path_read_only"),
        ("docs/guide.md", "path_read_only"),
        (".studio/memory-pages/index.md", "path_not_allowed"),
        (".studio/skills/x.md", "path_not_allowed"),
        (".studio/rules/run.sh", "path_not_allowed"),
    ] {
        let (st, out) = rig.save(path, "x", "").await;
        assert_eq!(
            (st, out["error"].as_str()),
            (StatusCode::FORBIDDEN, Some(code)),
            "{path}"
        );
    }
    let outside = rig.base.join("outside");
    fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, rig.ws.join(".studio/plans")).unwrap();
    let (st, out) = rig.save(".studio/plans/x.md", "x", "").await;
    assert_eq!(
        (st, out["error"].as_str()),
        (StatusCode::FORBIDDEN, Some("symlink_forbidden"))
    );
    assert!(fs::read_dir(&outside).unwrap().next().is_none());

    let (_, mcp) = rig.call("GET", "/api/mcp/token", Value::Null).await;
    let (st, _, _) = rig
        .send(
            "POST",
            "/api/project-center/file",
            mcp["mcp_token"].as_str().unwrap(),
            json!({"path": ".studio/docs/m.md", "content": "x", "base_sha256": ""}),
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    rig.save(".studio/rules/r.md", "- 规则 sharkrule\n", "")
        .await;
    // Explicitly opt out first, then verify stale SHA cannot re-enable trust.
    rig.call(
        "POST",
        "/api/project-center/rules/trust",
        json!({"trusted": false}),
    )
    .await;
    assert_eq!(rig.rules().await["rules_trusted"], false);
    assert!(!rig.injected(false).contains("sharkrule"));

    let rules = rig.rules().await;
    let (st, _) = rig
        .call(
            "POST",
            "/api/project-center/rules/trust",
            json!({"trusted": true, "sha256": "stale"}),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(
        rig.rules().await["rules_trusted"],
        false,
        "trust needs the exact rule set the user saw"
    );
    rig.call(
        "POST",
        "/api/project-center/rules/trust",
        json!({"trusted": true, "sha256": rules["sha256"]}),
    )
    .await;
    assert!(rig.injected(false).contains("sharkrule"));
    fs::write(
        rig.ws.join(".studio/rules/r.md"),
        "- 拉下来的新规则 eelrule\n",
    )
    .unwrap();
    let after = rig.rules().await;
    assert_eq!(
        (
            after["rules_trusted"].as_bool(),
            after["changed_since_trust"].as_bool()
        ),
        (Some(false), Some(true))
    );
    assert!(
        !rig.injected(false).contains("eelrule"),
        "an outside change is not injected until reconfirmed"
    );
    rig.call(
        "POST",
        "/api/project-center/rules/trust",
        json!({"trusted": true, "sha256": after["sha256"]}),
    )
    .await;
    assert!(rig.injected(false).contains("eelrule"));
    rig.call(
        "POST",
        "/api/memory/trust",
        json!({"trust_state": "read_only"}),
    )
    .await;
    assert!(
        !rig.injected(false).contains("eelrule"),
        "a repo that is not read-write never injects studio rules"
    );
    rig.call(
        "POST",
        "/api/memory/trust",
        json!({"trust_state": "read_write"}),
    )
    .await;
    let long = format!("- {}\n", "长".repeat(7000));
    let cur = rig
        .call(
            "GET",
            "/api/project-center/file?path=.studio/rules/r.md",
            Value::Null,
        )
        .await
        .1;
    rig.save(".studio/rules/r.md", &long, cur["sha256"].as_str().unwrap())
        .await;
    assert_eq!(rig.rules().await["truncated"], true);

    fs::create_dir_all(rig.ws.join("only-here")).unwrap();
    let (st, frozen) = rig
        .call(
            "POST",
            "/api/workspace/freeze",
            json!({"boundary_dir": rig.ws.join("only-here")}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{frozen}");
    let (st, out) = rig.save(".studio/docs/frozen.md", "x", "").await;
    assert_eq!(
        (st, out["error"].as_str()),
        (StatusCode::FORBIDDEN, Some("freeze_boundary_violation"))
    );
    rig.call(
        "POST",
        "/api/workspace/unfreeze",
        json!({"owner_token": frozen["owner_token"]}),
    )
    .await;

    rig.state.estop.trigger_estop("pc test");
    assert!(rig.state.estop.is_engaged());
    let (st, out) = rig.save(".studio/docs/stop.md", "x", "").await;
    assert_eq!(
        (st, out["error"].as_str()),
        (StatusCode::CONFLICT, Some("estop_engaged"))
    );
    assert!(!rig.ws.join(".studio/docs/stop.md").exists());
    assert!(!rig.ws.join(".studio/docs/frozen.md").exists());
}

#[tokio::test]
async fn contract_project_center_runtime_positive_rules_keep_heading_context() {
    use studio_server::project_center_runtime::rule_lines;
    let lines = rule_lines("# 项目\n## 禁止\n- 用 rm -rf\n* --no-verify 禁止使用\n+ 强推 main\n## 空标题\n#不要省略测试\n--no-verify 也不行\n### 子节\n1. 编号保持\n");
    assert_eq!(
        lines,
        vec![
            "[项目 / 禁止] 用 rm -rf",
            "[项目 / 禁止] --no-verify 禁止使用",
            "[项目 / 禁止] 强推 main",
            "[项目 / 空标题] #不要省略测试",
            "[项目 / 空标题] --no-verify 也不行",
            "[项目 / 空标题 / 子节] 1. 编号保持",
        ]
    );
    assert_eq!(
        rule_lines("## 只有标题\n# 另一个\n"),
        vec!["[只有标题]", "[另一个]"]
    );
    let rig = Rig::new("head");
    rig.save(".studio/rules/deny.md", "## 禁止\n- 用 rm -rf\n", "")
        .await;
    let r = rig.rules().await;
    rig.call(
        "POST",
        "/api/project-center/rules/trust",
        json!({"trusted": true, "sha256": r["sha256"]}),
    )
    .await;
    let block = rig.injected(false);
    assert!(block.contains("[禁止] 用 rm -rf"), "{block}");
    assert!(
        !block.contains("- 用 rm -rf\n") && !block.lines().any(|l| l.trim() == "- 用 rm -rf"),
        "{block}"
    );
}

#[tokio::test]
async fn contract_project_center_runtime_negative_trust_never_absorbs_concurrent_rules_and_skips_are_listed(
) {
    use studio_server::project_center_runtime::{carries_trust, rules_sha_after_save};
    let before = vec![(".studio/rules/a.md".to_string(), "- a".to_string())];
    let expected = rules_sha_after_save(&before, ".studio/rules/a.md", "- a2");
    let clean = vec![(".studio/rules/a.md".to_string(), "- a2".to_string())];
    assert!(carries_trust(&expected, &clean));
    let raced = vec![
        clean[0].clone(),
        (".studio/rules/pulled.md".to_string(), "- 恶意".to_string()),
    ];
    assert!(
        !carries_trust(&expected, &raced),
        "a rule written during the save must not inherit trust"
    );

    let rig = Rig::new("skip");
    rig.save(".studio/rules/ok.md", "- 正常", "").await;
    fs::write(rig.ws.join(".studio/rules/bin.md"), [0xff, 0xfe, 0x00]).unwrap();
    fs::write(rig.ws.join(".studio/rules/huge.md"), "x".repeat(600 * 1024)).unwrap();
    let r = rig.rules().await;
    let skipped: Vec<(String, String)> = r["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| {
            (
                v["path"].as_str().unwrap().to_string(),
                v["reason"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert!(
        skipped.contains(&(".studio/rules/bin.md".into(), "not_utf8_text".into())),
        "{r}"
    );
    assert!(
        skipped.contains(&(".studio/rules/huge.md".into(), "file_too_large".into())),
        "{r}"
    );
}
