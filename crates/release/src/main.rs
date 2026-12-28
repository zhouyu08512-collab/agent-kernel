#![forbid(unsafe_code)]

use serde::Serialize;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use studio_release::bundle_verifier::{
    candidate_app, verify_candidate_bundle_on_disk, write_candidate_bundle, APP_BUNDLE_NAME,
};
use studio_release::controlled_installer::{
    is_system_applications_target, ControlledReleaseExecutor, FaultInjection, InstallReceipt,
    InstallRequest, LocalInstallRequest, PROBE_TIMEOUT,
};
use studio_release::release_gate::{
    classify_macos_codesign_output, LocalInstallGateInput, ALLOWED_INSTALLER_ENTRYPOINT,
    LOCAL_INSTALLER_ENTRYPOINT,
};
use studio_seams::{
    ReleaseAuthStatus, ReleaseGateInput, ReleaseVerdict, RollbackPhase, SigningTrustClass,
};

#[derive(Debug, Serialize)]
struct SigningInspectionReport {
    target: String,
    signing_trust: SigningTrustClass,
    designated_requirement_present: bool,
    signature_trusted: bool,
    codesign_verify_ok: bool,
    trust_chain_ok: bool,
    display_summary: String,
}

#[derive(Debug, Serialize)]
struct RollbackRehearsalReport {
    rehearsal_only: bool,
    system_applications_touched: bool,
    product_verdict: ReleaseVerdict,
    release_auth: ReleaseAuthStatus,
    scenarios: Vec<InstallReceipt>,
    all_rehearsal_assertions_passed: bool,
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("--version") => {
            println!("studio-release-exec {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("package-bundle") => cmd_package_bundle(&args[2..]),
        Some("inspect-signing") => cmd_inspect_signing(&args[2..]),
        Some("rehearse-rollback") => cmd_rehearse_rollback(&args[2..]),
        Some("install") => cmd_install(&args[2..]),
        Some("local-install") => cmd_local_install(&args[2..]),
        _ => {
            println!(
                "studio-release-exec [--version | package-bundle <app> <out_dir> <sig_id> | inspect-signing <path> | rehearse-rollback <bundle_dir> <isolated_work_dir> | install <bundle_dir> <target_app> <user_data_dir> <desktop_data_dir> <staging_root> <gate_json> <idempotency_key> | local-install <bundle_dir> <target_app> <user_data_dir> <desktop_data_dir> <staging_root> <idempotency_key>]"
            );
            ExitCode::SUCCESS
        }
    }
}

fn cmd_package_bundle(args: &[String]) -> ExitCode {
    if args.len() < 3 {
        eprintln!("usage: package-bundle <app> <out_dir> <signature_id>");
        return ExitCode::from(2);
    }
    let app = PathBuf::from(&args[0]);
    let out_dir = PathBuf::from(&args[1]);
    let signature_id = &args[2];
    if is_system_applications_target(&out_dir) {
        eprintln!("refused:system_applications_cannot_be_bundle_staging_dir");
        return ExitCode::from(1);
    }
    match write_candidate_bundle(&app, &out_dir, signature_id) {
        Ok(manifest) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&manifest.hashes).unwrap_or_default()
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("package_bundle_failed:{err:?}");
            ExitCode::from(1)
        }
    }
}

// Security invariant: the gate is always evaluated; there is deliberately no option to skip it, and a target under /Applications is only written when the gate allows the release.
fn cmd_install(args: &[String]) -> ExitCode {
    if args.len() < 7 {
        eprintln!("usage: install <bundle_dir> <target_app> <user_data_dir> <desktop_data_dir> <staging_root> <gate_json> <idempotency_key>");
        return ExitCode::from(2);
    }
    let p: Vec<PathBuf> = args[..6].iter().map(PathBuf::from).collect();
    let gate: ReleaseGateInput = match fs::read_to_string(&p[5])
        .map_err(|e| e.to_string())
        .and_then(|raw| serde_json::from_str(&raw).map_err(|e| e.to_string()))
    {
        Ok(g) => g,
        Err(e) => {
            eprintln!("invalid_gate_json:{e}");
            return ExitCode::from(2);
        }
    };
    let req = InstallRequest {
        idempotency_key: &args[6],
        candidate_bundle_dir: &p[0],
        target_app_dir: &p[1],
        user_data_dir: &p[2],
        desktop_data_dir: &p[3],
        staging_root: &p[4],
        gate_input: &gate,
        allow_system_applications: true,
        fault_injection: FaultInjection::None,
        run_real_launch_probe: true,
        probe_timeout: PROBE_TIMEOUT,
    };
    match ControlledReleaseExecutor::new().execute_controlled_install(&req) {
        Ok(receipt) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&receipt).unwrap_or_default()
            );
            if receipt.decision.allowed && receipt.phase != RollbackPhase::RolledBack {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(err) => {
            if let Some(msg) = err.user_message() {
                eprintln!("{msg}");
            }
            eprintln!("install_refused:{err:?}");
            ExitCode::from(1)
        }
    }
}

