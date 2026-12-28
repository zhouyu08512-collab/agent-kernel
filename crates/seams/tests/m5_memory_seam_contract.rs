use studio_seams::{ExportShareScope, PortableManifest};

#[test]
fn contract_memory_seam_positive_validates_portable_manifest() {
    let m = PortableManifest {
        schema_version: 1,
        share_scope: ExportShareScope::CrossPlatformPortable,
        exported_at_ms: 1_700_000_000,
        active_decisions_count: 2,
        verified_facts_count: 5,
        verified_methods_count: 1,
        contains_raw_transcripts: false,
        contains_secrets: false,
        bundle_sha256: "a".repeat(64),
    };
    assert_eq!(m.validate(), Ok(()));
}

#[test]
fn contract_memory_seam_negative_rejects_raw_transcripts_secrets_and_bad_sha() {
    let base = PortableManifest {
        schema_version: 1,
        share_scope: ExportShareScope::PrivateLocalBackup,
        exported_at_ms: 1_700_000_000,
        active_decisions_count: 1,
        verified_facts_count: 1,
        verified_methods_count: 0,
        contains_raw_transcripts: false,
        contains_secrets: false,
        bundle_sha256: "a".repeat(64),
    };

    let with_raw = PortableManifest {
        contains_raw_transcripts: true,
        ..base.clone()
    };
    assert_eq!(
        with_raw.validate(),
        Err("raw_transcripts_forbidden_in_portable_export")
    );

    let with_sec = PortableManifest {
        contains_secrets: true,
        ..base.clone()
    };
    assert_eq!(
        with_sec.validate(),
        Err("secrets_forbidden_in_portable_export")
    );

    let bad_sha = PortableManifest {
        bundle_sha256: "short".to_string(),
        ..base
    };
    assert_eq!(bad_sha.validate(), Err("invalid_portable_bundle_sha256"));
}
