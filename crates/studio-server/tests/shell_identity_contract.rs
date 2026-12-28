use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use studio_server::shell_identity::{instance_nonce, set_instance_nonce};
use studio_server::studio_runtime::{build_studio_router, StudioAppState, StudioServerConfig};
use tower::ServiceExt;

const TOKEN: &str = "dev805-shell-identity-token-123456";

async fn get(app: &axum::Router, token: &str) -> (StatusCode, Value) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/shell/identity")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let st = resp.status();
    let b = resp.into_body().collect().await.unwrap().to_bytes();
    (st, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

#[tokio::test]
async fn contract_shell_identity_positive_reports_nonce_and_pid_with_token_and_rejects_bad_nonces()
{
    assert!(!set_instance_nonce("short"), "too short");
    assert!(
        !set_instance_nonce("zz00112233445566778899aabbccddeeff"),
        "not hex"
    );
    assert!(instance_nonce().is_none(), "rejected values never stick");
    let base = PathBuf::from(format!("/tmp/sn-805-{}-identity", std::process::id()));
    let ws = base.join("ws");
    fs::create_dir_all(&ws).unwrap();
    Command::new("git")
        .args(["init", "-q"])
        .current_dir(&ws)
        .output()
        .unwrap();
    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: ws,
        data_dir: base.join("data"),
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: TOKEN.to_string(),
    })
    .unwrap();
    let app = build_studio_router(state);
    let (st, v) = get(&app, TOKEN).await;
    assert_eq!(
        (st, v["instance"].clone()),
        (StatusCode::OK, Value::Null),
        "a server started without a nonce cannot claim an identity"
    );
    assert!(set_instance_nonce("00112233445566778899aabbccddeeff"));
    assert!(
        !set_instance_nonce("ffeeddccbbaa99887766554433221100"),
        "the nonce is set once"
    );
    let (st, v) = get(&app, TOKEN).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["instance"], "00112233445566778899aabbccddeeff");
    assert_eq!(v["pid"].as_u64(), Some(std::process::id() as u64));
    let (st, _) = get(&app, "wrong-token-wrong-token").await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn contract_shell_identity_negative_requires_token() {
    let base = PathBuf::from(format!("/tmp/sn-805-{}-identity-neg", std::process::id()));
    let ws = base.join("ws");
    fs::create_dir_all(&ws).unwrap();
    Command::new("git")
        .args(["init", "-q"])
        .current_dir(&ws)
        .output()
        .unwrap();
    let state = StudioAppState::try_new(StudioServerConfig {
        workspace_root: ws,
        data_dir: base.join("data"),
        web_dir: None,
        hyperdive_bin: None,
        bearer_token: TOKEN.to_string(),
    })
    .unwrap();
    let app = build_studio_router(state);
    let (st, v) = get(&app, "").await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert!(
        v.get("instance").is_none() && v.get("pid").is_none(),
        "nothing about the instance leaks without a token"
    );
    let _ = fs::remove_dir_all(&base);
}
