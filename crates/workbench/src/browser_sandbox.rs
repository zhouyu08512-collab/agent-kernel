use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use studio_seams::{AriaElementRef, BrowserTokenScope, IsolatedBrowserProfile};

pub const SENTINEL_START: &str = "<<<STUDIO_UNTRUSTED_PAGE_CONTENT_START>>>";
pub const SENTINEL_END: &str = "<<<STUDIO_UNTRUSTED_PAGE_CONTENT_END>>>";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserCapabilityToken {
    pub token_id: String,
    pub scope: BrowserTokenScope,
    pub bound_tab_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserSandboxError {
    InvalidProfile(&'static str),
    InvalidAriaRef(&'static str),
    ScopeViolation(&'static str),
    CrossTabInteractionForbidden {
        allowed_tab: String,
        target_tab: String,
    },
    UnexpectedSystemDialogStopWithoutPassword,
    BrowserRuntimeMissing,
    OrphanedBrowserSessionOnShutdown(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffReceipt {
    pub profile_id: String,
    pub headed_for_human: bool,
    pub active_url: String,
    pub credentials_imported_from_other_browsers: bool,
}

#[derive(Debug)]
pub struct IsolatedBrowserManager {
    binary_available: bool,
    active_sessions: BTreeMap<String, IsolatedBrowserProfile>,
    system_dialog_active: bool,
}

impl IsolatedBrowserManager {
    pub fn new(binary_available: bool) -> Self {
        Self {
            binary_available,
            active_sessions: BTreeMap::new(),
            system_dialog_active: false,
        }
    }

    pub fn set_system_dialog_active(&mut self, active: bool) {
        self.system_dialog_active = active;
    }

    pub fn launch_isolated_session(
        &mut self,
        profile_id: impl Into<String>,
        profile_dir: PathBuf,
        tab_id: impl Into<String>,
    ) -> Result<IsolatedBrowserProfile, BrowserSandboxError> {
        if !self.binary_available {
            return Err(BrowserSandboxError::BrowserRuntimeMissing);
        }
        if self.system_dialog_active {
            return Err(BrowserSandboxError::UnexpectedSystemDialogStopWithoutPassword);
        }
        let pid = profile_id.into();
        let profile = IsolatedBrowserProfile {
            profile_id: pid.clone(),
            profile_dir,
            headless: true,
            owns_only_tab_id: Some(tab_id.into()),
        };
        profile
            .validate_isolated()
            .map_err(BrowserSandboxError::InvalidProfile)?;
        self.active_sessions.insert(pid, profile.clone());
        Ok(profile)
    }

    pub fn interact_aria_ref(
        &self,
        token: &BrowserCapabilityToken,
        element: &AriaElementRef,
    ) -> Result<(), BrowserSandboxError> {
        if self.system_dialog_active {
            return Err(BrowserSandboxError::UnexpectedSystemDialogStopWithoutPassword);
        }
        element
            .validate()
            .map_err(BrowserSandboxError::InvalidAriaRef)?;
        match token.scope {
            BrowserTokenScope::ReadOnly => Err(BrowserSandboxError::ScopeViolation(
                "readonly_token_cannot_interact",
            )),
            BrowserTokenScope::AdminControl => Err(BrowserSandboxError::ScopeViolation(
                "admin_control_token_isolated_from_page_interaction",
            )),
            BrowserTokenScope::OwnTabInteract => {
                let Some(allowed_tab) = &token.bound_tab_id else {
                    return Err(BrowserSandboxError::ScopeViolation("missing_bound_tab_id"));
                };
                if allowed_tab != &element.tab_id {
                    return Err(BrowserSandboxError::CrossTabInteractionForbidden {
                        allowed_tab: allowed_tab.clone(),
                        target_tab: element.tab_id.clone(),
                    });
                }
                Ok(())
            }
        }
    }

    pub fn handoff_headed_to_human(
        &mut self,
        profile_id: &str,
        url: &str,
        token: &BrowserCapabilityToken,
    ) -> Result<HandoffReceipt, BrowserSandboxError> {
        if token.scope != BrowserTokenScope::AdminControl {
            return Err(BrowserSandboxError::ScopeViolation(
                "handoff_requires_admin_control_token",
            ));
        }
        let session = self
            .active_sessions
            .get_mut(profile_id)
            .ok_or(BrowserSandboxError::InvalidProfile("unknown_session"))?;
        session.headless = false;
        Ok(HandoffReceipt {
            profile_id: profile_id.to_string(),
            headed_for_human: true,
            active_url: url.to_string(),
            credentials_imported_from_other_browsers: false,
        })
    }

    pub fn close_session(&mut self, profile_id: &str) -> bool {
        self.active_sessions.remove(profile_id).is_some()
    }

    pub fn assert_clean_shutdown(&self) -> Result<(), BrowserSandboxError> {
        if !self.active_sessions.is_empty() {
            return Err(BrowserSandboxError::OrphanedBrowserSessionOnShutdown(
                self.active_sessions.len(),
            ));
        }
        Ok(())
    }
}

pub fn wrap_untrusted_page_content(raw_page_text: &str) -> String {
    let escaped = raw_page_text
        .replace(SENTINEL_START, "[ESCAPED_START_SENTINEL]")
        .replace(SENTINEL_END, "[ESCAPED_END_SENTINEL]");
    format!("{SENTINEL_START}\n{escaped}\n{SENTINEL_END}")
}