fn cmd_local_install(args: &[String]) -> ExitCode {
    if args.len() < 6 {
        eprintln!("usage: local-install <bundle_dir> <target_app> <user_data_dir> <desktop_data_dir> <staging_root> <idempotency_key>");
        return ExitCode::from(2);
    }
    let p: Vec<PathBuf> = args[..5].iter().map(PathBuf::from).collect();
    let manifest = match verify_candidate_bundle_on_disk(&p[0]) {
        Ok(m) => m,
        Err(err) => {
            eprintln!("invalid_candidate_bundle:{err:?}");
            return ExitCode::from(1);
        }
    };
    let app = candidate_app(&p[0]);
    let signing = inspect_signing(&app);
    let gate = LocalInstallGateInput {
        candidate_bundle: manifest.hashes,
        signing_trust: signing.signing_trust,
        designated_requirement_present: signing.designated_requirement_present,
        installer_entrypoint: LOCAL_INSTALLER_ENTRYPOINT.to_string(),
        skip_verify_requested: false,
    };
    let req = LocalInstallRequest {
        idempotency_key: &args[5],
        candidate_bundle_dir: &p[0],
        target_app_dir: &p[1],
        user_data_dir: &p[2],
        desktop_data_dir: &p[3],
        staging_root: &p[4],
        gate_input: &gate,
        allow_system_applications: true,
        fault_injection: FaultInjection::None,
        run_real_launch_probe: true,
        probe_timeout: PROBE_TIMEOUT,
    };
    match ControlledReleaseExecutor::new().execute_local_signed_install(&req) {
        Ok(receipt) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&receipt).unwrap_or_default()
            );
            if receipt.decision.allowed && receipt.phase != RollbackPhase::RolledBack {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(err) => {
            if let Some(msg) = err.user_message() {
                eprintln!("{msg}");
            }
            eprintln!("local_install_refused:{err:?}");
            ExitCode::from(1)
        }
    }
}

fn inspect_signing(target: &Path) -> SigningInspectionReport {
    let display = Command::new("/usr/bin/codesign")
        .args(["--display", "--verbose=4", "-r", "-"])
        .arg(target)
        .output();
    let display_text = match display {
        Ok(out) => format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
        Err(err) => format!("codesign_exec_error:{err}"),
    };

    let codesign_verify_ok = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(target)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);

    let trust_chain_ok = Command::new("/usr/sbin/spctl")
        .args(["--assess", "--type", "execute", "--verbose=4"])
        .arg(target)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);

    let (signing_trust, designated_requirement_present) =
        classify_macos_codesign_output(codesign_verify_ok, trust_chain_ok, &display_text);

    SigningInspectionReport {
        target: target.display().to_string(),
        signing_trust,
        designated_requirement_present,
        signature_trusted: signing_trust.is_trusted() && designated_requirement_present,
        codesign_verify_ok,
        trust_chain_ok,
        display_summary: display_text
            .lines()
            .take(12)
            .collect::<Vec<_>>()
            .join(" | "),
    }
}

fn cmd_inspect_signing(args: &[String]) -> ExitCode {
    let Some(target_str) = args.first() else {
        eprintln!("usage: inspect-signing <path>");
        return ExitCode::from(2);
    };
    let target = Path::new(target_str);
    if !target.exists() {
        eprintln!("missing_signing_target:{target_str}");
        return ExitCode::from(1);
    }
    let report = inspect_signing(target);
    println!(
        "{}",
        serde_json::to_string_pretty(&report).unwrap_or_default()
    );
    ExitCode::SUCCESS
}

