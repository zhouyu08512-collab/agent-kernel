use crate::http_frame;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use studio_seams::safe_path::SafeRepoPath;

pub trait FolderPicker {
    fn pick(&self) -> Option<PathBuf>;
}

// Security invariant: a picked folder must pass SafeRepoPath both as given and after canonicalisation, and may not itself be a symlink, before the shell asks the server to register it; the server validates again.
pub fn validate(raw: &Path, home: Option<&Path>) -> Result<PathBuf, String> {
    SafeRepoPath::parse_with_home(raw, home).map_err(|e| format!("refused_workspace_path:{e}"))?;
    let meta = fs::symlink_metadata(raw).map_err(|_| "folder_missing".to_string())?;
    if meta.file_type().is_symlink() {
        return Err("refused_workspace_path:symlink_directory_forbidden".into());
    }
    if !meta.is_dir() {
        return Err("folder_not_a_directory".into());
    }
    let canon = fs::canonicalize(raw).map_err(|_| "folder_missing".to_string())?;
    SafeRepoPath::parse_with_home(&canon, home)
        .map_err(|e| format!("refused_workspace_path_canonical:{e}"))?;
    Ok(canon)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickResult {
    Cancelled,
    Added { workspace_id: String, path: String },
    Refused(String),
}

pub fn pick_and_register(
    picker: &dyn FolderPicker,
    url: &str,
    token: &str,
    home: Option<&Path>,
) -> PickResult {
    let Some(raw) = picker.pick() else {
        return PickResult::Cancelled;
    };
    let path = match validate(&raw, home) {
        Ok(p) => p,
        Err(e) => return PickResult::Refused(e),
    };
    let body = json!({"root_path": path.display().to_string()}).to_string();
    let resp = match http_frame::request(url, "POST", "/api/workspaces", token, Some(&body)) {
        Ok(r) => r,
        Err(e) => return PickResult::Refused(e.to_string()),
    };
    let v: Value = serde_json::from_slice(&resp.body).unwrap_or(Value::Null);
    if resp.status != 200 {
        return PickResult::Refused(
            v["error"]
                .as_str()
                .unwrap_or("workspace_register_failed")
                .to_string(),
        );
    }
    let id = v["workspace"]["workspace_id"]
        .as_str()
        .or_else(|| v["workspace_id"].as_str())
        .unwrap_or("")
        .to_string();
    if id.is_empty() {
        return PickResult::Refused("workspace_register_failed".into());
    }
    let sw = json!({"workspace_id": id}).to_string();
    match http_frame::request(url, "POST", "/api/workspaces/switch", token, Some(&sw)) {
        Ok(r) if r.status == 200 => PickResult::Added {
            workspace_id: id,
            path: path.display().to_string(),
        },
        Ok(r) => PickResult::Refused(
            serde_json::from_slice::<Value>(&r.body)
                .ok()
                .and_then(|v| v["error"].as_str().map(str::to_string))
                .unwrap_or_else(|| "workspace_switch_failed".into()),
        ),
        Err(e) => PickResult::Refused(e.to_string()),
    }
}
