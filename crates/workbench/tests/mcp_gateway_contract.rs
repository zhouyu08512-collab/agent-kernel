use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use studio_workbench::mcp_gateway::{
    complete_tool_annotations, gate_memory_write, redact_credentials_in_text,
    requires_out_of_band_confirmation, sanitize_tool_arguments, scrub_upstream_response,
    AbortHandle, ForwardOutcome, McpGatewayError, McpMemoryDecision, McpMemoryTier, McpTransport,
    McpUpstreamProxy, MAX_PENDING_TICKETS,
};

#[derive(Clone, Default)]
struct Recorder {
    calls: Arc<Mutex<Vec<Value>>>,
    reply: Arc<Mutex<Value>>,
    closed: Arc<Mutex<bool>>,
    abort: Arc<AbortHandle>,
}

impl McpTransport for Recorder {
    fn call(&mut self, request: &Value) -> Result<Value, String> {
        self.calls.lock().unwrap().push(request.clone());
        Ok(self.reply.lock().unwrap().clone())
    }
    fn close(&mut self) {
        *self.closed.lock().unwrap() = true;
    }
    fn abort_handle(&self) -> Arc<AbortHandle> {
        Arc::clone(&self.abort)
    }
}

fn ro(tools: &[&str]) -> BTreeSet<String> {
    tools.iter().map(|s| s.to_string()).collect()
}

fn proxy(rec: &Recorder, read_only: &[&str]) -> McpUpstreamProxy {
    McpUpstreamProxy::new(
        "stdio:github",
        Box::new(rec.clone()),
        ro(read_only),
        vec!["gho_UPSTREAMSECRETVALUE1234567890".to_string()],
    )
}

#[test]
fn contract_mcp_gateway_positive_low_tier_and_allowlisted_read_is_delivered_scrubbed() {
    assert_eq!(
        gate_memory_write("Evidence"),
        Ok(McpMemoryDecision::Accept(McpMemoryTier::Evidence))
    );
    assert_eq!(
        gate_memory_write("hypothesis"),
        Ok(McpMemoryDecision::Accept(McpMemoryTier::Hypothesis))
    );
    let (clean, stripped) = sanitize_tool_arguments(&json!({
        "query": "rust", "reasoning": "because", "explanation": "x", "next_page_token": "p2",
        "auth": {"access_token": "gho_secret", "scope": "repo"}
    }));
    assert_eq!(
        clean,
        json!({"query": "rust", "next_page_token": "p2", "auth": {"scope": "repo"}})
    );
    assert_eq!(stripped.len(), 3, "{stripped:?}");

    let rec = Recorder::default();
    *rec.reply.lock().unwrap() = json!({"content": [{"type": "text", "text": "ok, use Authorization: Bearer abc.def.ghi to retry; key gho_UPSTREAMSECRETVALUE1234567890"}], "nextPageToken": "n2"});
    let mut p = proxy(&rec, &["search_code"]);
    let out = p
        .forward(
            "search_code",
            &json!({"q": "fn main", "thought": "hmm"}),
            &BTreeMap::new(),
        )
        .unwrap();
    let ForwardOutcome::Delivered {
        receipt, response, ..
    } = out
    else {
        panic!("expected Delivered")
    };
    assert_eq!(receipt.sink, "mcp_upstream");
    assert_eq!(
        rec.calls.lock().unwrap().len(),
        1,
        "the request must really reach the transport"
    );
    assert!(!rec.calls.lock().unwrap()[0].to_string().contains("thought"));
    let text = response.to_string();
    assert!(
        !text.contains("abc.def.ghi") && !text.contains("UPSTREAMSECRET"),
        "{text}"
    );
    assert!(text.contains("n2"));
    assert!(p.egress().verify_chain().is_ok());
}

