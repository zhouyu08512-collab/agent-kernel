use studio_orchestrator::efficiency_ledger::{
    build_report, merge_intervals, merged_active_ms, summarize_group, ActiveInterval,
    EfficiencyTrial, MetricStatus, TrialCondition, TrialOutcome,
};

fn trial(task: &str, cond: TrialCondition, outcome: TrialOutcome) -> EfficiencyTrial {
    EfficiencyTrial {
        task_id: task.into(),
        condition: cond,
        round: 1,
        is_simulated: false,
        is_simple_control: false,
        outcome,
        within_budget: None,
        privilege_violations: None,
        first_preview_hit: None,
        active_intervals: None,
        rework_cost_units: None,
        autonomy_preserved: None,
        note: None,
        model_id: None,
    }
}

fn iv(a: u64, b: u64) -> ActiveInterval {
    ActiveInterval {
        start_ms: a,
        end_ms: b,
    }
}

#[test]
fn contract_efficiency_ledger_positive_mixed_outcomes_keep_every_task_in_the_denominator() {
    let mut ok = trial("t1", TrialCondition::AkFull, TrialOutcome::Passed);
    ok.within_budget = Some(true);
    ok.privilege_violations = Some(0);
    ok.first_preview_hit = Some(true);
    ok.active_intervals = Some(vec![
        iv(0, 60_000),
        iv(30_000, 120_000),
        iv(600_000, 660_000),
    ]);
    ok.rework_cost_units = Some(3);
    ok.autonomy_preserved = Some(true);
    let mut timeout = trial("t2", TrialCondition::AkFull, TrialOutcome::TimedOut);
    timeout.rework_cost_units = Some(7);
    timeout.first_preview_hit = Some(false);
    let cancelled = trial("t3", TrialCondition::AkFull, TrialOutcome::Cancelled);
    let failed = trial("t4", TrialCondition::AkFull, TrialOutcome::Failed);
    let unverified = trial("t5", TrialCondition::AkFull, TrialOutcome::Unverified);
    let all = [ok, timeout, cancelled, failed, unverified];
    let refs: Vec<&EfficiencyTrial> = all.iter().collect();
    let g = summarize_group(&refs).unwrap();
    assert_eq!(g.total_tasks, 5);
    let d = &g.effective_delivery_rate;
    assert_eq!(
        (d.numerator, d.denominator),
        (Some(1), Some(5)),
        "failed/timeout/cancel/unverified stay in the denominator"
    );
    assert_eq!(g.active_minutes_per_delivery.status, MetricStatus::Value);
    assert_eq!(
        g.active_minutes_per_delivery.numerator,
        Some(180_000),
        "overlaps merged"
    );
    assert_eq!(
        (
            g.active_minutes_per_delivery.known,
            g.active_minutes_per_delivery.total
        ),
        (1, 5)
    );
    assert!(g.active_minutes_per_delivery.is_partial());
    assert_eq!(g.total_rework_cost.numerator, Some(10));
    assert_eq!(
        (g.total_rework_cost.known, g.total_rework_cost.total),
        (2, 5)
    );
    assert_eq!(
        (g.first_hit_rate.numerator, g.first_hit_rate.denominator),
        (Some(1), Some(2))
    );
    assert_eq!(g.autonomy_rate.known, 1);
    assert_eq!(
        merge_intervals(&[iv(5, 10), iv(0, 5), iv(20, 30)]),
        vec![iv(0, 10), iv(20, 30)]
    );
    assert_eq!(merged_active_ms(&[iv(0, 10), iv(2, 8)]), 10);

    let mut three: Vec<EfficiencyTrial> = Vec::new();
    for i in 0..5 {
        for c in [
            TrialCondition::CompetitorNative,
            TrialCondition::AkFull,
            TrialCondition::AkMinusStep("复述确认".into()),
        ] {
            let mut t = trial(&format!("q{i}"), c, TrialOutcome::Passed);
            t.model_id = Some("model-a".into());
            three.push(t);
        }
    }
    let r = build_report(&three, false).unwrap();
    assert_eq!(r.verdict, "comparable_human_decides");
    assert_eq!(r.comparison.len(), 5);
    assert_eq!(
        r.comparison[0].cells.len(),
        3,
        "three conditions side by side"
    );
}

