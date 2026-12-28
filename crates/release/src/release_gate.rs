use serde::{Deserialize, Serialize};
use studio_seams::{
    ArtifactBundleHashes, FourDigestKey, ReleaseAction, ReleaseDecision, ReleaseGateInput,
    ReleaseVerdict, SigningTrustClass,
};

pub const ALLOWED_INSTALLER_ENTRYPOINT: &str = "controlled_release_executor";
pub const LOCAL_INSTALLER_ENTRYPOINT: &str = "controlled_local_signed_installer";

/// Gate input for local stable-signed installations without 6-role release bureaucracy.
/// Still strictly enforces on-disk bundle completeness and a stable, non-ad-hoc signing
/// identity with a designated requirement so macOS TCC permissions survive upgrades.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalInstallGateInput {
    pub candidate_bundle: ArtifactBundleHashes,
    pub signing_trust: SigningTrustClass,
    pub designated_requirement_present: bool,
    pub installer_entrypoint: String,
    pub skip_verify_requested: bool,
}

pub fn diff_artifact_bundles(
    verified: &ArtifactBundleHashes,
    candidate: &ArtifactBundleHashes,
) -> Vec<String> {
    let pairs = [
        (
            "core_binary_sha",
            &verified.core_binary_sha,
            &candidate.core_binary_sha,
        ),
        (
            "hud_binary_sha",
            &verified.hud_binary_sha,
            &candidate.hud_binary_sha,
        ),
        (
            "frontend_bundle_sha",
            &verified.frontend_bundle_sha,
            &candidate.frontend_bundle_sha,
        ),
        (
            "adapters_sha",
            &verified.adapters_sha,
            &candidate.adapters_sha,
        ),
        ("rules_sha", &verified.rules_sha, &candidate.rules_sha),
        (
            "signature_id",
            &verified.signature_id,
            &candidate.signature_id,
        ),
        (
            "manifest_sha",
            &verified.manifest_sha,
            &candidate.manifest_sha,
        ),
    ];

    let mut mismatches = Vec::new();
    for (field, v_val, c_val) in pairs {
        if v_val.trim().is_empty() || c_val.trim().is_empty() || v_val != c_val {
            mismatches.push(format!("bundle_mismatch:{field}"));
        }
    }
    mismatches
}

pub fn verify_signing_trust(
    trust: SigningTrustClass,
    designated_requirement_present: bool,
) -> Result<(), &'static str> {
    if !trust.is_trusted() {
        return Err("signature_not_trusted");
    }
    if !designated_requirement_present {
        return Err("designated_requirement_missing");
    }
    Ok(())
}

/// Validates a stable local signing identity for `local-install`.
///
/// Accepts `AppleTrusted`, `UserTrustedLocalCert`, or `StableSelfSignedUntrusted` when a
/// designated requirement is present, while strictly rejecting `Unsigned` and `AdHoc`
/// signatures so macOS TCC permissions survive upgrades cleanly.
pub fn verify_local_stable_signing(
    trust: SigningTrustClass,
    designated_requirement_present: bool,
) -> Result<(), &'static str> {
    match trust {
        SigningTrustClass::AppleTrusted
        | SigningTrustClass::UserTrustedLocalCert
        | SigningTrustClass::StableSelfSignedUntrusted => {}
        SigningTrustClass::AdHoc => return Err("signature_adhoc_forbidden"),
        SigningTrustClass::Unsigned => return Err("signature_unsigned_forbidden"),
    }
    if !designated_requirement_present {
        return Err("designated_requirement_missing");
    }
    Ok(())
}

pub fn evaluate_local_signed_install_gate(req: &LocalInstallGateInput) -> ReleaseDecision {
    let mut reasons = Vec::new();

    if req.skip_verify_requested {
        reasons.push("skip_verify_flag_forbidden".to_string());
    }
    if req.installer_entrypoint != LOCAL_INSTALLER_ENTRYPOINT
        && req.installer_entrypoint != ALLOWED_INSTALLER_ENTRYPOINT
    {
        reasons.push(format!(
            "disallowed_installer_entrypoint:{}",
            req.installer_entrypoint
        ));
    }
    if !req.candidate_bundle.is_complete() {
        reasons.push("candidate_bundle_incomplete".to_string());
    }
    if let Err(err) =
        verify_local_stable_signing(req.signing_trust, req.designated_requirement_present)
    {
        reasons.push(err.to_string());
    }

    if reasons.is_empty() {
        ReleaseDecision {
            allowed: true,
            action: ReleaseAction::AllowInstall,
            reasons,
        }
    } else {
        ReleaseDecision {
            allowed: false,
            action: ReleaseAction::DenyKeepPrevious,
            reasons,
        }
    }
}

