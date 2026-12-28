use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use studio_glacier::egress_client::sha256_hex;
use studio_seams::{MemoryRecallHit, MemoryRecordKind};

pub const MEMORY_PAGES_DIR: &str = ".studio/memory-pages";
const MANIFEST_FILE: &str = ".mirror-manifest.json";
const USER_EDITS_DIR: &str = ".studio/memory-pages.user-edits";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryPagesError {
    UnsafePath(String),
    Io(String),
}

impl std::fmt::Display for MemoryPagesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorManifest {
    pub schema_version: u32,
    pub repo_id: String,
    pub files: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MirrorReport {
    pub dir: String,
    pub pages: usize,
    pub preserved_user_edits: Vec<String>,
}

pub fn kind_dir(kind: MemoryRecordKind) -> &'static str {
    match kind {
        MemoryRecordKind::UserRule => "user_rule",
        MemoryRecordKind::HardVeto => "hard_veto",
        MemoryRecordKind::VerifiedFact => "verified_fact",
        MemoryRecordKind::Preference => "preference",
        MemoryRecordKind::OwnerCard => "owner_card",
    }
}

pub fn page_slug(item_id: &str) -> String {
    let readable: String = item_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .take(48)
        .collect();
    let digest = sha256_hex(item_id.as_bytes());
    format!("{}-{}", readable.trim_matches('-'), &digest[..8])
}

fn render_page(hit: &MemoryRecallHit) -> String {
    format!(
        "---\nitem_id: {}\nkind: {}\nentity: {}\nsource: {}\n---\n\n{}\n",
        yaml_scalar(&hit.item_id),
        kind_dir(hit.kind),
        yaml_scalar(&hit.entity_key),
        yaml_scalar(&hit.source_ref),
        hit.body.trim_end()
    )
}

fn yaml_scalar(raw: &str) -> String {
    serde_json::to_string(raw).unwrap_or_else(|_| "\"\"".to_string())
}

fn render_index(repo_id: &str, pages: &BTreeMap<String, &MemoryRecallHit>) -> String {
    let mut by_kind: BTreeMap<&str, Vec<(&String, &MemoryRecallHit)>> = BTreeMap::new();
    for (rel, hit) in pages {
        by_kind
            .entry(kind_dir(hit.kind))
            .or_default()
            .push((rel, hit));
    }
    let mut out = format!(
        "# 项目记忆只读镜像\n\n- 项目仓：`{repo_id}`\n- 条目：{}\n- 由 AK Studio 生成，只读。修改请在 Studio 记忆页操作；直接改这里的文件会在下次同步时移到 `{USER_EDITS_DIR}/`。\n- 检索：`rg -uu -n <关键词> {MEMORY_PAGES_DIR}/`（目录自带 `.gitignore`，需要 `-uu`）\n",
        pages.len()
    );
    for (kind, list) in by_kind {
        out.push_str(&format!("\n## {kind}（{}）\n\n", list.len()));
        for (rel, hit) in list {
            out.push_str(&format!(
                "- [{}]({rel})\n",
                hit.entity_key.replace(['[', ']', '\n'], " ")
            ));
        }
    }
    out
}

fn reject_symlink(path: &Path) -> Result<(), MemoryPagesError> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => Err(MemoryPagesError::UnsafePath(format!(
            "symlink:{}",
            path.display()
        ))),
        _ => Ok(()),
    }
}

fn io(e: std::io::Error) -> MemoryPagesError {
    MemoryPagesError::Io(e.to_string())
}

fn read_manifest(dir: &Path) -> MirrorManifest {
    fs::read_to_string(dir.join(MANIFEST_FILE))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn collect_files(dir: &Path, base: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.is_dir() {
            collect_files(&p, base, out);
        } else if meta.is_file() {
            if let Ok(rel) = p.strip_prefix(base) {
                out.push((rel.to_string_lossy().to_string(), p));
            }
        }
    }
}

fn preserve_user_edits(
    ws_root: &Path,
    retired: &Path,
    stamp: u64,
) -> Result<Vec<String>, MemoryPagesError> {
    let manifest = read_manifest(retired);
    let mut files = Vec::new();
    collect_files(retired, retired, &mut files);
    let mut preserved = Vec::new();
    for (rel, path) in files {
        if rel == MANIFEST_FILE {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        if manifest.files.get(&rel) == Some(&sha256_hex(&bytes)) {
            continue;
        }
        // RATIONALE: C09 — edited or user-added files are moved aside, never deleted with the old mirror.
        let dest_dir = ws_root.join(USER_EDITS_DIR);
        reject_symlink(&dest_dir)?;
        fs::create_dir_all(&dest_dir).map_err(io)?;
        write_ignore_file(&dest_dir)?;
        let dest = dest_dir.join(format!("{stamp}-{}", rel.replace('/', "__")));
        // CRASH-RECOVERY: moving needs no free space and leaves one whole copy at any moment.
        fs::rename(&path, &dest).map_err(io)?;
        let _ = fs::set_permissions(&dest, fs::Permissions::from_mode(0o644));
        preserved.push(rel);
    }
    Ok(preserved)
}

fn write_ignore_file(dir: &Path) -> Result<(), MemoryPagesError> {
    let path = dir.join(".gitignore");
    reject_symlink(&path)?;
    if fs::read_to_string(&path).ok().as_deref() != Some("*\n") {
        fs::write(&path, "*\n").map_err(io)?;
    }
    Ok(())
}

fn make_writable_tree(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.is_dir() {
            make_writable_tree(&p);
        } else if meta.is_file() {
            let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o600));
        }
    }
}

