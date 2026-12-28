use crate::acp_write_tools::{
    studio_prefixed_tool, DELETE, DESKTOP_TASK, EDIT, MOVE, RUN_COMMAND, WRITE,
};
use crate::live_adapters::{FileChangeProposal, WriteProposal};
use serde_json::Value;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use studio_seams::ReasoningEffort;

pub(crate) const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const CONTEXT_LINES: usize = 3;

pub const READ_ONLY_TURN: &str = "本轮只读，不能修改文件。请给出改好后的内容，不要重试写入。";
pub const NOT_APPROVED: &str = "这次写入没有获得批准，文件没有改动。不要换一种方式重试。";
pub const CHANGED_WHILE_WAITING: &str =
    "等待批准期间文件内容变了，这次写入已作废。请重新读取文件后再改。";

// RATIONALE: the reasons above are written for the model; the person needs the fact without the instruction.
pub fn told_to_the_person(reason: &str) -> &str {
    match reason {
        READ_ONLY_TURN => "本轮只读，文件没有改动。",
        NOT_APPROVED => "没有获得批准，文件没有改动。",
        CHANGED_WHILE_WAITING => "等待批准期间文件内容变了，这次写入已作废。",
        other => other,
    }
}

// Security invariant: only file tools exist, every write asks Studio first, and settings, hooks and MCP servers from the project or the user are ignored.
pub const LAUNCH_ARGS: [&str; 15] = [
    "-p",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--include-partial-messages",
    "--verbose",
    "--permission-prompt-tool",
    "stdio",
    "--restricted",
    "--strict-mcp-config",
    "--permission-mode",
    "manual",
    "--tools",
    "Read,Grep,Glob,Edit,Write",
];

pub fn selection_args(model_id: &str, effort: ReasoningEffort) -> Vec<String> {
    vec![
        format!("--model={model_id}"),
        format!("--effort={}", effort.as_str()),
    ]
}

pub fn confirmed_model(requested: &str, reported: &str) -> String {
    let dated = reported
        .strip_prefix(requested)
        .and_then(|rest| rest.strip_prefix('-'))
        .is_some_and(|d| d.len() == 8 && d.bytes().all(|b| b.is_ascii_digit()));
    // RATIONALE: a short name such as sonnet and a dated snapshot are the same choice; any other name stays as reported so the receipt check can refuse it.
    let alias = !requested.is_empty()
        && !requested.starts_with("claude-")
        && reported.starts_with(&format!("claude-{requested}-"));
    if dated || alias {
        requested.to_string()
    } else {
        reported.to_string()
    }
}

/// Returns `true` when `request` is a Claude `can_use_tool` control request targeting one of
/// Studio's mounted MCP tools (`mcp__studio__*`).
pub fn is_studio_mcp_tool_request(request: &Value) -> bool {
    request.get("subtype").and_then(Value::as_str) == Some("can_use_tool")
        && request
            .get("tool_name")
            .and_then(Value::as_str)
            .is_some_and(|name| {
                name.starts_with("mcp__studio__") && studio_prefixed_tool(name).is_some()
            })
}

