use serde_json::Value;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use studio_kernel_rpc::loopback_rpc::LoopbackBindAddr;
use studio_server::studio_runtime::{
    spawn_studio_server, StudioAppState, StudioServerConfig, StudioServerHandle,
};

const TOKEN: &str = "dev707-preview-contract-token-1234";

struct Reply {
    status: u16,
    head: String,
    body: Vec<u8>,
}

impl Reply {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).to_string()
    }
}

fn get(port: u16, host: &str, path: &str, extra: &str) -> Reply {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        s,
        "GET {path} HTTP/1.1\r\nhost: {host}\r\nconnection: close\r\n{extra}\r\n"
    )
    .unwrap();
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).unwrap();
    let cut = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&raw[..cut]).to_lowercase();
    Reply {
        status: head.split(' ').nth(1).unwrap().parse().unwrap(),
        head,
        body: raw[cut + 4..].to_vec(),
    }
}

struct Rig {
    base: PathBuf,
    ws: PathBuf,
    control: u16,
    preview: u16,
    prefix: String,
    _state: Arc<StudioAppState>,
    _handle: StudioServerHandle,
}

impl Rig {
    async fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = PathBuf::from(format!("/tmp/sn-pv-{tag}-{}-{nanos}", std::process::id()));
        let ws = base.join("ws");
        fs::create_dir_all(ws.join("dist")).unwrap();
        let state = StudioAppState::try_new(StudioServerConfig {
            workspace_root: ws.clone(),
            data_dir: base.join("data"),
            web_dir: None,
            hyperdive_bin: None,
            bearer_token: TOKEN.to_string(),
        })
        .unwrap();
        let bind = LoopbackBindAddr::try_new("127.0.0.1:0".parse().unwrap()).unwrap();
        let handle = spawn_studio_server(bind, state.clone()).await.unwrap();
        let control = handle.local_addr.port();
        let auth = format!("authorization: Bearer {TOKEN}\r\n");
        let reply = get(control, "127.0.0.1", "/api/preview/target", &auth);
        assert_eq!(reply.status, 200, "{}", reply.text());
        let target: Value = serde_json::from_slice(&reply.body).unwrap();
        let origin = target["origin"].as_str().unwrap();
        let prefix = target["base"].as_str().unwrap()[origin.len()..].to_string();
        let preview = origin.rsplit(':').next().unwrap().parse().unwrap();
        Self {
            base,
            ws,
            control,
            preview,
            prefix,
            _state: state,
            _handle: handle,
        }
    }

    fn put(&self, rel: &str, text: &str) {
        let path = self.ws.join(rel);
        fs::create_dir_all(path.parent().unwrap_or(Path::new("/"))).unwrap();
        fs::write(path, text).unwrap();
    }

    fn page(&self, rel: &str) -> Reply {
        self.page_with(rel, "")
    }

    fn page_with(&self, rel: &str, extra: &str) -> Reply {
        let host = format!("127.0.0.1:{}", self.preview);
        get(self.preview, &host, &format!("{}{rel}", self.prefix), extra)
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_preview_runtime_positive_serves_pages_with_bridge_csp_and_ranges() {
    let rig = Rig::new("ok").await;
    rig.put(
        "dist/index.html",
        "<!doctype html><html><head><title>t</title></head><body>你好</body></html>",
    );
    rig.put(
        "dist/custom_base.html",
        "<!doctype html><html><head><BASE href=\"/custom/\"><title>b</title></head><body>x</body></html>",
    );
    rig.put("dist/clip.mp4", "0123456789");
    rig.put("dist/doc.pdf", "%PDF-1.4");
    rig.put(".vite/deps/chunk.js", "export const ok = 1;");
    rig.put(".next/static/app.js", "console.log('next');");
    rig.put(".well-known/assetlinks.json", "[]");

    let own = format!("http://127.0.0.1:{}", rig.preview);
    let pdf = rig.page("dist/doc.pdf");
    assert!(pdf.head.contains("application/pdf"));
    assert!(!pdf.head.contains("sandbox") && pdf.head.contains(&format!("connect-src {own}")));

    for path in ["dist/index.html", "dist/"] {
        let r = rig.page(path);
        assert_eq!(r.status, 200, "{path}");
        let html = r.text();
        assert!(html.contains("你好"));
        assert!(
            html.contains(&format!(
                "<head><base href=\"{}\"><script src=\"{}__studio_bridge.js\"></script><title>",
                rig.prefix, rig.prefix
            )),
            "{html}"
        );
        assert!(r.head.contains(&format!("connect-src {own}")));
        assert!(r.head.contains(&format!("form-action {own}")));
        assert!(r.head.contains(&format!("base-uri {own}")));
        assert!(r.head.contains(
            "; sandbox allow-scripts allow-same-origin allow-forms allow-modals allow-downloads allow-popups"
        ));
        assert!(r
            .head
            .contains(&format!("frame-ancestors http://127.0.0.1:{}", rig.control)));
    }

    // Existing <base> tag must not be duplicated.
    let custom_base = rig.page("dist/custom_base.html").text();
    assert_eq!(
        custom_base.to_ascii_lowercase().matches("<base").count(),
        1,
        "{custom_base}"
    );
    assert!(custom_base.contains("__studio_bridge.js"));

    // Safe build/framework dot-dirs are allowed.
    for safe_asset in [
        ".vite/deps/chunk.js",
        ".next/static/app.js",
        ".well-known/assetlinks.json",
    ] {
        assert_eq!(rig.page(safe_asset).status, 200, "{safe_asset}");
    }

    let bridge = rig.page("__studio_bridge.js").text();
    assert!(bridge.contains(&format!("http://127.0.0.1:{}", rig.control)));
    assert!(!bridge.contains(TOKEN));
    let part = rig.page_with("dist/clip.mp4", "range: bytes=2-4\r\n");
    assert_eq!(part.status, 206);
    assert_eq!(part.text(), "234");
    assert!(part.head.contains("content-range: bytes 2-4/10"));
    assert_eq!(
        rig.page_with("dist/clip.mp4", "range: bytes=50-\r\n")
            .status,
        416
    );
    rig.put("empty.css", "");
    assert_eq!(rig.page("empty.css").status, 200);

    // Valid local dev-server URL is accepted and added to frame_policy().
    let auth = format!("authorization: Bearer {TOKEN}\r\n");
    let dev = get(
        rig.control,
        "127.0.0.1",
        "/api/preview/target?dev_url=http://localhost:5173/app",
        &auth,
    );
    assert_eq!(dev.status, 200, "{}", dev.text());
    let dev_json: Value = serde_json::from_slice(&dev.body).unwrap();
    assert_eq!(dev_json["dev_origin"], "http://localhost:5173");
    assert_eq!(dev_json["dev_url"], "http://localhost:5173/app");
    let policy = rig
        ._state
        .preview
        .frame_policy()
        .expect("frame_policy")
        .to_str()
        .unwrap()
        .to_string();
    assert!(policy.contains(&format!("http://127.0.0.1:{}", rig.preview)));
    assert!(policy.contains("http://localhost:5173"), "{policy}");
}

#[tokio::test(flavor = "multi_thread")]
async fn contract_preview_runtime_negative_secrets_links_and_control_api_stay_out_of_reach() {
    let rig = Rig::new("no").await;
    rig.put("page.html", "<p>x</p>");
    rig.put(".env", "KEY=1");
    rig.put(".env.local", "KEY=2");
    rig.put(".git/config", "x");
    rig.put(".ssh/id_rsa", "priv");
    rig.put(".gnupg/secring.gpg", "gpg");
    rig.put(".aws/credentials", "aws");
    rig.put("keys/server.pem", "x");
    rig.put("keys/id_ed25519", "x");
    rig.put("data/app.sqlite", "x");
    rig.put(".vite/.env", "SECRET=1");
    rig.put(".next/server.key", "priv");
    fs::write(rig.base.join("outside.txt"), "outside").unwrap();
    symlink(rig.base.join("outside.txt"), rig.ws.join("link.txt")).unwrap();
    symlink(rig.ws.join(".env"), rig.ws.join("plain.txt")).unwrap();
    for path in [
        ".env",
        ".env.local",
        ".git/config",
        ".ssh/id_rsa",
        ".gnupg/secring.gpg",
        ".aws/credentials",
        "keys/server.pem",
        "keys/id_ed25519",
        "data/app.sqlite",
        ".vite/.env",
        ".next/server.key",
        "link.txt",
        "plain.txt",
        "../outside.txt",
        "%2e%2e/outside.txt",
        "/etc/hosts",
        "missing.html",
    ] {
        assert_eq!(rig.page(path).status, 404, "{path}");
    }
    let host = format!("127.0.0.1:{}", rig.preview);
    let good = format!("{}page.html", rig.prefix);
    assert_eq!(get(rig.preview, &host, &good, "").status, 200);
    assert_eq!(get(rig.preview, "evil.test", &good, "").status, 404);
    let mut parts: Vec<&str> = good.split('/').collect();
    let other_project = format!("/{}/{}/ws-other/{}", parts[1], parts[2], parts[4]);
    assert_eq!(get(rig.preview, &host, &other_project, "").status, 404);
    parts[2] = "00000000000000000000000000000000";
    assert_eq!(get(rig.preview, &host, &parts.join("/"), "").status, 404);
    let auth = format!("authorization: Bearer {TOKEN}\r\n");
    for api in ["/api/bootstrap", "/api/health", "/ws"] {
        assert_eq!(get(rig.preview, &host, api, &auth).status, 404, "{api}");
    }
    // Dev-server preview must strictly block Studio's own control/preview ports and non-loopback hosts.
    for (bad_dev, expected_status) in [
        (format!("http://127.0.0.1:{}/", rig.control), 403),
        (format!("http://localhost:{}/", rig.control), 403),
        (format!("http://127.0.0.1:{}/", rig.preview), 403),
        ("http://evil.example:5173/".to_string(), 403),
        ("http://127.0.0.1@evil.example:5173/".to_string(), 400),
        ("https://127.0.0.1:5173/".to_string(), 400),
        ("file:///etc/passwd".to_string(), 400),
        ("http://localhost/".to_string(), 400),
    ] {
        let r = get(
            rig.control,
            "127.0.0.1",
            &format!("/api/preview/target?dev_url={bad_dev}"),
            &auth,
        );
        assert_eq!(r.status, expected_status, "{bad_dev}: {}", r.text());
    }
    assert!(rig._state.preview.allowed_dev_origins().is_empty());

    assert_eq!(
        get(rig.control, "127.0.0.1", "/api/preview/target", "").status,
        401
    );
    assert_eq!(
        get(
            rig.control,
            "127.0.0.1",
            "/api/workspace/source?path=page.html",
            ""
        )
        .status,
        401
    );
    let read = |p: &str| {
        get(
            rig.control,
            "127.0.0.1",
            &format!("/api/workspace/source?path={p}"),
            &auth,
        )
    };
    assert!(read("page.html").text().contains("<p>x</p>"));
    assert_eq!(read(".env").status, 404);
    assert_eq!(read("link.txt").status, 404);
}
