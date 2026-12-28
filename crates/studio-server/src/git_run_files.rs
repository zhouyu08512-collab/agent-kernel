use crate::turn_access::split_words;
use serde::Serialize;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use studio_glacier::freeze_boundary::resolve_path;
use studio_workbench::repo_identity::Identity;
use studio_workbench::safe_git::{git, settings_of};

// RATIONALE: only keys whose value is a program or a further settings file. Credential helpers are left out because people keep secrets in them.
const KEYS: &str = r"^(core\.(hookspath|fsmonitor)|include\.path|includeif\..*\.path|filter\..*\.(clean|smudge|process)|diff\..*\.(textconv|command)|diff\.external|merge\..*\.driver)$";
const PROGRAMS: &str = r"^(core\.(hookspath|fsmonitor|sshcommand|pager|editor|askpass)|pager\..*|sequence\.editor|filter\..*\.(clean|smudge|process)|diff\..*\.(textconv|command)|diff\.external|(merge|mergetool|difftool)\..*\.(driver|cmd)|gpg\..*|alias\..*|credential\..*)$";
const NESTED: usize = 2;
const MAX_HOOKS: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct RepositoryProgram {
    name: String,
    runs: String,
    by_studio: bool,
}

// RATIONALE: what a repository the user is asked to accept would start. Only settings kept inside it are listed; the user's own global ones are the same for every project. Studio starts nothing but filters, the rest is for the user's own terminal.
pub(crate) fn programs_of(dir: &Path, identity: &Identity) -> Option<Vec<RepositoryProgram>> {
    let Some(git_dir) = identity.git_dir() else {
        return Some(Vec::new());
    };
    let out = settings_of(dir, identity, PROGRAMS).ok()?;
    if !matches!(out.status.code(), Some(0 | 1)) {
        return None;
    }
    let raw = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut fields = raw.split('\0');
    let mut found = Vec::new();
    while let (Some(scope), Some(entry)) = (fields.next(), fields.next()) {
        let (name, value) = entry.split_once('\n').unwrap_or((entry, ""));
        let plain_alias = name.starts_with("alias.") && !value.starts_with('!');
        let own = matches!(scope, "local" | "worktree");
        if !own || plain_alias || (name.starts_with("gpg.") && !name.ends_with("program")) {
            continue;
        }
        let secret = name.starts_with("credential.");
        if secret && !name.ends_with("helper") {
            continue;
        }
        found.push(RepositoryProgram {
            name: name.to_string(),
            runs: if secret {
                String::new()
            } else {
                value.to_string()
            },
            by_studio: name.starts_with("filter."),
        });
    }
    found.extend(hooks_in(git_dir));
    Some(found)
}

