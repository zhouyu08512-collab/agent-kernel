use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};
use studio_server::desktop_permissions::{
    build_states, parse_probe, responsible_app, settings_url, Functional, ProbeEntry, Tri,
};
use studio_server::studio_runtime::{build_studio_router, StudioAppState, StudioServerConfig};
use tower::ServiceExt;

const TOKEN: &str = "dev804-permissions-token-1234567890";

struct Rig {
    base: PathBuf,
    app: axum::Router,
}

fn write_exec(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

impl Rig {
    fn new(tag: &str, probe_body: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = PathBuf::from(format!("/tmp/sn-perm-{tag}-{}-{nanos}", std::process::id()));
        let ws = base.join("ws");
        fs::create_dir_all(&ws).unwrap();
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&ws)
            .output()
            .unwrap();
        let bin = base.join("fake-hyperdive");
        let caps = base.join("caps.json");
        fs::write(&caps, r#"{"ax_trusted":true,"post_event_access":true,"input_monitoring_access":false,"screen_capture_access":true,"capture_active":true,"event_tap_active":true}"#).unwrap();
        write_exec(
            &bin,
            &format!(
                "#!/bin/sh\ncase \"$1\" in\n doctor) printf '{{\"capabilities\":%s}}' \"$(cat {caps})\" ;;\n permissions-probe) {probe_body} ;;\n *) echo usage ;;\nesac\n",
                caps = caps.display()
            ),
        );
        let state = StudioAppState::try_new(StudioServerConfig {
            workspace_root: ws,
            data_dir: base.join("data"),
            web_dir: None,
            hyperdive_bin: Some(bin),
            bearer_token: TOKEN.to_string(),
        })
        .expect("state");
        let app = build_studio_router(state);
        Self { base, app }
    }

    fn set_caps(&self, caps: &str) {
        fs::write(self.base.join("caps.json"), caps).unwrap();
    }

    async fn call_as(
        &self,
        token: &str,
        method: &str,
        uri: &str,
        body: Value,
    ) -> (StatusCode, Value) {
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
        let st = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn call(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        self.call_as(TOKEN, method, uri, body).await
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn item<'a>(v: &'a Value, id: &str) -> &'a Value {
    v["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == id)
        .unwrap()
}

const GOOD_PROBE: &str = r#"echo '{"schema":"studio-hyperdive-permissions-probe/v1","accessibility":{"ok":true,"detail":"focused_app_read"},"input_monitoring":{"ok":false,"detail":"listen_tap_refused"},"screen_capture":{"ok":true,"detail":"window_titles_visible"}}'"#;

#[tokio::test]
async fn contract_desktop_permissions_positive_three_states_probe_on_click_and_settings_allowlist()
{
    let rig = Rig::new("pos", GOOD_PROBE);
    let (st, v) = rig
        .call("GET", "/api/desktop/permissions", Value::Null)
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["items"].as_array().unwrap().len(), 4);
    let ax = item(&v, "accessibility");
    assert_eq!(ax["authorized"], "yes");
    assert_eq!(
        ax["functional"], "unverified",
        "authorized never implies functional"
    );
    assert_eq!(item(&v, "post_event")["functional"], "not_verifiable");
    assert_eq!(
        item(&v, "screen_capture")["active"],
        "no",
        "doctor's fresh-process capture_active is ignored"
    );
    assert_eq!(
        item(&v, "screen_capture")["active_detail"],
        "daemon_not_running"
    );
    assert!(v["responsible_app"]["name"]
        .as_str()
        .is_some_and(|s| !s.is_empty()));

    let (st, v) = rig
        .call("POST", "/api/desktop/permissions/probe", Value::Null)
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(item(&v, "accessibility")["functional"], "yes");
    assert_eq!(item(&v, "input_monitoring")["functional"], "no");
    assert_eq!(item(&v, "screen_capture")["functional"], "yes");
    assert_eq!(
        item(&v, "post_event")["functional"],
        "not_verifiable",
        "sending events is never test-fired"
    );
    assert!(item(&v, "accessibility")["functional_checked_at_ms"]
        .as_u64()
        .is_some());

    rig.set_caps(r#"{"ax_trusted":false,"post_event_access":true,"input_monitoring_access":false,"screen_capture_access":true}"#);
    let (_, v) = rig
        .call("GET", "/api/desktop/permissions", Value::Null)
        .await;
    assert_eq!(item(&v, "accessibility")["authorized"], "no");
    assert_eq!(
        item(&v, "accessibility")["functional"],
        "unverified",
        "a probe from another authorization is dropped"
    );
    assert_eq!(item(&v, "screen_capture")["functional"], "yes");

    let log = rig.base.join("opened.log");
    let opener = rig.base.join("opener");
    write_exec(
        &opener,
        &format!("#!/bin/sh\necho \"$1\" >> {}\n", log.display()),
    );
    std::env::set_var("STUDIO_SETTINGS_OPENER", &opener);
    let (st, v) = rig
        .call(
            "POST",
            "/api/desktop/permissions/open-settings",
            json!({"item": "input_monitoring"}),
        )
        .await;
    std::env::remove_var("STUDIO_SETTINGS_OPENER");
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(
        fs::read_to_string(&log).unwrap().trim(),
        "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent"
    );

    let mut daemon = json!({"capture_active": true, "held_tickets": 0});
    let s = build_states(None, Some(&daemon), &[]);
    assert_eq!(
        s.iter().find(|i| i.id == "screen_capture").unwrap().active,
        Tri::Yes
    );
    assert_eq!(
        s.iter().find(|i| i.id == "post_event").unwrap().active,
        Tri::No
    );
    assert_eq!(
        s.iter()
            .find(|i| i.id == "input_monitoring")
            .unwrap()
            .active,
        Tri::Unknown,
        "a missing daemon field is unknown, not no"
    );
    daemon["event_tap_active"] = json!(true);
    let s = build_states(None, Some(&daemon), &[]);
    assert_eq!(
        s.iter()
            .find(|i| i.id == "input_monitoring")
            .unwrap()
            .active,
        Tri::Yes
    );
    assert!(
        s.iter().all(|i| i.authorized == Tri::Unknown),
        "no doctor means unknown authorization"
    );

    let terminal = responsible_app(
        &[
            "/path/target/debug/studio-server".into(),
            "-zsh".into(),
            "login".into(),
            "/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal".into(),
        ],
        Path::new("/x/studio-hyperdive"),
    );
    assert_eq!(
        (terminal.name.as_str(), terminal.launched_from_terminal),
        ("Terminal", true)
    );
    let shell = responsible_app(
        &[
            "/Applications/Studio.app/Contents/MacOS/studio-server".into(),
            "/Applications/Studio.app/Contents/MacOS/studio-desktop".into(),
        ],
        Path::new("/x/studio-hyperdive"),
    );
    assert_eq!(
        (shell.name.as_str(), shell.launched_from_terminal),
        ("Studio", false)
    );
}

#[tokio::test]
async fn contract_desktop_permissions_negative_unsupported_probe_unknown_item_and_auth() {
    let rig = Rig::new("neg", "echo usage");
    let (st, v) = rig
        .call("POST", "/api/desktop/permissions/probe", Value::Null)
        .await;
    assert_eq!(
        (st, v["error"].as_str()),
        (
            StatusCode::NOT_IMPLEMENTED,
            Some("desktop_permissions_probe_unsupported")
        ),
        "an older binary that only prints usage is not wired yet"
    );
    let (_, v) = rig
        .call("GET", "/api/desktop/permissions", Value::Null)
        .await;
    assert!(v["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|i| i["functional"] != "yes"));

    let (st, v) = rig
        .call(
            "POST",
            "/api/desktop/permissions/open-settings",
            json!({"item": "camera"}),
        )
        .await;
    assert_eq!(
        (st, v["error"].as_str()),
        (
            StatusCode::BAD_REQUEST,
            Some("desktop_permissions_unknown_item")
        )
    );
    assert!(settings_url("microphone").is_none());

    assert!(parse_probe(b"usage").is_err());
    assert!(parse_probe(br#"{"schema":"other/v9","accessibility":{"ok":true}}"#).is_err());
    let p = parse_probe(
        br#"{"schema":"studio-hyperdive-permissions-probe/v1","accessibility":{"ok":true}}"#,
    )
    .unwrap();
    assert_eq!(
        p.iter()
            .find(|(id, _, _)| id == "screen_capture")
            .unwrap()
            .1,
        Functional::Unverified,
        "a missing probe answer stays unverified"
    );

    let stale = ProbeEntry {
        functional: Functional::Yes,
        detail: None,
        checked_at_ms: 1,
        authorized_at_probe: Tri::No,
    };
    let caps = json!({"ax_trusted": true});
    let s = build_states(Some(&caps), None, &[("accessibility".into(), Some(stale))]);
    assert_eq!(s[0].functional, Functional::Unverified);

    let slow = Rig::new("slow", "sleep 30");
    let started = std::time::Instant::now();
    let (st, v) = slow
        .call("POST", "/api/desktop/permissions/probe", Value::Null)
        .await;
    assert_eq!(
        (st, v["error"].as_str()),
        (
            StatusCode::GATEWAY_TIMEOUT,
            Some("desktop_permissions_probe_timeout")
        )
    );
    assert!(started.elapsed().as_secs() < 15);

    let (_, mcp) = rig.call("GET", "/api/mcp/token", Value::Null).await;
    let (st, _) = rig
        .call_as(
            mcp["mcp_token"].as_str().unwrap(),
            "GET",
            "/api/desktop/permissions",
            Value::Null,
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}
