use serde_json::json;
use studio_hyperdive::macos_driver::{decode_base64, parse_secure_mask_value, probe_capabilities};
use studio_hyperdive::process_identity::ProcessIdentity;
use studio_seams::SecureMaskState;

fn sample_owner() -> ProcessIdentity {
    ProcessIdentity {
        pid: std::process::id() as i32,
        start_time_us: 1_000_000,
        window_id: 42,
        bundle_id: "com.example.target".to_string(),
        epoch: 1,
        human_seq: 0,
    }
}

#[test]
fn contract_macos_driver_positive_probes_capabilities_decodes_base64_and_parses_valid_mask() {
    let caps = probe_capabilities();
    assert_eq!(caps["ok"], true);
    assert_eq!(caps["voice_code_included"], false);
    assert_eq!(caps["capture_active"], false);
    assert_eq!(caps["event_tap_active"], false);
    assert!(caps["screen_capture_access"].is_boolean());
    assert!(caps["ax_trusted"].is_boolean());
    assert!(caps["input_monitoring_access"].is_boolean());
    assert!(caps["post_event_access"].is_boolean());

    assert_eq!(decode_base64("iVBORw==").unwrap(), vec![137, 80, 78, 71]);
    assert_eq!(decode_base64("").unwrap(), Vec::<u8>::new());

    let owner = sample_owner();
    let clear = parse_secure_mask_value(
        &json!({ "ok": true, "state": "verified_clear", "rects": [] }),
        &owner,
    );
    assert!(clear.ok);
    assert_eq!(clear.state, SecureMaskState::VerifiedClear);

    let masked = parse_secure_mask_value(
        &json!({
            "ok": true,
            "state": "masked",
            "rects": [{ "x": 10.0, "y": 20.0, "width": 120.0, "height": 28.0 }]
        }),
        &owner,
    );
    assert!(masked.ok);
    assert_eq!(masked.state, SecureMaskState::Masked);
    assert_eq!(masked.rects.len(), 1);
}

#[test]
fn contract_macos_driver_negative_rejects_bad_base64_malformed_mask_and_unverifiable_state() {
    assert!(decode_base64("@@@invalid@@@").is_err());

    let owner = sample_owner();
    let neg_rect = parse_secure_mask_value(
        &json!({
            "ok": true,
            "state": "masked",
            "rects": [{ "x": 1.0, "y": 2.0, "width": -5.0, "height": 10.0 }]
        }),
        &owner,
    );
    assert!(!neg_rect.ok);
    assert_eq!(neg_rect.state, SecureMaskState::Unverifiable);

    let missing_field = parse_secure_mask_value(
        &json!({
            "ok": true,
            "state": "masked",
            "rects": [{ "x": 1.0, "y": 2.0, "width": 10.0 }]
        }),
        &owner,
    );
    assert!(!missing_field.ok);
    assert_eq!(missing_field.state, SecureMaskState::Unverifiable);

    let unverifiable = parse_secure_mask_value(
        &json!({ "ok": false, "state": "unverifiable", "reason": "ax_timeout" }),
        &owner,
    );
    assert!(!unverifiable.ok);
    assert_eq!(unverifiable.state, SecureMaskState::Unverifiable);
    assert_eq!(unverifiable.reason.as_deref(), Some("ax_timeout"));
}

#[test]
fn contract_macos_driver_positive_the_title_bar_is_cut_in_picture_rows() {
    use studio_hyperdive::macos_driver::content_crop_rows;
    assert_eq!(content_crop_rows(788.0, 28.0, 1576), Some(56));
    assert_eq!(content_crop_rows(788.0, 28.0, 788), Some(28));
    assert_eq!(content_crop_rows(700.0, 28.0, 1000), Some(40));
    assert_eq!(content_crop_rows(788.0, 0.0, 788), Some(0));
    assert_eq!(content_crop_rows(28.0, 28.0, 56), None);
    assert_eq!(content_crop_rows(0.0, 0.0, 56), None);
    assert_eq!(content_crop_rows(788.0, f64::NAN, 788), None);
}

#[cfg(target_os = "macos")]
#[test]
fn contract_macos_driver_positive_chinese_and_english_app_lookup_with_cache() {
    use studio_hyperdive::macos_driver::find_app_by_name;

    let calc_zh =
        find_app_by_name("计算器").expect("resolve Chinese 计算器 via InfoPlist.loctable");
    assert_eq!(
        calc_zh.bundle_id.to_ascii_lowercase(),
        "com.apple.calculator"
    );
    assert!(calc_zh.path.ends_with(".app"));

    // Second lookup exercises the (path, mtime) cache and English name resolution.
    let calc_en = find_app_by_name("Calculator").expect("resolve English Calculator");
    assert_eq!(
        calc_en.bundle_id.to_ascii_lowercase(),
        "com.apple.calculator"
    );

    let notes_zh = find_app_by_name("备忘录").expect("resolve Chinese 备忘录");
    assert_eq!(notes_zh.bundle_id.to_ascii_lowercase(), "com.apple.notes");

    let settings_zh = find_app_by_name("系统设置").expect("resolve Chinese 系统设置");
    assert_eq!(
        settings_zh.bundle_id.to_ascii_lowercase(),
        "com.apple.systempreferences"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn contract_macos_driver_negative_rejects_malicious_or_missing_app_queries() {
    use studio_hyperdive::macos_driver::find_app_by_name;

    for bad in [
        "",
        "   ",
        "--args",
        "../Calculator",
        "/System/Applications/Calculator.app",
    ] {
        assert_eq!(
            find_app_by_name(bad).unwrap_err(),
            "invalid_app_query",
            "{bad:?}"
        );
    }
    assert_eq!(
        find_app_by_name("AbsolutelyNonExistentApp987654321").unwrap_err(),
        "app_not_found"
    );
}
