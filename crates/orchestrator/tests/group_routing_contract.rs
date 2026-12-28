use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use studio_orchestrator::group_routing::{
    build_routed_prompt, filter_context_for_blind_independent, handoff_system_instruction,
    parse_explicit_mentions, parse_handoff, resolve_turn, validate_team_default_role,
    ExecutionModeGate, GroupChatMode, RouteError, RouteSource, RoutingInput, ThreadRoutingMeta,
    TurnEntrypoint, MAX_BOT_HOPS_TOTAL, MAX_CHAIN_HOP,
};
use studio_orchestrator::partner_orchestrator::builtin_bot_roster;

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

#[test]
fn contract_group_routing_positive_r1_to_r8_deterministic_zero_keyword_and_blind_review() {
    let roster = builtin_bot_roster();

    // RATIONALE: R1 replays the exact BUG-154 incident sentence under an architect owner.
    let arch_owner = ThreadRoutingMeta {
        channel_kind: "team".to_string(),
        active_bot_id: "architect".to_string(),
        has_explicit_owner: true,
        write_granted: Vec::new(),
        group_mode: GroupChatMode::Mentions,
        bot_hops_total: 0,
        pair_hops: BTreeMap::new(),
    };
    let r1 = resolve_turn(&RoutingInput {
        thread_id: "thr-bug-154",
        entrypoint: TurnEntrypoint::Text,
        text: "你来设计后面的方案和验收规则吧，可以开不同的会话来进行测试，然后如何设计规则和提示词，来规避之前出现的问题",
        explicit_targets: &[],
        meta: &arch_owner,
        last_assistant_bot: Some("architect"),
        team_default: "architect",
        roster: &roster,
        bot_source: None,
        chain_hop: 0,
        direct_bot_id: None,
    })
    .expect("r1 resolves");
    assert_eq!(r1.bots, vec!["architect".to_string()]);
    assert_eq!(r1.source, RouteSource::Owner);
    assert_eq!(r1.execution_mode, ExecutionModeGate::PlanReadOnly);
    assert!(!r1.read_only_forced);
    assert_eq!(r1.routing_llm_calls, 0);

    let fresh = ThreadRoutingMeta::default();
    let corpus = [
        "设计页面",
        "改代码",
        "做测试",
        "写文档",
        "修BUG",
        "帮我设计新的设置面板",
        "实现后端接口",
        "检查验收矩阵",
        "重构数据库迁移",
        "调整前端颜色变量",
        "补充单元测试",
        "优化启动延迟",
        "画一张架构图",
        "研究一下竞品方案",
        "看看日志里为什么报错",
        "把按钮改成圆角",
        "增加一个快捷键",
        "分析内存泄漏",
        "导出便携记忆包",
        "准备发布检查表",
        "核对签名指纹",
        "设计双栏布局",
        "改一下路由函数",
        "跑一遍回归脚本",
        "清理无用依赖",
        "添加暗色模式适配",
        "写一段端到端测试",
        "排查权限弹窗",
        "核验出站脱敏",
        "评估模型延迟",
        "整理需求文档",
        "对比两种架构方案",
        "设计交接卡片交互",
        "修改样式文件",
        "验证急停延迟",
        "检查多屏坐标",
        "更新变更追踪日志",
        "设计群聊模式切换",
        "实现盲审隔离",
        "修复并发竞争",
    ];
    assert_eq!(corpus.len(), 40);
    for text in corpus {
        let r = resolve_turn(&RoutingInput {
            thread_id: "thr-new",
            entrypoint: TurnEntrypoint::Text,
            text,
            explicit_targets: &[],
            meta: &fresh,
            last_assistant_bot: None,
            team_default: "architect",
            roster: &roster,
            bot_source: None,
            chain_hop: 0,
            direct_bot_id: None,
        })
        .expect("r2 resolves");
        assert_eq!(r.bots, vec!["architect".to_string()], "text={text}");
        assert_eq!(r.source, RouteSource::TeamDefault);
        assert_eq!(r.execution_mode, ExecutionModeGate::PlanReadOnly);
        assert_eq!(r.routing_llm_calls, 0);
    }

    let r3_select = resolve_turn(&RoutingInput {
        thread_id: "thr-new",
        entrypoint: TurnEntrypoint::Text,
        text: "请帮我调整布局",
        explicit_targets: &["designer".to_string()],
        meta: &fresh,
        last_assistant_bot: None,
        team_default: "architect",
        roster: &roster,
        bot_source: None,
        chain_hop: 0,
        direct_bot_id: None,
    })
    .expect("r3 select");
    assert_eq!(r3_select.bots, vec!["designer".to_string()]);
    assert_eq!(r3_select.source, RouteSource::Explicit);
    assert_eq!(r3_select.execution_mode, ExecutionModeGate::WorkspaceWrite);
    assert!(!r3_select.read_only_forced);
    assert!(r3_select
        .updated_write_granted
        .contains(&"designer".to_string()));

    let r3_mention = resolve_turn(&RoutingInput {
        thread_id: "thr-new",
        entrypoint: TurnEntrypoint::Text,
        text: "@设计师 帮我改这个面板",
        explicit_targets: &[],
        meta: &fresh,
        last_assistant_bot: None,
        team_default: "architect",
        roster: &roster,
        bot_source: None,
        chain_hop: 0,
        direct_bot_id: None,
    })
    .expect("r3 mention");
    assert_eq!(r3_mention.bots, vec!["designer".to_string()]);
    assert_eq!(r3_mention.source, RouteSource::Explicit);
    assert_eq!(r3_mention.execution_mode, ExecutionModeGate::WorkspaceWrite);
    assert!(parse_explicit_mentions("请联系 user@designer.com 处理", &roster).is_empty());

    let legacy_meta = ThreadRoutingMeta {
        channel_kind: "team".to_string(),
        active_bot_id: String::new(),
        has_explicit_owner: false,
        write_granted: Vec::new(),
        group_mode: GroupChatMode::Mentions,
        bot_hops_total: 0,
        pair_hops: BTreeMap::new(),
    };
    let r4 = resolve_turn(&RoutingInput {
        thread_id: "thr-legacy",
        entrypoint: TurnEntrypoint::Text,
        text: "继续上一轮",
        explicit_targets: &[],
        meta: &legacy_meta,
        last_assistant_bot: Some("designer"),
        team_default: "architect",
        roster: &roster,
        bot_source: None,
        chain_hop: 0,
        direct_bot_id: None,
    })
    .expect("r4 resolves");
    assert_eq!(r4.bots, vec!["designer".to_string()]);
    assert_eq!(r4.source, RouteSource::Owner);
    assert_eq!(r4.execution_mode, ExecutionModeGate::WorkspaceWrite);
    assert!(!r4.read_only_forced);
    assert!(r4.updated_write_granted.contains(&"designer".to_string()));

    let (stripped, valid) = parse_handoff(
        "建议由工程师改路由。\n<<handoff:engineer|需要修改后端路由>>\n",
        "architect",
        &roster,
    );
    assert_eq!(stripped, "建议由工程师改路由。");
    let proposal = valid.expect("valid handoff");
    assert_eq!(proposal.from_role, "architect");
    assert_eq!(proposal.to_role, "engineer");
    assert!(proposal.to_writes_files);
    assert_eq!(proposal.status, "pending");
    assert_eq!(proposal.reason, "需要修改后端路由");

    for bad in [
        "中间行 <<handoff:engineer|x>> 后面还有字",
        "<<handoff:engineer|x>>\n后面又补充了一行",
        "不存在 <<handoff:ghost|x>>",
        "重复\n<<handoff:engineer|a>>\n<<handoff:designer|b>>",
        "自交接\n<<handoff:architect|self>>",
    ] {
        let (_, parsed) = parse_handoff(bad, "architect", &roster);
        assert!(parsed.is_none(), "expected None for {bad}");
    }
    for (reply, shown) in [
        ("已修改。\n<<handoff:无|无需交接>>", "已修改。"),
        ("自交接\n\n<<handoff:architect|self>>\n", "自交接"),
        (
            "重复\n<<handoff:engineer|a>>\n<<handoff:designer|b>>",
            "重复",
        ),
        ("缺原因\n<<handoff:engineer>>", "缺原因"),
        (
            "说明 <<handoff:engineer|x>> 的写法",
            "说明 <<handoff:engineer|x>> 的写法",
        ),
        ("<<handoff:无|无需交接>>", "<<handoff:无|无需交接>>"),
        ("末尾空行保留\n\n", "末尾空行保留\n\n"),
    ] {
        assert_eq!(
            parse_handoff(reply, "architect", &roster),
            (shown.to_string(), None)
        );
    }
    assert!(handoff_system_instruction().contains("<<handoff:"));

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let routing_src =
        fs::read_to_string(manifest_dir.join("src/group_routing.rs")).expect("read group_routing");
    assert!(
        !routing_src.contains(".contains("),
        "R7 violation: group_routing.rs must not call .contains("
    );
    let crates_root = manifest_dir.parent().expect("crates dir");
    let mut rs_files = Vec::new();
    collect_rs_files(crates_root, &mut rs_files);
    let forbidden_symbol = ["resolve", "_mentioned_", "bots"].concat();
    for file in rs_files {
        let content = fs::read_to_string(&file).expect("read rs");
        assert!(
            !content.contains(&forbidden_symbol),
            "R7 violation: forbidden legacy router symbol in {}",
            file.display()
        );
    }

    let entrypoints = [
        TurnEntrypoint::Text,
        TurnEntrypoint::Voice,
        TurnEntrypoint::FastTalker,
        TurnEntrypoint::Acp,
        TurnEntrypoint::EngineeringTask,
    ];
    let baseline = resolve_turn(&RoutingInput {
        thread_id: "thr-r8",
        entrypoint: entrypoints[0],
        text: "请帮我评估这个架构",
        explicit_targets: &[],
        meta: &arch_owner,
        last_assistant_bot: Some("architect"),
        team_default: "architect",
        roster: &roster,
        bot_source: None,
        chain_hop: 0,
        direct_bot_id: None,
    })
    .expect("r8 baseline");
    for ep in &entrypoints[1..] {
        let cur = resolve_turn(&RoutingInput {
            thread_id: "thr-r8",
            entrypoint: *ep,
            text: "请帮我评估这个架构",
            explicit_targets: &[],
            meta: &arch_owner,
            last_assistant_bot: Some("architect"),
            team_default: "architect",
            roster: &roster,
            bot_source: None,
            chain_hop: 0,
            direct_bot_id: None,
        })
        .expect("r8 cur");
        assert_eq!(cur, baseline, "entrypoint mismatch: {ep:?}");
    }

    let msgs = vec![
        ("user", "请验收方案"),
        ("assistant", "工程师自评：已经全部通过"),
        ("assistant", "设计师结论：看起来没问题"),
        ("user", "补充一条反例"),
    ];
    let (kept, stripped_count) =
        filter_context_for_blind_independent("critic", GroupChatMode::Independent, &msgs, |m| {
            m.0 == "user"
        });
    assert_eq!(kept.len(), 2);
    assert_eq!(stripped_count, 2);
    assert!(kept.iter().all(|m| m.0 == "user"));
    let (all_kept, zero_stripped) =
        filter_context_for_blind_independent("critic", GroupChatMode::Mentions, &msgs, |m| {
            m.0 == "user"
        });
    assert_eq!(all_kept.len(), 4);
    assert_eq!(zero_stripped, 0);

    let blind_user_only: Vec<String> = kept.iter().map(|m| m.1.to_string()).collect();
    let built_blind = build_routed_prompt(
        "请独立给出结论",
        ExecutionModeGate::PlanReadOnly,
        true,
        Some(&blind_user_only),
    );
    assert!(built_blind.contains(handoff_system_instruction()));
    assert!(built_blind.contains("[EXECUTION_MODE=plan]"));
    assert!(built_blind.contains("[BLIND_INDEPENDENT_CONTEXT]"));
    assert!(built_blind.contains("请验收方案"));
    assert!(!built_blind.contains("工程师自评"));
}

