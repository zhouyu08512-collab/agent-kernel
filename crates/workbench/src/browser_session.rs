use crate::browser_cdp::{CdpError, CdpPipe, ChromeLaunch};
use crate::browser_sandbox::wrap_untrusted_page_content;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use studio_glacier::estop_controller::DirectEStopController;
use studio_seams::AriaElementRef;

const CALL: Duration = Duration::from_secs(8);
const START: Duration = Duration::from_secs(20);
const NAVIGATION: Duration = Duration::from_secs(12);
const SETTLE: Duration = Duration::from_secs(3);
const MAX_ELEMENTS: usize = 400;
const MAX_TEXT_CHARS: usize = 40_000;
const MAX_NAME_CHARS: usize = 200;
const MAX_ISSUES: usize = 100;
const MAX_FILL_CHARS: usize = 10_000;
const MAX_URL_CHARS: usize = 4_096;

const PAGE_STATE_JS: &str = r"(() => {
  const all = s => [...document.querySelectorAll(s)];
  const seen = e => { const b = e.getBoundingClientRect(); return b.width > 0 && b.height > 0; };
  const frame = re => all('iframe').some(f => seen(f) && re.test(f.src));
  const why = [];
  if (all('input[type=password],input[autocomplete$=password],input[autocomplete=one-time-code]').some(seen)) why.push('login');
  if (all('input[autocomplete^=cc-]').some(seen) || frame(/js\.stripe\.com|paypal\.com|checkout/i)) why.push('payment');
  if (frame(/captcha|turnstile|challenges\.cloudflare|geetest/i)) why.push('captcha');
  return { url: location.href, title: document.title, ready: document.readyState, frames: all('iframe').length,
    elements: all('body *').length, text: (document.body?.innerText ?? '').trim().length, why };
})()";

const HIT_TEST_JS: &str = "function(x, y) { const h = this.getRootNode().elementFromPoint(x, y); \
     return !!h && (this === h || this.contains(h) || [...(this.labels ?? [])].some(l => l.contains(h))); }";

const SELECT_ALL_JS: &str = "function() { if (this.select) { this.select(); return; } \
     const r = document.createRange(); r.selectNodeContents(this); \
     const s = getSelection(); s.removeAllRanges(); s.addRange(r); }";

