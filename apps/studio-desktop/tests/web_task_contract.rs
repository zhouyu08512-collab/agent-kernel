use std::process::Command;
use studio_desktop::web_task::{
    build_address_bar_html, content_top, may_navigate, urls_match_for_submission,
};
use studio_seams::task_guards::is_web_task_url;

#[test]
fn contract_web_task_positive_opens_plain_web_addresses_and_measures_the_title_bar() {
    for url in [
        "https://example.com",
        "https://example.com:8443/game?level=1#start",
        "http://localhost:3000/dashboard",
        "http://127.0.0.1:8080/",
        "http://[::1]:8080/",
    ] {
        assert!(is_web_task_url(url) && may_navigate(url), "{url}");
    }
    assert!(may_navigate("about:blank") && may_navigate("blob:https://example.com/1"));
    assert_eq!(content_top(788.0, 760.0), 28.0);

    // Interactive address bar enforces exact allowed URL + trusted Enter keypress + XSS-safe escaping.
    let target = "https://example.com:8443/game?level=1#start";
    let html = build_address_bar_html(target);
    assert!(html.contains(r#"id="ak-url""#));
    assert!(html.contains("autofocus"));
    assert!(html.contains("e.key === 'Enter' && e.isTrusted"));
    assert!(urls_match_for_submission(target, target));
    assert!(urls_match_for_submission(
        "https://example.com/",
        "https://example.com"
    ));
    assert!(urls_match_for_submission(
        "http://localhost:3000/app",
        "http://localhost:3000/app"
    ));
}

#[test]
fn contract_web_task_negative_refuses_files_apps_and_disguised_addresses() {
    for url in [
        "",
        "file:///etc/passwd",
        "javascript:alert(1)",
        "data:text/html,x",
        "x-apple.systempreferences:",
        "https://",
        "https:///path",
        "https://bank.com@evil.com/",
        "https://a.com\\@evil.com",
        "https://a.com/ b",
        "https://a.com/\n",
        "HTTPS//a.com",
    ] {
        assert!(!is_web_task_url(url) && !may_navigate(url), "{url}");
        assert!(!urls_match_for_submission(url, "https://example.com/"));
    }
    assert!(!urls_match_for_submission(
        "https://evil.com/",
        "https://example.com/"
    ));
    assert!(!urls_match_for_submission(
        "https://example.com/other",
        "https://example.com/game"
    ));
    let xss_html = build_address_bar_html("https://example.com/?q=</script><img/src=x>");
    assert!(!xss_html.contains("</script><img"));
    assert!(!is_web_task_url(&format!(
        "https://a.com/{}",
        "x".repeat(2048)
    )));
    assert_eq!(content_top(700.0, 760.0), 0.0);
    assert_eq!(content_top(f64::NAN, 760.0), 0.0);
    assert_eq!(content_top(2000.0, 760.0), 200.0);
    let out = Command::new(env!("CARGO_BIN_EXE_studio-desktop"))
        .args(["--web-task", "file:///etc/passwd"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
}
