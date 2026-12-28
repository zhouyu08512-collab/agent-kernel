use studio_seams::{ArtifactBundleHashes, FourDigestKey, ReleaseAuthStatus, SigningTrustClass};

#[test]
fn contract_release_seam_positive_validates_complete_digests_and_trusted_signing() {
    let bundle = ArtifactBundleHashes {
        core_binary_sha: "a".repeat(64),
        hud_binary_sha: "b".repeat(64),
        frontend_bundle_sha: "c".repeat(64),
        adapters_sha: "d".repeat(64),
        rules_sha: "e".repeat(64),
        signature_id: "com.agentkernel.studio.next:leaf-sha1".to_string(),
        manifest_sha: "f".repeat(64),
    };
    assert!(bundle.is_complete());

    let digests = FourDigestKey {
        combined_tree_sha: "1".repeat(64),
        env_lock_hash: "2".repeat(64),
        oracle_hash: "3".repeat(64),
        candidate_artifact_hash: "4".repeat(64),
    };
    assert!(digests.is_complete());

    assert!(SigningTrustClass::AppleTrusted.is_trusted());
    assert!(SigningTrustClass::UserTrustedLocalCert.is_trusted());
    assert!(ReleaseAuthStatus::ValidPreAuth.is_valid());
    assert!(ReleaseAuthStatus::ValidExplicit.is_valid());
}

#[test]
fn contract_release_seam_negative_rejects_untrusted_signing_short_digests_and_invalid_auth() {
    let short_bundle = ArtifactBundleHashes {
        core_binary_sha: "short".to_string(),
        hud_binary_sha: "b".repeat(64),
        frontend_bundle_sha: "c".repeat(64),
        adapters_sha: "d".repeat(64),
        rules_sha: "e".repeat(64),
        signature_id: String::new(),
        manifest_sha: "f".repeat(64),
    };
    assert!(!short_bundle.is_complete());

    let incomplete_digests = FourDigestKey {
        combined_tree_sha: "1".repeat(64),
        env_lock_hash: "short".to_string(),
        oracle_hash: "3".repeat(64),
        candidate_artifact_hash: "4".repeat(64),
    };
    assert!(!incomplete_digests.is_complete());

    assert!(!SigningTrustClass::StableSelfSignedUntrusted.is_trusted());
    assert!(!SigningTrustClass::AdHoc.is_trusted());
    assert!(!SigningTrustClass::Unsigned.is_trusted());

    for invalid in [
        ReleaseAuthStatus::Missing,
        ReleaseAuthStatus::Expired,
        ReleaseAuthStatus::Revoked,
        ReleaseAuthStatus::ScopeMismatch,
        ReleaseAuthStatus::NotApplicable,
    ] {
        assert!(!invalid.is_valid());
    }
}