const CHOOSE_OPTION_JS: &str = "function(v) { \
     const o = [...(this.options ?? [])].find(o => o.value === v || o.text.trim() === v); \
     if (!o || o.disabled) return false; this.value = o.value; \
     this.dispatchEvent(new Event('input', { bubbles: true })); \
     this.dispatchEvent(new Event('change', { bubbles: true })); return true; }";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageError {
    Cdp(CdpError),
    InvalidUrl(&'static str),
    NavigationFailed(String),
    TabGone,
    HumanInControl,
    HumanRequired(&'static str),
    StaleSnapshot,
    UnknownRef,
    ElementChanged,
    ElementDisabled,
    ElementNotVisible,
    ElementCovered,
    InvalidAction(&'static str),
}

impl From<CdpError> for PageError {
    fn from(err: CdpError) -> Self {
        Self::Cdp(err)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ElementAction {
    Click,
    Fill { value: String },
    Press { value: String },
    Select { value: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PageIssue {
    pub kind: &'static str,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PageState {
    pub url: String,
    pub title: String,
    pub loaded: bool,
    pub element_count: u64,
    pub text_chars: u64,
    pub frames_not_read: u64,
    pub human_required: Vec<String>,
    pub popups: Vec<String>,
    pub dismissed_dialogs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SnapshotElement {
    #[serde(flatten)]
    pub element: AriaElementRef,
    pub value: String,
    pub disabled: bool,
    pub checked: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PageSnapshot {
    pub snapshot_id: String,
    pub page: PageState,
    pub untrusted_text: String,
    pub elements: Vec<SnapshotElement>,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
struct RefTarget {
    node: i64,
    element: AriaElementRef,
}

#[derive(Debug)]
struct SnapshotRefs {
    id: String,
    loader: String,
    refs: BTreeMap<String, RefTarget>,
}

#[derive(Debug)]
pub struct BrowserSession {
    cdp: Arc<CdpPipe>,
    launch: ChromeLaunch,
    estop: Option<Arc<DirectEStopController>>,
    tab_id: String,
    cdp_session: String,
    snapshot: Option<SnapshotRefs>,
    snapshot_seq: u64,
    issues: Vec<PageIssue>,
    dialogs: Vec<String>,
    popups: BTreeMap<String, String>,
    tab_gone: bool,
    human_in_control: bool,
}

fn clip(text: &str, max: usize) -> String {
    let mut out: String = text.chars().take(max).collect();
    if out.len() < text.len() {
        out.push('…');
    }
    out
}

pub fn validate_page_url(raw: &str) -> Result<String, PageError> {
    let url = raw.trim();
    if url == "about:blank" {
        return Ok(url.to_string());
    }
    if url.is_empty() || url.chars().count() > MAX_URL_CHARS {
        return Err(PageError::InvalidUrl("url_length"));
    }
    if url
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return Err(PageError::InvalidUrl("url_forbidden_character"));
    }
    let lower = url.to_ascii_lowercase();
    let Some(rest) = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
    else {
        return Err(PageError::InvalidUrl("only_http_and_https"));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return Err(PageError::InvalidUrl("missing_host"));
    }
    // Security invariant: credentials in a URL would be written to approvals and events.
    if authority.contains('@') {
        return Err(PageError::InvalidUrl("credentials_in_url"));
    }
    Ok(url.to_string())
}

fn is_interactive(role: &str) -> bool {
    matches!(
        role,
        "button"
            | "link"
            | "textbox"
            | "searchbox"
            | "checkbox"
            | "radio"
            | "combobox"
            | "listbox"
            | "option"
            | "menuitem"
            | "menuitemcheckbox"
            | "menuitemradio"
            | "tab"
            | "switch"
            | "slider"
            | "spinbutton"
            | "treeitem"
    )
}

fn ax_text<'a>(node: &'a Value, field: &str) -> &'a str {
    node[field]["value"].as_str().unwrap_or("")
}

fn ax_property(node: &Value, name: &str) -> Option<String> {
    let props = node["properties"].as_array()?;
    let value = &props.iter().find(|p| p["name"] == name)?["value"]["value"];
    Some(
        value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_string),
    )
}

fn looks_sensitive(name: &str) -> bool {
    let lower = name.to_lowercase();
    [
        "password",
        "passcode",
        "密码",
        "口令",
        "验证码",
        "one-time",
        "cvv",
        "cvc",
        "card number",
        "卡号",
        "身份证",
    ]
    .iter()
    .any(|w| lower.contains(w))
}

fn key_code(key: &str) -> Option<(i64, &'static str)> {
    Some(match key {
        "Enter" => (13, "\r"),
        "Tab" => (9, ""),
        "Escape" => (27, ""),
        "Space" => (32, " "),
        "ArrowUp" => (38, ""),
        "ArrowDown" => (40, ""),
        "ArrowLeft" => (37, ""),
        "ArrowRight" => (39, ""),
        "Backspace" => (8, ""),
        _ => return None,
    })
}

struct Outline {
    text: String,
    elements: Vec<SnapshotElement>,
    refs: BTreeMap<String, RefTarget>,
    truncated: bool,
}

fn build_outline(nodes: &[Value], tab_id: &str) -> Outline {
    let by_id: HashMap<&str, &Value> = nodes
        .iter()
        .filter_map(|n| Some((n["nodeId"].as_str()?, n)))
        .collect();
    let mut out = Outline {
        text: String::new(),
        elements: Vec::new(),
        refs: BTreeMap::new(),
        truncated: false,
    };
    let mut chars = 0usize;
    let mut stack: Vec<(&Value, bool)> = nodes
        .iter()
        .filter(|n| n["parentId"].is_null())
        .map(|n| (n, false))
        .collect();
    stack.reverse();
    while let Some((node, covered)) = stack.pop() {
        let role = ax_text(node, "role");
        let name = clip(ax_text(node, "name"), MAX_NAME_CHARS);
        let visible = node["ignored"] != true;
        let mut line = None;
        let mut covers_children = covered;
        if visible && is_interactive(role) {
            if out.elements.len() == MAX_ELEMENTS {
                out.truncated = true;
            } else if let Some(backend) = node["backendDOMNodeId"].as_i64() {
                let ref_id = format!("@e{}", out.elements.len() + 1);
                let value = clip(ax_text(node, "value"), MAX_NAME_CHARS);
                let disabled = ax_property(node, "disabled").as_deref() == Some("true");
                let checked = ax_property(node, "checked");
                line = Some(format!(
                    "{ref_id} {role} {name:?}{}{}",
                    if value.is_empty() {
                        String::new()
                    } else {
                        format!(" = {value:?}")
                    },
                    if disabled { " (disabled)" } else { "" }
                ));
                let element = AriaElementRef {
                    ref_id: ref_id.clone(),
                    role: role.to_string(),
                    accessible_name: name,
                    tab_id: tab_id.to_string(),
                };
                out.refs.insert(
                    ref_id,
                    RefTarget {
                        node: backend,
                        element: element.clone(),
                    },
                );
                out.elements.push(SnapshotElement {
                    element,
                    value,
                    disabled,
                    checked,
                });
                covers_children = !matches!(role, "listbox" | "treeitem" | "combobox");
            }
        } else if visible && role == "heading" {
            line = Some(format!("# {name}"));
            covers_children = true;
        } else if visible && !covered && matches!(role, "StaticText" | "image") && !name.is_empty()
        {
            line = Some(if role == "image" {
                format!("[image {name:?}]")
            } else {
                name
            });
        }
        if let Some(line) = line {
            chars += line.chars().count() + 1;
            if chars > MAX_TEXT_CHARS {
                out.truncated = true;
            } else {
                out.text.push_str(&line);
                out.text.push('\n');
            }
        }
        if let Some(children) = node["childIds"].as_array() {
            for child in children.iter().rev() {
                if let Some(next) = child.as_str().and_then(|id| by_id.get(id)) {
                    stack.push((next, covers_children));
                }
            }
        }
    }
    out
}

impl BrowserSession {
    pub fn start(
        launch: ChromeLaunch,
        estop: Option<Arc<DirectEStopController>>,
        on_spawn: impl FnOnce(&Arc<CdpPipe>),
    ) -> Result<Self, PageError> {
        let cdp = Arc::new(CdpPipe::launch(&launch, estop.clone())?);
        on_spawn(&cdp);
        if estop.as_ref().is_some_and(|e| e.is_engaged()) {
            cdp.shutdown(Duration::ZERO);
            return Err(CdpError::Closed.into());
        }
        let mut session = Self {
            cdp,
            launch,
            estop,
            tab_id: String::new(),
            cdp_session: String::new(),
            snapshot: None,
            snapshot_seq: 0,
            issues: Vec::new(),
            dialogs: Vec::new(),
            popups: BTreeMap::new(),
            tab_gone: false,
            human_in_control: false,
        };
        session.attach()?;
        Ok(session)
    }

    pub fn tab_id(&self) -> &str {
        &self.tab_id
    }

    pub fn is_headed(&self) -> bool {
        self.launch.headed
    }

    pub fn human_in_control(&self) -> bool {
        self.human_in_control
    }

    pub fn is_closed(&self) -> bool {
        self.cdp.is_closed()
    }

    pub fn pgid(&self) -> u32 {
        self.cdp.pgid()
    }

    pub fn issues(&mut self) -> &[PageIssue] {
        self.absorb_events();
        &self.issues
    }

    pub fn shutdown(&self) -> bool {
        self.cdp.shutdown(Duration::ZERO)
    }

    fn browser(&self, method: &'static str, params: &Value) -> Result<Value, PageError> {
        Ok(self.cdp.call(method, params, None, CALL)?)
    }

    fn tab(&self, method: &'static str, params: &Value) -> Result<Value, PageError> {
        Ok(self
            .cdp
            .call(method, params, Some(&self.cdp_session), CALL)?)
    }

    fn attach(&mut self) -> Result<(), PageError> {
        let targets = self
            .cdp
            .call("Target.getTargets", &json!({}), None, START)?;
        let existing = targets["targetInfos"].as_array().and_then(|infos| {
            infos
                .iter()
                .find(|t| t["type"] == "page")
                .and_then(|t| t["targetId"].as_str())
                .map(str::to_string)
        });
        self.tab_id = match existing {
            Some(id) => id,
            None => self.browser("Target.createTarget", &json!({"url": "about:blank"}))?
                ["targetId"]
                .as_str()
                .ok_or(PageError::TabGone)?
                .to_string(),
        };
        let attached = self.browser(
            "Target.attachToTarget",
            &json!({"targetId": self.tab_id, "flatten": true}),
        )?;
        self.cdp_session = attached["sessionId"]
            .as_str()
            .ok_or(PageError::TabGone)?
            .to_string();
        self.browser("Target.setDiscoverTargets", &json!({"discover": true}))?;
        self.browser("Browser.setDownloadBehavior", &json!({"behavior": "deny"}))?;
        for domain in [
            "Page.enable",
            "Runtime.enable",
            "Log.enable",
            "Network.enable",
        ] {
            self.tab(domain, &json!({}))?;
        }
        if !self.launch.headed {
            self.tab(
                "Emulation.setDeviceMetricsOverride",
                &json!({"width": 1280, "height": 800, "deviceScaleFactor": 1, "mobile": false}),
            )?;
            self.tab(
                "Emulation.setEmulatedMedia",
                &json!({"features": [{"name": "prefers-reduced-motion", "value": "reduce"}]}),
            )?;
        }
        Ok(())
    }

    fn push_issue(&mut self, kind: &'static str, text: &str) {
        if self.issues.len() < MAX_ISSUES {
            self.issues.push(PageIssue {
                kind,
                text: clip(text, MAX_NAME_CHARS * 2),
            });
        }
    }

    fn absorb_events(&mut self) {
        for ev in self.cdp.drain_events() {
            let p = &ev["params"];
            let ours = ev["sessionId"].as_str() == Some(self.cdp_session.as_str());
            match ev["method"].as_str().unwrap_or("") {
                "Target.targetCreated" | "Target.targetInfoChanged" => {
                    let info = &p["targetInfo"];
                    let id = info["targetId"].as_str().unwrap_or("");
                    if info["type"] == "page" && id != self.tab_id && self.popups.len() < 20 {
                        let url = clip(info["url"].as_str().unwrap_or(""), MAX_NAME_CHARS);
                        self.popups.insert(id.to_string(), url);
                    }
                }
                "Target.targetDestroyed" => {
                    let id = p["targetId"].as_str().unwrap_or("");
                    self.popups.remove(id);
                    self.tab_gone |= id == self.tab_id;
                }
                "Target.targetCrashed" => {
                    self.tab_gone |= p["targetId"].as_str() == Some(self.tab_id.as_str());
                }
                "Page.javascriptDialogOpening" if ours && self.dialogs.len() < 20 => {
                    let text = p["message"].as_str().unwrap_or("");
                    self.dialogs.push(clip(text, MAX_NAME_CHARS));
                }
                "Runtime.consoleAPICalled" if ours && p["type"] == "error" => {
                    let text = p["args"].as_array().map_or_else(String::new, |args| {
                        args.iter()
                            .filter_map(|a| {
                                a["value"].as_str().or_else(|| a["description"].as_str())
                            })
                            .collect::<Vec<_>>()
                            .join(" ")
                    });
                    self.push_issue("console_error", &text);
                }
                "Runtime.exceptionThrown" if ours => {
                    let d = &p["exceptionDetails"];
                    let text = d["exception"]["description"]
                        .as_str()
                        .or_else(|| d["text"].as_str())
                        .unwrap_or("exception");
                    self.push_issue("exception", text);
                }
                "Log.entryAdded" if ours && p["entry"]["level"] == "error" => {
                    let entry = &p["entry"];
                    let url = entry["url"].as_str().unwrap_or("");
                    // RATIONALE: Chrome requests this file on its own, so its absence says nothing about the page.
                    if !url.ends_with("/favicon.ico") {
                        let text = entry["text"].as_str().unwrap_or("");
                        self.push_issue("resource_error", &format!("{text} {url}"));
                    }
                }
                _ => {}
            }
        }
    }

    fn ensure_usable(&mut self) -> Result<(), PageError> {
        self.absorb_events();
        if self.cdp.is_closed() {
            return Err(CdpError::Closed.into());
        }
        if self.tab_gone {
            return Err(PageError::TabGone);
        }
        if self.human_in_control {
            return Err(PageError::HumanInControl);
        }
        Ok(())
    }

    fn main_frame(&self) -> Result<(String, String), PageError> {
        let tree = self.tab("Page.getFrameTree", &json!({}))?;
        let frame = &tree["frameTree"]["frame"];
        match (frame["id"].as_str(), frame["loaderId"].as_str()) {
            (Some(id), Some(loader)) => Ok((id.to_string(), loader.to_string())),
            _ => Err(PageError::TabGone),
        }
    }

    fn isolated_world(&self) -> Result<i64, PageError> {
        // Security invariant: our scripts run in an isolated world, so a page cannot replace the functions they rely on.
        let (frame, _) = self.main_frame()?;
        self.tab(
            "Page.createIsolatedWorld",
            &json!({"frameId": frame, "worldName": "studio-probe"}),
        )?["executionContextId"]
            .as_i64()
            .ok_or(PageError::TabGone)
    }

    fn settle(&self, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        thread::sleep(Duration::from_millis(120));
        loop {
            // RATIONALE: the context disappears in the middle of a navigation, so an error here only means "not yet".
            let ready = self
                .tab(
                    "Runtime.evaluate",
                    &json!({"expression": "document.readyState", "returnByValue": true}),
                )
                .is_ok_and(|r| r["result"]["value"] == "complete");
            if ready {
                thread::sleep(Duration::from_millis(120));
                return true;
            }
            if Instant::now() >= deadline || self.cdp.is_closed() {
                return false;
            }
            thread::sleep(Duration::from_millis(80));
        }
    }

    pub fn page_state(&mut self) -> Result<PageState, PageError> {
        self.ensure_usable()?;
        let world = self.isolated_world()?;
        let res = self.tab(
            "Runtime.evaluate",
            &json!({"expression": PAGE_STATE_JS, "contextId": world, "returnByValue": true}),
        )?;
        let v = &res["result"]["value"];
        self.absorb_events();
        Ok(PageState {
            url: clip(v["url"].as_str().unwrap_or(""), MAX_URL_CHARS),
            title: clip(v["title"].as_str().unwrap_or(""), MAX_NAME_CHARS),
            loaded: v["ready"] == "complete",
            element_count: v["elements"].as_u64().unwrap_or(0),
            text_chars: v["text"].as_u64().unwrap_or(0),
            frames_not_read: v["frames"].as_u64().unwrap_or(0),
            human_required: v["why"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|w| w.as_str().map(str::to_string))
                .collect(),
            popups: self.popups.values().cloned().collect(),
            dismissed_dialogs: self.dialogs.clone(),
        })
    }

    pub fn navigate(&mut self, raw_url: &str) -> Result<PageState, PageError> {
        let url = validate_page_url(raw_url)?;
        self.ensure_usable()?;
        self.snapshot = None;
        self.issues.clear();
        self.dialogs.clear();
        let res = self.cdp.call(
            "Page.navigate",
            &json!({"url": url}),
            Some(&self.cdp_session),
            NAVIGATION,
        )?;
        if let Some(err) = res["errorText"].as_str().filter(|e| !e.is_empty()) {
            return Err(PageError::NavigationFailed(err.to_string()));
        }
        self.settle(NAVIGATION);
        self.page_state()
    }

    pub fn snapshot(&mut self) -> Result<PageSnapshot, PageError> {
        let page = self.page_state()?;
        let (_, loader) = self.main_frame()?;
        let tree = self.tab("Accessibility.getFullAXTree", &json!({}))?;
        let nodes = tree["nodes"].as_array().map_or(&[][..], Vec::as_slice);
        let outline = build_outline(nodes, &self.tab_id);
        self.snapshot_seq += 1;
        let id = format!("snap-{}", self.snapshot_seq);
        self.snapshot = Some(SnapshotRefs {
            id: id.clone(),
            loader,
            refs: outline.refs,
        });
        Ok(PageSnapshot {
            snapshot_id: id,
            page,
            untrusted_text: wrap_untrusted_page_content(&outline.text),
            elements: outline.elements,
            truncated: outline.truncated,
        })
    }

    pub fn screenshot_base64(&mut self) -> Result<String, PageError> {
        self.ensure_usable()?;
        self.tab("Page.captureScreenshot", &json!({"format": "png"}))?["data"]
            .as_str()
            .map(str::to_string)
            .ok_or(PageError::TabGone)
    }

    fn locate(&mut self, snapshot_id: &str, ref_id: &str) -> Result<RefTarget, PageError> {
        self.ensure_usable()?;
        let snap = self
            .snapshot
            .as_ref()
            .filter(|s| s.id == snapshot_id)
            .ok_or(PageError::StaleSnapshot)?;
        let target = snap
            .refs
            .get(ref_id)
            .cloned()
            .ok_or(PageError::UnknownRef)?;
        if self.main_frame()?.1 != snap.loader {
            return Err(PageError::StaleSnapshot);
        }
        Ok(target)
    }

    pub fn element(
        &mut self,
        snapshot_id: &str,
        ref_id: &str,
    ) -> Result<AriaElementRef, PageError> {
        Ok(self.locate(snapshot_id, ref_id)?.element)
    }

    fn check_action(&self, target: &RefTarget, action: &ElementAction) -> Result<(), PageError> {
        let ax = self
            .tab(
                "Accessibility.getPartialAXTree",
                &json!({"backendNodeId": target.node, "fetchRelatives": false}),
            )
            .map_err(|e| match e {
                PageError::Cdp(CdpError::Protocol(_)) => PageError::ElementChanged,
                other => other,
            })?;
        let node = &ax["nodes"][0];
        if node["ignored"] == true
            || ax_text(node, "role") != target.element.role
            || clip(ax_text(node, "name"), MAX_NAME_CHARS) != target.element.accessible_name
        {
            return Err(PageError::ElementChanged);
        }
        if ax_property(node, "disabled").as_deref() == Some("true") {
            return Err(PageError::ElementDisabled);
        }
        match action {
            ElementAction::Click => return Ok(()),
            ElementAction::Fill { value } if value.chars().count() > MAX_FILL_CHARS => {
                return Err(PageError::InvalidAction("value_too_long"));
            }
            ElementAction::Press { value } if key_code(value).is_none() => {
                return Err(PageError::InvalidAction("unsupported_key"));
            }
            _ => {}
        }
        // Security invariant: credentials, one-time codes and card data are typed by the person, never by an agent.
        let described = self.tab("DOM.describeNode", &json!({"backendNodeId": target.node}))?;
        let attrs: Vec<String> = described["node"]["attributes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|a| a.as_str().unwrap_or("").to_lowercase())
            .collect();
        let attr = |name: &str| {
            attrs
                .as_chunks::<2>()
                .0
                .iter()
                .find(|[k, _]| k == name)
                .map_or("", |[_, v]| v.as_str())
        };
        let auto = attr("autocomplete");
        if auto.contains("cc-") {
            return Err(PageError::HumanRequired("payment"));
        }
        if attr("type") == "password"
            || auto.contains("password")
            || auto.contains("one-time-code")
            || looks_sensitive(&target.element.accessible_name)
            || looks_sensitive(attr("name"))
        {
            return Err(PageError::HumanRequired("login"));
        }
        Ok(())
    }

    pub fn precheck(
        &mut self,
        snapshot_id: &str,
        ref_id: &str,
        action: &ElementAction,
    ) -> Result<AriaElementRef, PageError> {
        let target = self.locate(snapshot_id, ref_id)?;
        self.check_action(&target, action)?;
        Ok(target.element)
    }

    fn on_element(&self, node: i64, function: &str, args: &[Value]) -> Result<Value, PageError> {
        let world = self.isolated_world()?;
        let object = self.tab(
            "DOM.resolveNode",
            &json!({"backendNodeId": node, "executionContextId": world, "objectGroup": "studio"}),
        )?;
        let args: Vec<Value> = args.iter().map(|a| json!({"value": a})).collect();
        let result = self.tab(
            "Runtime.callFunctionOn",
            &json!({
                "objectId": object["object"]["objectId"],
                "functionDeclaration": function,
                "arguments": args,
                "returnByValue": true
            }),
        );
        let _ = self.tab(
            "Runtime.releaseObjectGroup",
            &json!({"objectGroup": "studio"}),
        );
        Ok(result?["result"]["value"].take())
    }

    fn click(&self, node: i64) -> Result<(), PageError> {
        let _ = self.tab(
            "DOM.scrollIntoViewIfNeeded",
            &json!({"backendNodeId": node}),
        );
        let quads = self
            .tab("DOM.getContentQuads", &json!({"backendNodeId": node}))
            .map_err(|_| PageError::ElementNotVisible)?;
        let point = quads["quads"]
            .as_array()
            .into_iter()
            .flatten()
            .find_map(|q| {
                let c: Vec<f64> = q.as_array()?.iter().filter_map(Value::as_f64).collect();
                let [x0, y0, x1, _, x2, y2, x3, _] = c[..] else {
                    return None;
                };
                let big_enough = (x2 - x0).abs() >= 1.0 && (y2 - y0).abs() >= 1.0;
                big_enough.then_some(((x0 + x1 + x2 + x3) / 4.0, f64::midpoint(y0, y2)))
            });
        let (x, y) = point.ok_or(PageError::ElementNotVisible)?;
        if self.on_element(node, HIT_TEST_JS, &[json!(x), json!(y)])? != true {
            return Err(PageError::ElementCovered);
        }
        for (kind, buttons) in [("mouseMoved", 0), ("mousePressed", 1), ("mouseReleased", 0)] {
            let button = if kind == "mouseMoved" { "none" } else { "left" };
            self.tab(
                "Input.dispatchMouseEvent",
                &json!({"type": kind, "x": x, "y": y, "button": button, "buttons": buttons, "clickCount": 1}),
            )?;
        }
        Ok(())
    }

    fn press(&self, key: &str) -> Result<(), PageError> {
        let (code, text) = key_code(key).ok_or(PageError::InvalidAction("unsupported_key"))?;
        let name = if key == "Space" { " " } else { key };
        for kind in ["keyDown", "keyUp"] {
            let mut p = json!({
                "type": kind, "key": name, "code": key, "windowsVirtualKeyCode": code
            });
            if kind == "keyDown" && !text.is_empty() {
                p["text"] = json!(text);
            }
            self.tab("Input.dispatchKeyEvent", &p)?;
        }
        Ok(())
    }

    pub fn interact(
        &mut self,
        snapshot_id: &str,
        ref_id: &str,
        action: &ElementAction,
    ) -> Result<PageState, PageError> {
        let target = self.locate(snapshot_id, ref_id)?;
        self.check_action(&target, action)?;
        let node = target.node;
        match action {
            ElementAction::Click => self.click(node)?,
            ElementAction::Fill { value } => {
                self.tab("DOM.focus", &json!({"backendNodeId": node}))?;
                self.on_element(node, SELECT_ALL_JS, &[])?;
                if value.is_empty() {
                    self.press("Backspace")?;
                } else {
                    self.tab("Input.insertText", &json!({"text": value}))?;
                }
            }
            ElementAction::Press { value } => {
                self.tab("DOM.focus", &json!({"backendNodeId": node}))?;
                self.press(value)?;
            }
            ElementAction::Select { value } => {
                if self.on_element(node, CHOOSE_OPTION_JS, &[json!(value)])? != true {
                    return Err(PageError::InvalidAction("option_not_found"));
                }
            }
        }
        self.settle(SETTLE);
        self.page_state()
    }

    pub fn hand_to_human(
        &mut self,
        on_spawn: impl FnOnce(&Arc<CdpPipe>),
    ) -> Result<String, PageError> {
        self.ensure_usable()?;
        let url = self.page_state()?.url;
        if !self.launch.headed {
            // Security invariant: cookies move only between two runs of this same isolated profile and stay in memory.
            let cookies = self.browser("Storage.getCookies", &json!({}))?["cookies"].take();
            self.cdp.shutdown(Duration::from_secs(3));
            let launch = ChromeLaunch {
                headed: true,
                ..self.launch.clone()
            };
            let seq = self.snapshot_seq;
            *self = Self::start(launch, self.estop.clone(), on_spawn)?;
            self.snapshot_seq = seq;
            self.restore_cookies(&cookies)?;
            if url.starts_with("http") {
                self.navigate(&url)?;
            }
        }
        self.tab("Page.bringToFront", &json!({}))?;
        self.snapshot = None;
        self.cdp.leave_dialogs_to_human(true);
        self.human_in_control = true;
        Ok(url)
    }

    fn restore_cookies(&self, cookies: &Value) -> Result<(), PageError> {
        let keep: Vec<Value> = cookies
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| {
                let mut c = c.clone();
                let session = c["session"] == true;
                if let Some(o) = c.as_object_mut() {
                    o.remove("size");
                    o.remove("session");
                    o.remove("partitionKeyOpaque");
                    if session {
                        o.remove("expires");
                    }
                }
                c
            })
            .collect();
        if !keep.is_empty() {
            self.browser("Storage.setCookies", &json!({"cookies": keep}))?;
        }
        Ok(())
    }

    pub fn take_back(&mut self) -> Result<PageState, PageError> {
        if !self.human_in_control {
            return Err(PageError::InvalidAction("not_handed_off"));
        }
        self.human_in_control = false;
        self.cdp.leave_dialogs_to_human(false);
        self.page_state()
    }
}