pub fn evaluate_option_a_gate(req: &ReleaseGateInput) -> ReleaseDecision {
    let mut reasons = Vec::new();

    if req.skip_verify_requested {
        reasons.push("skip_verify_flag_forbidden".to_string());
    }
    if req.installer_entrypoint != ALLOWED_INSTALLER_ENTRYPOINT {
        reasons.push(format!(
            "disallowed_installer_entrypoint:{}",
            req.installer_entrypoint
        ));
    }
    if req.tool_verdict != ReleaseVerdict::Pass {
        reasons.push(format!("tool_verdict_not_pass:{:?}", req.tool_verdict));
    }
    if req.product_verdict != ReleaseVerdict::Pass {
        reasons.push(format!(
            "product_verdict_not_pass:{:?}",
            req.product_verdict
        ));
    }
    if !req.verified_bundle.is_complete() {
        reasons.push("verified_bundle_incomplete".to_string());
    }
    if !req.candidate_bundle.is_complete() {
        reasons.push("candidate_bundle_incomplete".to_string());
    }
    reasons.extend(diff_artifact_bundles(
        &req.verified_bundle,
        &req.candidate_bundle,
    ));

    if let Err(err) = verify_signing_trust(req.signing_trust, req.designated_requirement_present) {
        reasons.push(err.to_string());
    }
    if req.e_release_check != ReleaseVerdict::Pass {
        reasons.push(format!(
            "e_release_check_not_pass:{:?}",
            req.e_release_check
        ));
    }
    if !req.release_auth.is_valid() {
        reasons.push(format!("release_auth_invalid:{:?}", req.release_auth));
    }
    if !req.rollback_verified {
        reasons.push("rollback_not_verified".to_string());
    }

    if reasons.is_empty() {
        ReleaseDecision {
            allowed: true,
            action: ReleaseAction::AllowInstall,
            reasons,
        }
    } else {
        ReleaseDecision {
            allowed: false,
            action: ReleaseAction::DenyKeepPrevious,
            reasons,
        }
    }
}

pub fn verify_hermetic_reuse(
    expected: &FourDigestKey,
    cached: &FourDigestKey,
    is_non_hermetic_runtime: bool,
) -> Result<(), &'static str> {
    if is_non_hermetic_runtime {
        return Err("non_hermetic_runtime_cannot_reuse_evidence");
    }
    if !expected.is_complete() || !cached.is_complete() {
        return Err("incomplete_four_digest_key");
    }
    if expected != cached {
        return Err("four_digest_mismatch");
    }
    Ok(())
}

pub fn classify_macos_codesign_output(
    codesign_verify_ok: bool,
    trust_chain_ok: bool,
    display_output: &str,
) -> (SigningTrustClass, bool) {
    let lower = display_output.to_ascii_lowercase();
    if lower.contains("code object is not signed") || display_output.trim().is_empty() {
        return (SigningTrustClass::Unsigned, false);
    }
    if lower.contains("signature=adhoc") {
        return (SigningTrustClass::AdHoc, false);
    }

    let has_apple_authority = display_output.contains("Authority=Developer ID Application:")
        || display_output.contains("Authority=Apple Development:");
    let has_any_authority = display_output.contains("Authority=");
    let designated_requirement_present = display_output.contains("designated =>")
        && (display_output.contains("certificate leaf") || display_output.contains("anchor apple"));

    if has_apple_authority && codesign_verify_ok && trust_chain_ok {
        (
            SigningTrustClass::AppleTrusted,
            designated_requirement_present,
        )
    } else if has_any_authority && codesign_verify_ok && trust_chain_ok {
        (
            SigningTrustClass::UserTrustedLocalCert,
            designated_requirement_present,
        )
    } else if has_any_authority && codesign_verify_ok {
        (
            SigningTrustClass::StableSelfSignedUntrusted,
            designated_requirement_present,
        )
    } else {
        (SigningTrustClass::Unsigned, false)
    }
}
