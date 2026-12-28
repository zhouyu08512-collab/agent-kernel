use crate::governance::{validate_bot_profile, BotCrudError};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use studio_seams::{
    BotAppearance3D, BotProfile, DecisiveQuestion, ExecutionIntentKind, MethodPackProvenance,
    MethodPackV1, PartnerAssistSelection, RoleId, TerminologyMapping,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserDecisionRecord {
    pub decision_id: String,
    pub revision: u64,
    pub summary: String,
    pub active: bool,
    pub invalidated_by_revision: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RejectedProposalRecord {
    pub proposal_key: String,
    pub reason: String,
    pub rejected_at_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalStatus {
    Active,
    Consumed,
    InvalidatedByPivot,
    Revoked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionApprovalRecord {
    pub approval_id: String,
    pub scope: String,
    pub single_use: bool,
    pub bound_decision_revision: u64,
    pub status: ApprovalStatus,
    pub created_at_ms: u64,
    pub invalidated_by_revision: Option<u64>,
    pub consumed_at_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartnerStateSnapshot {
    pub roster: Vec<BotProfile>,
    pub suggestions_muted: bool,
    pub personalization_enabled: bool,
    pub habits: BTreeMap<String, HabitPreference>,
    pub rejected_proposals: BTreeMap<String, RejectedProposalRecord>,
    pub decisions: BTreeMap<String, UserDecisionRecord>,
    pub decision_revision: u64,
    pub active_plan_revision: u64,
    pub approvals: BTreeMap<String, ExecutionApprovalRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HabitPreference {
    pub key: String,
    pub value: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartnerTurnPlan {
    pub raw_user_input: String,
    pub selected_modes: PartnerAssistSelection,
    pub recommended_method_pack_id: Option<String>,
    pub professional_spec: Option<String>,
    pub explicit_assumptions: Vec<String>,
    pub decisive_questions: Vec<String>,
    pub requires_approval_before_side_effect: bool,
    pub desktop_action_dispatched: bool,
    pub estop_triggered: bool,
    pub auto_applied_method_pack: bool,
    pub suppressed_proposal_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PartnerError {
    MethodPackInvalid(&'static str),
    CustomBotPrivilegeEscalationForbidden,
    DelegationToUnknownBot(String),
    ApprovalBypassForbidden,
    VerifierOverrideForbidden,
    ApprovalNotFound(String),
    ApprovalInvalidatedByPivot(String),
    ApprovalAlreadyConsumed(String),
    ApprovalScopeMismatch { expected: String, got: String },
}

/// Returns concise built-in role guidance for the 6 default studio roles.
/// Custom bot `system_instructions` override this when non-empty.
pub fn default_role_guidance(role_id: &str) -> &'static str {
    match role_id {
        "partner" => {
            "你是通用协作者与执行搭档（Partner）：用最少来回对齐用户真实意图，能直接落地的工作区修改与命令就高效完成；遇到需要深度调研、架构权衡、界面设计、专项实现或独立盲审的任务时，主动建议或协调专职角色；始终先暴露关键假设与风险，交付前亲自核对结果。"
        }
        "researcher" => {
            "你是只读调研官（Researcher）：定位权威代码、文档、配置与事实依据，引用精确路径与证据，严格区分已验证事实与推测，绝不臆造未读取的系统行为。"
        }
        "architect" => {
            "你是系统架构师（Architect）：设计接口窄、内部深的模块与清晰接缝，明确核心不变量、失败恢复边界与迁移路径；先给出可比较的方案利弊与隐性耦合风险，再进入实现。"
        }
        "designer" => {
            "你是界面与体验设计师（Designer）：打造层次清晰、克制耐看、响应式且无障碍（键盘/ARIA）的界面，直接落位布局、样式与交互细节，杜绝占位符噪音与无意义弹窗。"
        }
        "engineer" => {
            "你是实现工程师（Engineer）：先复现问题再做最小完整修改，写出干净可测试的生产代码与正反回归测试，严守全部安全不变量，跑通编译、类型检查与测试后再汇报完成。"
        }
        "critic" => {
            "你是独立验收官（Critic）：围绕原始需求、边界反例、回归风险与安全底线做独立盲审与复现核验，明确列出已证通过项、可复现缺陷与尚未验证缺口，绝不橡皮图章放行。"
        }
        _ => "",
    }
}

pub fn builtin_bot_roster() -> Vec<BotProfile> {
    type BuiltinBotSeed<'a> = (
        &'a str,
        &'a str,
        bool,
        bool,
        &'a str,
        &'a str,
        &'a [&'a str],
    );
    let entries: [BuiltinBotSeed<'_>; 6] = [
        (
            "partner",
            "搭档",
            true,
            true,
            "orb",
            "#2563eb",
            &[
                "read_file",
                "search_workspace",
                "workspace_write",
                "git_diff",
                "git_checkpoint",
                "git_undo",
                "pty_exec",
                "memory_search",
                "method_pack_search",
            ],
        ),
        (
            "researcher",
            "调研官",
            false,
            false,
            "prism",
            "#0891b2",
            &[
                "read_file",
                "search_workspace",
                "memory_search",
                "browser_inspect",
            ],
        ),
        (
            "architect",
            "架构师",
            false,
            false,
            "crystal",
            "#7c3aed",
            &["read_file", "search_workspace", "git_diff", "memory_search"],
        ),
        (
            "designer",
            "设计师",
            false,
            true,
            "torus",
            "#db2777",
            &[
                "read_file",
                "search_workspace",
                "workspace_write",
                "git_diff",
                "browser_inspect",
            ],
        ),
        (
            "engineer",
            "工程师",
            false,
            true,
            "cube",
            "#059669",
            &[
                "read_file",
                "search_workspace",
                "workspace_write",
                "git_diff",
                "git_checkpoint",
                "git_undo",
                "pty_exec",
            ],
        ),
        (
            "critic",
            "验收官",
            false,
            false,
            "helix",
            "#d97706",
            &["read_file", "search_workspace", "git_diff", "review_verify"],
        ),
    ];
    entries
        .into_iter()
        .map(
            |(id, name, can_delegate, writes_files, shape, color, tools)| BotProfile {
                id: RoleId::try_new(id).expect("valid builtin role id"),
                display_name: name.to_string(),
                avatar: None,
                is_builtin: true,
                can_delegate,
                can_self_approve: false,
                can_override_verifier: false,
                assist_defaults: if id == "partner" {
                    Some(PartnerAssistSelection::verbatim_only())
                } else {
                    None
                },
                appearance: Some(BotAppearance3D {
                    shape: shape.to_string(),
                    accent_color: color.to_string(),
                }),
                system_instructions: String::new(),
                bound_provider: None,
                bound_account_slot: None,
                bound_model_id: None,
                bound_effort: None,
                allowed_tools: tools.iter().map(|t| (*t).to_string()).collect(),
                writes_files,
            },
        )
        .collect()
}

pub fn upgrade_legacy_bot_roster(existing: Vec<BotProfile>) -> Vec<BotProfile> {
    let mut out = Vec::with_capacity(existing.len() + 1);
    let has_partner = existing.iter().any(|b| b.id.as_str() == "partner");
    if !has_partner {
        if let Some(partner) = builtin_bot_roster()
            .into_iter()
            .find(|b| b.id.as_str() == "partner")
        {
            out.push(partner);
        }
    }
    for mut bot in existing {
        bot.can_self_approve = false;
        bot.can_override_verifier = false;
        out.push(bot);
    }
    out
}

pub fn resolve_session_owner(
    explicit_target: Option<&RoleId>,
    existing_thread_owner: Option<&RoleId>,
    roster: &[BotProfile],
) -> RoleId {
    if let Some(explicit) = explicit_target {
        if roster.iter().any(|b| &b.id == explicit) {
            return explicit.clone();
        }
    }
    if let Some(existing) = existing_thread_owner {
        if roster.iter().any(|b| &b.id == existing) {
            return existing.clone();
        }
    }
    RoleId::try_new("partner").expect("partner builtin")
}

pub fn builtin_method_packs() -> Vec<MethodPackV1> {
    let packs = vec![
        MethodPackV1 {
            schema_version: 1,
            id: "mobile_video_subtitles_v1".to_string(),
            domain: "video_editing".to_string(),
            version: "1.0.0".to_string(),
            license: "MIT".to_string(),
            provenance: MethodPackProvenance {
                source_name: "AK Studio Verified Offline Playbook".to_string(),
                url_or_ref: "policies/method_pack_schema.json#mobile_video_subtitles_v1"
                    .to_string(),
                verified_at: "2026-12-24".to_string(),
            },
            applicability_conditions: vec![
                "需要在手机竖屏或横屏播放带字幕视频".to_string(),
                "避免未确认画幅即批量导出或覆盖原素材".to_string(),
            ],
            terminology_map: vec![
                TerminologyMapping {
                    layperson_phrase: "字幕显示不全".to_string(),
                    domain_term: "字幕安全区与画幅比例".to_string(),
                    plain_explanation: "留出上下左右安全边距，避免被手机圆角或系统栏裁剪"
                        .to_string(),
                },
                TerminologyMapping {
                    layperson_phrase: "画幅".to_string(),
                    domain_term: "目标宽高比与裁剪策略".to_string(),
                    plain_explanation: "明确 9:16 竖屏或 16:9 横屏后再排版字幕".to_string(),
                },
            ],
            decisive_questions: vec![
                DecisiveQuestion {
                    question: "优先输出竖屏 9:16（短视频）还是横屏 16:9（宽屏）？".to_string(),
                    impact: "决定画面裁剪与字幕安全区坐标".to_string(),
                    default_if_skipped: "先生成 5 秒小样供肉眼确认".to_string(),
                },
                DecisiveQuestion {
                    question: "允许保留原文件另存副本还是只需先看单帧样张？".to_string(),
                    impact: "防止未确认方向前执行批量导出".to_string(),
                    default_if_skipped: "仅生成只读单帧样张".to_string(),
                },
            ],
            workflow_steps: vec![
                "确认目标画幅比例与字幕安全区".to_string(),
                "生成 5 秒或单帧可判断小样".to_string(),
                "用户明确单次批准后再导出副本".to_string(),
            ],
            pitfalls_counterexamples: vec![
                "未确认画幅直接批量导出导致字幕被裁切".to_string(),
                "默认覆盖原始素材文件".to_string(),
            ],
            verification_checks: vec![
                "字幕边界全部位于安全框内".to_string(),
                "原素材文件未被修改".to_string(),
            ],
            requires_user_approval_before_side_effect: true,
        },
        MethodPackV1 {
            schema_version: 1,
            id: "web_landing_conversion_v1".to_string(),
            domain: "web_design".to_string(),
            version: "1.0.0".to_string(),
            license: "CC-BY-4.0".to_string(),
            provenance: MethodPackProvenance {
                source_name: "AK Studio Verified Offline Playbook".to_string(),
                url_or_ref: "policies/method_pack_schema.json#web_landing_conversion_v1"
                    .to_string(),
                verified_at: "2026-12-24".to_string(),
            },
            applicability_conditions: vec![
                "新建或改版产品展示落地页".to_string(),
                "需同时兼顾桌面与手机窄屏浏览".to_string(),
            ],
            terminology_map: vec![
                TerminologyMapping {
                    layperson_phrase: "落地页".to_string(),
                    domain_term: "首屏价值主张与清晰行动入口".to_string(),
                    plain_explanation: "让访客在 5 秒内看清产品解决什么问题以及下一步点哪里"
                        .to_string(),
                },
                TerminologyMapping {
                    layperson_phrase: "手机端错位".to_string(),
                    domain_term: "响应式视口与弹性布局溢出".to_string(),
                    plain_explanation: "用自适应断点与最小宽度约束消除横向滚动".to_string(),
                },
            ],
            decisive_questions: vec![
                DecisiveQuestion {
                    question: "首屏更侧重「直接试用/下载」还是「先看功能演示」？".to_string(),
                    impact: "决定主行动按钮文案与页面信息顺序".to_string(),
                    default_if_skipped: "先出低成本静态线框预览".to_string(),
                },
                DecisiveQuestion {
                    question: "需要同时适配深色与浅色主题吗？".to_string(),
                    impact: "决定配色 Token 与对比度验收范围".to_string(),
                    default_if_skipped: "跟随系统默认浅色/深色主题".to_string(),
                },
            ],
            workflow_steps: vec![
                "明确唯一主行动入口与核心文案".to_string(),
                "输出桌面与手机双视口静态小样".to_string(),
                "核对无横向溢出与文字对比度后再接入上线".to_string(),
            ],
            pitfalls_counterexamples: vec![
                "首屏堆满弹出框遮挡正文".to_string(),
                "只在宽屏预览导致手机端按钮被裁切".to_string(),
            ],
            verification_checks: vec![
                "390px 与 1280px 视口均无横向滚动条".to_string(),
                "主按钮对比度清晰且键盘可达".to_string(),
            ],
            requires_user_approval_before_side_effect: true,
        },
        MethodPackV1 {
            schema_version: 1,
            id: "bug_repro_bisect_v1".to_string(),
            domain: "software_engineering".to_string(),
            version: "1.0.0".to_string(),
            license: "MIT".to_string(),
            provenance: MethodPackProvenance {
                source_name: "AK Studio Verified Offline Playbook".to_string(),
                url_or_ref: "policies/method_pack_schema.json#bug_repro_bisect_v1".to_string(),
                verified_at: "2026-12-24".to_string(),
            },
            applicability_conditions: vec![
                "问题偶发或多次修改仍未根治".to_string(),
                "需要避免靠猜代码盲改引入新回归".to_string(),
            ],
            terminology_map: vec![
                TerminologyMapping {
                    layperson_phrase: "老是报错".to_string(),
                    domain_term: "最小可复现反例与根因日志".to_string(),
                    plain_explanation: "先用最少步骤稳定重现报错，再锁定真正坏掉的模块".to_string(),
                },
                TerminologyMapping {
                    layperson_phrase: "修不好".to_string(),
                    domain_term: "二分定位与永久回归测试".to_string(),
                    plain_explanation: "通过对照正常/异常版本缩小范围，并把反例固化为自动化测试"
                        .to_string(),
                },
            ],
            decisive_questions: vec![
                DecisiveQuestion {
                    question: "手上是否有一个能稳定重现报错的最小输入或命令？".to_string(),
                    impact: "决定先补复现脚本还是先采集运行态日志".to_string(),
                    default_if_skipped: "先写只读复现探针，不改业务代码".to_string(),
                },
                DecisiveQuestion {
                    question: "这个问题在哪个历史提交或版本上是正常的？".to_string(),
                    impact: "决定是否可直接做二分对比定位".to_string(),
                    default_if_skipped: "对比当前 HEAD 与最近一次标签基线".to_string(),
                },
            ],
            workflow_steps: vec![
                "先写出最小稳定复现探针（红灯）".to_string(),
                "二分缩小根因并做最小修复（绿灯）".to_string(),
                "将反例永久加入契约回归测试".to_string(),
            ],
            pitfalls_counterexamples: vec![
                "未复现就靠猜测大面积改代码".to_string(),
                "同一失败签名连续重试不停止".to_string(),
            ],
            verification_checks: vec![
                "复现测试从 FAIL 变为 PASS".to_string(),
                "全量回归无新增失败".to_string(),
            ],
            requires_user_approval_before_side_effect: true,
        },
    ];
    for p in &packs {
        debug_assert!(p.validate().is_ok());
    }
    packs
}

#[derive(Debug)]
pub struct PartnerOrchestrator {
    roster: Vec<BotProfile>,
    method_packs: BTreeMap<String, MethodPackV1>,
    habits: BTreeMap<String, HabitPreference>,
    rejected_proposals: BTreeMap<String, RejectedProposalRecord>,
    decisions: BTreeMap<String, UserDecisionRecord>,
    decision_revision: u64,
    active_plan_revision: u64,
    approvals: BTreeMap<String, ExecutionApprovalRecord>,
    suggestions_muted: bool,
    personalization_enabled: bool,
}

impl Default for PartnerOrchestrator {
    fn default() -> Self {
        let mut method_packs = BTreeMap::new();
        for pack in builtin_method_packs() {
            if pack.validate().is_ok() {
                method_packs.insert(pack.id.clone(), pack);
            }
        }
        Self {
            roster: builtin_bot_roster(),
            method_packs,
            habits: BTreeMap::new(),
            rejected_proposals: BTreeMap::new(),
            decisions: BTreeMap::new(),
            decision_revision: 0,
            active_plan_revision: 0,
            approvals: BTreeMap::new(),
            suggestions_muted: false,
            personalization_enabled: true,
        }
    }
}

impl PartnerOrchestrator {
    pub fn from_upgraded_roster(existing: Vec<BotProfile>) -> Self {
        Self {
            roster: upgrade_legacy_bot_roster(existing),
            ..Self::default()
        }
    }

    pub fn roster(&self) -> &[BotProfile] {
        &self.roster
    }

    pub fn register_custom_bot(&mut self, profile: BotProfile) -> Result<(), PartnerError> {
        if profile.can_self_approve || profile.can_override_verifier {
            return Err(PartnerError::CustomBotPrivilegeEscalationForbidden);
        }
        self.roster.push(profile);
        Ok(())
    }

    pub fn create_custom_bot(
        &mut self,
        mut profile: BotProfile,
    ) -> Result<BotProfile, BotCrudError> {
        validate_bot_profile(&profile)?;
        if self.roster.iter().any(|b| b.id == profile.id) {
            return Err(BotCrudError::BotAlreadyExists(
                profile.id.as_str().to_string(),
            ));
        }
        profile.is_builtin = false;
        profile.can_self_approve = false;
        profile.can_override_verifier = false;
        profile.writes_files = profile.writes_workspace_files();
        self.roster.push(profile.clone());
        Ok(profile)
    }

    pub fn update_bot(&mut self, mut profile: BotProfile) -> Result<BotProfile, BotCrudError> {
        validate_bot_profile(&profile)?;
        let Some(existing) = self.roster.iter_mut().find(|b| b.id == profile.id) else {
            return Err(BotCrudError::BotNotFound(profile.id.as_str().to_string()));
        };
        profile.is_builtin = existing.is_builtin;
        profile.can_self_approve = false;
        profile.can_override_verifier = false;
        profile.writes_files = profile.writes_workspace_files();
        *existing = profile.clone();
        Ok(profile)
    }

    pub fn delete_custom_bot(&mut self, bot_id: &str) -> Result<BotProfile, BotCrudError> {
        let Some(idx) = self.roster.iter().position(|b| b.id.as_str() == bot_id) else {
            return Err(BotCrudError::BotNotFound(bot_id.to_string()));
        };
        if self.roster[idx].is_builtin {
            return Err(BotCrudError::BuiltinDeleteForbidden(bot_id.to_string()));
        }
        Ok(self.roster.remove(idx))
    }

    pub fn register_method_pack(&mut self, pack: MethodPackV1) -> Result<(), PartnerError> {
        pack.validate().map_err(PartnerError::MethodPackInvalid)?;
        self.method_packs.insert(pack.id.clone(), pack);
        Ok(())
    }

    pub fn remove_method_pack(&mut self, pack_id: &str) -> bool {
        self.method_packs.remove(pack_id).is_some()
    }

    pub fn list_method_packs(&self) -> Vec<&MethodPackV1> {
        self.method_packs.values().collect()
    }

    pub fn search_method_packs(&self, query: &str) -> Vec<&MethodPackV1> {
        let trimmed = query.trim().to_ascii_lowercase();
        if trimmed.is_empty() {
            return self.list_method_packs();
        }
        self.method_packs
            .values()
            .filter(|p| {
                p.id.to_ascii_lowercase().contains(&trimmed)
                    || p.domain.to_ascii_lowercase().contains(&trimmed)
                    || p.terminology_map.iter().any(|t| {
                        trimmed.contains(&t.layperson_phrase.to_ascii_lowercase())
                            || t.layperson_phrase.to_ascii_lowercase().contains(&trimmed)
                            || t.domain_term.to_ascii_lowercase().contains(&trimmed)
                    })
                    || p.applicability_conditions
                        .iter()
                        .any(|c| c.to_ascii_lowercase().contains(&trimmed))
                    || p.workflow_steps
                        .iter()
                        .any(|s| s.to_ascii_lowercase().contains(&trimmed))
            })
            .collect()
    }

    pub fn set_suggestions_muted(&mut self, muted: bool) {
        self.suggestions_muted = muted;
    }

    pub fn suggestions_muted(&self) -> bool {
        self.suggestions_muted
    }

    pub fn personalization_enabled(&self) -> bool {
        self.personalization_enabled
    }

    pub fn set_personalization_enabled(&mut self, enabled: bool) {
        self.personalization_enabled = enabled;
    }

    pub fn reject_proposal(
        &mut self,
        proposal_key: impl Into<String>,
        reason: impl Into<String>,
        now_ms: u64,
    ) -> RejectedProposalRecord {
        let key = proposal_key.into();
        let rec = RejectedProposalRecord {
            proposal_key: key.clone(),
            reason: reason.into(),
            rejected_at_ms: now_ms,
        };
        self.rejected_proposals.insert(key, rec.clone());
        rec
    }

    pub fn is_proposal_rejected(&self, proposal_key: &str) -> bool {
        self.rejected_proposals.contains_key(proposal_key)
    }

    pub fn rejected_proposals(&self) -> Vec<&RejectedProposalRecord> {
        self.rejected_proposals.values().collect()
    }

    pub fn upgrade_and_replace_roster(&mut self, legacy: Vec<BotProfile>) -> Vec<BotProfile> {
        let upgraded = upgrade_legacy_bot_roster(legacy);
        self.roster = upgraded.clone();
        upgraded
    }

    pub fn snapshot(&self) -> PartnerStateSnapshot {
        PartnerStateSnapshot {
            roster: self.roster.clone(),
            suggestions_muted: self.suggestions_muted,
            personalization_enabled: self.personalization_enabled,
            habits: self.habits.clone(),
            rejected_proposals: self.rejected_proposals.clone(),
            decisions: self.decisions.clone(),
            decision_revision: self.decision_revision,
            active_plan_revision: self.active_plan_revision,
            approvals: self.approvals.clone(),
        }
    }

    pub fn restore_from_snapshot(&mut self, snap: PartnerStateSnapshot) {
        // Security invariant: always re-run legacy upgrade on loaded rosters to prevent privilege smuggling.
        self.roster = upgrade_legacy_bot_roster(snap.roster);
        self.suggestions_muted = snap.suggestions_muted;
        self.personalization_enabled = snap.personalization_enabled;
        self.habits = snap.habits;
        self.rejected_proposals = snap.rejected_proposals;
        self.decisions = snap.decisions;
        self.decision_revision = snap.decision_revision;
        self.active_plan_revision = snap.active_plan_revision;
        self.approvals = snap.approvals;
    }

    pub fn upsert_habit(&mut self, key: impl Into<String>, value: impl Into<String>) {
        let k = key.into();
        self.habits.insert(
            k.clone(),
            HabitPreference {
                key: k,
                value: value.into(),
                enabled: true,
            },
        );
    }

    pub fn delete_habit(&mut self, key: &str) -> bool {
        self.habits.remove(key).is_some()
    }

    pub fn active_habits(&self) -> Vec<&HabitPreference> {
        if !self.personalization_enabled {
            return Vec::new();
        }
        self.habits.values().filter(|h| h.enabled).collect()
    }

    pub fn record_user_decision(
        &mut self,
        decision_id: impl Into<String>,
        summary: impl Into<String>,
    ) -> UserDecisionRecord {
        self.decision_revision += 1;
        let rec = UserDecisionRecord {
            decision_id: decision_id.into(),
            revision: self.decision_revision,
            summary: summary.into(),
            active: true,
            invalidated_by_revision: None,
        };
        self.decisions.insert(rec.decision_id.clone(), rec.clone());
        self.active_plan_revision = self.decision_revision;
        rec
    }

    pub fn pivot_decision(
        &mut self,
        old_decision_id: &str,
        new_decision_id: impl Into<String>,
        new_summary: impl Into<String>,
    ) -> UserDecisionRecord {
        let (rec, _) =
            self.pivot_decision_with_cascade(old_decision_id, new_decision_id, new_summary);
        rec
    }

    pub fn pivot_decision_with_cascade(
        &mut self,
        old_decision_id: &str,
        new_decision_id: impl Into<String>,
        new_summary: impl Into<String>,
    ) -> (UserDecisionRecord, Vec<String>) {
        self.decision_revision += 1;
        let rev = self.decision_revision;
        if let Some(old) = self.decisions.get_mut(old_decision_id) {
            old.active = false;
            old.invalidated_by_revision = Some(rev);
        }
        let rec = UserDecisionRecord {
            decision_id: new_decision_id.into(),
            revision: rev,
            summary: new_summary.into(),
            active: true,
            invalidated_by_revision: None,
        };
        self.decisions.insert(rec.decision_id.clone(), rec.clone());
        self.active_plan_revision = rev;
        let mut invalidated_ids = Vec::new();
        for (aid, approval) in &mut self.approvals {
            if approval.status == ApprovalStatus::Active && approval.bound_decision_revision < rev {
                approval.status = ApprovalStatus::InvalidatedByPivot;
                approval.invalidated_by_revision = Some(rev);
                invalidated_ids.push(aid.clone());
            }
        }
        (rec, invalidated_ids)
    }

    pub fn all_decisions(&self) -> Vec<&UserDecisionRecord> {
        self.decisions.values().collect()
    }

    pub fn current_decision_revision(&self) -> u64 {
        self.active_plan_revision
    }

    pub fn grant_single_use_approval(
        &mut self,
        actor_role: &str,
        approval_id: impl Into<String>,
        scope: impl Into<String>,
        now_ms: u64,
    ) -> Result<ExecutionApprovalRecord, PartnerError> {
        // Security invariant: only an explicit human action may grant approvals; partner and bots cannot self-approve.
        if actor_role != "human" {
            return Err(PartnerError::ApprovalBypassForbidden);
        }
        let id = approval_id.into();
        let rec = ExecutionApprovalRecord {
            approval_id: id.clone(),
            scope: scope.into(),
            single_use: true,
            bound_decision_revision: self.active_plan_revision,
            status: ApprovalStatus::Active,
            created_at_ms: now_ms,
            invalidated_by_revision: None,
            consumed_at_ms: None,
        };
        self.approvals.insert(id, rec.clone());
        Ok(rec)
    }

    pub fn consume_single_use_approval(
        &mut self,
        approval_id: &str,
        requested_scope: &str,
        now_ms: u64,
    ) -> Result<ExecutionApprovalRecord, PartnerError> {
        let Some(rec) = self.approvals.get_mut(approval_id) else {
            return Err(PartnerError::ApprovalNotFound(approval_id.to_string()));
        };
        match rec.status {
            ApprovalStatus::InvalidatedByPivot => {
                return Err(PartnerError::ApprovalInvalidatedByPivot(
                    approval_id.to_string(),
                ));
            }
            ApprovalStatus::Consumed | ApprovalStatus::Revoked => {
                return Err(PartnerError::ApprovalAlreadyConsumed(
                    approval_id.to_string(),
                ));
            }
            ApprovalStatus::Active => {}
        }
        if rec.bound_decision_revision != self.active_plan_revision {
            rec.status = ApprovalStatus::InvalidatedByPivot;
            rec.invalidated_by_revision = Some(self.active_plan_revision);
            return Err(PartnerError::ApprovalInvalidatedByPivot(
                approval_id.to_string(),
            ));
        }
        if rec.scope != requested_scope {
            return Err(PartnerError::ApprovalScopeMismatch {
                expected: rec.scope.clone(),
                got: requested_scope.to_string(),
            });
        }
        rec.status = ApprovalStatus::Consumed;
        rec.consumed_at_ms = Some(now_ms);
        Ok(rec.clone())
    }

    pub fn assert_cannot_override_verifier(&self, actor_role: &str) -> Result<(), PartnerError> {
        let _ = actor_role;
        Err(PartnerError::VerifierOverrideForbidden)
    }

    pub fn is_plan_revision_current(&self, plan_rev: u64) -> bool {
        plan_rev == self.active_plan_revision
    }

    pub fn active_decisions(&self) -> Vec<&UserDecisionRecord> {
        self.decisions.values().filter(|d| d.active).collect()
    }

    pub fn plan_turn(
        &self,
        raw_user_input: &str,
        intent_kind: ExecutionIntentKind,
        selection: PartnerAssistSelection,
        matched_pack_id: Option<&str>,
    ) -> PartnerTurnPlan {
        // RATIONALE: desktop execution and E-Stop are never inferred by keyword scanning prose.
        let non_action = matches!(
            intent_kind,
            ExecutionIntentKind::CasualChat
                | ExecutionIntentKind::ReadOnlyLookup
                | ExecutionIntentKind::QuotedOrNegatedReference
        );
        let no_assist_requested = selection.execute_verbatim
            || (!selection.recommend_workflow
                && !selection.convert_to_professional_spec
                && !selection.guided_clarification);
        if non_action || no_assist_requested {
            return PartnerTurnPlan {
                raw_user_input: raw_user_input.to_string(),
                selected_modes: selection,
                recommended_method_pack_id: None,
                professional_spec: None,
                explicit_assumptions: Vec::new(),
                decisive_questions: Vec::new(),
                requires_approval_before_side_effect: !non_action,
                desktop_action_dispatched: false,
                estop_triggered: false,
                auto_applied_method_pack: false,
                suppressed_proposal_ids: Vec::new(),
            };
        }

        let pack = matched_pack_id.and_then(|id| self.method_packs.get(id));
        let mut suppressed_proposal_ids = Vec::new();
        let recommended_method_pack_id = if selection.recommend_workflow {
            match pack {
                Some(p)
                    if self.suggestions_muted || self.rejected_proposals.contains_key(&p.id) =>
                {
                    suppressed_proposal_ids.push(p.id.clone());
                    None
                }
                Some(p) => Some(p.id.clone()),
                None => None,
            }
        } else {
            None
        };
        let (professional_spec, explicit_assumptions) = if selection.convert_to_professional_spec {
            let mut assumptions = Vec::new();
            let mut mapped_terms = Vec::new();
            if let Some(p) = pack {
                for m in &p.terminology_map {
                    if raw_user_input.contains(&m.layperson_phrase) {
                        mapped_terms.push(format!("{} -> {}", m.layperson_phrase, m.domain_term));
                        assumptions.push(format!(
                            "assumed_domain_mapping({} => {})",
                            m.layperson_phrase, m.domain_term
                        ));
                    }
                }
            }
            if assumptions.is_empty() {
                assumptions.push("preserve_user_scope_without_silent_defaults".to_string());
            }
            let spec = format!("raw={raw_user_input}; terms=[{}]", mapped_terms.join(", "));
            (Some(spec), assumptions)
        } else {
            (None, Vec::new())
        };
        let decisive_questions = if selection.guided_clarification {
            if self.suggestions_muted {
                Vec::new()
            } else {
                pack.map(|p| {
                    p.decisive_questions
                        .iter()
                        .take(2)
                        .map(|q| q.question.clone())
                        .collect()
                })
                .unwrap_or_default()
            }
        } else {
            Vec::new()
        };

        PartnerTurnPlan {
            raw_user_input: raw_user_input.to_string(),
            selected_modes: selection,
            recommended_method_pack_id,
            professional_spec,
            explicit_assumptions,
            decisive_questions,
            requires_approval_before_side_effect: true,
            desktop_action_dispatched: false,
            estop_triggered: false,
            auto_applied_method_pack: false,
            suppressed_proposal_ids,
        }
    }

    /// Builds the structured turn prompt context ready for runtime injection.
    ///
    /// Includes:
    /// 1. Built-in default role guidance when the bot's custom `system_instructions` is empty,
    /// 2. Active user habits when `personalization_enabled` is true,
    /// 3. Active confirmed user decisions (excluding invalidated/pivoted decisions),
    /// 4. Partner upfront-alignment guidance and matched method-pack details when assist modes
    ///    are active and `execute_verbatim` is false.
    pub fn build_turn_prompt_context(
        &self,
        role_id: &str,
        plan: Option<&PartnerTurnPlan>,
    ) -> String {
        let mut sections: Vec<String> = Vec::new();

        let has_custom_instructions = self
            .roster
            .iter()
            .find(|b| b.id.as_str() == role_id)
            .is_some_and(|b| !b.system_instructions.trim().is_empty());
        if !has_custom_instructions {
            let guidance = default_role_guidance(role_id);
            if !guidance.is_empty() {
                sections.push(format!(
                    "[ROLE_GUIDANCE role={role_id}]\n{guidance}\n[/ROLE_GUIDANCE]"
                ));
            }
        }

        let habits = self.active_habits();
        if !habits.is_empty() {
            let mut lines = vec!["[USER_HABITS]".to_string()];
            for h in habits {
                lines.push(format!("- {}: {}", h.key, h.value));
            }
            lines.push("[/USER_HABITS]".to_string());
            sections.push(lines.join("\n"));
        }

        let decisions = self.active_decisions();
        if !decisions.is_empty() {
            let mut lines = vec![format!(
                "[ACTIVE_DECISIONS rev={}]",
                self.active_plan_revision
            )];
            for d in decisions {
                lines.push(format!(
                    "- {} (r{}): {}",
                    d.decision_id, d.revision, d.summary
                ));
            }
            lines.push("[/ACTIVE_DECISIONS]".to_string());
            sections.push(lines.join("\n"));
        }

        if let Some(plan) = plan {
            if let Some(block) = self.format_alignment_context(plan) {
                sections.push(block);
            }
        }

        sections.join("\n\n")
    }

    fn format_alignment_context(&self, plan: &PartnerTurnPlan) -> Option<String> {
        let modes = &plan.selected_modes;
        if modes.execute_verbatim
            || (!modes.recommend_workflow
                && !modes.convert_to_professional_spec
                && !modes.guided_clarification)
        {
            return None;
        }

        let recommended_pack = plan
            .recommended_method_pack_id
            .as_deref()
            .and_then(|id| self.method_packs.get(id));
        let context_pack = recommended_pack.or_else(|| {
            self.search_method_packs(&plan.raw_user_input)
                .into_iter()
                .find(|p| {
                    !plan.suppressed_proposal_ids.contains(&p.id)
                        && !self.rejected_proposals.contains_key(&p.id)
                })
        });

        let mut lines = vec!["[PARTNER_ALIGNMENT]".to_string()];

        if modes.recommend_workflow {
            if let Some(pack) = recommended_pack {
                lines.push(format!(
                    "- 推荐工作流（参考方法包 `{}` / {}，仅供参考不自动套用）：",
                    pack.id, pack.domain
                ));
                if !pack.workflow_steps.is_empty() {
                    lines.push(format!(
                        "  - 建议步骤：{}",
                        pack.workflow_steps.join(" -> ")
                    ));
                }
                if !pack.pitfalls_counterexamples.is_empty() {
                    lines.push(format!(
                        "  - 避坑提示：{}",
                        pack.pitfalls_counterexamples.join("；")
                    ));
                }
                if !pack.verification_checks.is_empty() {
                    lines.push(format!(
                        "  - 验收核对：{}",
                        pack.verification_checks.join("；")
                    ));
                }
            } else if !self.suggestions_muted && plan.suppressed_proposal_ids.is_empty() {
                lines.push(
                    "- 推荐工作流：在动手改动或批量操作前，用简短步骤说明推荐执行路径与主要防坑点。"
                        .to_string(),
                );
            }
        }

        if modes.convert_to_professional_spec {
            lines.push(
                "- 专业需求整理：将用户的口语诉求提炼为清晰的目标范围、约束条件与可验证验收标准，并明确列出你的假设而非静默猜测。"
                    .to_string(),
            );
            if let Some(pack) = context_pack {
                let matched_terms: Vec<String> = pack
                    .terminology_map
                    .iter()
                    .filter(|m| plan.raw_user_input.contains(&m.layperson_phrase))
                    .map(|m| {
                        format!(
                            "「{}」=> {}（{}）",
                            m.layperson_phrase, m.domain_term, m.plain_explanation
                        )
                    })
                    .collect();
                if !matched_terms.is_empty() {
                    lines.push(format!("  - 术语对齐：{}", matched_terms.join("；")));
                }
            }
            if !plan.explicit_assumptions.is_empty() {
                lines.push(format!(
                    "  - 显式假设约束：{}",
                    plan.explicit_assumptions.join("；")
                ));
            }
        }

        if modes.guided_clarification {
            if !plan.decisive_questions.is_empty() {
                lines.push(
                    "- 引导式澄清：仅当关键方向尚不明确时，优先提出以下高杠杆问题（最多 2 个），并同时给出跳过时的安全默认方案："
                        .to_string(),
                );
                for q in &plan.decisive_questions {
                    if let Some(detail) = context_pack
                        .and_then(|p| p.decisive_questions.iter().find(|item| &item.question == q))
                    {
                        lines.push(format!(
                            "  - {}（影响：{}；若跳过默认：{}）",
                            detail.question, detail.impact, detail.default_if_skipped
                        ));
                    } else {
                        lines.push(format!("  - {q}"));
                    }
                }
            } else if !self.suggestions_muted {
                lines.push(
                    "- 引导式澄清：仅在需求存在会显著影响结果的歧义时，提出 1-2 个关键决策问题并附上推荐默认项，避免反复来回追问。"
                        .to_string(),
                );
            }
        }

        if lines.len() == 1 {
            return None;
        }
        lines.push("[/PARTNER_ALIGNMENT]".to_string());
        Some(lines.join("\n"))
    }
}