pub fn write_proposal(request: &Value, needs_person: bool) -> Result<WriteProposal, &'static str> {
    let text = |key: &str| {
        request
            .pointer(&format!("/input/{key}"))
            .and_then(Value::as_str)
    };
    if request.get("subtype").and_then(Value::as_str) != Some("can_use_tool") {
        return Err("Studio 不支持这种请求。");
    }
    // Security invariant: Claude marks settings, git and tool-configuration files as sensitive, and only a person may allow those.
    if !needs_person
        && request.get("decision_reason_type").and_then(Value::as_str) == Some("safetyCheck")
    {
        return Err("这是敏感文件，自动模式下不能修改。需要时请用户改用询问模式。");
    }
    let tool = request.get("tool_name").and_then(Value::as_str);

    // Support Studio's mounted `mcp__studio__*` MCP tools alongside built-in Edit/Write.
    if let Some(studio_name) = tool
        .filter(|t| t.starts_with("mcp__studio__"))
        .and_then(studio_prefixed_tool)
    {
        return match studio_name {
            EDIT | WRITE => {
                let raw = text("path")
                    .or_else(|| text("file_path"))
                    .ok_or("缺少文件路径。")?;
                let path = Path::new(raw);
                if !path.is_absolute() {
                    return Err("请使用完整的文件路径。");
                }
                let before = read_text(path)?;
                let after = if studio_name == WRITE {
                    text("content").ok_or("缺少文件内容。")?.to_string()
                } else {
                    let old = text("old_string").ok_or("缺少要替换的原文。")?;
                    let new = text("new_string").ok_or("缺少替换后的内容。")?;
                    let all = request
                        .pointer("/input/replace_all")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    edited(before.as_deref(), old, new, all)?
                };
                let (kind, diff) = match before {
                    None => ("add", after),
                    Some(before) => ("update", unified_diff(&before, &after)),
                };
                Ok(WriteProposal::Files {
                    changes: vec![FileChangeProposal {
                        path: raw.to_string(),
                        kind: kind.to_string(),
                        move_path: None,
                        diff,
                        new_line_ends: false,
                    }],
                })
            }
            DELETE => {
                let raw = text("path").ok_or("缺少文件路径。")?;
                if !Path::new(raw).is_absolute() {
                    return Err("请使用完整的文件路径。");
                }
                Ok(WriteProposal::Files {
                    changes: vec![FileChangeProposal {
                        path: raw.to_string(),
                        kind: "delete".to_string(),
                        move_path: None,
                        diff: String::new(),
                        new_line_ends: false,
                    }],
                })
            }
            MOVE => {
                let from = text("from_path").ok_or("缺少源文件路径。")?;
                let to = text("to_path").ok_or("缺少目标文件路径。")?;
                if !Path::new(from).is_absolute() || !Path::new(to).is_absolute() {
                    return Err("请使用完整的文件路径。");
                }
                Ok(WriteProposal::Files {
                    changes: vec![FileChangeProposal {
                        path: from.to_string(),
                        kind: "move".to_string(),
                        move_path: Some(to.to_string()),
                        diff: String::new(),
                        new_line_ends: false,
                    }],
                })
            }
            RUN_COMMAND => {
                let command = text("command")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or("缺少要执行的命令。")?;
                let cwd = text("cwd").unwrap_or("").to_string();
                Ok(WriteProposal::Command {
                    command: command.to_string(),
                    cwd,
                    reason: None,
                })
            }
            DESKTOP_TASK => {
                let target = text("target")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or("缺少桌面目标。")?;
                let goal = text("goal")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or("缺少桌面目标说明。")?;
                Ok(WriteProposal::Command {
                    command: format!("desktop_task:{target}"),
                    cwd: String::new(),
                    reason: Some(goal.to_string()),
                })
            }
            _ => Err("只能用 Studio 允许的工具修改项目。"),
        };
    }

    if !matches!(tool, Some("Edit" | "Write")) {
        return Err("只能用 Edit 或 Write 修改项目里的文件。");
    }
    let raw = text("file_path").ok_or("缺少文件路径。")?;
    let path = Path::new(raw);
    if !path.is_absolute() {
        return Err("请使用完整的文件路径。");
    }
    let before = read_text(path)?;
    let after = if tool == Some("Write") {
        text("content").ok_or("缺少文件内容。")?.to_string()
    } else {
        let old = text("old_string").ok_or("缺少要替换的原文。")?;
        let new = text("new_string").ok_or("缺少替换后的内容。")?;
        let all = request
            .pointer("/input/replace_all")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        edited(before.as_deref(), old, new, all)?
    };
    let (kind, diff) = match before {
        None => ("add", after),
        Some(before) => ("update", unified_diff(&before, &after)),
    };
    Ok(WriteProposal::Files {
        changes: vec![FileChangeProposal {
            path: raw.to_string(),
            kind: kind.to_string(),
            move_path: None,
            diff,
            new_line_ends: false,
        }],
    })
}

