use std::fmt;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafeRepoPath(PathBuf);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SafeRepoPathError {
    EmptyPath,
    ContainsNulByte,
    RelativePathForbidden,
    ParentTraversalForbidden,
    RootDirectoryForbidden,
    HomeDirectoryForbidden,
    ICloudDriveForbidden,
    SystemDirectoryForbidden,
}

impl fmt::Display for SafeRepoPathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for SafeRepoPathError {}

impl SafeRepoPath {
    pub fn parse_with_home(raw: &Path, home_dir: Option<&Path>) -> Result<Self, SafeRepoPathError> {
        let s = raw.to_string_lossy();
        if s.trim().is_empty() {
            return Err(SafeRepoPathError::EmptyPath);
        }
        if s.contains('\0') {
            return Err(SafeRepoPathError::ContainsNulByte);
        }
        if !raw.is_absolute() {
            return Err(SafeRepoPathError::RelativePathForbidden);
        }
        if raw.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(SafeRepoPathError::ParentTraversalForbidden);
        }
        if raw == Path::new("/") {
            return Err(SafeRepoPathError::RootDirectoryForbidden);
        }
        if let Some(home) = home_dir {
            if raw == home {
                return Err(SafeRepoPathError::HomeDirectoryForbidden);
            }
            for cred in [".ssh", ".aws", ".gnupg", "Library/Keychains"] {
                let forbidden = home.join(cred);
                if raw == forbidden || raw.starts_with(&forbidden) {
                    return Err(SafeRepoPathError::SystemDirectoryForbidden);
                }
            }
        }
        let is_allowed_temp_var = raw.starts_with(Path::new("/var/folders"))
            || raw.starts_with(Path::new("/private/var/folders"))
            || raw.starts_with(Path::new("/tmp"))
            || raw.starts_with(Path::new("/private/tmp"));
        if !is_allowed_temp_var {
            for sys in [
                "/System",
                "/Library",
                "/bin",
                "/sbin",
                "/usr",
                "/etc",
                "/var",
                "/private/var",
                "/dev",
            ] {
                let sp = Path::new(sys);
                if raw == sp || raw.starts_with(sp) {
                    return Err(SafeRepoPathError::SystemDirectoryForbidden);
                }
            }
        }
        Ok(Self(raw.to_path_buf()))
    }

    pub fn is_icloud_drive(&self) -> bool {
        self.0
            .to_string_lossy()
            .contains("Library/Mobile Documents")
    }

    pub fn as_path(&self) -> &Path {
        &self.0
    }
}
