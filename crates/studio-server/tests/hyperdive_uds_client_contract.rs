use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use studio_server::hyperdive_uds_client::HyperDiveUdsSupervisor;

fn unique_tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = PathBuf::from(format!("/tmp/sn-hdu-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

#[test]
fn contract_hyperdive_uds_client_positive_starts_stops_and_estops_real_isolated_daemon() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf();
    let hd_bin = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| repo_root.join("target"))
        .join("debug/studio-hyperdive");
    if !hd_bin.is_file() {
        let status = std::process::Command::new("cargo")
            .args(["build", "-q", "--bin", "studio-hyperdive"])
            .current_dir(&repo_root)
            .status()
            .expect("build studio-hyperdive");
        assert!(status.success());
    }

    let tmp = unique_tmp_dir("pos");
    let sup = HyperDiveUdsSupervisor::new(Some(hd_bin), tmp.clone());
    assert!(sup.is_binary_available());

    let started = sup.start_daemon().expect("start isolated hyperdive daemon");
    assert!(started.running);
    assert!(started.isolated_process);
    let ds = started.daemon_status.expect("status payload");
    assert_eq!(ds["voice_code_included"], json!(false));
    assert_eq!(ds["capture_active"], json!(false));

    let estopped = sup.emergency_stop("contract_uds_estop").expect("uds estop");
    assert_eq!(estopped["emergency_stopped"], json!(true));

    let reset = sup
        .reset_stop_with_human_confirmation(true)
        .expect("human confirmed reset");
    assert_eq!(reset["emergency_stopped"], json!(false));

    let obs = sup
        .observe_safe_frame(false, false)
        .expect("no-image observe returns safe zero-capture metadata");
    assert_eq!(obs["capture_attempted"], json!(false));

    let observe_mode_denied = sup.execute_atomic_action(json!({
        "owner": {
            "pid": 999999,
            "start_time_us": 1,
            "window_id": 1,
            "bundle_id": "com.apple.calculator",
            "epoch": 1,
            "human_seq": 0
        },
        "mode": "observe",
        "action": { "kind": "click", "x": 100, "y": 100 }
    }));
    assert!(observe_mode_denied.is_err());

    sup.stop_daemon().expect("stop daemon");
    assert!(!sup.status().running);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn contract_hyperdive_uds_client_negative_rejects_missing_binary_and_unconfirmed_reset() {
    let tmp = unique_tmp_dir("neg");
    let sup = HyperDiveUdsSupervisor::new(Some(tmp.join("missing_hyperdive")), tmp.clone());
    assert!(!sup.is_binary_available());
    assert!(sup.start_daemon().is_err());
    assert!(sup.reset_stop_with_human_confirmation(false).is_err());
    assert!(sup.reset_stop_with_human_confirmation(true).is_err());

    let _ = fs::remove_dir_all(&tmp);
}
