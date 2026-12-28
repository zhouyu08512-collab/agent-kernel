use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use studio_desktop::app_env::{bundled_web_dir, merged_path, shell_path, usable_workspace};

fn tmp(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("sn-appenv-{tag}-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn shell(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("shell");
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[test]
fn contract_app_env_positive_an_app_opened_from_finder_finds_its_page_folder_and_tools() {
    let dir = tmp("ok");
    let web = dir.join("Resources/web");
    fs::create_dir_all(&web).unwrap();
    let contents = dir.display().to_string();
    assert_eq!(bundled_web_dir(Some(&contents)), None);
    fs::write(web.join("index.html"), "x").unwrap();
    assert_eq!(bundled_web_dir(Some(&contents)), Some(web));

    let home = dir.join("home");
    fs::create_dir_all(home.join("project")).unwrap();
    let own = usable_workspace(Path::new("/"), Some(&home));
    assert_eq!(own, home.join("AK Studio"));
    assert!(own.is_dir());
    assert_eq!(usable_workspace(&home, Some(&home)), own);
    let project = home.join("project");
    assert_eq!(usable_workspace(&project, Some(&home)), project);

    let noisy = shell(
        &dir,
        "echo welcome; PATH=/my/tools:/usr/bin; eval \"$2\"; echo bye",
    );
    assert_eq!(shell_path(&noisy).as_deref(), Some("/my/tools:/usr/bin"));
    assert_eq!(
        merged_path(
            Some("/my/tools:/usr/bin"),
            "/usr/bin:/bin",
            Some(Path::new("/h"))
        ),
        "/my/tools:/usr/bin:/bin:/opt/homebrew/bin:/usr/local/bin:/h/.local/bin"
    );
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn contract_app_env_negative_a_stuck_or_broken_shell_never_blocks_the_start() {
    let dir = tmp("bad");
    let started = Instant::now();
    assert_eq!(shell_path(&shell(&dir, "sleep 30")), None);
    assert!(started.elapsed() < Duration::from_secs(8));
    assert_eq!(shell_path(&shell(&dir, "exit 3")), None);
    assert_eq!(shell_path(Path::new("/nonexistent/shell")), None);
    assert_eq!(
        merged_path(None, "relative:/usr/bin::.", None),
        "/usr/bin:/opt/homebrew/bin:/usr/local/bin"
    );
    assert_eq!(bundled_web_dir(None), None);
    fs::remove_dir_all(&dir).unwrap();
}
