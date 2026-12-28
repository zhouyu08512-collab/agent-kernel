use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use studio_release::bundle_verifier::{
    candidate_app, compute_directory_inventory, verify_candidate_bundle_on_disk,
    verify_isolated_launch_hygiene, write_candidate_bundle, BundleError, CandidateBundleManifest,
    IsolatedLaunchReport, APP_BUNDLE_NAME,
};
use studio_release::controlled_installer::{
    ControlledReleaseExecutor, FaultInjection, InstallRequest, InstallStep, InstallerError,
    LocalInstallRequest, ALL_STEPS,
};
use studio_release::release_gate::{
    classify_macos_codesign_output, evaluate_local_signed_install_gate, evaluate_option_a_gate,
    verify_hermetic_reuse, LocalInstallGateInput, ALLOWED_INSTALLER_ENTRYPOINT,
    LOCAL_INSTALLER_ENTRYPOINT,
};
use studio_seams::{
    ArtifactBundleHashes, FourDigestKey, ReleaseAction, ReleaseAuthStatus, ReleaseGateInput,
    ReleaseVerdict, RollbackPhase, SigningTrustClass,
};

// Security invariant: every test writes only below this prefix in /tmp, in a folder it created itself; anything else is refused before it is touched.
const TMP_PREFIX: &str = "/tmp/sn-p02-inst-";

fn unique_tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = PathBuf::from(format!("{TMP_PREFIX}{tag}-{}-{nanos}", std::process::id()));
    assert!(!dir.exists());
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn remove_tmp(dir: &Path) {
    assert!(
        dir.to_string_lossy().starts_with(TMP_PREFIX),
        "refuse {dir:?}"
    );
    let _ = fs::remove_dir_all(dir);
}

fn sample_bundle_hashes() -> ArtifactBundleHashes {
    ArtifactBundleHashes {
        core_binary_sha: "a".repeat(64),
        hud_binary_sha: "b".repeat(64),
        frontend_bundle_sha: "c".repeat(64),
        adapters_sha: "d".repeat(64),
        rules_sha: "e".repeat(64),
        signature_id: "com.agentkernel.studio.next:leaf-sha1".to_string(),
        manifest_sha: "f".repeat(64),
    }
}

fn passing_gate(bundle: ArtifactBundleHashes) -> ReleaseGateInput {
    ReleaseGateInput {
        tool_verdict: ReleaseVerdict::Pass,
        product_verdict: ReleaseVerdict::Pass,
        verified_bundle: bundle.clone(),
        candidate_bundle: bundle,
        signing_trust: SigningTrustClass::AppleTrusted,
        designated_requirement_present: true,
        e_release_check: ReleaseVerdict::Pass,
        release_auth: ReleaseAuthStatus::ValidPreAuth,
        rollback_verified: true,
        installer_entrypoint: ALLOWED_INSTALLER_ENTRYPOINT.to_string(),
        skip_verify_requested: false,
    }
}

fn write_exec(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(path, body).expect("write");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod");
}

// RATIONALE: a small stand-in with the real app's layout (four programs, the HyperDive helper app, web files, Info.plist); each program answers the installer's start-up probe the way the real one does.
fn fake_app(root: &Path, marker: &str) -> PathBuf {
    let app = root.join(APP_BUNDLE_NAME);
    let macos = app.join("Contents/MacOS");
    write_exec(
        &macos.join("studio-desktop"),
        &format!(
            "#!/bin/sh\n# {marker}\nd=$(cd \"$(dirname \"$0\")\" && pwd)\nprintf '{{\"ok\":true,\"server_bin\":\"%s/studio-server\",\"web_dir_ready\":true}}\\n' \"$d\"\n"
        ),
    );
    write_exec(
        &macos.join("studio-server"),
        &format!("#!/bin/sh\necho studio-server {marker}\n"),
    );
    write_exec(
        &macos.join("studio-websnap"),
        &format!("#!/bin/sh\necho websnap {marker}\n"),
    );
    write_exec(
        &macos.join("studio-hyperdive"),
        &format!("#!/bin/sh\necho '{{\"engine\":\"{marker}\"}}'\n"),
    );
    write_exec(
        &app.join("Contents/Helpers/HyperDive.app/Contents/MacOS/HyperDive"),
        &format!("#!/bin/sh\necho {marker}\n"),
    );
    fs::write(
        app.join("Contents/Info.plist"),
        format!("<plist>{marker}</plist>"),
    )
    .expect("plist");
    let web = app.join("Contents/Resources/web");
    fs::create_dir_all(web.join("assets")).expect("web");
    fs::write(web.join("index.html"), format!("<html>{marker}</html>")).expect("index");
    fs::write(
        web.join("assets/app.js"),
        format!("console.log('{marker}')"),
    )
    .expect("js");
    symlink("index.html", web.join("latest.html")).expect("link");
    app
}

fn package(root: &Path, marker: &str) -> (PathBuf, CandidateBundleManifest) {
    let src = fake_app(&root.join(format!("src-{marker}")), marker);
    let out = root.join(format!("cand-{marker}"));
    let m = write_candidate_bundle(&src, &out, &format!("sig-{marker}")).expect("package");
    (out, m)
}

fn sha(dir: &Path) -> Option<String> {
    compute_directory_inventory(dir, None)
        .ok()
        .map(|i| i.manifest_sha256)
}

struct Layout {
    target: PathBuf,
    user_data: PathBuf,
    desktop_data: PathBuf,
    staging: PathBuf,
}

fn layout(tmp: &Path) -> Layout {
    let l = Layout {
        target: tmp.join("apps").join(APP_BUNDLE_NAME),
        user_data: tmp.join("userdata"),
        desktop_data: tmp.join("desktop-data"),
        staging: tmp.join("staging"),
    };
    fs::create_dir_all(&l.user_data).expect("ud");
    fs::write(l.user_data.join("config.json"), b"{\"partner\":\"ok\"}").expect("cfg");
    l
}

fn install(
    l: &Layout,
    key: &str,
    cand: &Path,
    gate: &ReleaseGateInput,
    fault: FaultInjection,
) -> Result<studio_release::controlled_installer::InstallReceipt, InstallerError> {
    ControlledReleaseExecutor::new().execute_controlled_install(&InstallRequest {
        idempotency_key: key,
        candidate_bundle_dir: cand,
        target_app_dir: &l.target,
        user_data_dir: &l.user_data,
        desktop_data_dir: &l.desktop_data,
        staging_root: &l.staging,
        gate_input: gate,
        allow_system_applications: false,
        fault_injection: fault,
        run_real_launch_probe: true,
        probe_timeout: Duration::from_secs(60),
    })
}