#[test]
fn contract_group_routing_negative_blocks_writable_team_default_bot_escalation_and_hop_caps() {
    let roster = builtin_bot_roster();

    assert!(validate_team_default_role("designer", &roster).is_ok());
    assert!(validate_team_default_role("engineer", &roster).is_ok());
    assert!(validate_team_default_role("partner", &roster).is_ok());
    assert!(matches!(
        validate_team_default_role("ghost", &roster),
        Err(RouteError::UnknownBot(_))
    ));
    assert!(validate_team_default_role("architect", &roster).is_ok());

    let fresh = ThreadRoutingMeta::default();
    let bot_escalate = resolve_turn(&RoutingInput {
        thread_id: "thr-bot",
        entrypoint: TurnEntrypoint::Text,
        text: "改文件",
        explicit_targets: &["engineer".to_string()],
        meta: &fresh,
        last_assistant_bot: None,
        team_default: "architect",
        roster: &roster,
        bot_source: Some("architect"),
        chain_hop: 1,
        direct_bot_id: None,
    })
    .expect("bot turn forced readonly");
    assert_eq!(bot_escalate.execution_mode, ExecutionModeGate::PlanReadOnly);
    assert!(bot_escalate.read_only_forced);
    assert!(bot_escalate.updated_write_granted.is_empty());
    assert_eq!(bot_escalate.updated_bot_hops_total, 1);

    let chain_err = resolve_turn(&RoutingInput {
        thread_id: "thr-hop",
        entrypoint: TurnEntrypoint::Text,
        text: "ping",
        explicit_targets: &["architect".to_string()],
        meta: &fresh,
        last_assistant_bot: None,
        team_default: "architect",
        roster: &roster,
        bot_source: Some("engineer"),
        chain_hop: MAX_CHAIN_HOP + 1,
        direct_bot_id: None,
    });
    assert!(matches!(
        chain_err,
        Err(RouteError::ChainHopExceeded { got: 4, max: 3 })
    ));

    let total_meta = ThreadRoutingMeta {
        bot_hops_total: MAX_BOT_HOPS_TOTAL,
        ..fresh.clone()
    };
    let total_err = resolve_turn(&RoutingInput {
        thread_id: "thr-total",
        entrypoint: TurnEntrypoint::Text,
        text: "ping",
        explicit_targets: &["architect".to_string()],
        meta: &total_meta,
        last_assistant_bot: None,
        team_default: "architect",
        roster: &roster,
        bot_source: Some("engineer"),
        chain_hop: 1,
        direct_bot_id: None,
    });
    assert!(matches!(
        total_err,
        Err(RouteError::TotalBotHopsExceeded { got: 12, max: 12 })
    ));

    let mut pair_hops = BTreeMap::new();
    pair_hops.insert("architect<->engineer".to_string(), 3);
    let pair_meta = ThreadRoutingMeta { pair_hops, ..fresh };
    let pair_err = resolve_turn(&RoutingInput {
        thread_id: "thr-pair",
        entrypoint: TurnEntrypoint::Text,
        text: "ping",
        explicit_targets: &["engineer".to_string()],
        meta: &pair_meta,
        last_assistant_bot: None,
        team_default: "architect",
        roster: &roster,
        bot_source: Some("architect"),
        chain_hop: 1,
        direct_bot_id: None,
    });
    assert!(matches!(
        pair_err,
        Err(RouteError::PairBotHopsExceeded { got: 3, max: 3, .. })
    ));
}
