use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};
use studio_server::quit_readiness::{busy_items, count_terminal_programs, Sources};
use studio_server::studio_runtime::{build_studio_router, StudioAppState, StudioServerConfig};
use tower::ServiceExt;

const TOKEN: &str = "p02-quit-readiness-token-1234567";

async fn get(app: &axum::Router, token: &str) -> (StatusCode, Value) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/shell/quit-readiness")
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

fn kinds(v: &[Value]) -> Vec<String> {
    v.iter()
        .map(|i| i["kind"].as_str().unwrap_or("").to_string())
        .collect()
}

#[test]
fn contract_quit_readiness_positive_every_source_that_cmd_q_would_end_is_reported() {
    let idle = Sources {
        approvals: Some(0),
        terminal_programs: Some(0),
        ..Sources::default()
    };
    assert!(busy_items(&idle).is_empty());
    let all = Sources {
        replies: 2,
        turn_control_active: true,
        desktop_task: true,
        desktop_waiting: true,
        approvals: Some(3),
        terminal_programs: Some(1),
        voice_on: true,
        arena_runs: 1,
        review_running: true,
    };
    assert_eq!(
        kinds(&busy_items(&all)),
        [
            "reply",
            "desktop_task",
            "approval",
            "terminal",
            "voice",
            "arena",
            "auto_review"
        ]
    );
    for one in [
        Sources {
            replies: 1,
            ..idle.clone()
        },
        Sources {
            turn_control_active: true,
            ..idle.clone()
        },
        Sources {
            desktop_task: true,
            ..idle.clone()
        },
        Sources {
            desktop_waiting: true,
            ..idle.clone()
        },
        Sources {
            approvals: Some(1),
            ..idle.clone()
        },
        Sources {
            terminal_programs: Some(1),
            ..idle.clone()
        },
        Sources {
            voice_on: true,
            ..idle.clone()
        },
        Sources {
            arena_runs: 1,
            ..idle.clone()
        },
        Sources {
            review_running: true,
            ..idle.clone()
        },
    ] {
        assert_eq!(busy_items(&one).len(), 1, "{one:?}");
    }
    let ps = "  10  1\n  20 10\n  30  1\n";
    assert_eq!(
        count_terminal_programs(&[Some(10), Some(30)], Some(ps)),
        Some(1)
    );
    assert_eq!(count_terminal_programs(&[], None), Some(0));
}

#[test]
fn contract_quit_readiness_negative_anything_unreadable_counts_as_busy() {
    let unknown_approvals = Sources {
        approvals: None,
        terminal_programs: Some(0),
        ..Sources::default()
    };
    assert_eq!(kinds(&busy_items(&unknown_approvals)), ["approval_unknown"]);
    let unknown_terminal = Sources {
        approvals: Some(0),
        terminal_programs: None,
        ..Sources::default()
    };
    assert_eq!(kinds(&busy_items(&unknown_terminal)), ["terminal_unknown"]);
    assert_eq!(
        count_terminal_programs(&[Some(10)], None),
        None,
        "ps failed"
    );
    assert_eq!(
        count_terminal_programs(&[None], Some("1 1\n")),
        None,
        "shell not reported yet"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_quit_readiness_positive_real_terminal_program_and_token() {
    let base = PathBuf::from(format!("/tmp/sn-p02-quitready-{}", std::process::id()));
    let ws = base.join("ws");
    fs::create_dir_all(&ws).unwrap();
    Command::new("git")
        .args(["init", "-q"])
        .current_dir(&ws)
        .output()
        .unwrap();
    let state = StudioAppState::try_new_with_dialog_check(
        StudioServerConfig {
            workspace_root: ws.clone(),
            data_dir: base.join("data"),
            web_dir: None,
            hyperdive_bin: None,
            bearer_token: TOKEN.to_string(),
        },
        || false,
    )
    .unwrap();
    let app = build_studio_router(state.clone());
    let (st, _) = get(&app, "wrong-token-wrong-token-1234").await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, v) = get(&app, TOKEN).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["idle"], true, "{v}");

    let sess = state.pty_host.spawn_session(ws.clone()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (_, v) = get(&app, TOKEN).await;
        if v["idle"] == true {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "an empty shell must become idle: {v}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    state
        .pty_host
        .write_command(&sess.session_id, "sleep 30")
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (_, v) = get(&app, TOKEN).await;
        if kinds(v["busy"].as_array().unwrap()).contains(&"terminal".to_string()) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "sleep in the terminal must count as busy: {v}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    state.pty_host.close_all();
    let _ = fs::remove_dir_all(&base);
}