fn hooks_in(git_dir: &Path) -> Vec<RepositoryProgram> {
    let shared = std::fs::read_to_string(git_dir.join("commondir"))
        .map_or_else(|_| git_dir.to_path_buf(), |c| git_dir.join(c.trim()));
    let mut names: Vec<String> = std::fs::read_dir(shared.join("hooks"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| std::fs::metadata(e.path()).is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| !name.ends_with(".sample"))
        .collect();
    names.sort();
    names
        .into_iter()
        .take(MAX_HOOKS)
        .map(|name| RepositoryProgram {
            runs: format!(".git/hooks/{name}"),
            name,
            by_studio: false,
        })
        .collect()
}

// Security invariant: Git starts these project files as programs or reads its settings from them, so a change to one runs later without anyone being asked, in the user's own terminal as well.
#[derive(Debug, Default)]
pub(crate) struct GitRunFiles {
    folders: Vec<String>,
    files: Vec<String>,
}

impl GitRunFiles {
    // RATIONALE: `None` means Git gave no usable answer, which callers must not read as "there are none".
    pub(crate) fn read(ws_root: &Path) -> Option<Self> {
        let ask = [
            "config",
            "-z",
            "--show-scope",
            "--show-origin",
            "--get-regexp",
            KEYS,
        ];
        let out = git(ws_root, &ask).output().ok()?;
        match out.status.code() {
            Some(0) => {}
            Some(1) => return Some(Self::default()),
            _ => return None,
        }
        let top = git(ws_root, &["rev-parse", "--show-toplevel"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim_end().to_string())
            .map_or_else(|| ws_root.to_path_buf(), PathBuf::from);
        Some(Self::parse(&String::from_utf8_lossy(&out.stdout), &top))
    }

    fn parse(raw: &str, top: &Path) -> Self {
        let mut found = Self::default();
        let mut hooks = None;
        let mut fields = raw.split('\0');
        while let (Some(scope), Some(origin), Some(entry)) =
            (fields.next(), fields.next(), fields.next())
        {
            let Some((key, value)) = entry.split_once('\n') else {
                continue;
            };
            // RATIONALE: this scope holds the values Studio itself passes to keep Git from running hooks.
            if scope == "command" {
                continue;
            }
            if key == "core.hookspath" {
                hooks = Some(value.to_string());
            } else if key.starts_with("include") {
                let from = top.join(origin.strip_prefix("file:").unwrap_or(origin));
                let base = from.parent().unwrap_or(top);
                found.files.extend(names_of(&base.join(at_home(value))));
            } else {
                found.add_scripts(value, top, NESTED);
            }
        }
        if let Some(value) = hooks.filter(|v| !v.is_empty()) {
            let folder = top.join(at_home(&value));
            // RATIONALE: husky keeps its launchers in `<folder>/_`, and each one runs the script of the same name in the folder above.
            if folder.file_name().is_some_and(|name| name == "_") {
                found
                    .folders
                    .extend(folder.parent().map(names_of).unwrap_or_default());
            }
            found.folders.extend(names_of(&folder));
        }
        found
    }

    // RATIONALE: a word is taken as it stands. What variables and patterns stand for, `npm run` names and whatever a script starts in turn are not guessed at.
    fn add_scripts(&mut self, command: &str, top: &Path, depth: usize) {
        for (at, word) in split_words(command).unwrap_or_default().iter().enumerate() {
            if word.contains(char::is_whitespace) {
                if depth > 0 {
                    self.add_scripts(word, top, depth - 1);
                }
                continue;
            }
            for part in word.split([';', '|', '&', '(', ')', '<', '>', '=']) {
                let looked_up = at == 0 && !part.contains('/');
                if part.is_empty() || looked_up {
                    continue;
                }
                let path = top.join(at_home(part));
                if path.is_file() || (part.contains('/') && !path.exists()) {
                    self.files.extend(names_of(&path));
                }
            }
        }
    }

    pub(crate) fn holds(&self, target: &Path) -> bool {
        names_of(target).iter().any(|name| {
            self.files.contains(name)
                || self
                    .folders
                    .iter()
                    .any(|folder| Path::new(name).starts_with(folder))
        })
    }
}

fn at_home(raw: &str) -> PathBuf {
    match (raw.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => Path::new(&home).join(rest),
        _ => PathBuf::from(raw),
    }
}

// OS-INVARIANT: a link and the file it leads to are both listed, and names are folded because the Mac file system ignores letter case.
fn names_of(path: &Path) -> Vec<String> {
    let mut names: Vec<String> = [false, true]
        .into_iter()
        .filter_map(|follow| resolve_path(path, follow).ok())
        .map(|p| p.to_string_lossy().to_uppercase().to_lowercase())
        .collect();
    names.dedup();
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    struct Project(PathBuf);

    impl Drop for Project {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    impl Project {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("sn-git-run-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            for sub in ["tools", "ws", "src"] {
                fs::create_dir_all(dir.join(sub)).unwrap();
            }
            let project = Self(fs::canonicalize(&dir).unwrap());
            project.git(&["init", "-q"]);
            for file in ["tools/strip.py", "tools/show.sh", "tools/nested.sh", "cat"] {
                fs::write(project.0.join(file), "x\n").unwrap();
            }
            project
        }

        fn git(&self, args: &[&str]) {
            let done = Command::new("git").args(args).current_dir(&self.0).status();
            assert!(done.unwrap().success(), "{args:?}");
        }

        fn held(&self, from: &str) -> Vec<&'static str> {
            let found = GitRunFiles::read(&self.0.join(from)).unwrap();
            [
                "tools/strip.py",
                "TOOLS/Strip.py",
                "tools/show.sh",
                "tools/nested.sh",
                "tools/later.sh",
                ".husky/_/pre-commit",
                ".husky/pre-commit",
                ".gitconfig-shared",
                "cat",
                "src/main.rs",
            ]
            .into_iter()
            .filter(|rel| found.holds(&self.0.join(rel)))
            .collect()
        }
    }

    #[test]
    fn contract_git_run_files_positive_finds_what_the_settings_name() {
        let project = Project::new("names");
        assert!(project.held("").is_empty());
        project.git(&["config", "core.hooksPath", ".husky/_"]);
        project.git(&["config", "filter.a.clean", "python3 tools/strip.py %f"]);
        project.git(&["config", "filter.a.smudge", "cat"]);
        project.git(&["config", "diff.a.textconv", "./tools/show.sh"]);
        let nested = "sh -c 'A=1 tools/nested.sh; ./tools/later.sh'";
        project.git(&["config", "merge.a.driver", nested]);
        project.git(&["config", "include.path", "../.gitconfig-shared"]);
        let all = [
            "tools/strip.py",
            "TOOLS/Strip.py",
            "tools/show.sh",
            "tools/nested.sh",
            "tools/later.sh",
            ".husky/_/pre-commit",
            ".husky/pre-commit",
            ".gitconfig-shared",
        ];
        assert_eq!(project.held(""), all);
        assert_eq!(project.held("ws"), all, "the same from a folder inside");

        std::os::unix::fs::symlink("tools", project.0.join("bin")).unwrap();
        std::os::unix::fs::symlink("../src/real.sh", project.0.join("tools/link.sh")).unwrap();
        fs::write(project.0.join("src/real.sh"), "x\n").unwrap();
        project.git(&["config", "filter.l.clean", "./tools/link.sh"]);
        let found = GitRunFiles::read(&project.0).unwrap();
        for name in ["bin/show.sh", "tools/link.sh", "src/real.sh"] {
            assert!(found.holds(&project.0.join(name)), "{name}");
        }
    }

    #[test]
    fn contract_git_run_files_negative_does_not_guess() {
        let project = Project::new("guess");
        for (key, value) in [
            ("filter.a.clean", "cat"),
            ("filter.b.clean", "$HOOKS/tools/strip.py"),
            ("filter.c.clean", "npm run strip"),
            ("filter.d.clean", "tools/*.sh"),
            ("filter.e.clean", "sh -c 'unfinished"),
            ("filter.f.clean", "git-lfs clean -- %f"),
            ("filter.g.clean", "/usr/bin/env python3 -m tools.strip"),
            ("credential.helper", "tools/strip.py"),
            ("core.hooksPath", "/usr/local/share/hooks"),
        ] {
            project.git(&["config", key, value]);
        }
        assert!(project.held("").is_empty(), "{:?}", project.held(""));
        fs::write(project.0.join(".git/config"), "[broken\n").unwrap();
        assert!(GitRunFiles::read(&project.0).is_none());
    }
}
