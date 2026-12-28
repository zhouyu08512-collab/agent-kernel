use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcMessage {
    Retry,
    PickFolder,
    Notify(String),
    QuitAnswer {
        id: u64,
        accept: bool,
        reason: String,
    },
    QuitWait {
        id: u64,
    },
}

// Security invariant: the webview can ask the shell for exactly five things; any other message, extra field type or oversized payload is ignored. The two quit messages only answer a quit request the shell itself is holding, matched by its id.
pub fn parse_ipc(raw: &str) -> Option<IpcMessage> {
    if raw.len() > 512 {
        return None;
    }
    let v: Value = serde_json::from_str(raw).ok()?;
    match v.get("type")?.as_str()? {
        "retry" => Some(IpcMessage::Retry),
        "pick_folder" => Some(IpcMessage::PickFolder),
        "notify" => Some(IpcMessage::Notify(
            v.get("kind")?.as_str()?.chars().take(32).collect(),
        )),
        "quit_answer" => Some(IpcMessage::QuitAnswer {
            id: v.get("id")?.as_u64()?,
            accept: v.get("accept")?.as_bool()?,
            reason: v
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .take(64)
                .collect(),
        }),
        "quit_wait" => Some(IpcMessage::QuitWait {
            id: v.get("id")?.as_u64()?,
        }),
        _ => None,
    }
}

pub fn shell_event_script(detail: &Value) -> String {
    format!(
        "window.dispatchEvent(new CustomEvent('studio-shell',{{detail:{}}}));",
        detail
    )
}

pub fn shortcut_script(action: &str) -> String {
    shell_event_script(&json!({"type": "shortcut", "action": action}))
}

// RATIONALE: the banner is plain DOM built with textContent, so the error text can never inject markup; its only control posts the "retry" message.
pub fn banner_script(title: &str, detail: &str, can_retry: bool) -> String {
    let payload = json!({"title": title, "detail": detail, "retry": can_retry});
    format!(
        r#"(function(p){{var id='studio-shell-banner';var o=document.getElementById(id);if(o)o.remove();var b=document.createElement('div');b.id=id;b.setAttribute('role','alert');b.style.cssText='position:fixed;left:12px;right:12px;top:12px;z-index:2147483647;padding:12px 14px;border-radius:10px;background:#7f1d1d;color:#fff;font:14px/1.5 -apple-system,system-ui,sans-serif;display:flex;gap:12px;align-items:center;flex-wrap:wrap';var t=document.createElement('div');t.style.flex='1 1 240px';var h=document.createElement('strong');h.textContent=p.title;var d=document.createElement('div');d.textContent=p.detail;t.appendChild(h);t.appendChild(d);b.appendChild(t);if(p.retry){{var r=document.createElement('button');r.type='button';r.textContent='重试';r.style.cssText='padding:6px 14px;border-radius:999px;border:1px solid #fff;background:transparent;color:#fff;font:inherit;cursor:pointer';r.onclick=function(){{r.disabled=true;r.textContent='正在重启';window.ipc&&window.ipc.postMessage(JSON.stringify({{type:'retry'}}));}};b.appendChild(r);}}(document.body||document.documentElement).appendChild(b);}})({payload});"#
    )
}

pub fn clear_banner_script() -> &'static str {
    "(function(){var o=document.getElementById('studio-shell-banner');if(o)o.remove();})();"
}

// Security invariant: the session is injected only into Studio's own top page, never into a preview frame or another address. After a restart the fresh token arrives in the URL and is kept for this tab, so a plain reload never falls back to the stale one baked in here.
pub fn session_init_script(url: &str, token: &str) -> String {
    let base = json!(url.trim_end_matches('/'));
    let first = json!(token);
    format!(
        "(function(){{if(window.top!==window)return;var k='studio-shell-token',h=String(location.hash),t='';\
         if(h.startsWith('#token=')){{try{{sessionStorage.setItem(k,decodeURIComponent(h.slice(7)));}}catch(_e){{}}return;}}\
         try{{t=sessionStorage.getItem(k)||'';}}catch(_e){{}}\
         if(!t&&location.origin==={base})t={first};\
         if(t)window.__STUDIO_SESSION__={{apiBase:location.origin,token:t}};}})();"
    )
}

// RATIONALE: loading the same address with only a new fragment does not reload the page, so the menu command sets the fragment and reloads explicitly.
pub fn reload_script(token: &str) -> String {
    let url = restart_url("", token);
    format!(
        "history.replaceState(null,'',{});location.reload();",
        json!(url)
    )
}

pub fn restart_url(url: &str, token: &str) -> String {
    let enc: String = token
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    format!("{}/#token={enc}", url.trim_end_matches('/'))
}
