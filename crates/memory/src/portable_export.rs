use crate::memory_store::MemoryStore;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use studio_glacier::egress_client::{scan_payload_for_secrets, sha256_hex};
use studio_seams::{
    ExportShareScope, MemoryRecallHit, MemoryRecordKind, MethodPackV1, PortableManifest,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableBundle {
    pub schema_version: u32,
    pub repo_id: String,
    pub share_scope: ExportShareScope,
    pub active_decisions: Vec<String>,
    pub items: Vec<MemoryRecallHit>,
    pub method_packs: Vec<MethodPackV1>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortableExportError {
    MemoryStore(String),
    InvalidMethodPack(&'static str),
    SecretLeakBlocked(String),
    Io(String),
    ManifestInvalid(&'static str),
    DigestMismatch { expected: String, actual: String },
    ParseError(String),
    UnsafeBundlePath(String),
    BundleTooLarge(u64),
}

#[derive(Debug, Clone)]
pub struct ExportRequest<'a> {
    pub repo_id: &'a str,
    pub active_decisions: Vec<String>,
    pub method_packs: Vec<MethodPackV1>,
    pub share_scope: ExportShareScope,
    pub env_vars: &'a BTreeMap<String, String>,
    pub dest_dir: &'a Path,
    pub now_ms: u64,
}

pub fn export_portable_bundle(
    store: &MemoryStore,
    req: ExportRequest<'_>,
) -> Result<PortableManifest, PortableExportError> {
    for pack in &req.method_packs {
        pack.validate()
            .map_err(PortableExportError::InvalidMethodPack)?;
    }

    let items = store
        .list_active_items_for_repo(req.repo_id, req.now_ms)
        .map_err(|e| PortableExportError::MemoryStore(e.to_string()))?;

    let bundle = PortableBundle {
        schema_version: 1,
        repo_id: req.repo_id.to_string(),
        share_scope: req.share_scope,
        active_decisions: req.active_decisions.clone(),
        items: items.clone(),
        method_packs: req.method_packs.clone(),
    };

    let bundle_json = serde_json::to_string_pretty(&bundle)
        .map_err(|e| PortableExportError::ParseError(e.to_string()))?;
    scan_payload_for_secrets(&bundle_json, req.env_vars)
        .map_err(|e| PortableExportError::SecretLeakBlocked(format!("{e:?}")))?;

    let bundle_sha256 = sha256_hex(bundle_json.as_bytes());
    let verified_facts_count = items
        .iter()
        .filter(|i| i.kind == MemoryRecordKind::VerifiedFact)
        .count();

    let manifest = PortableManifest {
        schema_version: 1,
        share_scope: req.share_scope,
        exported_at_ms: req.now_ms,
        active_decisions_count: req.active_decisions.len(),
        verified_facts_count,
        verified_methods_count: req.method_packs.len(),
        contains_raw_transcripts: false,
        contains_secrets: false,
        bundle_sha256,
    };
    manifest
        .validate()
        .map_err(PortableExportError::ManifestInvalid)?;

    fs::create_dir_all(req.dest_dir).map_err(|e| PortableExportError::Io(e.to_string()))?;
    fs::write(req.dest_dir.join("portable_bundle.json"), &bundle_json)
        .map_err(|e| PortableExportError::Io(e.to_string()))?;

    let manifest_json = serde_json::to_string_pretty(&manifest)
        .map_err(|e| PortableExportError::ParseError(e.to_string()))?;
    fs::write(req.dest_dir.join("manifest.json"), manifest_json)
        .map_err(|e| PortableExportError::Io(e.to_string()))?;

    let mut summary = format!(
        "# Portable Studio Export (`{}`)\n\n- Decisions: {}\n- Items: {}\n- Method Packs: {}\n",
        req.repo_id,
        req.active_decisions.len(),
        items.len(),
        req.method_packs.len()
    );
    for d in &req.active_decisions {
        summary.push_str(&format!("- Decision: {d}\n"));
    }
    fs::write(req.dest_dir.join("EXPORT_SUMMARY.md"), &summary)
        .map_err(|e| PortableExportError::Io(e.to_string()))?;

    let mirror_path = req.dest_dir.join("memory_readonly_mirror.md");
    if mirror_path.exists() {
        let _ = fs::set_permissions(&mirror_path, fs::Permissions::from_mode(0o600));
    }
    fs::write(&mirror_path, &summary).map_err(|e| PortableExportError::Io(e.to_string()))?;
    // OS-INVARIANT: read-only memory mirror is locked to 0444 to prevent silent mutation.
    fs::set_permissions(&mirror_path, fs::Permissions::from_mode(0o444))
        .map_err(|e| PortableExportError::Io(e.to_string()))?;

    Ok(manifest)
}

pub fn import_portable_bundle_offline(
    bundle_dir: &Path,
) -> Result<(PortableManifest, PortableBundle), PortableExportError> {
    let manifest_raw = fs::read_to_string(bundle_dir.join("manifest.json"))
        .map_err(|e| PortableExportError::Io(e.to_string()))?;
    let manifest: PortableManifest = serde_json::from_str(&manifest_raw)
        .map_err(|e| PortableExportError::ParseError(e.to_string()))?;
    manifest
        .validate()
        .map_err(PortableExportError::ManifestInvalid)?;

    let bundle_raw = fs::read_to_string(bundle_dir.join("portable_bundle.json"))
        .map_err(|e| PortableExportError::Io(e.to_string()))?;
    let actual_sha = sha256_hex(bundle_raw.as_bytes());
    if actual_sha != manifest.bundle_sha256 {
        return Err(PortableExportError::DigestMismatch {
            expected: manifest.bundle_sha256,
            actual: actual_sha,
        });
    }

    let bundle: PortableBundle = serde_json::from_str(&bundle_raw)
        .map_err(|e| PortableExportError::ParseError(e.to_string()))?;
    for pack in &bundle.method_packs {
        pack.validate()
            .map_err(PortableExportError::InvalidMethodPack)?;
    }

    Ok((manifest, bundle))
}

pub const MAX_IMPORT_BUNDLE_BYTES: u64 = 8 * 1024 * 1024;

fn regular_file_len(path: &Path) -> Result<u64, PortableExportError> {
    let meta = fs::symlink_metadata(path).map_err(|e| PortableExportError::Io(e.to_string()))?;
    if !meta.file_type().is_file() {
        return Err(PortableExportError::UnsafeBundlePath(
            path.display().to_string(),
        ));
    }
    Ok(meta.len())
}

pub fn verify_bundle_for_import(
    bundle_dir: &Path,
    env_vars: &BTreeMap<String, String>,
) -> Result<(PortableManifest, PortableBundle), PortableExportError> {
    // Security invariant: an import reads only regular files in a real, absolute bundle directory.
    if !bundle_dir.is_absolute() {
        return Err(PortableExportError::UnsafeBundlePath(
            "relative_path".to_string(),
        ));
    }
    let dir_meta =
        fs::symlink_metadata(bundle_dir).map_err(|e| PortableExportError::Io(e.to_string()))?;
    if !dir_meta.file_type().is_dir() {
        return Err(PortableExportError::UnsafeBundlePath(
            bundle_dir.display().to_string(),
        ));
    }
    for name in ["manifest.json", "portable_bundle.json"] {
        let len = regular_file_len(&bundle_dir.join(name))?;
        if len > MAX_IMPORT_BUNDLE_BYTES {
            return Err(PortableExportError::BundleTooLarge(len));
        }
    }
    let (manifest, bundle) = import_portable_bundle_offline(bundle_dir)?;
    if bundle.schema_version != 1 || bundle.repo_id.trim().is_empty() {
        return Err(PortableExportError::ManifestInvalid(
            "unsupported_bundle_schema",
        ));
    }
    let raw = fs::read_to_string(bundle_dir.join("portable_bundle.json"))
        .map_err(|e| PortableExportError::Io(e.to_string()))?;
    scan_payload_for_secrets(&raw, env_vars)
        .map_err(|e| PortableExportError::SecretLeakBlocked(format!("{e:?}")))?;
    Ok((manifest, bundle))
}
