use studio_arena::concurrent_arena::{
    aggregate_judge_outcomes, ArenaJudgeOutcome, ArenaVerdict, ARENA_PASS_SCORE_THRESHOLD,
};

#[test]
fn contract_concurrent_arena_positive_scores_single_and_multi_replicate_judges() {
    // Single-judge run (min_replicates = 1) produces a valid Pass/Fail tagged single_replicate.
    let single_pass = aggregate_judge_outcomes(&[ArenaJudgeOutcome::Scored(82)], 1);
    assert_eq!(
        single_pass,
        ArenaVerdict::Pass {
            median_score: 82,
            replicates: 1,
            single_replicate: true,
        }
    );

    let single_fail = aggregate_judge_outcomes(
        &[ArenaJudgeOutcome::Scored(ARENA_PASS_SCORE_THRESHOLD - 1)],
        1,
    );
    assert!(matches!(
        single_fail,
        ArenaVerdict::Fail {
            median_score: 49,
            replicates: 1,
            single_replicate: true,
            ..
        }
    ));

    // Multi-replicate run uses the median and sets single_replicate = false.
    let multi = aggregate_judge_outcomes(
        &[
            ArenaJudgeOutcome::Scored(80),
            ArenaJudgeOutcome::Scored(95),
            ArenaJudgeOutcome::Scored(88),
        ],
        3,
    );
    assert_eq!(
        multi,
        ArenaVerdict::Pass {
            median_score: 88,
            replicates: 3,
            single_replicate: false,
        }
    );
}

#[test]
fn contract_concurrent_arena_negative_fails_unverified_on_empty_judge_crash_or_too_few_replicates()
{
    assert!(matches!(
        aggregate_judge_outcomes(&[], 1),
        ArenaVerdict::Unverified { .. }
    ));

    let crash_verdict = aggregate_judge_outcomes(
        &[
            ArenaJudgeOutcome::Scored(90),
            ArenaJudgeOutcome::JudgeCrashed("oom".to_string()),
            ArenaJudgeOutcome::Scored(92),
        ],
        3,
    );
    assert!(matches!(crash_verdict, ArenaVerdict::Unverified { .. }));

    let k1_when_k3_needed = aggregate_judge_outcomes(&[ArenaJudgeOutcome::Scored(99)], 3);
    assert!(matches!(k1_when_k3_needed, ArenaVerdict::Unverified { .. }));
}
