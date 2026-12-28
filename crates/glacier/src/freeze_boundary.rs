use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

const MAX_SYMLINK_HOPS: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FreezeError {
    InvalidPath,
    InvalidOwnerToken,
    SymlinkLoopExceeded,
    OutsideBoundary {
        reading: &'static str,
        resolved: PathBuf,
    },
    OwnerTokenMismatch,
}

pub fn generate_owner_token_hex() -> Result<String, FreezeError> {
    let mut buf = [0u8; 16];
    let mut rng = File::open("/dev/urandom").map_err(|_| FreezeError::InvalidOwnerToken)?;
    rng.read_exact(&mut buf)
        .map_err(|_| FreezeError::InvalidOwnerToken)?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FreezeBoundary {
    boundary_physical: PathBuf,
    owner_token: String,
}

impl FreezeBoundary {
    pub fn acquire(
        boundary_dir: &Path,
        owner_token: impl Into<String>,
    ) -> Result<Self, FreezeError> {
        let token = owner_token.into();
        if token.trim().is_empty() || token.contains('\0') {
            return Err(FreezeError::InvalidOwnerToken);
        }
        let physical = resolve_path(boundary_dir, true)?;
        Ok(Self {
            boundary_physical: physical,
            owner_token: token,
        })
    }

    pub fn boundary_physical(&self) -> &Path {
        &self.boundary_physical
    }

    pub fn release(&self, caller_token: &str) -> Result<(), FreezeError> {
        if self.owner_token != caller_token {
            return Err(FreezeError::OwnerTokenMismatch);
        }
        Ok(())
    }

    pub fn verify_write_target(
        &self,
        raw_target: &Path,
        is_unlink_or_move_source: bool,
    ) -> Result<(), FreezeError> {
        let s = raw_target.to_string_lossy();
        if s.is_empty() || s.contains('\0') || s.contains('\n') || s.contains('\r') {
            return Err(FreezeError::InvalidPath);
        }

        let phys = resolve_path(raw_target, true)?;
        if !is_inside(&phys, &self.boundary_physical) {
            return Err(FreezeError::OutsideBoundary {
                reading: "physical",
                resolved: phys,
            });
        }

        let lex_then_phys = resolve_path(&lexical_normalize(raw_target), true)?;
        if !is_inside(&lex_then_phys, &self.boundary_physical) {
            return Err(FreezeError::OutsideBoundary {
                reading: "lexical_then_physical",
                resolved: lex_then_phys,
            });
        }

        if is_unlink_or_move_source {
            let unfollowed_phys = resolve_path(raw_target, false)?;
            if !is_inside(&unfollowed_phys, &self.boundary_physical) {
                return Err(FreezeError::OutsideBoundary {
                    reading: "unfollowed_leaf_physical",
                    resolved: unfollowed_phys,
                });
            }
            let unfollowed_lex = resolve_path(&lexical_normalize(raw_target), false)?;
            if !is_inside(&unfollowed_lex, &self.boundary_physical) {
                return Err(FreezeError::OutsideBoundary {
                    reading: "unfollowed_leaf_lexical",
                    resolved: unfollowed_lex,
                });
            }
        }
        Ok(())
    }
}

fn is_inside(candidate: &Path, boundary: &Path) -> bool {
    candidate == boundary || candidate.starts_with(boundary)
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(Path::new("/")),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    out
}

pub fn resolve_path(path: &Path, follow_final_symlink: bool) -> Result<PathBuf, FreezeError> {
    let mut remaining: Vec<Component<'_>> = path.components().collect();
    remaining.reverse();
    let mut current = PathBuf::new();
    let mut hops = 0usize;

    let mut owned_queue: Vec<PathBuf> = remaining
        .into_iter()
        .map(|c| PathBuf::from(c.as_os_str()))
        .collect();

    while let Some(part_buf) = owned_queue.pop() {
        let is_last = owned_queue.is_empty();
        let part_str = part_buf.to_string_lossy();
        if part_str == "/" {
            current = PathBuf::from("/");
            continue;
        }
        if part_str == "." || part_str.is_empty() {
            continue;
        }
        if part_str == ".." {
            current.pop();
            continue;
        }

        current.push(&part_buf);
        let should_follow = !is_last || follow_final_symlink;
        if should_follow {
            if let Ok(meta) = fs::symlink_metadata(&current) {
                if meta.file_type().is_symlink() {
                    hops += 1;
                    if hops > MAX_SYMLINK_HOPS {
                        return Err(FreezeError::SymlinkLoopExceeded);
                    }
                    let target = fs::read_link(&current).map_err(|_| FreezeError::InvalidPath)?;
                    current.pop();
                    if target.is_absolute() {
                        current = PathBuf::from("/");
                    }
                    let mut target_parts: Vec<PathBuf> = target
                        .components()
                        .map(|c| PathBuf::from(c.as_os_str()))
                        .collect();
                    target_parts.reverse();
                    owned_queue.extend(target_parts);
                }
            }
        }
    }
    Ok(current)
}
