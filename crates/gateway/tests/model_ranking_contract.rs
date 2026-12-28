use studio_gateway::model_ranking::*;

fn row(name: &str, smart: f64, cost: f64, speed: f64) -> RankingEntry {
    RankingEntry {
        name: name.to_string(),
        slug: String::new(),
        creator: None,
        intelligence: Some(smart),
        cost_per_task: Some(cost),
        ttft_seconds: Some(1.0),
        tokens_per_second: Some(speed),
    }
}

fn model(id: &str, effort: &str) -> AvailableModel {
    AvailableModel {
        provider: "p".into(),
        account_slot: "a".into(),
        model_id: id.into(),
        effort: effort.into(),
        display_name: id.into(),
    }
}

fn snapshot(entries: Vec<RankingEntry>) -> RankingSnapshot {
    RankingSnapshot {
        fetched_at_ms: 1_000,
        index_version: Some("1".into()),
        entries,
    }
}

fn three() -> (RankingSnapshot, Vec<AvailableModel>) {
    let snap = snapshot(vec![
        row("Nova (High)", 60.0, 5.0, 100.0),
        row("Vega (High)", 55.0, 1.0, 200.0),
        row("Mote (High)", 25.0, 0.1, 200.0),
        row("Dud (High)", 24.0, 2.0, 50.0),
    ]);
    let models = ["nova", "vega", "mote", "dud"].map(|m| model(m, "high"));
    (snap, models.to_vec())
}

#[test]
fn contract_model_ranking_positive_presets_follow_the_three_rules() {
    let (snap, models) = three();
    let q = plan(SchedulePreset::Quality, &snap, &models, 2_000);
    assert_eq!(q.pick.unwrap().model_id, "nova");
    assert!(q.advisor.is_none());
    let b = plan(SchedulePreset::Balanced, &snap, &models, 2_000);
    let pick = b.pick.unwrap();
    assert_eq!((pick.model_id.as_str(), pick.seconds), ("vega", 6.0));
    assert_eq!(b.advisor.unwrap().model_id, "mote");
    let names: Vec<_> = b.candidates.iter().map(|c| c.model_id.as_str()).collect();
    assert_eq!(
        names,
        ["nova", "vega", "mote"],
        "dud is beaten on all three"
    );
}

#[test]
fn contract_model_ranking_positive_names_match_exactly_after_normalising() {
    let snap = snapshot(vec![
        row("Zed 4.2 (low)", 30.0, 1.0, 100.0),
        row("Zed 4.2 (xhigh)", 40.0, 2.0, 100.0),
        row("Zed 4.2 (max)", 45.0, 3.0, 100.0),
        row("Zed 4.2 Mini", 20.0, 0.1, 100.0),
    ]);
    let got = |id: &str, effort: &str| {
        match_models(&snap, &[model(id, effort)])
            .matched
            .first()
            .map(|m| m.intelligence)
    };
    assert_eq!(got("vendor/zed-4.2-20260101", "low"), Some(30.0));
    assert_eq!(
        got("zed-4-2", "high"),
        Some(30.0),
        "nearest effort not above"
    );
    assert_eq!(got("zed-4-2", "max"), Some(45.0));
    assert_eq!(got("zed-4-2-high", "high"), Some(30.0));
    assert_eq!(got("zed-4-2-mini", "high"), Some(20.0));
}