fn read_text(path: &Path) -> Result<Option<String>, &'static str> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("读不到这个文件，没有修改。"),
    };
    if !meta.is_file() {
        return Err("这个路径不是普通文件。");
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err("文件超过 2 MB，无法给用户展示差异，没有修改。");
    }
    let bytes = fs::read(path).map_err(|_| "读不到这个文件，没有修改。")?;
    let text = String::from_utf8(bytes).map_err(|_| "这不是 UTF-8 文本文件，没有修改。")?;
    Ok(Some(text.replace("\r\n", "\n")))
}

pub(crate) fn edited(
    before: Option<&str>,
    old: &str,
    new: &str,
    all: bool,
) -> Result<String, &'static str> {
    let Some(before) = before else {
        return if old.is_empty() {
            Ok(new.to_string())
        } else {
            Err("文件不存在，没有修改。")
        };
    };
    if old.is_empty() {
        return if before.trim().is_empty() {
            Ok(new.to_string())
        } else {
            Err("要替换的原文是空的，没有修改。")
        };
    }
    match before.matches(old).count() {
        0 => Err("文件里找不到要替换的原文，没有修改。请重新读取文件，逐字照抄原文。"),
        1 => Ok(before.replacen(old, new, 1)),
        _ if all => Ok(before.replace(old, new)),
        _ => Err("要替换的原文在文件里出现多次，没有修改。请多带几行上下文。"),
    }
}

