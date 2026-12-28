//! Opening the requested application and performing an operation inside it have separate proofs.
use crate::process_identity::ProcessIdentity;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, PartialEq, Eq, Debug, Deserialize, Serialize)]
pub struct WindowBinding {
    application: String,
    pid: i32,
    start_time_us: u64,
    window_id: u32,
}

impl WindowBinding {
    pub fn from_owner(owner: &ProcessIdentity) -> Self {
        Self {
            application: owner.bundle_id.clone(),
            pid: owner.pid,
            start_time_us: owner.start_time_us,
            window_id: owner.window_id,
        }
    }
    pub(crate) fn verified(data: &Value) -> Option<Self> {
        let w: Self = serde_json::from_value(data.clone()).ok()?;
        (w.pid > 0
            && w.start_time_us > 0
            && w.window_id > 0
            && studio_seams::task_guards::is_valid_bundle_id(&w.application))
        .then_some(w)
    }
    pub(crate) fn matches_stream(&self, data: &Value) -> bool {
        data["window_id"] == self.window_id && data["pid"] == self.pid && data["mode"] == "desktop"
    }
    pub fn same_front(&self, current: Option<&ProcessIdentity>) -> Result<String, String> {
        if current.is_some_and(|who| who.is_valid_window() && Self::from_owner(who) == *self) {
            Ok(self.application.clone())
        } else {
            Err("desktop_resume_target_changed".to_string())
        }
    }
}

fn normalize(s: &str) -> String {
    let s = s.trim().trim_end_matches(['。', '!', '！', '.']).trim();
    let s = s.strip_prefix("请").unwrap_or(s).trim();
    let s = s.strip_prefix("帮我").unwrap_or(s);
    s.trim().to_ascii_lowercase()
}

/// Accept only a single application as the entire object. A compound instruction still needs actions.
pub fn only_open(goal: &str, bundle: &str) -> bool {
    if !studio_seams::task_guards::is_valid_bundle_id(bundle) {
        return false;
    }
    let text = normalize(goal);
    let Some(rest) = ["打开", "启动", "切换到", "open ", "launch "]
        .iter()
        .find_map(|p| text.strip_prefix(p))
    else {
        return false;
    };
    let rest = rest.trim();
    let app = ["我电脑上的", "这台电脑上的", "电脑上的", "本机的", "我的"]
        .iter()
        .find_map(|p| rest.strip_prefix(p))
        .unwrap_or(rest)
        .trim();
    if app.is_empty() {
        return false;
    }
    if app.eq_ignore_ascii_case(bundle) {
        return true;
    }
    application_aliases(bundle).contains(&app)
}

fn application_aliases(bundle: &str) -> &'static [&'static str] {
    match bundle {
        "com.apple.Notes" => &["备忘录", "notes", "apple notes"],
        "com.apple.Safari" => &["safari", "浏览器", "苹果浏览器"],
        "com.google.Chrome" => &["chrome", "google chrome", "谷歌浏览器", "浏览器"],
        "com.apple.calculator" => &["计算器", "calculator"],
        "com.apple.TextEdit" => &["文本编辑", "textedit"],
        "org.mozilla.firefox" => &["firefox", "火狐浏览器", "浏览器"],
        "org.blenderfoundation.blender" => &["blender"],
        _ => &[],
    }
}

// Parse the object separately from its location. A conversational lead-in must
// not select another editor. Explicit destinations remain new task targets.
fn creation_prefix(goal: &str) -> Option<String> {
    let compact: String = normalize(goal)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let (i, verb) = ["新建", "创建", "新增"]
        .into_iter()
        .filter_map(|verb| compact.rfind(verb).map(|i| (i, verb)))
        .max()?;
    let rest = &compact[i + verb.len()..];
    let obj = ["一个", "一份", "一条", "个"]
        .iter()
        .find_map(|p| rest.strip_prefix(p))
        .unwrap_or(rest);
    let obj = obj.strip_prefix("空白").unwrap_or(obj);
    let suffix = ["文件", "文档", "笔记", "备忘录"]
        .iter()
        .find_map(|p| obj.strip_prefix(p))?;
    let suffix = suffix.trim_matches([
        '，', ',', '。', '！', '!', '？', '?', '吧', '呀', '啊', '哦', '呢', '哈', '啦',
    ]);
    (suffix.is_empty() || matches!(suffix, "谢谢" | "谢谢你" | "麻烦了" | "可以吗"))
        .then(|| compact[..i].to_owned())
}

fn names_application(prefix: &str, bundle: &str, name: &str) -> bool {
    [bundle, name]
        .into_iter()
        .chain(application_aliases(bundle).iter().copied())
        .any(|s| {
            let key: String = s
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>()
                .to_ascii_lowercase();
            !key.is_empty() && prefix.contains(&key)
        })
}

