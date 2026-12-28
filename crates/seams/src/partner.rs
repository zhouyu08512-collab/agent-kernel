use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RoleId(String);

impl RoleId {
    pub fn try_new(raw: impl Into<String>) -> Result<Self, &'static str> {
        let s = raw.into();
        let valid = !s.is_empty()
            && s.len() <= 64
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
        if !valid {
            return Err("invalid_role_id");
        }
        Ok(Self(s))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PartnerMode {
    RecommendWorkflow,
    ConvertToProfessionalSpec,
    GuidedClarification,
    ExecuteVerbatim,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartnerAssistSelection {
    pub recommend_workflow: bool,
    pub convert_to_professional_spec: bool,
    pub guided_clarification: bool,
    pub execute_verbatim: bool,
}

impl PartnerAssistSelection {
    pub fn verbatim_only() -> Self {
        Self {
            recommend_workflow: false,
            convert_to_professional_spec: false,
            guided_clarification: false,
            execute_verbatim: true,
        }
    }

    pub fn from_modes(modes: &[PartnerMode]) -> Result<Self, &'static str> {
        let mut sel = Self {
            recommend_workflow: false,
            convert_to_professional_spec: false,
            guided_clarification: false,
            execute_verbatim: false,
        };
        for m in modes {
            match m {
                PartnerMode::RecommendWorkflow => sel.recommend_workflow = true,
                PartnerMode::ConvertToProfessionalSpec => sel.convert_to_professional_spec = true,
                PartnerMode::GuidedClarification => sel.guided_clarification = true,
                PartnerMode::ExecuteVerbatim => sel.execute_verbatim = true,
            }
        }
        if sel.execute_verbatim
            && (sel.recommend_workflow
                || sel.convert_to_professional_spec
                || sel.guided_clarification)
        {
            return Err("verbatim_conflicts_with_assist_modes");
        }
        if !sel.execute_verbatim
            && !sel.recommend_workflow
            && !sel.convert_to_professional_spec
            && !sel.guided_clarification
        {
            return Err("at_least_one_mode_required");
        }
        Ok(sel)
    }
}
