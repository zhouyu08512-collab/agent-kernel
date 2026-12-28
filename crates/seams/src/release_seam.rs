use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReleaseVerdict {
    Pass,
    Fail,
    Unverified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReleaseAuthStatus {
    ValidPreAuth,
    ValidExplicit,
    Missing,
    Expired,
    Revoked,
    ScopeMismatch,
    NotApplicable,
}

impl ReleaseAuthStatus {
    pub fn is_valid(self) -> bool {
        matches!(self, Self::ValidPreAuth | Self::ValidExplicit)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SigningTrustClass {
    AppleTrusted,
    UserTrustedLocalCert,
    StableSelfSignedUntrusted,
    AdHoc,
    Unsigned,
}

impl SigningTrustClass {
    pub fn is_trusted(self) -> bool {
        matches!(self, Self::AppleTrusted | Self::UserTrustedLocalCert)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactBundleHashes {
    pub core_binary_sha: String,
    pub hud_binary_sha: String,
    pub frontend_bundle_sha: String,
    pub adapters_sha: String,
    pub rules_sha: String,
    pub signature_id: String,
    pub manifest_sha: String,
}

impl ArtifactBundleHashes {
    pub fn is_complete(&self) -> bool {
        let hashes = [
            &self.core_binary_sha,
            &self.hud_binary_sha,
            &self.frontend_bundle_sha,
            &self.adapters_sha,
            &self.rules_sha,
            &self.manifest_sha,
        ];
        hashes.iter().all(|v| v.trim().len() >= 16) && !self.signature_id.trim().is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FourDigestKey {
    pub combined_tree_sha: String,
    pub env_lock_hash: String,
    pub oracle_hash: String,
    pub candidate_artifact_hash: String,
}

impl FourDigestKey {
    pub fn is_complete(&self) -> bool {
        [
            &self.combined_tree_sha,
            &self.env_lock_hash,
            &self.oracle_hash,
            &self.candidate_artifact_hash,
        ]
        .iter()
        .all(|v| v.trim().len() >= 16)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReleaseAction {
    AllowInstall,
    DenyKeepPrevious,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseGateInput {
    pub tool_verdict: ReleaseVerdict,
    pub product_verdict: ReleaseVerdict,
    pub verified_bundle: ArtifactBundleHashes,
    pub candidate_bundle: ArtifactBundleHashes,
    pub signing_trust: SigningTrustClass,
    pub designated_requirement_present: bool,
    pub e_release_check: ReleaseVerdict,
    pub release_auth: ReleaseAuthStatus,
    pub rollback_verified: bool,
    pub installer_entrypoint: String,
    pub skip_verify_requested: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseDecision {
    pub allowed: bool,
    pub action: ReleaseAction,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RollbackPhase {
    CleanInstall,
    Upgrade,
    InterruptedReplace,
    LaunchFailed,
    MigrationFailed,
    RolledBack,
    Verified,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileInventoryEntry {
    pub rel_path: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub mode: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryInventory {
    pub entries: Vec<FileInventoryEntry>,
    pub manifest_sha256: String,
}