/// Without a named destination, adding a document refers to the verified current window.
/// An application hint inferred from the object (for example, "a note") is insufficient.
pub fn resume_creation(
    goal: &str,
    hint: Option<&str>,
    previous: Option<&WindowBinding>,
) -> Result<bool, String> {
    let Some(prefix) = creation_prefix(goal) else {
        return Ok(false);
    };
    if let Some(id) = hint {
        if names_application(&prefix, id, "")
            || crate::macos_driver::find_app_by_name(id)
                .is_ok_and(|app| names_application(&prefix, &app.bundle_id, &app.name))
        {
            if previous.is_some_and(|w| w.application.eq_ignore_ascii_case(id)) {
                return Ok(true);
            }
            if ["原先", "原来", "刚才", "之前", "上个", "上一"]
                .iter()
                .any(|k| prefix.contains(k))
            {
                return Err("desktop_resume_target_changed".into());
            }
            return Ok(false);
        }
    }
    // An unresolved named location must not fall back to the previous editor.
    let location = prefix
        .replace("现在", "")
        .replace("正在", "")
        .replace("应用", "程序");
    if let Some((_, place)) = location.rsplit_once(['在', '到', '用']) {
        if !place.is_empty()
            && ![
                "这", "那", "此", "当前", "里面", "上面", "原", "刚才", "先前", "之前",
            ]
            .iter()
            .any(|p| place.starts_with(p))
        {
            return Err("desktop_entry_uncertain".into());
        }
    }
    if ["另一个", "其他", "别的", "切换", "打开", "启动", "进入"]
        .iter()
        .any(|k| prefix.contains(k))
    {
        return Err("desktop_entry_uncertain".into());
    }
    Ok(true)
}

/// In-place creation is never permission to switch to an unrelated editor.
pub fn bound_creation(goal: &str) -> bool {
    creation_prefix(goal).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn k387_exact_open_cannot_close_an_edit() {
        let b = "com.apple.Notes";
        let relative_creation = |q: &str| resume_creation(q, None, None) == Ok(true);
        for goal in ["打开我电脑上的备忘录。", "请帮我打开备忘录", "open Notes"]
        {
            assert!(only_open(goal, b));
        }
        for goal in [
            "打开备忘录新建文件",
            "打开备忘录，再新建一条。",
            "不要打开备忘录",
            "打开备忘录里的日记",
            "打开我的浏览器",
            "在备忘录里面新建文件。",
        ] {
            assert!(!only_open(goal, b));
        }
        assert!(relative_creation("新建一个文件。"));
        assert!(relative_creation("新建文件。"));
        for text in [
            "那现在新建一个文件",
            "新建 一个文件",
            "新建一个文件吧",
            "现在就在这里新建一份空白文档呀",
        ] {
            assert!(relative_creation(text) && bound_creation(text));
        }
        assert!(bound_creation("在备忘录里面新建一个文件吧"));
        assert!(!relative_creation("打开文本编辑，新建一个文件"));
        for text in [
            "那就在这里新建一个文件。",
            "请在这里创建一条笔记",
            "然后，帮我再新建一个文档",
        ] {
            assert!(bound_creation(text) && relative_creation(text));
        }
        assert_eq!(
            resume_creation("在备忘录里面新建文件", Some(b), None),
            Ok(false)
        );
        assert!(!names_application("那就在这里", b, "Notes"));
        assert!(names_application("在编辑工具里", "app.x", "编辑工具"));
        for q in [
            "就在这新建一个文件",
            "在这个窗口里新建一个文件",
            "那就在这里帮我新建一个文件",
            "在这里新建一个文件，谢谢",
            "新建一份空白备忘录",
        ] {
            assert!(relative_creation(q) && bound_creation(q));
        }
        assert!(!relative_creation("在另一个程序新建文件"));
        assert!(!relative_creation("新建文件并发给他"));
    }
    #[test]
    fn k387_continuation_rejects_stale_front() {
        let mut w = ProcessIdentity {
            pid: 1,
            start_time_us: 2,
            window_id: 3,
            bundle_id: "com.apple.Notes".into(),
            epoch: 1,
            human_seq: 0,
        };
        let a = WindowBinding::from_owner(&w);
        let notes = Some("com.apple.Notes");
        assert_eq!(
            resume_creation("在文本编辑里新建一个文件", None, Some(&a)),
            Err("desktop_entry_uncertain".into())
        );
        assert_eq!(
            resume_creation(
                "在文本编辑里新建一个文件",
                Some("com.apple.TextEdit"),
                Some(&a)
            ),
            Ok(false)
        );
        assert_eq!(
            resume_creation("在原先的备忘录里新建一个文件", notes, Some(&a)),
            Ok(true)
        );
        assert_eq!(
            resume_creation("在原先的备忘录里新建一个文件", notes, None),
            Err("desktop_resume_target_changed".into())
        );
        assert_eq!(a.same_front(Some(&w)).unwrap(), "com.apple.Notes");
        assert!(a.same_front(None).is_err());
        w.window_id += 1;
        assert!(a.same_front(Some(&w)).is_err());
        w.window_id -= 1;
        w.start_time_us += 1;
        assert!(a.same_front(Some(&w)).is_err());
        w.start_time_us -= 1;
        w.bundle_id = "com.apple.Safari".into();
        assert!(a.same_front(Some(&w)).is_err());
    }
}