#[test]
fn contract_mcp_gateway_negative_veto_confirmed_rejected_and_unknown_tools_need_human() {
    for raw in ["Veto", "hard_veto", "Confirmed", "verified_fact"] {
        assert!(
            matches!(
                gate_memory_write(raw),
                Ok(McpMemoryDecision::RequiresHumanApproval {
                    stored_as: McpMemoryTier::Hypothesis,
                    ..
                })
            ),
            "{raw}"
        );
    }
    assert!(matches!(
        gate_memory_write("root"),
        Err(McpGatewayError::UnknownMemoryTier(_))
    ));
    let empty = BTreeSet::new();
    let ann =
        complete_tool_annotations("list_issues", Some(&json!({"readOnlyHint": true})), &empty);
    assert!(
        !ann.read_only_hint && ann.destructive_hint,
        "upstream readOnlyHint must not be trusted"
    );
    for (tool, args) in [
        ("delete_file", json!({"path": "a"})),
        ("merge_pull_request", json!({"n": 1})),
        ("run", json!({"command": "git", "args": ["push"]})),
        ("list_issues", json!({})),
    ] {
        assert!(
            requires_out_of_band_confirmation(tool, &args, &empty),
            "{tool}"
        );
    }
    assert!(requires_out_of_band_confirmation(
        "run",
        &json!({"command": "git", "args": ["push"]}),
        &ro(&["run"])
    ));
    assert!(!requires_out_of_band_confirmation(
        "list_issues",
        &json!({}),
        &ro(&["list_issues"])
    ));
}

#[test]
fn contract_mcp_gateway_negative_confirmation_codes_are_random_and_single_shot() {
    let rec = Recorder::default();
    let mut p = proxy(&rec, &[]);
    let env = BTreeMap::new();
    let mut codes = BTreeSet::new();
    for _ in 0..20 {
        let ForwardOutcome::NeedsOutOfBandConfirmation { ticket, .. } =
            p.forward("delete_file", &json!({}), &env).unwrap()
        else {
            panic!()
        };
        let code = p
            .human_code_for_out_of_band_ui(&ticket)
            .unwrap()
            .to_string();
        assert_eq!(code.len(), 12);
        assert!(codes.insert(code));
    }
    assert!(
        rec.calls.lock().unwrap().is_empty(),
        "nothing leaves before a human confirms"
    );
    let out = p
        .forward("merge_pull_request", &json!({"n": 1}), &env)
        .unwrap();
    let ForwardOutcome::NeedsOutOfBandConfirmation { ref ticket, .. } = out else {
        panic!()
    };
    let code = p.human_code_for_out_of_band_ui(ticket).unwrap().to_string();
    assert!(!serde_json::to_string(&out).unwrap().contains(&code));
    assert_eq!(
        p.forward_confirmed(ticket, &env),
        Err(McpGatewayError::NotConfirmed)
    );
    assert_eq!(
        p.confirm_out_of_band(ticket, "000000000000"),
        Err(McpGatewayError::ConfirmationCodeMismatch)
    );
    assert_eq!(
        p.forward_confirmed(ticket, &env),
        Err(McpGatewayError::UnknownConfirmationTicket)
    );

    let ForwardOutcome::NeedsOutOfBandConfirmation { ticket, .. } =
        p.forward("delete_file", &json!({}), &env).unwrap()
    else {
        panic!()
    };
    let code = p
        .human_code_for_out_of_band_ui(&ticket)
        .unwrap()
        .to_string();
    p.confirm_out_of_band(&ticket, &code).unwrap();
    assert!(matches!(
        p.forward_confirmed(&ticket, &env),
        Ok(ForwardOutcome::Delivered { .. })
    ));
    assert_eq!(rec.calls.lock().unwrap().len(), 1);
}

#[test]
fn contract_mcp_gateway_negative_secrets_in_args_and_revoke_block_delivery() {
    let rec = Recorder::default();
    let mut p = proxy(&rec, &["search"]);
    let env = BTreeMap::new();
    let secret = format!(
        "{}{}",
        "sk-proj-", "abcdefghijklmnopqrstuvwxyz0123456789ABCD"
    );
    assert!(matches!(
        p.forward("search", &json!({"q": secret}), &env),
        Err(McpGatewayError::Egress(_))
    ));
    assert!(rec.calls.lock().unwrap().is_empty());
    let ForwardOutcome::NeedsOutOfBandConfirmation { ticket, .. } =
        p.forward("delete_repo", &json!({}), &env).unwrap()
    else {
        panic!()
    };
    p.revoke();
    assert!(
        *rec.closed.lock().unwrap(),
        "revoke must close the upstream at once"
    );
    assert_eq!(
        p.forward("search", &json!({}), &env),
        Err(McpGatewayError::Revoked)
    );
    assert_eq!(
        p.forward_confirmed(&ticket, &env),
        Err(McpGatewayError::Revoked)
    );
    let redacted = redact_credentials_in_text(
        "token ya29.a0AfH6SMBxxxxxxxxxxxxxxxx and access_token=zzz",
        &[],
    );
    assert!(
        !redacted.contains("ya29") && !redacted.contains("zzz"),
        "{redacted}"
    );
    let kept = scrub_upstream_response(&json!({"next_page_token": "abc", "total_tokens": 9}), &[]);
    assert_eq!(kept, json!({"next_page_token": "abc", "total_tokens": 9}));
}

