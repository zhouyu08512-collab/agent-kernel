use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewSeverity {
    Blocker,
    Major,
    Minor,
    Nit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewFinding {
    pub finding_id: String,
    pub reviewer_vendor: String,
    pub file_path: String,
    pub line_number: usize,
    pub quoted_source_line: String,
    pub severity: ReviewSeverity,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserTokenScope {
    ReadOnly,
    OwnTabInteract,
    AdminControl,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AriaElementRef {
    pub ref_id: String,
    pub role: String,
    pub accessible_name: String,
    pub tab_id: String,
}

impl AriaElementRef {
    pub fn validate(&self) -> Result<(), &'static str> {
        let Some(rest) = self.ref_id.strip_prefix("@e") else {
            return Err("invalid_aria_ref_prefix");
        };
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
            return Err("invalid_aria_ref_index");
        }
        if self.role.trim().is_empty() || self.tab_id.trim().is_empty() {
            return Err("missing_aria_role_or_tab");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IsolatedBrowserProfile {
    pub profile_id: String,
    pub profile_dir: PathBuf,
    pub headless: bool,
    pub owns_only_tab_id: Option<String>,
}

impl IsolatedBrowserProfile {
    pub fn validate_isolated(&self) -> Result<(), &'static str> {
        let s = self.profile_dir.to_string_lossy();
        if s.trim().is_empty() || !self.profile_dir.is_absolute() {
            return Err("profile_dir_must_be_absolute");
        }
        for personal_marker in [
            "Library/Application Support/Google/Chrome",
            "Library/Application Support/Chromium",
            "Library/Application Support/Arc",
            "Library/Application Support/BraveSoftware",
            "Library/Application Support/Firefox",
            "Library/Safari",
            ".config/google-chrome",
        ] {
            if s.contains(personal_marker) {
                return Err("personal_browser_profile_forbidden");
            }
        }
        Ok(())
    }
}