pub(crate) fn unified_diff(before: &str, after: &str) -> String {
    let old: Vec<&str> = before.split('\n').collect();
    let new: Vec<&str> = after.split('\n').collect();
    let same = |(a, b): &(&&str, &&str)| a == b;
    let head = old.iter().zip(&new).take_while(same).count();
    let room = old.len().min(new.len()) - head;
    let tail = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(room)
        .take_while(same)
        .count();
    let start = head.saturating_sub(CONTEXT_LINES);
    let after_ctx = tail.min(CONTEXT_LINES);
    let (old_end, new_end) = (old.len() - tail, new.len() - tail);
    let mut out = vec![format!(
        "@@ -{},{} +{},{} @@",
        start + 1,
        old_end + after_ctx - start,
        start + 1,
        new_end + after_ctx - start
    )];
    let mut push = |mark: char, lines: &[&str]| {
        out.extend(lines.iter().map(|l| format!("{mark}{l}")));
    };
    push(' ', &old[start..head]);
    push('-', &old[head..old_end]);
    push('+', &new[head..new_end]);
    push(' ', &old[old_end..old_end + after_ctx]);
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;

    fn dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sn-claude-{tag}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn ask(tool: &str, input: &Value) -> Value {
        json!({"subtype": "can_use_tool", "tool_name": tool, "input": input})
    }

    fn shown(request: &Value) -> (String, String) {
        match write_proposal(request, true).unwrap() {
            WriteProposal::Files { changes } => (changes[0].kind.clone(), changes[0].diff.clone()),
            WriteProposal::Command { .. } => panic!("not a file change"),
        }
    }

    #[test]
    fn contract_claude_writes_positive_shows_the_exact_change() {
        let dir = dir("shown");
        let file = dir.join("中文 a.txt");
        fs::write(&file, "1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9\r\n").unwrap();
        let edit = json!({"file_path": file, "old_string": "5\n", "new_string": "five\n5b\n"});
        let (kind, diff) = shown(&ask("Edit", &edit));
        assert_eq!(kind, "update");
        assert_eq!(
            diff,
            "@@ -2,7 +2,8 @@\n 2\n 3\n 4\n-5\n+five\n+5b\n 6\n 7\n 8"
        );
        let fresh = json!({"file_path": dir.join("new.txt"), "content": "hi\n"});
        assert_eq!(shown(&ask("Write", &fresh)), ("add".into(), "hi\n".into()));
        fs::write(&file, "x\ny\nx").unwrap();
        let all =
            json!({"file_path": file, "old_string": "x", "new_string": "z", "replace_all": true});
        assert_eq!(
            shown(&ask("Edit", &all)).1,
            "@@ -1,3 +1,3 @@\n-x\n-y\n-x\n+z\n+y\n+z"
        );
        let whole = json!({"file_path": file, "content": "x\ny\nx\n"});
        assert_eq!(
            shown(&ask("Write", &whole)).1,
            "@@ -1,3 +1,4 @@\n x\n y\n x\n+"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn contract_claude_writes_negative_refuses_what_it_cannot_show() {
        let dir = dir("refused");
        let file = dir.join("a.txt");
        fs::write(&file, "x\nx\n").unwrap();
        let binary = dir.join("b.bin");
        fs::write(&binary, [0xff, 0xfe, 0x00]).unwrap();
        let big = dir.join("big.txt");
        fs::write(&big, vec![b'a'; MAX_FILE_BYTES as usize + 1]).unwrap();
        let edit = |old: &str| json!({"file_path": file, "old_string": old, "new_string": "y"});
        let refused = [
            ask("Edit", &edit("x")),
            ask("Edit", &edit("missing")),
            ask("Edit", &edit("")),
            ask(
                "Edit",
                &json!({"file_path": dir.join("no"), "old_string": "a", "new_string": "b"}),
            ),
            ask("Write", &json!({"file_path": "a.txt", "content": "y"})),
            ask("Write", &json!({"file_path": dir, "content": "y"})),
            ask("Write", &json!({"file_path": binary, "content": "y"})),
            ask("Write", &json!({"file_path": big, "content": "y"})),
            ask("Write", &json!({"file_path": file})),
            ask("Bash", &json!({"command": "touch a"})),
            ask("NotebookEdit", &json!({"file_path": file, "content": "y"})),
            json!({"subtype": "hook_callback", "tool_name": "Write", "input": {"file_path": file, "content": "y"}}),
        ];
        for request in refused {
            assert!(write_proposal(&request, true).is_err(), "{request}");
        }
        let mut sensitive = ask("Write", &json!({"file_path": file, "content": "y"}));
        assert!(write_proposal(&sensitive, false).is_ok());
        sensitive["decision_reason_type"] = json!("safetyCheck");
        assert!(write_proposal(&sensitive, false).is_err());
        assert!(write_proposal(&sensitive, true).is_ok());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn contract_claude_writes_positive_launch_ignores_outside_settings() {
        let has = |arg: &str| LAUNCH_ARGS.contains(&arg);
        assert!(has("--restricted") && has("--strict-mcp-config") && has("manual"));
        assert!(!LAUNCH_ARGS.iter().any(|a| a.contains("Bash")));
        assert_eq!(
            selection_args("claude-opus-5-5", ReasoningEffort::Max),
            ["--model=claude-opus-5-5", "--effort=max"]
        );
        for reported in ["claude-haiku-4-5", "claude-haiku-4-5-20251001"] {
            assert_eq!(
                confirmed_model("claude-haiku-4-5", reported),
                "claude-haiku-4-5"
            );
        }
        assert_eq!(confirmed_model("sonnet", "claude-sonnet-5-5"), "sonnet");
    }

    #[test]
    fn contract_claude_writes_negative_another_model_is_never_confirmed() {
        for (asked, reported) in [
            ("claude-opus-5-5", "claude-sonnet-5-5"),
            ("claude-opus-5", "claude-opus-5-5"),
            ("claude-opus-5", "claude-opus-5-2025100"),
            ("sonnet", "claude-opus-5-5"),
            ("", "claude-opus-5-5"),
        ] {
            assert_eq!(confirmed_model(asked, reported), reported);
        }
    }
}