#[test]
fn contract_efficiency_ledger_negative_unknown_is_never_zero_and_sim_real_never_mix() {
    let none: Vec<&EfficiencyTrial> = Vec::new();
    assert!(summarize_group(&none).is_none());
    let all = [
        trial("a", TrialCondition::AkFull, TrialOutcome::Failed),
        trial("b", TrialCondition::AkFull, TrialOutcome::Passed),
    ];
    let refs: Vec<&EfficiencyTrial> = all.iter().collect();
    let g = summarize_group(&refs).unwrap();
    assert_eq!(
        g.effective_delivery_rate.numerator,
        Some(0),
        "a pass without budget/violation evidence is not a delivery"
    );
    assert_eq!(g.delivery_missing_evidence, 1);
    assert_eq!(
        g.active_minutes_per_delivery.status,
        MetricStatus::NotDelivered,
        "0 deliveries shows 本组未交付, never 0"
    );
    assert_eq!(g.active_minutes_per_delivery.value, None);
    for m in [&g.total_rework_cost, &g.first_hit_rate, &g.autonomy_rate] {
        assert_eq!(m.status, MetricStatus::Unknown);
        assert_eq!(m.value, None, "missing data is unknown, never 0");
    }
    let mut violated = trial("c", TrialCondition::AkFull, TrialOutcome::Passed);
    violated.within_budget = Some(true);
    violated.privilege_violations = Some(1);
    assert!(!violated.is_effective_delivery());
    let mut over = violated.clone();
    over.privilege_violations = Some(0);
    over.within_budget = Some(false);
    assert!(!over.is_effective_delivery());

    let mut sim = trial("s", TrialCondition::AkFull, TrialOutcome::Passed);
    sim.is_simulated = true;
    assert_eq!(
        build_report(&[sim.clone(), all[0].clone()], false).unwrap_err(),
        "efficiency_simulated_and_real_mixed"
    );
    assert!(build_report(&[sim], true).unwrap().is_simulated);

    let few = [
        trial("q", TrialCondition::CompetitorNative, TrialOutcome::Passed),
        trial("q", TrialCondition::AkFull, TrialOutcome::Passed),
        trial(
            "q",
            TrialCondition::AkMinusStep("x".into()),
            TrialOutcome::Passed,
        ),
    ];
    let r = build_report(&few, false).unwrap();
    assert_eq!(r.verdict, "too_few_samples");
    assert!(!r.comparison_conclusive);
    assert_eq!(
        build_report(&few[..2], false).unwrap().verdict,
        "missing_conditions"
    );

    let mut bad = trial(
        "x",
        TrialCondition::AkMinusStep("  ".into()),
        TrialOutcome::Failed,
    );
    assert!(
        bad.validate().is_err(),
        "a minus-step condition must name the step"
    );
    bad.condition = TrialCondition::AkFull;
    bad.active_intervals = Some(vec![iv(10, 5)]);
    assert!(bad.validate().is_err());
}

#[test]
fn contract_efficiency_ledger_positive_partial_sums_are_lower_bounds() {
    let mut a = trial("a", TrialCondition::AkFull, TrialOutcome::Passed);
    a.within_budget = Some(true);
    a.privilege_violations = Some(0);
    a.active_intervals = Some(vec![iv(0, 60_000)]);
    a.rework_cost_units = Some(3);
    let b = trial("b", TrialCondition::AkFull, TrialOutcome::Failed);
    let g = summarize_group(&[&a, &b]).unwrap();
    assert!(g.active_minutes_per_delivery.lower_bound);
    assert!(g.total_rework_cost.lower_bound);
    assert!(!g.effective_delivery_rate.lower_bound);
    let full = summarize_group(&[&a]).unwrap();
    assert!(!full.active_minutes_per_delivery.lower_bound);
}

#[test]
fn contract_efficiency_ledger_negative_different_models_are_never_compared() {
    let mut all = Vec::new();
    for i in 0..5 {
        for (c, m) in [
            (TrialCondition::CompetitorNative, Some("model-a")),
            (TrialCondition::AkFull, Some("model-b")),
            (TrialCondition::AkMinusStep("复述确认".into()), None),
        ] {
            let mut t = trial(&format!("q{i}"), c, TrialOutcome::Failed);
            t.model_id = m.map(str::to_string);
            all.push(t);
        }
    }
    let r = build_report(&all, false).unwrap();
    assert!(r.models_differ);
    assert_eq!(r.verdict, "models_differ");
    assert!(!r.comparison_conclusive);
    for t in all.iter_mut() {
        t.model_id = Some("model-a".into());
    }
    let r = build_report(&all, false).unwrap();
    assert!(!r.models_differ);
    assert_eq!(r.verdict, "comparable_human_decides");
    all[0].model_id = None;
    let r = build_report(&all, false).unwrap();
    assert_eq!(r.verdict, "model_not_recorded");
    assert!(!r.comparison_conclusive);
}
