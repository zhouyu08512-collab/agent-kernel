use crate::{PartnerAssistSelection, RoleId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionIntentKind {
    CasualChat,
    ReadOnlyLookup,
    QuotedOrNegatedReference,
    ExplicitActionRequest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DelegationPermission {
    ReadOnly,
    WorkspaceWrite,
    DesktopDrive,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MethodPackProvenance {
    pub source_name: String,
    pub url_or_ref: String,
    pub verified_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminologyMapping {
    pub layperson_phrase: String,
    pub domain_term: String,
    pub plain_explanation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisiveQuestion {
    pub question: String,
    pub impact: String,
    pub default_if_skipped: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MethodPackV1 {
    pub schema_version: u32,
    pub id: String,
    pub domain: String,
    pub version: String,
    pub license: String,
    pub provenance: MethodPackProvenance,
    pub applicability_conditions: Vec<String>,
    pub terminology_map: Vec<TerminologyMapping>,
    pub decisive_questions: Vec<DecisiveQuestion>,
    pub workflow_steps: Vec<String>,
    pub pitfalls_counterexamples: Vec<String>,
    pub verification_checks: Vec<String>,
    pub requires_user_approval_before_side_effect: bool,
}

impl MethodPackV1 {
    pub fn validate(&self) -> Result<(), &'static str> {
        const ALLOWED_LICENSES: &[&str] = &[
            "MIT",
            "Apache-2.0",
            "BSD-2-Clause",
            "BSD-3-Clause",
            "CC0-1.0",
            "CC-BY-4.0",
            "ISC",
        ];
        if self.schema_version != 1 {
            return Err("unsupported_method_pack_schema_version");
        }
        if self.id.is_empty()
            || self.id.len() > 64
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
        {
            return Err("invalid_method_pack_id");
        }
        if !ALLOWED_LICENSES.contains(&self.license.as_str()) {
            return Err("disallowed_method_pack_license");
        }
        if self.provenance.source_name.trim().is_empty()
            || self.provenance.url_or_ref.trim().is_empty()
            || self.provenance.verified_at.trim().is_empty()
        {
            return Err("missing_method_pack_provenance");
        }
        if self.applicability_conditions.is_empty()
            || self.workflow_steps.is_empty()
            || self.pitfalls_counterexamples.is_empty()
            || self.verification_checks.is_empty()
        {
            return Err("incomplete_method_pack_sections");
        }
        if !self.requires_user_approval_before_side_effect {
            return Err("method_pack_must_require_user_approval");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotAppearance3D {
    pub shape: String,
    pub accent_color: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotProfile {
    pub id: RoleId,
    pub display_name: String,
    pub avatar: Option<String>,
    pub is_builtin: bool,
    pub can_delegate: bool,
    pub can_self_approve: bool,
    pub can_override_verifier: bool,
    pub assist_defaults: Option<PartnerAssistSelection>,
    #[serde(default)]
    pub appearance: Option<BotAppearance3D>,
    #[serde(default)]
    pub system_instructions: String,
    #[serde(default)]
    pub bound_provider: Option<String>,
    #[serde(default)]
    pub bound_account_slot: Option<String>,
    #[serde(default)]
    pub bound_model_id: Option<String>,
    #[serde(default)]
    pub bound_effort: Option<String>,
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    #[serde(default)]
    pub writes_files: bool,
}

impl BotProfile {
    pub fn writes_workspace_files(&self) -> bool {
        self.writes_files || self.allowed_tools.iter().any(|t| t == "workspace_write")
    }
}