fn cmd_rehearse_rollback(args: &[String]) -> ExitCode {
    if args.len() < 2 {
        eprintln!("usage: rehearse-rollback <bundle_dir> <isolated_work_dir>");
        return ExitCode::from(2);
    }
    let bundle_dir = PathBuf::from(&args[0]);
    let work_dir = PathBuf::from(&args[1]);
    if is_system_applications_target(&work_dir) {
        eprintln!("refused:rehearsal_must_never_target_system_applications");
        return ExitCode::from(1);
    }

    let Ok(manifest) = verify_candidate_bundle_on_disk(&bundle_dir) else {
        eprintln!("invalid_candidate_bundle:{}", bundle_dir.display());
        return ExitCode::from(1);
    };

    let target_app_dir = work_dir.join("isolated_apps").join(APP_BUNDLE_NAME);
    let desktop_data_dir = work_dir.join("isolated_desktop_data");
    let user_data_dir = work_dir.join("isolated_userdata");
    let staging_root = work_dir.join("staging");

    if fs::create_dir_all(&user_data_dir).is_err()
        || fs::write(
            user_data_dir.join("config.json"),
            r#"{"schema_version":1,"partner_name":"搭档"}"#,
        )
        .is_err()
    {
        eprintln!("failed_to_seed_isolated_userdata");
        return ExitCode::from(1);
    }

    let executor = ControlledReleaseExecutor::new();
    let denied_gate = ReleaseGateInput {
        tool_verdict: ReleaseVerdict::Pass,
        product_verdict: ReleaseVerdict::Unverified,
        verified_bundle: manifest.hashes.clone(),
        candidate_bundle: manifest.hashes.clone(),
        signing_trust: SigningTrustClass::AdHoc,
        designated_requirement_present: false,
        e_release_check: ReleaseVerdict::Unverified,
        release_auth: ReleaseAuthStatus::Missing,
        rollback_verified: false,
        installer_entrypoint: ALLOWED_INSTALLER_ENTRYPOINT.to_string(),
        skip_verify_requested: false,
    };

    // RATIONALE: synthetic gate input is strictly confined to isolated rehearsal work_dir and never reports product PASS.
    let synthetic_rehearsal_gate = ReleaseGateInput {
        tool_verdict: ReleaseVerdict::Pass,
        product_verdict: ReleaseVerdict::Pass,
        verified_bundle: manifest.hashes.clone(),
        candidate_bundle: manifest.hashes.clone(),
        signing_trust: SigningTrustClass::UserTrustedLocalCert,
        designated_requirement_present: true,
        e_release_check: ReleaseVerdict::Pass,
        release_auth: ReleaseAuthStatus::ValidPreAuth,
        rollback_verified: true,
        installer_entrypoint: ALLOWED_INSTALLER_ENTRYPOINT.to_string(),
        skip_verify_requested: false,
    };

    let plans = [
        (
            "rehearsal-01-denied-unverified",
            &denied_gate,
            FaultInjection::None,
        ),
        (
            "rehearsal-02-clean-install",
            &synthetic_rehearsal_gate,
            FaultInjection::None,
        ),
        (
            "rehearsal-03-reinstall-same-candidate",
            &synthetic_rehearsal_gate,
            FaultInjection::None,
        ),
        (
            "rehearsal-04-launch-fail-rollback",
            &synthetic_rehearsal_gate,
            FaultInjection::PostInstallLaunchFailure,
        ),
        (
            "rehearsal-05-migration-fail-rollback",
            &synthetic_rehearsal_gate,
            FaultInjection::SchemaMigrationFailure,
        ),
        (
            "rehearsal-06-upgrade-verified",
            &synthetic_rehearsal_gate,
            FaultInjection::None,
        ),
        (
            "rehearsal-06-upgrade-verified",
            &synthetic_rehearsal_gate,
            FaultInjection::None,
        ),
    ];

    let mut scenarios = Vec::new();
    for (key, gate, fault) in plans {
        let req = InstallRequest {
            idempotency_key: key,
            candidate_bundle_dir: &bundle_dir,
            target_app_dir: &target_app_dir,
            user_data_dir: &user_data_dir,
            desktop_data_dir: &desktop_data_dir,
            staging_root: &staging_root,
            gate_input: gate,
            allow_system_applications: false,
            fault_injection: fault,
            run_real_launch_probe: true,
            probe_timeout: PROBE_TIMEOUT,
        };
        match executor.execute_controlled_install(&req) {
            Ok(receipt) => scenarios.push(receipt),
            Err(err) => {
                eprintln!("rehearsal_failed:{key}:{err:?}");
                return ExitCode::from(1);
            }
        }
    }

    let ok = !scenarios[0].decision.allowed
        && scenarios[0].after_target_sha.is_none()
        && scenarios[1].decision.allowed
        && scenarios[1].after_target_sha.as_deref() == Some(manifest.hashes.manifest_sha.as_str())
        && scenarios[2].after_target_sha.as_deref() == Some(manifest.hashes.manifest_sha.as_str())
        && scenarios[3].rollback_target_sha == scenarios[3].before_target_sha
        && scenarios[4].rollback_userdata_sha == scenarios[4].before_userdata_sha
        && scenarios[5].after_target_sha.as_deref() == Some(manifest.hashes.manifest_sha.as_str())
        && scenarios[6].duplicate_replayed;

    let report = RollbackRehearsalReport {
        rehearsal_only: true,
        system_applications_touched: false,
        product_verdict: ReleaseVerdict::Unverified,
        release_auth: ReleaseAuthStatus::NotApplicable,
        scenarios,
        all_rehearsal_assertions_passed: ok,
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&report).unwrap_or_default()
    );
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}
