use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::{KernelError, Result};
use crate::memory::{parse_yaml_frontmatter, redact_secrets, write_atomic_0600};
use crate::studio::RoleBot;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SkillStatus {
    Staged,
    Active,
    Disabled,
}

impl SkillStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Staged => "staged",
            Self::Active => "active",
            Self::Disabled => "disabled",
        }
    }

    pub fn from_str_checked(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "staged" => Ok(Self::Staged),
            "active" => Ok(Self::Active),
            "disabled" => Ok(Self::Disabled),
            other => Err(KernelError::StoreError(format!(
                "unknown skill status '{other}'"
            ))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillRecord {
    pub id: String,
    pub slug: String,
    pub title: String,
    pub version: String,
    pub status: SkillStatus,
    pub applies_to: Vec<String>,
    pub requires_tools: Vec<String>,
    pub secret_free: bool,
    pub body: String,
    pub rel_path: String,
}

fn parse_list(raw: &str) -> Vec<String> {
    raw.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .map(|s| s.trim().trim_matches(['"', '\'']).to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn sanitize_slug(raw: &str) -> String {
    let s: String = raw
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = s.trim_matches(['-', '_']);
    if trimmed.is_empty() {
        format!("skill-{}", &Uuid::new_v4().to_string()[..6])
    } else {
        trimmed.to_string()
    }
}

fn parse_skill_file(repo: &Path, path: &Path, raw: &str) -> Option<SkillRecord> {
    let fname = path.file_name()?.to_str()?;
    if fname == "REGISTRY.md" {
        return None;
    }
    let default_slug = path.file_stem()?.to_str()?.to_string();
    let (fm, body) = parse_yaml_frontmatter(raw);

    let mut id = format!(
        "SKL-{}",
        Uuid::new_v4().to_string()[..4].to_ascii_uppercase()
    );
    let mut slug = default_slug.clone();
    let mut title = default_slug;
    let mut version = "1.0.0".to_string();
    let mut status = SkillStatus::Staged;
    let mut applies_to = vec!["*".to_string()];
    let mut requires_tools = Vec::new();
    let mut secret_free = true;

    for (k, v) in fm {
        match k.as_str() {
            "id" => id = v.trim_matches(['"', '\'']).to_string(),
            "slug" => slug = sanitize_slug(v.trim_matches(['"', '\''])),
            "title" => title = v.trim_matches(['"', '\'']).to_string(),
            "version" => version = v.trim_matches(['"', '\'']).to_string(),
            "status" => {
                if let Ok(st) = SkillStatus::from_str_checked(&v) {
                    status = st;
                }
            }
            "applies_to" => {
                let parsed = parse_list(&v);
                if !parsed.is_empty() {
                    applies_to = parsed;
                }
            }
            "requires_tools" => requires_tools = parse_list(&v),
            "secret_free" => secret_free = v.trim() != "false",
            _ => {}
        }
    }

    let rel_path = path
        .strip_prefix(repo)
        .ok()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| format!(".studio/skills/{slug}.md"));

    Some(SkillRecord {
        id,
        slug,
        title,
        version,
        status,
        applies_to,
        requires_tools,
        secret_free,
        body,
        rel_path,
    })
}

fn render_skill_markdown(rec: &SkillRecord) -> String {
    format!(
        "---\nid: {}\nslug: {}\ntitle: {}\nversion: {}\nstatus: {}\napplies_to: [{}]\nrequires_tools: [{}]\nsecret_free: {}\n---\n\n{}\n",
        rec.id,
        rec.slug,
        rec.title,
        rec.version,
        rec.status.as_str(),
        rec.applies_to.join(", "),
        rec.requires_tools.join(", "),
        rec.secret_free,
        rec.body.trim_end()
    )
}

pub fn list_skills(repo: &Path) -> Vec<SkillRecord> {
    let dir = repo.join(".studio").join("skills");
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<_> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("md"))
        .collect();
    paths.sort();

    paths
        .into_iter()
        .filter_map(|p| {
            let raw = fs::read_to_string(&p).ok()?;
            parse_skill_file(repo, &p, &raw)
        })
        .collect()
}

pub fn load_active_skills_for_bot(repo: &Path, bot_id: &str) -> Vec<SkillRecord> {
    list_skills(repo)
        .into_iter()
        .filter(|s| {
            s.status == SkillStatus::Active
                && (s.applies_to.iter().any(|a| a == "*" || a == bot_id))
        })
        .collect()
}

fn refresh_registry(repo: &Path) -> Result<()> {
    let skills = list_skills(repo);
    let mut rows = String::from(
        "---\nid: SKILLS-REGISTRY\ntitle: 可移植技能库与安全审批生命周期（Shared Skills）\nstatus: active\n---\n\n# Shared Context · `Skills` 注册表与安全审批协议\n\n> 新导入或自学习技能默认处于 `staged`（禁用待审）状态，须人工点击批准方能生效。\n\n| Skill ID | 文件 | 名称 | 当前状态 | 适用 Coordinator |\n|---|---|---|---|---|\n",
    );
    for s in skills {
        let fname = format!("{}.md", s.slug);
        rows.push_str(&format!(
            "| `{}` | [{}](./{}) | {} | `{}` | `{}` |\n",
            s.id,
            fname,
            fname,
            s.title.replace('|', "/"),
            s.status.as_str(),
            s.applies_to.join(", ")
        ));
    }
    write_atomic_0600(
        &repo.join(".studio").join("skills").join("REGISTRY.md"),
        &rows,
    )
}

/// Imports a single `.md` skill file. Always strips secrets and forces `status: staged`.
pub fn import_skill_markdown(repo: &Path, raw_md: &str, source_label: &str) -> Result<SkillRecord> {
    let (redacted_md, _) = redact_secrets(raw_md);
    let (fm, body) = parse_yaml_frontmatter(&redacted_md);

    let mut id = format!(
        "SKL-{}",
        Uuid::new_v4().to_string()[..4].to_ascii_uppercase()
    );
    let mut slug = sanitize_slug(source_label);
    let mut title = format!("Imported Skill ({source_label})");
    let mut version = "1.0.0".to_string();
    let mut applies_to = vec!["*".to_string()];
    let mut requires_tools = Vec::new();

    for (k, v) in fm {
        match k.as_str() {
            "id" => id = v.trim_matches(['"', '\'']).to_string(),
            "slug" => slug = sanitize_slug(v.trim_matches(['"', '\''])),
            "title" => title = v.trim_matches(['"', '\'']).to_string(),
            "version" => version = v.trim_matches(['"', '\'']).to_string(),
            "applies_to" => {
                let list = parse_list(&v);
                if !list.is_empty() {
                    applies_to = list;
                }
            }
            "requires_tools" => requires_tools = parse_list(&v),
            _ => {}
        }
    }

    let rec = SkillRecord {
        id,
        slug: slug.clone(),
        title,
        version,
        status: SkillStatus::Staged, // security invariant: imports land staged/disabled
        applies_to,
        requires_tools,
        secret_free: true,
        body: body.trim().to_string(),
        rel_path: format!(".studio/skills/{slug}.md"),
    };

    let target = repo.join(&rec.rel_path);
    write_atomic_0600(&target, &render_skill_markdown(&rec))?;
    refresh_registry(repo)?;
    Ok(rec)
}

pub fn set_skill_status(repo: &Path, slug_or_id: &str, target: SkillStatus) -> Result<SkillRecord> {
    let skills = list_skills(repo);
    let mut found = skills
        .into_iter()
        .find(|s| s.slug == slug_or_id || s.id == slug_or_id)
        .ok_or_else(|| KernelError::NotFound(format!("skill '{slug_or_id}'")))?;
    found.status = target;
    let abs = repo.join(&found.rel_path);
    write_atomic_0600(&abs, &render_skill_markdown(&found))?;
    refresh_registry(repo)?;
    Ok(found)
}

pub fn deny_and_remove_staged_skill(repo: &Path, slug_or_id: &str) -> Result<bool> {
    let skills = list_skills(repo);
    let Some(found) = skills
        .into_iter()
        .find(|s| s.slug == slug_or_id || s.id == slug_or_id)
    else {
        return Ok(false);
    };
    if found.status != SkillStatus::Staged {
        return Err(KernelError::PolicyViolation(
            "only staged skills can be removed via deny".into(),
        ));
    }
    let abs = repo.join(&found.rel_path);
    if abs.exists() {
        fs::remove_file(&abs)
            .map_err(|e| KernelError::StoreError(format!("remove {}: {e}", abs.display())))?;
    }
    refresh_registry(repo)?;
    Ok(true)
}

fn strip_local_paths(text: &str) -> String {
    let mut out = String::new();
    for token in text.split_inclusive(char::is_whitespace) {
        let trimmed = token.trim_end();
        let ws = &token[trimmed.len()..];
        let lower = trimmed.to_ascii_lowercase();
        let is_abs_unix = trimmed.starts_with("/Users/") || trimmed.starts_with("/home/");
        let is_abs_win = lower.starts_with("c:\\") || lower.starts_with("d:\\");
        if is_abs_unix || is_abs_win {
            out.push_str("<local-path>");
            out.push_str(ws);
        } else {
            out.push_str(token);
        }
    }
    out
}

/// Exports a portable single-`.md` team package containing coordinators and active skills.
/// Guarantees zero inclusion of `.studio/memories`, chat transcripts, credentials, or host paths.
pub fn export_sanitized_team_package(repo: &Path, bots: &[RoleBot]) -> Result<String> {
    let skills: Vec<SkillRecord> = list_skills(repo)
        .into_iter()
        .filter(|s| s.status == SkillStatus::Active)
        .collect();

    let mut out = String::from(
        "---\npackage_format: agent-kernel-team-v1\nimports_land_staged: true\ncontains_memories: false\ncontains_credentials: false\ncoordinators:\n",
    );
    for bot in bots {
        let tagline = strip_local_paths(&bot.tagline).replace('\n', " ");
        out.push_str(&format!(
            "  - id: {}\n    name: {}\n    subtask_kind: {}\n    can_delegate: {}\n    tagline: {}\n",
            bot.id, bot.name, bot.subtask_kind, bot.can_delegate, tagline
        ));
    }
    out.push_str("skills:\n");
    for s in &skills {
        out.push_str(&format!(
            "  - id: {}\n    slug: {}\n    title: {}\n    applies_to: [{}]\n",
            s.id,
            s.slug,
            s.title,
            s.applies_to.join(", ")
        ));
    }
    out.push_str("---\n\n# Portable Team Playbook\n\n## Coordinators\n\n");
    for bot in bots {
        let clean_prompt = strip_local_paths(&bot.persona_prompt);
        out.push_str(&format!(
            "### {} (`{}`)\n- Role Kind: `{}` · `can_delegate={}`\n\n{}\n\n",
            bot.name, bot.id, bot.subtask_kind, bot.can_delegate, clean_prompt
        ));
    }
    if !skills.is_empty() {
        out.push_str("## Active Skills\n\n");
        for s in &skills {
            let clean_body = strip_local_paths(&s.body);
            out.push_str(&format!(
                "### {} (`{}`)\n\n{}\n\n",
                s.title, s.id, clean_body
            ));
        }
    }

    let (redacted, _) = redact_secrets(&out);
    Ok(redacted)
}