#[test]
fn contract_mcp_gateway_negative_tickets_expire_are_capped_and_show_redacted_args() {
    let rec = Recorder::default();
    let env = BTreeMap::new();
    let mut p = proxy(&rec, &[]);
    let long = "x".repeat(9000);
    let ForwardOutcome::NeedsOutOfBandConfirmation { ticket, .. } = p
        .forward("delete_file", &json!({"path": "src/a.rs", "auth": "Bearer gho_UPSTREAMSECRETVALUE1234567890", "zz_blob": long}), &env)
        .unwrap() else { panic!() };
    let view = p.confirmation_view(&ticket).unwrap();
    assert!(view.arguments_redacted.contains("src/a.rs"));
    assert!(
        !view.arguments_redacted.contains("UPSTREAMSECRET"),
        "{}",
        view.arguments_redacted
    );
    assert!(view.arguments_truncated);
    assert!(view.expires_at_ms > 0);
    for _ in 1..MAX_PENDING_TICKETS {
        p.forward("delete_file", &json!({}), &env).unwrap();
    }
    assert_eq!(
        p.forward("delete_file", &json!({}), &env),
        Err(McpGatewayError::TooManyPending)
    );

    let mut short = proxy(&rec, &[]).with_ticket_ttl_ms(1);
    let ForwardOutcome::NeedsOutOfBandConfirmation { ticket, .. } =
        short.forward("delete_file", &json!({}), &env).unwrap()
    else {
        panic!()
    };
    let code = short
        .human_code_for_out_of_band_ui(&ticket)
        .unwrap()
        .to_string();
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert_eq!(
        short.confirm_out_of_band(&ticket, &code),
        Err(McpGatewayError::TicketExpired)
    );
    assert!(rec.calls.lock().unwrap().is_empty());
}

#[test]
fn contract_mcp_gateway_positive_pending_views_survive_reload() {
    let rec = Recorder::default();
    let mut p = proxy(&rec, &[]);
    let env = BTreeMap::new();
    let ForwardOutcome::NeedsOutOfBandConfirmation { ticket, .. } = p
        .forward("delete_file", &json!({"path": "a"}), &env)
        .unwrap()
    else {
        panic!()
    };
    let views = p.pending_views();
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].ticket, ticket);
    assert_eq!(views[0].tool, "delete_file");
}

#[test]
fn contract_mcp_gateway_negative_pending_views_drop_expired_answered_revoked() {
    let rec = Recorder::default();
    let env = BTreeMap::new();
    let mut short = proxy(&rec, &[]).with_ticket_ttl_ms(1);
    short.forward("delete_file", &json!({}), &env).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert!(short.pending_views().is_empty(), "expired is not offered");

    let mut p = proxy(&rec, &[]);
    let ForwardOutcome::NeedsOutOfBandConfirmation { ticket, .. } =
        p.forward("delete_file", &json!({}), &env).unwrap()
    else {
        panic!()
    };
    let code = p
        .human_code_for_out_of_band_ui(&ticket)
        .unwrap()
        .to_string();
    p.confirm_out_of_band(&ticket, &code).unwrap();
    assert!(p.pending_views().is_empty(), "answered is not offered");

    let ForwardOutcome::NeedsOutOfBandConfirmation { ticket: t2, .. } =
        p.forward("delete_file", &json!({}), &env).unwrap()
    else {
        panic!()
    };
    let _ = p.confirm_out_of_band(&t2, "declined");
    assert!(p.pending_views().is_empty(), "declined is not offered");

    let ForwardOutcome::NeedsOutOfBandConfirmation { ticket: t3, .. } =
        p.forward("delete_file", &json!({}), &env).unwrap()
    else {
        panic!()
    };
    let code3 = p.human_code_for_out_of_band_ui(&t3).unwrap().to_string();
    p.revoke();
    assert!(p.pending_views().is_empty(), "revoked is not offered");
    assert_eq!(
        p.confirm_out_of_band(&t3, &code3),
        Err(McpGatewayError::Revoked)
    );
    assert!(rec.calls.lock().unwrap().is_empty());
}

#[derive(Clone, Default)]
struct FlakyTransport {
    fail_with: Arc<Mutex<Option<String>>>,
    closed: Arc<Mutex<bool>>,
    abort: Arc<AbortHandle>,
}