const STAGING_PREFIX: &str = ".memory-pages.staging-";
const RETIRED_PREFIX: &str = ".memory-pages.retired-";
const OTHER_PROCESS_MAY_BE_BUSY_MS: u64 = 60_000;

fn remove_tree(dir: &Path) {
    make_writable_tree(dir);
    let _ = fs::remove_dir_all(dir);
}

// CRASH-RECOVERY: a sync that was cut short leaves its folders behind; the old mirror among them can hold the person's edits and text that has since been deleted.
fn clear_leftovers(
    ws_root: &Path,
    studio: &Path,
    stamp: u64,
) -> Result<Vec<String>, MemoryPagesError> {
    let mut preserved = Vec::new();
    for entry in fs::read_dir(studio).map_err(io)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let retired = name.strip_prefix(RETIRED_PREFIX);
        let Some((pid, made)) = retired
            .or_else(|| name.strip_prefix(STAGING_PREFIX))
            .and_then(|rest| rest.split_once('-'))
            .and_then(|(pid, made)| Some((pid.parse::<u32>().ok()?, made.parse::<u64>().ok()?)))
        else {
            continue;
        };
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let ours = pid == std::process::id();
        if !ours && stamp.saturating_sub(made) < OTHER_PROCESS_MAY_BE_BUSY_MS {
            continue;
        }
        if retired.is_some() {
            preserved.extend(preserve_user_edits(ws_root, &entry.path(), made)?);
        }
        remove_tree(&entry.path());
    }
    Ok(preserved)
}

static ONE_SYNC_AT_A_TIME: Mutex<()> = Mutex::new(());

// RATIONALE: the mirror is rebuilt from the active item set and swapped in as one directory rename.
pub fn sync_memory_pages(
    ws_root: &Path,
    repo_id: &str,
    items: &[MemoryRecallHit],
    stamp: u64,
    verify_target: &dyn Fn(&Path) -> Result<(), String>,
) -> Result<MirrorReport, MemoryPagesError> {
    let studio = ws_root.join(".studio");
    let live = ws_root.join(MEMORY_PAGES_DIR);
    // Security invariant: the mirror is written only through real directories inside the project.
    reject_symlink(&studio)?;
    reject_symlink(&live)?;
    for target in [&studio, &live] {
        verify_target(target).map_err(MemoryPagesError::UnsafePath)?;
    }
    fs::create_dir_all(&studio).map_err(io)?;

    let _one = ONE_SYNC_AT_A_TIME
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let mut preserved = clear_leftovers(ws_root, &studio, stamp)?;
    let staging = studio.join(format!("{STAGING_PREFIX}{}-{stamp}", std::process::id()));
    verify_target(&staging).map_err(MemoryPagesError::UnsafePath)?;
    let pages = match fs::create_dir_all(&staging)
        .map_err(io)
        .and_then(|()| build_mirror(&staging, repo_id, items))
    {
        Ok(pages) => pages,
        Err(e) => {
            remove_tree(&staging);
            return Err(e);
        }
    };
    let retired = studio.join(format!("{RETIRED_PREFIX}{}-{stamp}", std::process::id()));
    if live.exists() {
        fs::rename(&live, &retired).map_err(io)?;
    }
    if let Err(e) = fs::rename(&staging, &live) {
        if retired.exists() {
            let _ = fs::rename(&retired, &live);
        }
        remove_tree(&staging);
        return Err(io(e));
    }
    if retired.exists() {
        // CONCURRENCY: compare after the swap so edits made up to the rename are still caught.
        preserved.extend(preserve_user_edits(ws_root, &retired, stamp)?);
        remove_tree(&retired);
    }
    Ok(MirrorReport {
        dir: live.display().to_string(),
        pages,
        preserved_user_edits: preserved,
    })
}

fn build_mirror(
    staging: &Path,
    repo_id: &str,
    items: &[MemoryRecallHit],
) -> Result<usize, MemoryPagesError> {
    let mut pages: BTreeMap<String, &MemoryRecallHit> = BTreeMap::new();
    for hit in items {
        let rel = format!("{}/{}.md", kind_dir(hit.kind), page_slug(&hit.item_id));
        pages.insert(rel, hit);
    }
    let mut manifest = MirrorManifest {
        schema_version: 1,
        repo_id: repo_id.to_string(),
        files: BTreeMap::new(),
    };
    let write_ro = |rel: &str, body: &str| -> Result<String, MemoryPagesError> {
        let path: PathBuf = staging.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(io)?;
        }
        fs::write(&path, body).map_err(io)?;
        // OS-INVARIANT: every mirror page is 0444 so external CLIs can read but not silently mutate it.
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).map_err(io)?;
        Ok(sha256_hex(body.as_bytes()))
    };
    for (rel, hit) in &pages {
        let digest = write_ro(rel, &render_page(hit))?;
        manifest.files.insert(rel.clone(), digest);
    }
    let index = render_index(repo_id, &pages);
    let digest = write_ro("index.md", &index)?;
    manifest.files.insert("index.md".to_string(), digest);
    // RATIONALE: personal preferences and owner cards must not be committed by a blanket `git add -A`.
    let digest = write_ro(".gitignore", "*\n")?;
    manifest.files.insert(".gitignore".to_string(), digest);
    let manifest_json =
        serde_json::to_string_pretty(&manifest).map_err(|e| MemoryPagesError::Io(e.to_string()))?;
    write_ro(MANIFEST_FILE, &manifest_json)?;
    Ok(pages.len())
}
