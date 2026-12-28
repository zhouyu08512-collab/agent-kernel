use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use studio_seams::{ArtifactBundleHashes, DirectoryInventory, FileInventoryEntry};

pub const BUNDLE_MANIFEST_FILENAME: &str = "bundle_manifest.json";
pub const APP_BUNDLE_NAME: &str = "AK Studio Next.app";
pub const MAIN_PROGRAMS: [&str; 4] = [
    "studio-desktop",
    "studio-server",
    "studio-hyperdive",
    "studio-websnap",
];
pub const HELPER_APP: &str = "Contents/Helpers/HyperDive.app";

// RATIONALE: the inventory records the type of every entry in its mode field the way stat does (regular file, directory, symbolic link), so a copy that turns a link into a file or drops an empty folder no longer hashes the same.
const KIND_FILE: u32 = 0o100000;
const KIND_DIR: u32 = 0o040000;
const KIND_LINK: u32 = 0o120000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BundleError {
    MissingRequiredPath(String),
    SymlinkForbiddenInCandidateBundle(String),
    InvalidBundleManifest(String),
    DigestMismatch {
        field: String,
        expected: String,
        actual: String,
    },
    Io(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateBundleManifest {
    pub schema_version: u32,
    pub hashes: ArtifactBundleHashes,
    pub inventory: DirectoryInventory,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IsolatedLaunchReport {
    pub bundle_root: PathBuf,
    pub source_repo_root: PathBuf,
    pub launched_binary_path: PathBuf,
    pub reused_existing_daemon_pid: bool,
    pub personal_config_reads: usize,
    pub custom_external_adapters_preserved: bool,
    pub residual_child_pids: usize,
    pub residual_open_ports: usize,
    pub capture_active_after_exit: bool,
    pub held_input_keys_after_exit: usize,
    pub unexpected_system_dialog_bypassed: bool,
}

fn io(e: impl std::fmt::Display) -> BundleError {
    BundleError::Io(e.to_string())
}

// Security invariant: a link inside the app may only point at another place inside the same app, written as a relative path; an absolute target or one that climbs out of the app would let a copied app read or replace files elsewhere.
pub fn check_link_stays_inside(rel_link: &str, target: &Path) -> Result<(), BundleError> {
    if target.is_absolute() {
        return Err(BundleError::SymlinkForbiddenInCandidateBundle(format!(
            "{rel_link}:absolute_target"
        )));
    }
    let mut depth: Vec<&std::ffi::OsStr> = Path::new(rel_link)
        .parent()
        .map(|p| {
            p.components()
                .filter_map(|c| match c {
                    Component::Normal(s) => Some(s),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    for c in target.components() {
        match c {
            Component::Normal(s) => depth.push(s),
            Component::CurDir => {}
            Component::ParentDir => {
                if depth.pop().is_none() {
                    return Err(BundleError::SymlinkForbiddenInCandidateBundle(format!(
                        "{rel_link}:points_outside_the_app"
                    )));
                }
            }
            _ => {
                return Err(BundleError::SymlinkForbiddenInCandidateBundle(format!(
                    "{rel_link}:unsupported_target"
                )))
            }
        }
    }
    Ok(())
}

pub fn compute_directory_inventory(
    root: &Path,
    exclude_top_level_file: Option<&str>,
) -> Result<DirectoryInventory, BundleError> {
    let meta = fs::symlink_metadata(root)
        .map_err(|_| BundleError::MissingRequiredPath(root.display().to_string()))?;
    if !meta.is_dir() {
        return Err(BundleError::MissingRequiredPath(root.display().to_string()));
    }
    let mut entries = Vec::new();
    let mut skipped = Vec::new();
    collect_entries(
        root,
        root,
        exclude_top_level_file,
        TreeRules::AppBundle,
        &mut entries,
        &mut skipped,
    )?;
    entries.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(DirectoryInventory {
        manifest_sha256: inventory_sha(&entries),
        entries,
    })
}

// RATIONALE: the app bundle is checked strictly; the user's data folder is not ours to judge, so its links (absolute, or dangling like a browser's SingletonLock) are recorded and copied as they are, and sockets and FIFOs, which cannot be copied, are left out and reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeRules {
    AppBundle,
    UserData,
}

pub fn compute_tree_inventory(
    root: &Path,
    rules: TreeRules,
) -> Result<(DirectoryInventory, Vec<String>), BundleError> {
    let meta = fs::symlink_metadata(root)
        .map_err(|_| BundleError::MissingRequiredPath(root.display().to_string()))?;
    if !meta.is_dir() {
        return Err(BundleError::MissingRequiredPath(root.display().to_string()));
    }
    let mut entries = Vec::new();
    let mut skipped = Vec::new();
    collect_entries(root, root, None, rules, &mut entries, &mut skipped)?;
    entries.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok((
        DirectoryInventory {
            manifest_sha256: inventory_sha(&entries),
            entries,
        },
        skipped,
    ))
}

fn is_socket_or_fifo(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::FileTypeExt;
    meta.file_type().is_socket() || meta.file_type().is_fifo()
}

// RATIONALE: the app is about 100 MB and is hashed several times per install; sha2 uses the CPU's SHA instructions, which stay fast even in the debug build the gate runs. It gives the same digest as studio_glacier's sha256_hex (a contract test checks this).
pub fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn inventory_sha(entries: &[FileInventoryEntry]) -> String {
    let mut canonical = String::new();
    for entry in entries {
        canonical.push_str(&format!(
            "{}\0{}\0{:o}\0{}\n",
            entry.rel_path, entry.size_bytes, entry.mode, entry.sha256
        ));
    }
    sha256_hex(canonical.as_bytes())
}

fn collect_entries(
    root: &Path,
    current: &Path,
    exclude_top_level_file: Option<&str>,
    rules: TreeRules,
    out: &mut Vec<FileInventoryEntry>,
    skipped: &mut Vec<String>,
) -> Result<(), BundleError> {
    let mut children: Vec<PathBuf> = fs::read_dir(current)
        .map_err(io)?
        .map(|res| res.map(|d| d.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(io)?;
    children.sort();

    for path in children {
        let meta = fs::symlink_metadata(&path).map_err(io)?;
        let rel = path
            .strip_prefix(root)
            .map_err(io)?
            .to_string_lossy()
            .replace('\\', "/");
        if current == root && exclude_top_level_file == Some(rel.as_str()) {
            continue;
        }
        let perm = meta.permissions().mode() & 0o7777;
        if meta.file_type().is_symlink() {
            let target = fs::read_link(&path).map_err(io)?;
            if rules == TreeRules::AppBundle {
                check_link_stays_inside(&rel, &target)?;
            }
            let text = target.to_string_lossy().to_string();
            out.push(FileInventoryEntry {
                rel_path: rel,
                sha256: sha256_hex(format!("link\0{text}").as_bytes()),
                size_bytes: text.len() as u64,
                mode: KIND_LINK,
            });
        } else if meta.is_dir() {
            out.push(FileInventoryEntry {
                rel_path: rel,
                sha256: sha256_hex(b"dir"),
                size_bytes: 0,
                mode: KIND_DIR | perm,
            });
            collect_entries(root, &path, exclude_top_level_file, rules, out, skipped)?;
        } else if meta.is_file() {
            let bytes = fs::read(&path).map_err(io)?;
            out.push(FileInventoryEntry {
                rel_path: rel,
                sha256: sha256_hex(&bytes),
                size_bytes: meta.len(),
                mode: KIND_FILE | perm,
            });
        } else if rules == TreeRules::UserData && is_socket_or_fifo(&meta) {
            skipped.push(rel);
        } else {
            return Err(BundleError::InvalidBundleManifest(format!(
                "unsupported_file_type:{rel}"
            )));
        }
    }
    Ok(())
}

fn subset_sha(full: &DirectoryInventory, wanted: impl Fn(&str) -> bool) -> String {
    let picked: Vec<FileInventoryEntry> = full
        .entries
        .iter()
        .filter(|e| wanted(&e.rel_path))
        .cloned()
        .collect();
    inventory_sha(&picked)
}

fn under(rel: &str, prefix: &str) -> bool {
    rel == prefix || rel.starts_with(&format!("{prefix}/"))
}

fn require(app: &Path, rel: &str, dir: bool) -> Result<(), BundleError> {
    let p = app.join(rel);
    let meta = fs::symlink_metadata(&p)
        .map_err(|_| BundleError::MissingRequiredPath(p.display().to_string()))?;
    let ok = if dir {
        meta.is_dir()
    } else {
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    };
    if ok {
        Ok(())
    } else {
        Err(BundleError::MissingRequiredPath(p.display().to_string()))
    }
}

// RATIONALE: the seven release hashes keep their meaning on the real app: core = the desktop shell, server and page-snapshot programs; hud = studio-hyperdive plus the HyperDive.app helper; frontend = Contents/Resources/web; adapters = the rest of Contents/Resources; rules = Contents/Info.plist (version, commit, identifiers); manifest = every entry of the app. Swapping any one part changes its own hash and the manifest hash.
pub fn compute_bundle_hashes(
    app_root: &Path,
    signature_id: &str,
) -> Result<(ArtifactBundleHashes, DirectoryInventory), BundleError> {
    for program in MAIN_PROGRAMS {
        require(app_root, &format!("Contents/MacOS/{program}"), false)?;
    }
    require(app_root, HELPER_APP, true)?;
    require(
        app_root,
        &format!("{HELPER_APP}/Contents/MacOS/HyperDive"),
        false,
    )?;
    require(app_root, "Contents/Resources/web", true)?;
    let plist = app_root.join("Contents/Info.plist");
    if !fs::symlink_metadata(&plist).is_ok_and(|m| m.is_file()) {
        return Err(BundleError::MissingRequiredPath(
            plist.display().to_string(),
        ));
    }
    if !app_root.join("Contents/Resources/web/index.html").is_file() {
        return Err(BundleError::MissingRequiredPath(
            app_root
                .join("Contents/Resources/web/index.html")
                .display()
                .to_string(),
        ));
    }

    let full = compute_directory_inventory(app_root, None)?;
    let hashes = ArtifactBundleHashes {
        core_binary_sha: subset_sha(&full, |r| {
            ["studio-desktop", "studio-server", "studio-websnap"]
                .iter()
                .any(|p| r == format!("Contents/MacOS/{p}"))
        }),
        hud_binary_sha: subset_sha(&full, |r| {
            r == "Contents/MacOS/studio-hyperdive" || under(r, HELPER_APP)
        }),
        frontend_bundle_sha: subset_sha(&full, |r| under(r, "Contents/Resources/web")),
        adapters_sha: subset_sha(&full, |r| {
            under(r, "Contents/Resources") && !under(r, "Contents/Resources/web")
        }),
        rules_sha: subset_sha(&full, |r| r == "Contents/Info.plist"),
        signature_id: signature_id.to_string(),
        manifest_sha: full.manifest_sha256.clone(),
    };
    Ok((hashes, full))
}

// Security invariant: copies an app entry by entry without following links: files keep their bytes and permission bits, directories their permission bits, and in-app relative links are recreated as the same link. Anything else is refused before it is copied.
pub fn copy_tree_exact(src: &Path, dst: &Path) -> Result<(), BundleError> {
    copy_tree(src, dst, TreeRules::AppBundle).map(|_| ())
}

pub fn copy_tree(src: &Path, dst: &Path, rules: TreeRules) -> Result<Vec<String>, BundleError> {
    let mut skipped = Vec::new();
    let meta = fs::symlink_metadata(src).map_err(io)?;
    if !meta.is_dir() {
        return Err(BundleError::MissingRequiredPath(src.display().to_string()));
    }
    fs::create_dir(dst).map_err(io)?;
    copy_children(src, src, dst, rules, &mut skipped)?;
    fs::set_permissions(
        dst,
        fs::Permissions::from_mode(meta.permissions().mode() & 0o7777),
    )
    .map_err(io)?;
    sync_path(dst)?;
    // OS-INVARIANT: on macOS fsync only hands data to the drive; F_FULLFSYNC makes the drive write out its whole cache, which covers every file fsynced above. One full flush per copy gives the same guarantee as one per file at a fraction of the cost.
    let root = fs::File::open(dst).map_err(io)?;
    rustix::fs::fcntl_fullfsync(&root).map_err(io)?;
    Ok(skipped)
}

// CRASH-RECOVERY: each file is fsynced after it is written and each folder after its entries are created; copy_tree_exact then flushes the drive cache once, so a committed copy can never come back empty after a power cut.
fn sync_path(path: &Path) -> Result<(), BundleError> {
    let f = fs::File::open(path).map_err(io)?;
    rustix::fs::fsync(&f).map_err(io)
}

fn copy_children(
    root: &Path,
    src: &Path,
    dst: &Path,
    rules: TreeRules,
    skipped: &mut Vec<String>,
) -> Result<(), BundleError> {
    let mut entries: Vec<PathBuf> = fs::read_dir(src)
        .map_err(io)?
        .map(|r| r.map(|e| e.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(io)?;
    entries.sort();
    for path in entries {
        let meta = fs::symlink_metadata(&path).map_err(io)?;
        let name = path
            .file_name()
            .ok_or_else(|| BundleError::Io("missing_file_name".to_string()))?;
        let target = dst.join(name);
        let rel = path
            .strip_prefix(root)
            .map_err(io)?
            .to_string_lossy()
            .to_string();
        let perm = meta.permissions().mode() & 0o7777;
        if meta.file_type().is_symlink() {
            let link = fs::read_link(&path).map_err(io)?;
            if rules == TreeRules::AppBundle {
                check_link_stays_inside(&rel, &link)?;
            }
            std::os::unix::fs::symlink(&link, &target).map_err(io)?;
        } else if meta.is_dir() {
            fs::create_dir(&target).map_err(io)?;
            copy_children(root, &path, &target, rules, skipped)?;
            fs::set_permissions(&target, fs::Permissions::from_mode(perm)).map_err(io)?;
            sync_path(&target)?;
        } else if meta.is_file() {
            fs::copy(&path, &target).map_err(io)?;
            fs::set_permissions(&target, fs::Permissions::from_mode(perm)).map_err(io)?;
            sync_path(&target)?;
        } else if rules == TreeRules::UserData && is_socket_or_fifo(&meta) {
            skipped.push(rel);
        } else {
            return Err(BundleError::InvalidBundleManifest(format!(
                "unsupported_file_type:{rel}"
            )));
        }
    }
    Ok(())
}

pub fn candidate_app(candidate_dir: &Path) -> PathBuf {
    candidate_dir.join(APP_BUNDLE_NAME)
}

// RATIONALE: the manifest sits next to the app, not inside it; a file added inside a signed app breaks its code seal.
pub fn write_candidate_bundle(
    source_app: &Path,
    out_dir: &Path,
    signature_id: &str,
) -> Result<CandidateBundleManifest, BundleError> {
    compute_bundle_hashes(source_app, signature_id)?;
    // Security invariant: an existing output folder is only replaced when it holds nothing but an earlier candidate, so a mistyped path can never wipe unrelated files.
    if fs::symlink_metadata(out_dir).is_ok() {
        let names: Vec<String> = fs::read_dir(out_dir)
            .map_err(io)?
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        if names
            .iter()
            .any(|n| n != APP_BUNDLE_NAME && n != BUNDLE_MANIFEST_FILENAME)
        {
            return Err(BundleError::InvalidBundleManifest(format!(
                "out_dir_not_a_previous_candidate:{}",
                out_dir.display()
            )));
        }
        fs::remove_dir_all(out_dir).map_err(io)?;
    }
    fs::create_dir_all(out_dir).map_err(io)?;
    copy_tree_exact(source_app, &candidate_app(out_dir))?;
    let (hashes, inventory) = compute_bundle_hashes(&candidate_app(out_dir), signature_id)?;
    let manifest = CandidateBundleManifest {
        schema_version: 2,
        hashes,
        inventory,
    };
    let json = serde_json::to_string_pretty(&manifest)
        .map_err(|e| BundleError::InvalidBundleManifest(e.to_string()))?;
    let mut f = fs::File::create(out_dir.join(BUNDLE_MANIFEST_FILENAME)).map_err(io)?;
    f.write_all(json.as_bytes()).map_err(io)?;
    f.sync_all().map_err(io)?;
    verify_candidate_bundle_on_disk(out_dir)
}

pub fn verify_candidate_bundle_on_disk(
    candidate_dir: &Path,
) -> Result<CandidateBundleManifest, BundleError> {
    let manifest_path = candidate_dir.join(BUNDLE_MANIFEST_FILENAME);
    let raw = fs::read_to_string(&manifest_path)
        .map_err(|_| BundleError::MissingRequiredPath(manifest_path.display().to_string()))?;
    let recorded: CandidateBundleManifest = serde_json::from_str(&raw)
        .map_err(|e| BundleError::InvalidBundleManifest(e.to_string()))?;
    if recorded.schema_version != 2 {
        return Err(BundleError::InvalidBundleManifest(
            "unsupported_schema_version".to_string(),
        ));
    }
    let (actual_hashes, actual_inventory) =
        compute_bundle_hashes(&candidate_app(candidate_dir), &recorded.hashes.signature_id)?;
    if actual_hashes != recorded.hashes {
        return Err(BundleError::DigestMismatch {
            field: "hashes".to_string(),
            expected: recorded.hashes.manifest_sha,
            actual: actual_hashes.manifest_sha,
        });
    }
    if actual_inventory != recorded.inventory {
        return Err(BundleError::DigestMismatch {
            field: "inventory".to_string(),
            expected: recorded.inventory.manifest_sha256,
            actual: actual_inventory.manifest_sha256,
        });
    }
    Ok(recorded)
}

pub fn verify_isolated_launch_hygiene(report: &IsolatedLaunchReport) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    if !report.launched_binary_path.starts_with(&report.bundle_root) {
        errors.push("launched_binary_outside_candidate_bundle".to_string());
    }
    if report
        .launched_binary_path
        .starts_with(&report.source_repo_root)
    {
        errors.push("borrowed_source_repo_binary".to_string());
    }
    if report.reused_existing_daemon_pid {
        errors.push("borrowed_prior_running_instance".to_string());
    }
    if report.personal_config_reads > 0 {
        errors.push("personal_config_touched".to_string());
    }
    if !report.custom_external_adapters_preserved {
        errors.push("custom_external_adapters_clobbered".to_string());
    }
    if report.residual_child_pids > 0 {
        errors.push("residual_child_processes_after_exit".to_string());
    }
    if report.residual_open_ports > 0 {
        errors.push("residual_open_ports_after_exit".to_string());
    }
    if report.capture_active_after_exit {
        errors.push("capture_still_active_after_exit".to_string());
    }
    if report.held_input_keys_after_exit > 0 {
        errors.push("held_input_keys_after_exit".to_string());
    }
    if report.unexpected_system_dialog_bypassed {
        errors.push("unexpected_system_dialog_must_halt".to_string());
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}