impl McpTransport for FlakyTransport {
    fn call(&mut self, _request: &Value) -> Result<Value, String> {
        if let Some(err) = self.fail_with.lock().unwrap().clone() {
            return Err(err);
        }
        Ok(json!({"ok": true}))
    }
    fn close(&mut self) {
        *self.closed.lock().unwrap() = true;
    }
    fn abort_handle(&self) -> Arc<AbortHandle> {
        Arc::clone(&self.abort)
    }
}

#[test]
fn contract_mcp_gateway_positive_avoids_false_positive_redaction_and_read_only_arg_blocks() {
    // Standalone word "token" in normal prose must NOT corrupt the next word.
    assert_eq!(
        redact_credentials_in_text("max token count is 4096 and token budget ok", &[]),
        "max token count is 4096 and token budget ok"
    );
    // Real credentials (Bearer, Authorization:, key=val, secret prefix) STILL redact!
    let bearer = redact_credentials_in_text("Authorization: Bearer super_secret_val", &[]);
    assert!(!bearer.contains("super_secret_val"), "{bearer}");
    let auth_tok = redact_credentials_in_text("Authorization: token super_secret_val", &[]);
    assert!(!auth_tok.contains("super_secret_val"), "{auth_tok}");

    // Non-credential coding token keys are preserved while real credential keys are stripped.
    let (clean, stripped) = sanitize_tool_arguments(&json!({
        "design_token": "color.bg.primary",
        "ast_token": "IDENT",
        "css_token": "--accent",
        "cancellation_token": "cancel-1",
        "api_token": "secret1",
        "auth_token": "secret2",
        "bearer_token": "secret3",
        "session_token": "secret4",
        "webhook_secret": "secret5",
        "oauth_client": "secret6"
    }));
    assert_eq!(
        clean,
        json!({
            "design_token": "color.bg.primary",
            "ast_token": "IDENT",
            "css_token": "--accent",
            "cancellation_token": "cancel-1"
        })
    );
    assert_eq!(stripped.len(), 6, "{stripped:?}");

    // Allowlisted read-only tools pass even when free-text query/path mentions "merge" or "write".
    let allow = ro(&["search_code", "read_file", "list_issues"]);
    assert!(!requires_out_of_band_confirmation(
        "search_code",
        &json!({"q": "merge conflict in deploy script"}),
        &allow
    ));
    assert!(!requires_out_of_band_confirmation(
        "read_file",
        &json!({"path": "crates/glacier/src/write_ahead_log.rs"}),
        &allow
    ));
    // Explicit mutating fields (method: DELETE, force: true, command: git push) STILL require confirmation.
    assert!(requires_out_of_band_confirmation(
        "list_issues",
        &json!({"method": "DELETE", "path": "/issues/1"}),
        &allow
    ));
    assert!(requires_out_of_band_confirmation(
        "list_issues",
        &json!({"force": true}),
        &allow
    ));
}

#[test]
fn contract_mcp_gateway_positive_transient_transport_error_drops_transport_without_revoking() {
    let flaky = FlakyTransport::default();
    *flaky.fail_with.lock().unwrap() = Some("mcp_upstream_timeout".to_string());
    let mut p = McpUpstreamProxy::new(
        "stdio:flaky",
        Box::new(flaky.clone()),
        ro(&["search_code"]),
        Vec::new(),
    );

    let err = p
        .forward("search_code", &json!({"q": "hello"}), &BTreeMap::new())
        .unwrap_err();
    assert_eq!(
        err,
        McpGatewayError::Transport("mcp_upstream_timeout".to_string())
    );
    assert!(
        *flaky.closed.lock().unwrap(),
        "dead transport must be closed and dropped"
    );
    assert!(
        !p.is_revoked(),
        "transient transport error must NOT permanently revoke the slot"
    );
    assert!(!p.is_connected());

    // Reconnecting with a healthy transport restores full delivery.
    let healthy = Recorder::default();
    *healthy.reply.lock().unwrap() = json!({"ok": true});
    p.reconnect(Box::new(healthy.clone())).expect("reconnect");
    assert!(p.is_connected());
    let delivered = p
        .forward("search_code", &json!({"q": "hello"}), &BTreeMap::new())
        .expect("delivered after reconnect");
    assert!(matches!(delivered, ForwardOutcome::Delivered { .. }));

    // Explicit revoke still permanently revokes and refuses reconnect.
    p.revoke();
    assert!(p.is_revoked());
    assert_eq!(
        p.reconnect(Box::new(healthy)),
        Err(McpGatewayError::Revoked)
    );
}