#[test]
fn contract_model_ranking_negative_missing_or_old_data_never_picks() {
    let mut no_speed = row("Nova", 60.0, 5.0, 100.0);
    no_speed.tokens_per_second = None;
    let snap = snapshot(vec![
        no_speed,
        row("Vega Mini", 50.0, 1.0, 100.0),
        row("Kite (high)", 50.0, 1.0, 100.0),
    ]);
    let report = match_models(
        &snap,
        &[
            model("nova", "high"),
            model("vega", "high"),
            model("vega-mini-max", "high"),
            model("kite", "low"),
        ],
    );
    assert!(report.matched.is_empty(), "{:?}", report.matched);
    assert_eq!(report.unmatched.len(), 4);
    let (good, models) = three();
    let old = 1_000 + STALE_AFTER_MS + 1;
    assert!(plan(SchedulePreset::Quality, &good, &models, old)
        .pick
        .is_none());
    assert!(plan(SchedulePreset::Manual, &good, &models, 2_000)
        .pick
        .is_none());
    assert!(parse_page("{}").is_err());
}

#[test]
fn contract_model_ranking_positive_reads_the_published_page_shape() {
    let body = r#"{"intelligence_index_version":5.1,"pagination":{"has_more":true},"data":[{"name":"Nova (Max)","slug":"nova","model_creator":{"name":"Ex"},
      "evaluations":{"artificial_analysis_intelligence_index":32},
      "artificial_analysis_intelligence_index_cost":{"total_cost":900,"cost_per_task":{"total_cost":5.01}},
      "performance":{"median_output_tokens_per_second":null},
      "performance_v3":{"mean_output_tokens_per_second":62,"mean_time_to_first_token_seconds":3.4,"mean_time_to_first_answer_token_seconds":79.1}}]}"#;
    let (rows, version, more) = parse_page(body).unwrap();
    assert_eq!((version.as_deref(), more), (Some("5.1"), true));
    let r = &rows[0];
    assert_eq!(
        (
            r.intelligence,
            r.cost_per_task,
            r.ttft_seconds,
            r.tokens_per_second
        ),
        (Some(32.0), Some(5.01), Some(79.1), Some(62.0))
    );
}

#[test]
fn contract_model_ranking_negative_a_shared_row_never_lowers_the_effort() {
    let snap = snapshot(vec![
        row("Nova", 60.0, 5.0, 100.0),
        row("Zed (Non-reasoning)", 20.0, 1.0, 100.0),
        row("Zed (Reasoning)", 40.0, 2.0, 100.0),
        row("Vega (Adaptive Reasoning, Low Effort)", 30.0, 1.0, 100.0),
        row("Vega (Adaptive Reasoning, Max Effort)", 50.0, 4.0, 100.0),
    ]);
    let all: Vec<_> = ["nova", "zed", "vega"]
        .iter()
        .flat_map(|id| ["low", "medium", "high", "max"].map(|e| model(id, e)))
        .collect();
    let report = match_models(&snap, &all);
    let got: Vec<_> = report
        .matched
        .iter()
        .map(|m| (m.model_id.as_str(), m.effort.as_str(), m.intelligence))
        .collect();
    assert_eq!(
        got,
        [
            ("nova", "high", 60.0),
            ("zed", "high", 40.0),
            ("vega", "low", 30.0),
            ("vega", "max", 50.0)
        ]
    );
    assert!(report.unmatched.is_empty());
}

#[test]
fn contract_model_ranking_negative_variants_and_unmeasured_rows_do_not_stand_in() {
    let mut unmeasured = row("Zed 6 (max)", 90.0, 1.0, 100.0);
    unmeasured.intelligence = None;
    let snap = snapshot(vec![
        row("Zed 6 (high)", 50.0, 2.0, 100.0),
        unmeasured,
        row("Nova 6 (max)", 60.0, 2.0, 100.0),
        row("Nova 6 (Special Blue, max)", 70.0, 2.0, 100.0),
        row("Vega 5.6 (Max, Default Fallback)", 65.0, 11.5, 60.0),
    ]);
    let got = |id: &str| {
        let report = match_models(&snap, &[model(id, "max")]);
        report.matched.first().map(|m| m.intelligence)
    };
    assert_eq!(got("zed-6"), Some(50.0));
    assert_eq!(got("nova-6"), Some(60.0));
    assert_eq!(got("vega-5.6"), Some(65.0));
}