fn leftovers(l: &Layout) -> Vec<String> {
    let mut found = Vec::new();
    for dir in [
        l.target.parent().expect("p"),
        l.user_data.parent().expect("p"),
    ] {
        for e in fs::read_dir(dir).expect("ls").flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n.contains(".install-")
                || n.contains(".backup-")
                || n.contains(".restore-")
                || n.contains("swap-probe")
            {
                found.push(n);
            }
        }
    }
    found
}
#[test]
fn contract_release_gate_positive_allows_only_exact_option_a_combination_and_hermetic_four_digest_match(
) {
    let bundle = sample_bundle_hashes();
    let gate = passing_gate(bundle.clone());
    let decision = evaluate_option_a_gate(&gate);
    assert!(decision.allowed);
    assert_eq!(decision.action, ReleaseAction::AllowInstall);
    assert!(decision.reasons.is_empty());

    let mut allowed_count = 0usize;
    for tool in [
        ReleaseVerdict::Pass,
        ReleaseVerdict::Fail,
        ReleaseVerdict::Unverified,
    ] {
        for product in [
            ReleaseVerdict::Pass,
            ReleaseVerdict::Fail,
            ReleaseVerdict::Unverified,
        ] {
            for bundle_match in [true, false] {
                for signing in [
                    SigningTrustClass::AppleTrusted,
                    SigningTrustClass::StableSelfSignedUntrusted,
                ] {
                    for e_check in [ReleaseVerdict::Pass, ReleaseVerdict::Fail] {
                        for auth in [ReleaseAuthStatus::ValidPreAuth, ReleaseAuthStatus::Missing] {
                            for rollback in [true, false] {
                                let mut cand = bundle.clone();
                                if !bundle_match {
                                    cand.hud_binary_sha = "9".repeat(64);
                                }
                                let req = ReleaseGateInput {
                                    tool_verdict: tool,
                                    product_verdict: product,
                                    verified_bundle: bundle.clone(),
                                    candidate_bundle: cand,
                                    signing_trust: signing,
                                    designated_requirement_present: true,
                                    e_release_check: e_check,
                                    release_auth: auth,
                                    rollback_verified: rollback,
                                    installer_entrypoint: ALLOWED_INSTALLER_ENTRYPOINT.to_string(),
                                    skip_verify_requested: false,
                                };
                                if evaluate_option_a_gate(&req).allowed {
                                    allowed_count += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    assert_eq!(allowed_count, 1);

    let key = FourDigestKey {
        combined_tree_sha: "1".repeat(64),
        env_lock_hash: "2".repeat(64),
        oracle_hash: "3".repeat(64),
        candidate_artifact_hash: "4".repeat(64),
    };
    assert!(verify_hermetic_reuse(&key, &key, false).is_ok());

    let (trust, dr) = classify_macos_codesign_output(
        true,
        true,
        "Authority=Developer ID Application: Test\ndesignated => identifier \"com.agentkernel.studio.next\" and anchor apple generic",
    );
    assert_eq!(trust, SigningTrustClass::AppleTrusted);
    assert!(dr);
}

#[test]
fn contract_release_gate_negative_rejects_a08_component_swaps_untrusted_signing_bypass_and_runtime_reuse(
) {
    let base_bundle = sample_bundle_hashes();
    type BundleMutator = fn(&mut ArtifactBundleHashes);
    let swap_cases: [(&str, BundleMutator); 7] = [
        ("core_binary_sha", |b| b.core_binary_sha = "0".repeat(64)),
        ("hud_binary_sha", |b| b.hud_binary_sha = "0".repeat(64)),
        ("frontend_bundle_sha", |b| {
            b.frontend_bundle_sha = "0".repeat(64)
        }),
        ("adapters_sha", |b| b.adapters_sha = "0".repeat(64)),
        ("rules_sha", |b| b.rules_sha = "0".repeat(64)),
        ("signature_id", |b| {
            b.signature_id = "swapped-cert".to_string()
        }),
        ("manifest_sha", |b| b.manifest_sha = "0".repeat(64)),
    ];
    for (field, mutator) in swap_cases {
        let mut req = passing_gate(base_bundle.clone());
        mutator(&mut req.candidate_bundle);
        let dec = evaluate_option_a_gate(&req);
        assert!(!dec.allowed, "swap {field} must deny");
        assert!(dec
            .reasons
            .iter()
            .any(|r| r == &format!("bundle_mismatch:{field}")));
    }

    let mut skip_req = passing_gate(base_bundle.clone());
    skip_req.skip_verify_requested = true;
    assert!(!evaluate_option_a_gate(&skip_req).allowed);

    let mut legacy_entry = passing_gate(base_bundle.clone());
    legacy_entry.installer_entrypoint = "legacy_deploy_script".to_string();
    assert!(!evaluate_option_a_gate(&legacy_entry).allowed);

    let mut no_dr = passing_gate(base_bundle.clone());
    no_dr.designated_requirement_present = false;
    assert!(!evaluate_option_a_gate(&no_dr).allowed);

    let (adhoc_trust, adhoc_dr) =
        classify_macos_codesign_output(true, false, "Signature=adhoc\nCodeDirectory v=20400");
    assert_eq!(adhoc_trust, SigningTrustClass::AdHoc);
    assert!(!adhoc_dr);

    let (untrusted_local, dr_present) = classify_macos_codesign_output(
        true,
        false,
        "Authority=Studio Local Signing\ndesignated => identifier \"com.agentkernel.studio.next\" and certificate leaf = H\"deadbeef\"",
    );
    assert_eq!(
        untrusted_local,
        SigningTrustClass::StableSelfSignedUntrusted
    );
    assert!(dr_present);
    assert!(!untrusted_local.is_trusted());

    let k1 = FourDigestKey {
        combined_tree_sha: "1".repeat(64),
        env_lock_hash: "2".repeat(64),
        oracle_hash: "3".repeat(64),
        candidate_artifact_hash: "4".repeat(64),
    };
    let mut k2 = k1.clone();
    k2.candidate_artifact_hash = "9".repeat(64);
    assert!(verify_hermetic_reuse(&k1, &k2, false).is_err());
    assert!(verify_hermetic_reuse(&k1, &k1, true).is_err());
}

#[test]
fn contract_bundle_verifier_positive_writes_verifies_bundle_and_clean_isolated_launch() {
    let tmp = unique_tmp_dir("bundle-pos");
    let (out_dir, manifest) = package(&tmp, "v1");
    let verified = verify_candidate_bundle_on_disk(&out_dir).expect("verify bundle");
    assert_eq!(manifest, verified);
    assert!(verified.hashes.is_complete());
    assert_eq!(verified.schema_version, 2);
    // The relative link inside the app is copied as a link with the same target.
    let link = candidate_app(&out_dir).join("Contents/Resources/web/latest.html");
    assert_eq!(
        fs::read_link(&link).expect("link"),
        PathBuf::from("index.html")
    );
    let entry = verified
        .inventory
        .entries
        .iter()
        .find(|e| e.rel_path == "Contents/MacOS/studio-server")
        .expect("server listed");
    assert_eq!(entry.mode & 0o777, 0o755);

    let launch = IsolatedLaunchReport {
        bundle_root: out_dir.clone(),
        source_repo_root: tmp.join("source_repo"),
        launched_binary_path: candidate_app(&out_dir).join("Contents/MacOS/studio-desktop"),
        reused_existing_daemon_pid: false,
        personal_config_reads: 0,
        custom_external_adapters_preserved: true,
        residual_child_pids: 0,
        residual_open_ports: 0,
        capture_active_after_exit: false,
        held_input_keys_after_exit: 0,
        unexpected_system_dialog_bypassed: false,
    };
    assert!(verify_isolated_launch_hygiene(&launch).is_ok());
    remove_tmp(&tmp);
}

#[test]
fn contract_bundle_verifier_negative_rejects_old_layout_tamper_mode_links_and_dirty_launch() {
    let tmp = unique_tmp_dir("bundle-neg");

    // Old bin/ layout is no longer a candidate.
    let old = tmp.join("old/bin");
    write_exec(&old.join("studio-next"), "#!/bin/sh\n");
    assert!(write_candidate_bundle(&tmp.join("old"), &tmp.join("cand-old"), "s").is_err());

    // Content change, permission change and link retarget are each caught.
    let (out_dir, _) = package(&tmp, "v1");
    let app = candidate_app(&out_dir);
    let js = app.join("Contents/Resources/web/assets/app.js");
    let original = fs::read(&js).expect("read");
    fs::write(&js, b"tampered").expect("tamper");
    assert!(matches!(
        verify_candidate_bundle_on_disk(&out_dir),
        Err(BundleError::DigestMismatch { .. })
    ));
    fs::write(&js, original).expect("restore");
    verify_candidate_bundle_on_disk(&out_dir).expect("restored ok");
    let srv = app.join("Contents/MacOS/studio-server");
    fs::set_permissions(&srv, fs::Permissions::from_mode(0o700)).expect("chmod");
    assert!(verify_candidate_bundle_on_disk(&out_dir).is_err());
    fs::set_permissions(&srv, fs::Permissions::from_mode(0o755)).expect("chmod back");
    let link = app.join("Contents/Resources/web/latest.html");
    fs::remove_file(&link).expect("rm link");
    symlink("assets/app.js", &link).expect("relink");
    assert!(verify_candidate_bundle_on_disk(&out_dir).is_err());

    // Absolute links and links leaving the app are refused when packaging.
    for (name, target) in [("abs", "/etc/hosts"), ("esc", "../../../../outside")] {
        let src = fake_app(&tmp.join(format!("src-{name}")), name);
        symlink(target, src.join("Contents/Resources/web/bad")).expect("bad link");
        let err = write_candidate_bundle(&src, &tmp.join(format!("cand-{name}")), "s")
            .expect_err("must refuse link");
        assert!(
            matches!(err, BundleError::SymlinkForbiddenInCandidateBundle(_)),
            "{err:?}"
        );
    }

    // An existing output folder holding anything else is never wiped.
    let busy = tmp.join("busy");
    fs::create_dir_all(&busy).expect("busy");
    fs::write(busy.join("keep.txt"), b"keep").expect("keep");
    let src = fake_app(&tmp.join("src-busy"), "busy");
    assert!(write_candidate_bundle(&src, &busy, "s").is_err());
    assert!(busy.join("keep.txt").is_file());

    let dirty_launch = IsolatedLaunchReport {
        bundle_root: out_dir.clone(),
        source_repo_root: tmp.join("source_repo"),
        launched_binary_path: tmp.join("source_repo/target/debug/studio-desktop"),
        reused_existing_daemon_pid: true,
        personal_config_reads: 2,
        custom_external_adapters_preserved: false,
        residual_child_pids: 1,
        residual_open_ports: 1,
        capture_active_after_exit: true,
        held_input_keys_after_exit: 1,
        unexpected_system_dialog_bypassed: true,
    };
    let errs = verify_isolated_launch_hygiene(&dirty_launch).expect_err("dirty launch");
    assert_eq!(errs.len(), 10);
    remove_tmp(&tmp);
}

#[test]
fn contract_controlled_installer_positive_clean_install_upgrade_lists_and_idempotent_replay() {
    let tmp = unique_tmp_dir("install-pos");
    let (c1, m1) = package(&tmp, "v1");
    let (c2, m2) = package(&tmp, "v2");
    let l = layout(&tmp);

    let r1 = install(
        &l,
        "k1",
        &c1,
        &passing_gate(m1.hashes.clone()),
        FaultInjection::None,
    )
    .expect("clean");
    assert_eq!(r1.phase, RollbackPhase::CleanInstall);
    assert_eq!(sha(&l.target), Some(m1.inventory.manifest_sha256.clone()));
    assert_eq!(
        fs::read_link(l.target.join("Contents/Resources/web/latest.html")).expect("link"),
        PathBuf::from("index.html")
    );

    let r2 = install(
        &l,
        "k2",
        &c2,
        &passing_gate(m2.hashes.clone()),
        FaultInjection::None,
    )
    .expect("upgrade");
    assert_eq!(r2.phase, RollbackPhase::Upgrade);
    assert_eq!(sha(&l.target), Some(m2.inventory.manifest_sha256.clone()));
    assert!(leftovers(&l).is_empty(), "{:?}", leftovers(&l));

    let run = r2.run_dir.clone().expect("run dir");
    for name in ["before.json", "after.json"] {
        let v: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(run.join(name)).expect(name)).expect("json");
        let entries = v["target"]["entries"].as_array().expect("per-file");
        assert!(entries
            .iter()
            .any(|e| e["rel_path"] == "Contents/MacOS/studio-server"));
    }

    let replay = install(
        &l,
        "k2",
        &c2,
        &passing_gate(m2.hashes.clone()),
        FaultInjection::None,
    )
    .expect("replay");
    assert!(replay.duplicate_replayed);
    remove_tmp(&tmp);
}

#[test]
fn contract_controlled_installer_negative_gate_running_app_toctou_and_injected_faults() {
    let tmp = unique_tmp_dir("install-neg");
    let (c1, m1) = package(&tmp, "v1");
    let (c2, m2) = package(&tmp, "v2");
    let l = layout(&tmp);
    install(
        &l,
        "k1",
        &c1,
        &passing_gate(m1.hashes.clone()),
        FaultInjection::None,
    )
    .expect("v1");
    let v1 = sha(&l.target);
    let ud = sha(&l.user_data);

    let mut denied = passing_gate(m2.hashes.clone());
    denied.product_verdict = ReleaseVerdict::Unverified;
    let r = install(&l, "denied", &c2, &denied, FaultInjection::None).expect("denied receipt");
    assert!(!r.decision.allowed);
    assert_eq!(sha(&l.target), v1);

    // A running app holds instance.lock; the install is refused and nothing changes.
    fs::create_dir_all(&l.desktop_data).expect("dd");
    let held = fs::File::create(l.desktop_data.join("instance.lock")).expect("lock");
    held.lock().expect("hold");
    let err = install(
        &l,
        "running",
        &c2,
        &passing_gate(m2.hashes.clone()),
        FaultInjection::None,
    )
    .expect_err("must refuse");
    match err {
        InstallerError::AppStillRunning(msg) => assert!(msg.contains("⌘Q")),
        other => panic!("{other:?}"),
    }
    assert_eq!(sha(&l.target), v1);
    held.unlock().expect("unlock");
    drop(held);

    // Candidate changed on disk after the gate saw it.
    let mut stale = passing_gate(m2.hashes.clone());
    stale.candidate_bundle.manifest_sha = "0".repeat(64);
    stale.verified_bundle = stale.candidate_bundle.clone();
    assert!(matches!(
        install(&l, "toctou", &c2, &stale, FaultInjection::None),
        Err(InstallerError::CandidateToctouMismatch(_))
    ));

    for (key, fault) in [
        ("launch", FaultInjection::PostInstallLaunchFailure),
        ("migrate", FaultInjection::SchemaMigrationFailure),
    ] {
        let r = install(&l, key, &c2, &passing_gate(m2.hashes.clone()), fault).expect(key);
        assert_eq!(r.phase, RollbackPhase::RolledBack);
        assert_eq!(sha(&l.target), v1, "{key}");
        assert_eq!(sha(&l.user_data), ud, "{key}");
        assert!(r.run_dir.expect("run").join("rollback.json").is_file());
        assert!(leftovers(&l).is_empty(), "{:?}", leftovers(&l));
    }

    // A candidate whose programs fail the start-up probe is rolled back.
    let (c3, _) = package(&tmp, "v3");
    write_exec(
        &candidate_app(&c3).join("Contents/MacOS/studio-server"),
        "#!/bin/sh\nexit 3\n",
    );
    let m3b = write_candidate_bundle(&candidate_app(&c3), &tmp.join("cand-v3b"), "s").expect("v3b");
    let r = install(
        &l,
        "probe",
        &tmp.join("cand-v3b"),
        &passing_gate(m3b.hashes),
        FaultInjection::None,
    )
    .expect("probe receipt");
    assert_eq!(r.phase, RollbackPhase::RolledBack);
    assert_eq!(sha(&l.target), v1);
    remove_tmp(&tmp);
}

// RATIONALE: runs only inside the child started by the kill test; it installs, stops at the requested step and waits there to be killed.
#[test]
fn child_install_runner_for_kill_tests() {
    let Ok(spec) = std::env::var("SN_P02_KILL_SPEC") else {
        return;
    };
    let parts: Vec<&str> = spec.split('|').collect();
    let (tmp, cand, step, fault) = (Path::new(parts[0]), Path::new(parts[1]), parts[2], parts[3]);
    assert!(tmp.to_string_lossy().starts_with(TMP_PREFIX));
    let l = Layout {
        target: tmp.join("apps").join(APP_BUNDLE_NAME),
        user_data: tmp.join("userdata"),
        desktop_data: tmp.join("desktop-data"),
        staging: tmp.join("staging"),
    };
    let m = verify_candidate_bundle_on_disk(cand).expect("cand");
    let gate = passing_gate(m.hashes);
    let fault = match fault {
        "launch" => FaultInjection::PostInstallLaunchFailure,
        "migrate" => FaultInjection::SchemaMigrationFailure,
        _ => FaultInjection::None,
    };
    let marker = tmp.join("child-paused");
    let hook = |s: InstallStep| {
        if format!("{s:?}") == step {
            fs::write(&marker, step).expect("marker");
            loop {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    };
    let _ = ControlledReleaseExecutor::new().execute_with_hook(
        &InstallRequest {
            idempotency_key: "killed",
            candidate_bundle_dir: cand,
            target_app_dir: &l.target,
            user_data_dir: &l.user_data,
            desktop_data_dir: &l.desktop_data,
            staging_root: &l.staging,
            gate_input: &gate,
            allow_system_applications: false,
            fault_injection: fault,
            run_real_launch_probe: true,
            probe_timeout: Duration::from_secs(60),
        },
        &hook,
    );
    panic!("child finished without reaching step {step}");
}

fn kill_at(tmp: &Path, cand: &Path, step: InstallStep, fault: &str) {
    kill_at_after(tmp, cand, step, fault, &|| {});
}

fn kill_at_after(tmp: &Path, cand: &Path, step: InstallStep, fault: &str, while_paused: &dyn Fn()) {
    let marker = tmp.join("child-paused");
    let _ = fs::remove_file(&marker);
    let mut child = Command::new(std::env::current_exe().expect("exe"))
        .args([
            "child_install_runner_for_kill_tests",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(
            "SN_P02_KILL_SPEC",
            format!("{}|{}|{step:?}|{fault}", tmp.display(), cand.display()),
        )
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn child");
    let deadline = Instant::now() + Duration::from_secs(60);
    while !marker.is_file() {
        if let Ok(Some(status)) = child.try_wait() {
            panic!("child exited early at {step:?}: {status}");
        }
        assert!(Instant::now() < deadline, "child never reached {step:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
    while_paused();
    // OS-INVARIANT: Child::kill sends SIGKILL on Unix, so the installer gets no chance to clean up.
    child.kill().expect("SIGKILL");
    let status = child.wait().expect("wait");
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(status.signal(), Some(9), "{step:?}");
}

#[test]
fn contract_controlled_installer_negative_sigkill_at_every_step_leaves_one_complete_app() {
    let tmp = unique_tmp_dir("kill");
    let (c1, m1) = package(&tmp, "v1");
    let (c2, m2) = package(&tmp, "v2");
    let v1 = Some(m1.inventory.manifest_sha256.clone());
    let v2 = Some(m2.inventory.manifest_sha256.clone());

    let mut round = 0;
    for step in ALL_STEPS {
        round += 1;
        let run = tmp.join(format!("upgrade-{round}"));
        fs::create_dir_all(&run).expect("run");
        let l = layout(&run);
        install(
            &l,
            "base",
            &c1,
            &passing_gate(m1.hashes.clone()),
            FaultInjection::None,
        )
        .expect("v1");
        let ud = sha(&l.user_data);
        let fault = if step == InstallStep::RollingBack {
            "launch"
        } else {
            "none"
        };
        kill_at(&run, &c2, step, fault);

        let now = sha(&l.target);
        assert!(
            now == v1 || now == v2,
            "{step:?}: target is not a complete app"
        );

        // The next run recovers first: before commit back to v1, after commit v2.
        let next = install(
            &l,
            "after-kill",
            &c1,
            &passing_gate(m1.hashes.clone()),
            FaultInjection::None,
        )
        .expect("next run");
        let recovered = next.recovered_previous_run.clone().expect("recovered");
        if step == InstallStep::Committed {
            assert!(recovered.ends_with("committed_finished"), "{recovered}");
        } else {
            assert!(recovered.contains("rolled_back"), "{step:?}: {recovered}");
        }
        assert_eq!(sha(&l.target), v1, "{step:?}");
        assert_eq!(sha(&l.user_data), ud, "{step:?}");
        assert!(leftovers(&l).is_empty(), "{step:?}: {:?}", leftovers(&l));
        assert!(!l.staging.join("install_journal.json").exists());
    }

    // First install (no old app): killed before commit leaves no app at all, never half of one.
    for step in [
        InstallStep::CandidateStaged,
        InstallStep::Swapped,
        InstallStep::Probed,
    ] {
        round += 1;
        let run = tmp.join(format!("fresh-{round}"));
        fs::create_dir_all(&run).expect("run");
        let l = layout(&run);
        kill_at(&run, &c2, step, "none");
        let now = sha(&l.target);
        assert!(now.is_none() || now == v2, "{step:?}");
        install(
            &l,
            "after-kill",
            &c1,
            &passing_gate(m1.hashes.clone()),
            FaultInjection::None,
        )
        .expect("next run");
        assert_eq!(sha(&l.target), v1, "{step:?}");
        assert!(leftovers(&l).is_empty(), "{step:?}: {:?}", leftovers(&l));
    }
    remove_tmp(&tmp);
}

// Security invariant: the command line is run inside a macOS sandbox that forbids any write under /Applications; with an unpassed gate it must refuse before writing anything.
#[test]
fn contract_controlled_installer_negative_cli_install_writes_nothing_to_applications_without_gate()
{
    let tmp = unique_tmp_dir("cli-gate");
    let (c1, m1) = package(&tmp, "v1");
    let mut gate = passing_gate(m1.hashes);
    gate.product_verdict = ReleaseVerdict::Unverified;
    let gate_path = tmp.join("gate.json");
    fs::write(&gate_path, serde_json::to_string(&gate).expect("gate")).expect("gate");
    let target = PathBuf::from("/Applications").join(APP_BUNDLE_NAME);
    let before = sha(&target);
    let out = Command::new("/usr/bin/sandbox-exec")
        .args([
            "-p",
            "(version 1)(allow default)(deny file-write* (subpath \"/Applications\"))",
            env!("CARGO_BIN_EXE_studio-release-exec"),
            "install",
        ])
        .arg(&c1)
        .arg(&target)
        .arg(tmp.join("userdata"))
        .arg(tmp.join("desktop-data"))
        .arg(tmp.join("staging"))
        .arg(&gate_path)
        .arg("cli-denied")
        .output()
        .expect("run cli");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(
        stderr.contains("SystemApplicationsWriteBlocked"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("Operation not permitted"),
        "a write was attempted: {stderr}"
    );
    assert_eq!(sha(&target), before);
    remove_tmp(&tmp);
}

fn staged_path(l: &Layout, key: &str) -> PathBuf {
    l.target
        .parent()
        .expect("p")
        .join(format!(".{APP_BUNDLE_NAME}.install-{key}"))
}

fn upgraded_then_killed(
    tmp: &Path,
    name: &str,
    c1: &Path,
    m1: &CandidateBundleManifest,
    c2: &Path,
    step: InstallStep,
    fault: &str,
) -> Layout {
    let run = tmp.join(name);
    fs::create_dir_all(&run).expect("run");
    let l = layout(&run);
    install(
        &l,
        "base",
        c1,
        &passing_gate(m1.hashes.clone()),
        FaultInjection::None,
    )
    .expect("v1");
    kill_at(&run, c2, step, fault);
    l
}

#[test]
fn contract_controlled_installer_negative_recovery_never_destroys_the_only_complete_app() {
    let tmp = unique_tmp_dir("recover-app");
    let (c1, m1) = package(&tmp, "v1");
    let (c2, _) = package(&tmp, "v2");
    let v1 = Some(m1.inventory.manifest_sha256.clone());
    let gate1 = passing_gate(m1.hashes.clone());

    // 1. Reinstalling the same version, killed while the copy was half done.
    let l = upgraded_then_killed(
        &tmp,
        "same",
        &c1,
        &m1,
        &c1,
        InstallStep::CandidateStaged,
        "none",
    );
    fs::remove_file(staged_path(&l, "killed").join("Contents/Resources/web/assets/app.js"))
        .expect("half copy");
    install(&l, "after", &c1, &gate1, FaultInjection::None).expect("recovers");
    assert_eq!(sha(&l.target), v1);

    // 2a. Target damaged after the exchange; the old app in the staged slot is swapped back.
    let l = upgraded_then_killed(
        &tmp,
        "dmg-target",
        &c1,
        &m1,
        &c2,
        InstallStep::Swapped,
        "none",
    );
    fs::write(
        l.target.join("Contents/Resources/web/index.html"),
        b"damaged",
    )
    .expect("damage");
    install(&l, "after", &c1, &gate1, FaultInjection::None).expect("recovers");
    assert_eq!(sha(&l.target), v1);

    // 2b. Both copies match nothing: nothing is deleted and both places are named.
    let l = upgraded_then_killed(
        &tmp,
        "dmg-both",
        &c1,
        &m1,
        &c2,
        InstallStep::Swapped,
        "none",
    );
    let staged = staged_path(&l, "killed");
    fs::write(
        l.target.join("Contents/Resources/web/index.html"),
        b"damaged",
    )
    .expect("damage");
    fs::write(
        staged.join("Contents/Resources/web/index.html"),
        b"damaged too",
    )
    .expect("damage");
    let err = install(&l, "after", &c1, &gate1, FaultInjection::None).expect_err("must stop");
    let msg = format!("{err:?}");
    assert!(
        msg.contains(&*staged.to_string_lossy()) && msg.contains(&*l.target.to_string_lossy()),
        "{msg}"
    );
    assert!(staged.is_dir() && l.target.is_dir());
    remove_tmp(&tmp);
}

#[test]
fn contract_controlled_installer_negative_recovery_keeps_user_data_written_after_the_kill() {
    let tmp = unique_tmp_dir("recover-ud");
    let (c1, m1) = package(&tmp, "v1");
    let (c2, m2) = package(&tmp, "v2");
    let gate1 = passing_gate(m1.hashes.clone());

    // Killed after the exchange, then the user kept working: user data is left alone and the new app stays.
    let l = upgraded_then_killed(&tmp, "used", &c1, &m1, &c2, InstallStep::Swapped, "none");
    fs::write(l.user_data.join("note.txt"), b"written days later").expect("use");
    let used = sha(&l.user_data);
    let r = install(&l, "after", &c1, &gate1, FaultInjection::None).expect("recovers");
    assert_eq!(sha(&l.user_data), used);
    assert!(r
        .recovered_previous_run
        .expect("recovered")
        .contains("committed"));

    // Killed while rolling back, then the user wrote data: the rollback finishes but the newer data is kept beside it.
    let l = upgraded_then_killed(
        &tmp,
        "rb",
        &c1,
        &m1,
        &c2,
        InstallStep::RollingBack,
        "launch",
    );
    fs::write(l.user_data.join("note.txt"), b"written later").expect("use");
    let r = install(&l, "after", &c1, &gate1, FaultInjection::None).expect("recovers");
    let kept = l
        .user_data
        .parent()
        .expect("p")
        .join(".userdata.kept-killed");
    assert_eq!(
        fs::read(kept.join("note.txt")).expect("kept note"),
        b"written later"
    );
    let summary = r.recovered_previous_run.expect("recovered");
    assert!(summary.contains(&*kept.to_string_lossy()), "{summary}");
    let _ = m2;
    remove_tmp(&tmp);
}

#[test]
fn contract_controlled_installer_negative_recovery_waits_for_running_app_and_gate() {
    let tmp = unique_tmp_dir("recover-gate");
    let (c1, m1) = package(&tmp, "v1");
    let (c2, m2) = package(&tmp, "v2");
    let l = upgraded_then_killed(&tmp, "run", &c1, &m1, &c2, InstallStep::Swapped, "none");
    fs::create_dir_all(&l.desktop_data).expect("dd");
    let held = fs::File::create(l.desktop_data.join("instance.lock")).expect("lock");
    held.lock().expect("hold");
    let err = install(
        &l,
        "after",
        &c1,
        &passing_gate(m1.hashes.clone()),
        FaultInjection::None,
    )
    .expect_err("must wait for the app to quit");
    assert!(matches!(err, InstallerError::AppStillRunning(_)), "{err:?}");
    assert!(l.staging.join("install_journal.json").is_file());
    assert_eq!(sha(&l.target), Some(m2.inventory.manifest_sha256.clone()));
    drop(held);

    // A leftover journal pointing into /Applications is not acted on while the gate is closed.
    let run = tmp.join("apps-journal");
    let staging = run.join("staging");
    fs::create_dir_all(&staging).expect("staging");
    let journal = serde_json::json!({
        "key": "old", "step": "swapped",
        "target": format!("/Applications/{APP_BUNDLE_NAME}"),
        "staged": "/Applications/.sn-p02-never-exists",
        "user_data": run.join("userdata"), "user_data_backup": run.join(".ud.backup"),
        "user_data_restore": run.join(".ud.restore"), "user_data_kept": run.join(".ud.kept"),
        "desktop_data_dir": run.join("desktop-data"),
        "had_prior_target": true, "had_prior_userdata": false,
        "before_target_sha": "0".repeat(64), "before_userdata_sha": null,
        "candidate_sha": "1".repeat(64), "run_dir": run.join("staging/run-old"),
        "decision": evaluate_option_a_gate(&passing_gate(m1.hashes.clone())),
    });
    fs::write(staging.join("install_journal.json"), journal.to_string()).expect("journal");
    let mut gate = passing_gate(m1.hashes.clone());
    gate.product_verdict = ReleaseVerdict::Unverified;
    let gate_path = run.join("gate.json");
    fs::write(&gate_path, serde_json::to_string(&gate).expect("gate")).expect("gate");
    let out = Command::new("/usr/bin/sandbox-exec")
        .args([
            "-p",
            "(version 1)(allow default)(deny file-write* (subpath \"/Applications\"))",
            env!("CARGO_BIN_EXE_studio-release-exec"),
            "install",
        ])
        .arg(&c1)
        .arg(run.join("apps").join(APP_BUNDLE_NAME))
        .arg(run.join("userdata"))
        .arg(run.join("desktop-data"))
        .arg(&staging)
        .arg(&gate_path)
        .arg("new")
        .output()
        .expect("cli");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(
        stderr.contains("SystemApplicationsWriteBlocked"),
        "{stderr}"
    );
    assert!(staging.join("install_journal.json").is_file());
    remove_tmp(&tmp);
}

#[test]
fn contract_controlled_installer_negative_hung_probe_is_killed_with_its_children_and_rolled_back() {
    let tmp = unique_tmp_dir("hung");
    let (c1, m1) = package(&tmp, "v1");
    let pid_file = tmp.join("grandchild.pid");
    let src = fake_app(&tmp.join("src-hang"), "hang");
    write_exec(
        &src.join("Contents/MacOS/studio-server"),
        &format!(
            "#!/bin/sh\nsleep 300 &\necho $! > '{}'\nwait\n",
            pid_file.display()
        ),
    );
    let m2 = write_candidate_bundle(&src, &tmp.join("cand-hang"), "s").expect("hang cand");
    let l = layout(&tmp.join("run"));
    install(
        &l,
        "v1",
        &c1,
        &passing_gate(m1.hashes.clone()),
        FaultInjection::None,
    )
    .expect("v1");
    let started = Instant::now();
    let r = ControlledReleaseExecutor::new()
        .execute_controlled_install(&InstallRequest {
            idempotency_key: "hang",
            candidate_bundle_dir: &tmp.join("cand-hang"),
            target_app_dir: &l.target,
            user_data_dir: &l.user_data,
            desktop_data_dir: &l.desktop_data,
            staging_root: &l.staging,
            gate_input: &passing_gate(m2.hashes),
            allow_system_applications: false,
            fault_injection: FaultInjection::None,
            run_real_launch_probe: true,
            probe_timeout: Duration::from_secs(5),
        })
        .expect("receipt");
    assert!(started.elapsed() < Duration::from_secs(30));
    assert_eq!(r.phase, RollbackPhase::RolledBack);
    assert!(
        r.notes
            .iter()
            .any(|n| n.contains("studio-server:timed_out")),
        "{:?}",
        r.notes
    );
    assert_eq!(sha(&l.target), Some(m1.inventory.manifest_sha256.clone()));
    let pid = fs::read_to_string(&pid_file)
        .expect("pid")
        .trim()
        .to_string();
    let alive = Command::new("/bin/kill")
        .args(["-0", &pid])
        .status()
        .expect("kill -0")
        .success();
    assert!(!alive, "the probe's child process {pid} is still running");
    remove_tmp(&tmp);
}

#[test]
fn contract_bundle_verifier_positive_fast_sha256_matches_the_shared_implementation() {
    let big: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    for data in [&b""[..], b"abc", b"link\0index.html", &big] {
        assert_eq!(
            studio_release::bundle_verifier::sha256_hex(data),
            studio_glacier::egress_client::sha256_hex(data)
        );
    }
    assert_eq!(
        studio_release::bundle_verifier::sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn contract_controlled_installer_negative_kill_while_setting_user_data_aside_keeps_the_newer_data()
{
    let tmp = unique_tmp_dir("ud-aside");
    let (c1, m1) = package(&tmp, "v1");
    let (c2, _) = package(&tmp, "v2");
    for stop in [InstallStep::UserDataSetAside, InstallStep::UserDataPutBack] {
        let name = format!("{stop:?}");
        let run = tmp.join(&name);
        fs::create_dir_all(&run).expect("run");
        let l = layout(&run);
        install(
            &l,
            "base",
            &c1,
            &passing_gate(m1.hashes.clone()),
            FaultInjection::None,
        )
        .expect("v1");
        let before = sha(&l.user_data);
        kill_at(&run, &c2, InstallStep::RollingBack, "launch");
        fs::write(l.user_data.join("note.txt"), b"newer user data").expect("use");
        // The next run starts the recovery and is killed again in the middle of it.
        kill_at(&run, &c2, stop, "launch");
        let r = install(
            &l,
            "after",
            &c1,
            &passing_gate(m1.hashes.clone()),
            FaultInjection::None,
        )
        .expect("recovers");
        let kept = run.join(".userdata.kept-killed");
        assert_eq!(
            fs::read(kept.join("note.txt")).ok().as_deref(),
            Some(&b"newer user data"[..]),
            "{name}"
        );
        assert_eq!(sha(&l.user_data), before, "{name}");
        let summary = r.recovered_previous_run.expect("recovered");
        assert!(
            summary.contains(&*kept.to_string_lossy()),
            "{name}: {summary}"
        );
    }
    remove_tmp(&tmp);
}

#[test]
fn contract_controlled_installer_positive_user_data_keeps_links_and_skips_sockets_and_fifos() {
    let tmp = unique_tmp_dir("ud-special");
    let (c1, m1) = package(&tmp, "v1");
    let (c2, m2) = package(&tmp, "v2");
    let l = layout(&tmp.join("r"));
    install(
        &l,
        "base",
        &c1,
        &passing_gate(m1.hashes.clone()),
        FaultInjection::None,
    )
    .expect("v1");
    symlink("/etc/hosts", l.user_data.join("abs-link")).expect("abs");
    symlink("p02-host-12345", l.user_data.join("SingletonLock")).expect("dangling");
    let _sock = std::os::unix::net::UnixListener::bind(l.user_data.join("sock")).expect("socket");
    assert!(Command::new("/usr/bin/mkfifo")
        .arg(l.user_data.join("fifo"))
        .status()
        .expect("mkfifo")
        .success());
    let before = sha(&l.user_data);
    let r = install(
        &l,
        "migrate",
        &c2,
        &passing_gate(m2.hashes.clone()),
        FaultInjection::SchemaMigrationFailure,
    )
    .expect("rolls back");
    assert_eq!(r.phase, RollbackPhase::RolledBack);
    assert_eq!(sha(&l.user_data), before);
    assert_eq!(
        fs::read_link(l.user_data.join("abs-link")).expect("abs"),
        PathBuf::from("/etc/hosts")
    );
    assert_eq!(
        fs::read_link(l.user_data.join("SingletonLock")).expect("lock"),
        PathBuf::from("p02-host-12345")
    );
    let notes = r.notes.join(" ");
    assert!(notes.contains("sock") && notes.contains("fifo"), "{notes}");
    let ok = install(
        &l,
        "up",
        &c2,
        &passing_gate(m2.hashes.clone()),
        FaultInjection::None,
    )
    .expect("upgrade");
    assert_eq!(ok.phase, RollbackPhase::Upgrade);
    remove_tmp(&tmp);
}

#[test]
fn contract_controlled_installer_negative_app_cannot_start_while_installer_holds_instance_lock() {
    let tmp = unique_tmp_dir("hold-lock");
    let (c1, m1) = package(&tmp, "v1");
    let (c2, _) = package(&tmp, "v2");
    let run = tmp.join("r");
    fs::create_dir_all(&run).expect("run");
    let l = layout(&run);
    install(
        &l,
        "base",
        &c1,
        &passing_gate(m1.hashes.clone()),
        FaultInjection::None,
    )
    .expect("v1");
    assert!(
        !l.desktop_data.exists(),
        "the installer must not create the app's data folder"
    );
    fs::create_dir_all(&l.desktop_data).expect("dd");
    fs::write(l.desktop_data.join("instance.lock"), b"").expect("lock file");
    let lock_path = l.desktop_data.join("instance.lock");
    kill_at_after(&run, &c2, InstallStep::Swapped, "none", &|| {
        let f = fs::File::open(&lock_path).expect("open");
        assert!(
            matches!(f.try_lock(), Err(fs::TryLockError::WouldBlock)),
            "the app could start while the installer is mid-way"
        );
    });
    remove_tmp(&tmp);
}

#[test]
fn contract_controlled_installer_negative_unrecognized_state_explains_and_resumes_after_user_fix() {
    let tmp = unique_tmp_dir("unrec");
    let (c1, m1) = package(&tmp, "v1");
    let (c2, m2) = package(&tmp, "v2");
    let l = upgraded_then_killed(&tmp, "both", &c1, &m1, &c2, InstallStep::Swapped, "none");
    let staged = staged_path(&l, "killed");
    fs::write(
        l.target.join("Contents/Resources/web/index.html"),
        b"damaged",
    )
    .expect("damage");
    fs::write(
        staged.join("Contents/Resources/web/index.html"),
        b"damaged too",
    )
    .expect("damage");
    let gate_path = tmp.join("gate.json");
    fs::write(
        &gate_path,
        serde_json::to_string(&passing_gate(m2.hashes.clone())).expect("g"),
    )
    .expect("g");
    let out = Command::new(env!("CARGO_BIN_EXE_studio-release-exec"))
        .arg("install")
        .arg(&c2)
        .arg(&l.target)
        .arg(&l.user_data)
        .arg(&l.desktop_data)
        .arg(&l.staging)
        .arg(&gate_path)
        .arg("cli")
        .output()
        .expect("cli");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    for needle in [
        &*l.target.to_string_lossy(),
        &*staged.to_string_lossy(),
        "没有删除",
        "nothing was deleted",
        "再运行一次",
        "run the installer again",
    ] {
        assert!(stderr.contains(needle), "missing {needle}: {stderr}");
    }
    assert!(staged.is_dir() && l.target.is_dir());

    // The user keeps a newer app they dragged in themselves and moves the other copy away.
    fs::rename(&staged, tmp.join("moved-away")).expect("move away");
    fs::remove_dir_all(&l.target).expect("drop damaged");
    studio_release::bundle_verifier::copy_tree_exact(&candidate_app(&c2), &l.target)
        .expect("drag in");
    let r = install(
        &l,
        "after",
        &c2,
        &passing_gate(m2.hashes.clone()),
        FaultInjection::None,
    )
    .expect("continues");
    assert!(r
        .recovered_previous_run
        .expect("recovered")
        .contains("resolved_by_user"));
    assert!(!l.staging.join("install_journal.json").exists());
    assert_eq!(sha(&l.target), Some(m2.inventory.manifest_sha256.clone()));
    remove_tmp(&tmp);
}

fn file_somewhere(user_data: &Path, name: &str, texts: &[String], extra: &[PathBuf]) -> bool {
    if user_data.join(name).is_file() {
        return true;
    }
    extra
        .iter()
        .any(|p| p.join(name).is_file() && texts.iter().any(|t| t.contains(&*p.to_string_lossy())))
}

fn receipt_texts(r: &studio_release::controlled_installer::InstallReceipt) -> Vec<String> {
    let mut t = r.notes.clone();
    t.extend(r.recovered_previous_run.clone());
    t
}

#[test]
fn contract_controlled_installer_negative_used_after_put_back_finishes_without_error() {
    let tmp = unique_tmp_dir("used-after-putback");
    let (c1, m1) = package(&tmp, "v1");
    let (c2, _) = package(&tmp, "v2");
    let run = tmp.join("r");
    fs::create_dir_all(&run).expect("run");
    let l = layout(&run);
    install(
        &l,
        "base",
        &c1,
        &passing_gate(m1.hashes.clone()),
        FaultInjection::None,
    )
    .expect("v1");
    kill_at(&run, &c2, InstallStep::RollingBack, "launch");
    fs::write(l.user_data.join("note.txt"), b"first").expect("use");
    kill_at(&run, &c2, InstallStep::UserDataPutBack, "launch");
    fs::write(l.user_data.join("later.txt"), b"days later").expect("use again");
    let r = install(
        &l,
        "after",
        &c1,
        &passing_gate(m1.hashes.clone()),
        FaultInjection::None,
    )
    .expect("must finish");
    assert_eq!(
        fs::read(l.user_data.join("later.txt")).expect("kept in place"),
        b"days later"
    );
    let kept = run.join(".userdata.kept-killed");
    assert_eq!(fs::read(kept.join("note.txt")).expect("kept"), b"first");
    assert!(receipt_texts(&r)
        .iter()
        .any(|t| t.contains(&*kept.to_string_lossy())));
    remove_tmp(&tmp);
}

#[test]
fn contract_controlled_installer_negative_user_resolution_never_touches_user_data() {
    let tmp = unique_tmp_dir("resolved-ud");
    let (c1, m1) = package(&tmp, "v1");
    let (c2, m2) = package(&tmp, "v2");
    let (c3, m3) = package(&tmp, "v3");

    // B: both copies damaged; the user moves one away and uses the app before running again.
    let l = upgraded_then_killed(&tmp, "b", &c1, &m1, &c2, InstallStep::Swapped, "none");
    let staged = staged_path(&l, "killed");
    fs::write(
        l.target.join("Contents/Resources/web/index.html"),
        b"damaged",
    )
    .expect("d");
    fs::write(
        staged.join("Contents/Resources/web/index.html"),
        b"damaged too",
    )
    .expect("d");
    assert!(install(
        &l,
        "try",
        &c2,
        &passing_gate(m2.hashes.clone()),
        FaultInjection::None
    )
    .is_err());
    fs::rename(&staged, tmp.join("b-moved")).expect("move away");
    fs::write(l.user_data.join("checked.txt"), b"opened the app to check").expect("use");
    let r = install(
        &l,
        "after",
        &c2,
        &passing_gate(m2.hashes.clone()),
        FaultInjection::None,
    )
    .expect("continues");
    assert_eq!(
        fs::read(l.user_data.join("checked.txt")).expect("untouched"),
        b"opened the app to check"
    );
    let preserved = l
        .user_data
        .parent()
        .expect("p")
        .join(".userdata.before-install-killed");
    assert!(
        preserved.join("config.json").is_file(),
        "backup must be kept, not deleted"
    );
    assert!(
        receipt_texts(&r)
            .iter()
            .any(|t| t.contains(&*preserved.to_string_lossy())),
        "{:?}",
        receipt_texts(&r)
    );

    // C: killed after commit, then the user drags in a newer version and moves the old copy away.
    let l = upgraded_then_killed(&tmp, "c", &c1, &m1, &c2, InstallStep::Committed, "none");
    let staged = staged_path(&l, "killed");
    fs::remove_dir_all(&l.target).expect("replace");
    studio_release::bundle_verifier::copy_tree_exact(&candidate_app(&c3), &l.target)
        .expect("drag in v3");
    fs::write(l.user_data.join("v3.txt"), b"used v3").expect("use");
    let err = install(
        &l,
        "try",
        &c3,
        &passing_gate(m3.hashes.clone()),
        FaultInjection::None,
    )
    .expect_err("ambiguous");
    assert!(err.user_message().is_some(), "{err:?}");
    if staged.exists() {
        fs::rename(&staged, tmp.join("c-moved")).expect("move away");
    }
    let r = install(
        &l,
        "after",
        &c3,
        &passing_gate(m3.hashes.clone()),
        FaultInjection::None,
    )
    .expect("continues");
    assert!(r
        .recovered_previous_run
        .expect("recovered")
        .contains("resolved_by_user"));
    assert_eq!(
        fs::read(l.user_data.join("v3.txt")).expect("untouched"),
        b"used v3"
    );
    remove_tmp(&tmp);
}

#[test]
fn contract_controlled_installer_negative_every_stop_then_user_edit_installs_within_two_runs() {
    let tmp = unique_tmp_dir("every-stop");
    let (c1, m1) = package(&tmp, "v1");
    let (c2, m2) = package(&tmp, "v2");
    let v2 = Some(m2.inventory.manifest_sha256.clone());
    let mut stops: Vec<(InstallStep, &str)> = ALL_STEPS
        .iter()
        .map(|s| {
            (
                *s,
                if *s == InstallStep::RollingBack {
                    "launch"
                } else {
                    "none"
                },
            )
        })
        .collect();
    stops.push((InstallStep::UserDataSetAside, "migrate"));
    stops.push((InstallStep::UserDataPutBack, "migrate"));
    for (stop, fault) in stops {
        let run = tmp.join(format!("{stop:?}"));
        fs::create_dir_all(&run).expect("run");
        let l = layout(&run);
        install(
            &l,
            "base",
            &c1,
            &passing_gate(m1.hashes.clone()),
            FaultInjection::None,
        )
        .expect("v1");
        kill_at(&run, &c2, stop, fault);
        let name = format!("user-{stop:?}.txt");
        fs::create_dir_all(&l.user_data).expect("app recreates its folder");
        fs::write(l.user_data.join(&name), b"edited after the kill").expect("edit");
        let mut texts = Vec::new();
        let mut done = false;
        for attempt in 0..2 {
            match install(
                &l,
                &format!("again-{attempt}"),
                &c2,
                &passing_gate(m2.hashes.clone()),
                FaultInjection::None,
            ) {
                Ok(r) => {
                    texts.extend(receipt_texts(&r));
                    if sha(&l.target) == v2 {
                        done = true;
                        break;
                    }
                }
                Err(e) => texts.push(format!("{e:?}")),
            }
        }
        assert!(done, "{stop:?}: not installed within two runs: {texts:?}");
        let places = [
            run.join(".userdata.kept-killed"),
            run.join(".userdata.before-install-killed"),
        ];
        assert!(
            file_somewhere(&l.user_data, &name, &texts, &places),
            "{stop:?}: user edit lost: {texts:?}"
        );
    }
    remove_tmp(&tmp);
}

fn local_passing_gate(
    bundle: ArtifactBundleHashes,
    trust: SigningTrustClass,
) -> LocalInstallGateInput {
    LocalInstallGateInput {
        candidate_bundle: bundle,
        signing_trust: trust,
        designated_requirement_present: true,
        installer_entrypoint: LOCAL_INSTALLER_ENTRYPOINT.to_string(),
        skip_verify_requested: false,
    }
}

#[test]
fn contract_local_signed_install_gate_positive_and_negative_requires_stable_cert_without_bureaucracy(
) {
    let hashes = sample_bundle_hashes();

    // Positive: AppleTrusted, UserTrustedLocalCert, and StableSelfSignedUntrusted all pass with DR.
    for trust in [
        SigningTrustClass::AppleTrusted,
        SigningTrustClass::UserTrustedLocalCert,
        SigningTrustClass::StableSelfSignedUntrusted,
    ] {
        let decision =
            evaluate_local_signed_install_gate(&local_passing_gate(hashes.clone(), trust));
        assert!(decision.allowed, "{trust:?}: {decision:?}");
        assert_eq!(decision.action, ReleaseAction::AllowInstall);
        assert!(decision.reasons.is_empty());
    }

    // Negative: Unsigned and AdHoc MUST be strictly rejected so macOS TCC permissions survive upgrades.
    for bad_trust in [SigningTrustClass::Unsigned, SigningTrustClass::AdHoc] {
        let decision =
            evaluate_local_signed_install_gate(&local_passing_gate(hashes.clone(), bad_trust));
        assert!(!decision.allowed, "{bad_trust:?} must be denied");
        assert_eq!(decision.action, ReleaseAction::DenyKeepPrevious);
    }

    // Negative: missing designated requirement, skip_verify flag, incomplete hashes, bad entrypoint.
    let mut missing_dr =
        local_passing_gate(hashes.clone(), SigningTrustClass::UserTrustedLocalCert);
    missing_dr.designated_requirement_present = false;
    let d_dr = evaluate_local_signed_install_gate(&missing_dr);
    assert!(
        !d_dr.allowed
            && d_dr
                .reasons
                .iter()
                .any(|r| r == "designated_requirement_missing")
    );

    let mut skip = local_passing_gate(hashes.clone(), SigningTrustClass::UserTrustedLocalCert);
    skip.skip_verify_requested = true;
    let d_skip = evaluate_local_signed_install_gate(&skip);
    assert!(
        !d_skip.allowed
            && d_skip
                .reasons
                .iter()
                .any(|r| r == "skip_verify_flag_forbidden")
    );

    let mut bad_entry = local_passing_gate(hashes.clone(), SigningTrustClass::UserTrustedLocalCert);
    bad_entry.installer_entrypoint = "curl_bash".to_string();
    assert!(!evaluate_local_signed_install_gate(&bad_entry).allowed);

    let mut incomplete = local_passing_gate(hashes, SigningTrustClass::UserTrustedLocalCert);
    incomplete.candidate_bundle.core_binary_sha.clear();
    let d_inc = evaluate_local_signed_install_gate(&incomplete);
    assert!(
        !d_inc.allowed
            && d_inc
                .reasons
                .iter()
                .any(|r| r == "candidate_bundle_incomplete")
    );
}

#[test]
fn contract_local_signed_install_executor_positive_upgrade_rollback_and_negative_adhoc_zero_writes()
{
    let tmp = unique_tmp_dir("local-install");
    let src1 = tmp.join("src1");
    let src2 = tmp.join("src2");
    let c1 = tmp.join("cand1");
    let c2 = tmp.join("cand2");
    let m1 = write_candidate_bundle(&fake_app(&src1, "v1"), &c1, "local-cert-v1").expect("c1");
    let m2 = write_candidate_bundle(&fake_app(&src2, "v2"), &c2, "local-cert-v2").expect("c2");
    let l = layout(&tmp);
    fs::create_dir_all(&l.user_data).expect("ud");
    fs::write(l.user_data.join("state.json"), b"{\"v\":1}").expect("state");

    let exec = ControlledReleaseExecutor::new();
    let run_local =
        |key: &str, cand: &Path, gate: &LocalInstallGateInput, fault: FaultInjection| {
            exec.execute_local_signed_install(&LocalInstallRequest {
                idempotency_key: key,
                candidate_bundle_dir: cand,
                target_app_dir: &l.target,
                user_data_dir: &l.user_data,
                desktop_data_dir: &l.desktop_data,
                staging_root: &l.staging,
                gate_input: gate,
                allow_system_applications: false,
                fault_injection: fault,
                run_real_launch_probe: true,
                probe_timeout: Duration::from_secs(15),
            })
        };

    // Negative: AdHoc signature is denied with ZERO writes to target or userdata.
    let denied = run_local(
        "local-01-adhoc-denied",
        &c1,
        &local_passing_gate(m1.hashes.clone(), SigningTrustClass::AdHoc),
        FaultInjection::None,
    )
    .expect("receipt");
    assert!(!denied.decision.allowed);
    assert!(!l.target.exists());

    // Positive: StableSelfSignedUntrusted + DR clean install succeeds with real launch probe.
    let g1 = local_passing_gate(
        m1.hashes.clone(),
        SigningTrustClass::StableSelfSignedUntrusted,
    );
    let r1 = run_local("local-02-clean", &c1, &g1, FaultInjection::None).expect("clean install");
    assert!(r1.decision.allowed);
    assert_eq!(r1.phase, RollbackPhase::CleanInstall);
    assert_eq!(
        r1.after_target_sha.as_deref(),
        Some(m1.hashes.manifest_sha.as_str())
    );

    // Rollback on post-install launch failure restores v1 byte-for-byte.
    let g2 = local_passing_gate(m2.hashes.clone(), SigningTrustClass::UserTrustedLocalCert);
    let r_fail = run_local(
        "local-03-launch-fail",
        &c2,
        &g2,
        FaultInjection::PostInstallLaunchFailure,
    )
    .expect("rollback receipt");
    assert_eq!(r_fail.phase, RollbackPhase::RolledBack);
    assert_eq!(r_fail.rollback_target_sha, r_fail.before_target_sha);
    assert_eq!(
        sha(&l.target).as_deref(),
        Some(m1.hashes.manifest_sha.as_str())
    );

    // Atomic upgrade to v2 succeeds + idempotent replay returns without rewrite.
    let r_up = run_local("local-04-upgrade", &c2, &g2, FaultInjection::None).expect("upgrade");
    assert!(r_up.decision.allowed);
    assert_eq!(r_up.phase, RollbackPhase::Upgrade);
    assert_eq!(
        r_up.after_target_sha.as_deref(),
        Some(m2.hashes.manifest_sha.as_str())
    );
    let r_dup = run_local("local-04-upgrade", &c2, &g2, FaultInjection::None).expect("replay");
    assert!(r_dup.duplicate_replayed);

    // CLI negative test: `studio-release-exec local-install` on an unsigned fake bundle refuses cleanly.
    let bin = env!("CARGO_BIN_EXE_studio-release-exec");
    let cli_target = tmp.join("cli_apps").join(APP_BUNDLE_NAME);
    let out = Command::new(bin)
        .args(["local-install"])
        .arg(&c2)
        .arg(&cli_target)
        .arg(tmp.join("cli_ud"))
        .arg(tmp.join("cli_desk"))
        .arg(tmp.join("cli_stage"))
        .arg("cli-unsigned-01")
        .output()
        .expect("run studio-release-exec local-install");
    assert!(
        !out.status.success(),
        "unsigned bundle must be refused by local-install CLI"
    );
    assert!(
        !cli_target.exists(),
        "refused CLI install must not write target"
    );
    let receipt: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("json receipt on denied CLI local-install");
    assert_eq!(receipt["decision"]["allowed"], false);

    remove_tmp(&tmp);
}
