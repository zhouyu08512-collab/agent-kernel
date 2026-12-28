use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepoTrustState {
    ReadWrite,
    ReadOnly,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryRecordKind {
    UserRule,
    HardVeto,
    VerifiedFact,
    Preference,
    OwnerCard,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryItemInput {
    pub item_id: String,
    pub repo_id: String,
    pub kind: MemoryRecordKind,
    pub entity_key: String,
    pub body: String,
    pub source_ref: String,
    pub expires_at_ms: Option<u64>,
    pub supersedes_item_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryRecallHit {
    pub item_id: String,
    pub repo_id: String,
    pub kind: MemoryRecordKind,
    pub entity_key: String,
    pub body: String,
    pub source_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactedDeletionAudit {
    pub item_id: String,
    pub repo_id: String,
    pub deleted_at_ms: u64,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportShareScope {
    PrivateLocalBackup,
    CrossPlatformPortable,
    PublicContributionOptIn,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableManifest {
    pub schema_version: u32,
    pub share_scope: ExportShareScope,
    pub exported_at_ms: u64,
    pub active_decisions_count: usize,
    pub verified_facts_count: usize,
    pub verified_methods_count: usize,
    pub contains_raw_transcripts: bool,
    pub contains_secrets: bool,
    pub bundle_sha256: String,
}

impl PortableManifest {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.schema_version != 1 {
            return Err("unsupported_portable_schema_version");
        }
        if self.contains_raw_transcripts {
            return Err("raw_transcripts_forbidden_in_portable_export");
        }
        if self.contains_secrets {
            return Err("secrets_forbidden_in_portable_export");
        }
        if self.bundle_sha256.len() != 64
            || !self.bundle_sha256.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("invalid_portable_bundle_sha256");
        }
        Ok(())
    }
}
