use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use studio_server::studio_runtime::{build_studio_router, StudioAppState, StudioServerConfig};
use studio_workbench::repo_identity::{Book, Identity};
use tower::ServiceExt;

const TOKEN: &str = "studio-repository-contract-123456";
static SEQ: AtomicU64 = AtomicU64::new(0);

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git");
    assert!(out.status.success(), "git {args:?}");
}

struct Harness {
    base: PathBuf,
    state: Arc<StudioAppState>,
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

impl Harness {
    // RATIONALE: the project is a folder inside the repository, the case where a new `.git` takes over.
    fn new(tag: &str) -> Self {
        Self::with(tag, |base| {
            git(&base.join("top"), &["init", "-q", "-b", "main"]);
            git(&base.join("top"), &["add", "-A"]);
            git(&base.join("top"), &["commit", "-qm", "first"]);
        })
    }

    fn with(tag: &str, prepare: impl FnOnce(&Path)) -> Self {
        let base = PathBuf::from(format!(
            "/tmp/sn-repo-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("top/ws")).unwrap();
        fs::write(base.join("top/ws/a.txt"), "a\n").unwrap();
        prepare(&base);
        let state = StudioAppState::try_new(StudioServerConfig {
            workspace_root: base.join("top/ws"),
            data_dir: base.join("data"),
            web_dir: None,
            hyperdive_bin: None,
            bearer_token: TOKEN.to_string(),
        })
        .expect("state");
        Self { base, state }
    }

    fn ws(&self, rel: &str) -> PathBuf {
        self.base.join("top/ws").join(rel)
    }

    async fn call(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {TOKEN}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = build_studio_router(self.state.clone())
            .oneshot(request)
            .await
            .unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn code(&self, method: &str, uri: &str, body: Value) -> (StatusCode, String) {
        let (status, body) = self.call(method, uri, body).await;
        (status, body["error"].as_str().unwrap_or("").to_string())
    }

    fn plant(&self) {
        git(&self.ws(""), &["init", "-q", "-b", "main"]);
        let runs = format!("echo x >> '{}'; cat", self.base.join("ran").display());
        for (key, value) in [
            ("filter.e.clean", runs.as_str()),
            ("alias.st", "status"),
            ("alias.go", "!open ."),
            ("credential.helper", "!echo password=hunter2"),
            ("core.pager", "less"),
        ] {
            git(&self.ws(""), &["config", key, value]);
        }
        fs::write(self.ws(".git/hooks/pre-commit"), "#!/bin/sh\n").unwrap();
        let runnable = fs::Permissions::from_mode(0o755);
        fs::set_permissions(self.ws(".git/hooks/pre-commit"), runnable).unwrap();
        fs::write(self.ws(".gitattributes"), "* filter=e\n").unwrap();
        fs::write(self.ws("a.txt"), "b\n").unwrap();
    }
}

#[tokio::test]
async fn contract_repository_runtime_positive_a_project_is_on_record_from_its_first_use() {
    let h = Harness::new("saved");
    let ws = fs::canonicalize(h.ws("")).unwrap();
    let (status, body) = h.call("GET", "/api/git/diff", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut after_restart = Book::default();
    after_restart.open(&h.base.join("data/repositories.json"));
    let real = fs::canonicalize(h.base.join("top/.git")).unwrap();
    let saved = after_restart.known(&ws).and_then(Identity::git_dir);
    assert_eq!(saved, Some(real.as_path()));
    h.plant();
    assert!(matches!(after_restart.verdict(&ws), Some(Err(_))));
}

#[tokio::test]
async fn contract_repository_runtime_negative_nothing_runs_until_the_user_accepts_the_new_one() {
    let h = Harness::new("ask");
    let (_, known) = h.call("GET", "/api/git/repository", json!({})).await;
    assert_eq!(
        (&known["state"], &known["programs"]),
        (&json!("known"), &json!([]))
    );
    let (st, point) = h.call("POST", "/api/git/checkpoint", json!({})).await;
    assert_eq!(st, StatusCode::OK, "{point}");
    h.plant();

    let changed = (StatusCode::CONFLICT, "git_repository_changed".to_string());
    for (method, uri) in [
        ("GET", "/api/git/diff"),
        ("GET", "/api/git/status"),
        ("POST", "/api/git/checkpoint"),
    ] {
        assert_eq!(h.code(method, uri, json!({})).await, changed, "{uri}");
    }

    let (st, seen) = h.call("GET", "/api/git/repository", json!({})).await;
    assert_eq!((st, &seen["state"]), (StatusCode::OK, &json!("changed")));
    let real = fs::canonicalize(h.ws(".git")).unwrap();
    assert_eq!(seen["now"], json!(real));
    assert_eq!(
        seen["before"],
        json!(fs::canonicalize(h.base.join("top/.git")).unwrap())
    );
    let listed: Vec<(&str, bool)> = seen["programs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            (
                p["name"].as_str().unwrap(),
                p["by_studio"].as_bool().unwrap(),
            )
        })
        .collect();
    let all = [
        ("core.pager", false),
        ("filter.e.clean", true),
        ("alias.go", false),
        ("credential.helper", false),
        ("pre-commit", false),
    ];
    assert_eq!(listed, all);
    assert!(
        !seen.to_string().contains("hunter2"),
        "helpers may hold secrets"
    );

    git(&h.ws(""), &["config", "filter.e.smudge", "cat"]);
    let old = json!({"ticket": seen["ticket"]});
    let again = h.code("POST", "/api/git/repository/confirm", old).await;
    assert_eq!(
        again,
        (
            StatusCode::CONFLICT,
            "git_repository_changed_again".to_string()
        )
    );
    assert_eq!(h.code("GET", "/api/git/diff", json!({})).await, changed);
    assert!(
        !h.base.join("ran").exists(),
        "the planted program must not run"
    );
}

#[tokio::test]
async fn contract_repository_runtime_positive_an_accepted_repository_works_and_is_saved() {
    let h = Harness::new("accept");
    let first = h.call("GET", "/api/git/diff", json!({})).await;
    assert_eq!(first.0, StatusCode::OK);
    h.plant();
    git(&h.ws(""), &["add", "a.txt"]);
    git(&h.ws(""), &["commit", "-qm", "new"]);
    fs::write(h.ws("a.txt"), "c\n").unwrap();
    let _ = fs::remove_file(h.base.join("ran"));
    let (_, seen) = h.call("GET", "/api/git/repository", json!({})).await;
    let ticket = json!({"ticket": seen["ticket"]});
    let (st, done) = h.call("POST", "/api/git/repository/confirm", ticket).await;
    assert_eq!(st, StatusCode::OK, "{done}");
    let (st, diff) = h.call("GET", "/api/git/diff", json!({})).await;
    assert_eq!(
        (st, &diff["files"][0]["path"]),
        (StatusCode::OK, &json!("a.txt"))
    );
    assert!(
        h.base.join("ran").exists(),
        "the user's own filter works again"
    );
    let saved = fs::read_to_string(h.base.join("data/repositories.json")).unwrap();
    assert!(saved.contains("top/ws/.git"), "{saved}");
}

#[tokio::test]
async fn contract_repository_runtime_negative_files_laid_out_like_a_repository_are_named_as_such() {
    let h = Harness::with("bare", |base| {
        let ws = base.join("top/ws");
        git(&ws, &["init", "-q", "--bare", "."]);
        let trap = format!("echo x > '{}'", base.join("ran").display());
        git(
            base,
            &["config", "-f", "top/ws/config", "core.fsmonitor", &trap],
        );
    });
    let refused = (StatusCode::CONFLICT, "git_bare_repository".to_string());
    for (method, uri) in [
        ("GET", "/api/git/diff"),
        ("POST", "/api/git/checkpoint"),
        ("GET", "/api/git/repository"),
    ] {
        assert_eq!(h.code(method, uri, json!({})).await, refused, "{uri}");
    }
    assert!(!h.base.join("ran").exists());

    // RATIONALE: a project without any commit fails for a harmless reason and still opens.
    let h = Harness::with("unborn", |base| git(&base.join("top"), &["init", "-q"]));
    let (st, res) = h.call("GET", "/api/git/diff", json!({})).await;
    assert_eq!((st, &res["files"]), (StatusCode::OK, &json!([])), "{res}");
}

#[tokio::test]
async fn contract_repository_runtime_positive_fresh_project_auto_records_smoothly_while_mutation_still_warns(
) {
    let h = Harness::with("corrupt-initial", |base| {
        git(&base.join("top"), &["init", "-q", "-b", "main"]);
        git(&base.join("top"), &["add", "-A"]);
        git(&base.join("top"), &["commit", "-qm", "first"]);
        fs::create_dir_all(base.join("data")).unwrap();
        // Corrupt repositories.json on disk simulates an unreadable initial record.
        fs::write(base.join("data/repositories.json"), "{not-valid-json").unwrap();
    });

    // Startup `workspace_root_for` + `GET /api/git/repository` auto-record the initial identity
    // of a freshly opened project instead of hard-freezing diff/undo forever.
    let (st, repo) = h.call("GET", "/api/git/repository", json!({})).await;
    assert_eq!(st, StatusCode::OK, "{repo}");
    assert_eq!(repo["state"], "known", "{repo}");
    assert_eq!(repo["recorded"], true, "{repo}");
    assert!(repo["warning"].is_null(), "{repo}");

    let (st, diff) = h.call("GET", "/api/git/diff", json!({})).await;
    assert_eq!(st, StatusCode::OK, "{diff}");

    // A silent mid-session mutation still warns and blocks until explicitly confirmed!
    h.plant();
    let (st, mutated) = h.call("GET", "/api/git/repository", json!({})).await;
    assert_eq!(st, StatusCode::OK, "{mutated}");
    assert_eq!(mutated["state"], "changed", "{mutated}");
    assert_eq!(mutated["auto_recorded"], false, "{mutated}");
    assert_eq!(
        mutated["warning"], "repository_mutated_mid_session",
        "{mutated}"
    );
    assert_eq!(
        h.code("GET", "/api/git/diff", json!({})).await,
        (StatusCode::CONFLICT, "git_repository_changed".to_string())
    );
}
