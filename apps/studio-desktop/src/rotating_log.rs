use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub const MAX_BYTES: u64 = 2 * 1024 * 1024;
pub const LOG_NAME: &str = "sidecar-studio.log";

#[derive(Debug)]
pub struct RotatingLog {
    path: PathBuf,
    file: File,
    size: u64,
    max: u64,
}

// Security invariant: the log directory is forced to 0700 and every log file to 0600 on open and after each rotation, even if an older run left looser modes behind.
fn open_private(path: &Path) -> io::Result<File> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "log_file_is_symlink",
            ));
        }
    }
    let f = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(f)
}

impl RotatingLog {
    pub fn open(dir: &Path) -> io::Result<Self> {
        Self::open_with_limit(dir, MAX_BYTES)
    }

    pub fn open_with_limit(dir: &Path, max: u64) -> io::Result<Self> {
        if let Ok(meta) = fs::symlink_metadata(dir) {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "log_dir_not_a_directory",
                ));
            }
        } else {
            fs::create_dir_all(dir)?;
        }
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        let path = dir.join(LOG_NAME);
        let file = open_private(&path)?;
        let size = file.metadata()?.len();
        Ok(Self {
            path,
            file,
            size,
            max,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    // RATIONALE: one previous generation (.1) is kept, so the log is bounded to about 2 x 2 MiB on disk.
    pub fn write_line(&mut self, line: &str) -> io::Result<()> {
        let bytes = line.len() as u64 + 1;
        if self.size > 0 && self.size + bytes > self.max {
            let old = self.path.with_extension("log.1");
            let _ = fs::remove_file(&old);
            fs::rename(&self.path, &old)?;
            fs::set_permissions(&old, fs::Permissions::from_mode(0o600))?;
            self.file = open_private(&self.path)?;
            self.size = 0;
        }
        self.file.write_all(line.as_bytes())?;
        self.file.write_all(b"\n")?;
        self.size += bytes;
        Ok(())
    }
}
