/// Minimum score (out of 100) for a judged contestant outcome to be classified as `Pass`.
pub const ARENA_PASS_SCORE_THRESHOLD: u32 = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArenaJudgeOutcome {
    Scored(u32),
    JudgeCrashed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArenaVerdict {
    Pass {
        median_score: u32,
        replicates: usize,
        single_replicate: bool,
    },
    Fail {
        median_score: u32,
        replicates: usize,
        single_replicate: bool,
        reason: String,
    },
    Unverified {
        reason: String,
    },
}

/// Aggregates one or more independent judge outcomes into an [`ArenaVerdict`].
///
/// - Any crashed judge (`JudgeCrashed`) produces `Unverified` (ADR-020: `None != 0`).
/// - Allows `min_replicates = 1` to produce a valid `Pass`/`Fail` verdict tagged with
///   `single_replicate: true`, instead of forcing every 1-judge Arena run into `Unverified`.
/// - When `outcomes.len() < min_replicates.max(1)`, returns `Unverified`.
pub fn aggregate_judge_outcomes(
    outcomes: &[ArenaJudgeOutcome],
    min_replicates: usize,
) -> ArenaVerdict {
    if outcomes.is_empty() {
        return ArenaVerdict::Unverified {
            reason: "no_judge_outcomes".to_string(),
        };
    }
    for o in outcomes {
        if let ArenaJudgeOutcome::JudgeCrashed(err) = o {
            // RATIONALE: ADR-020 None!=0 forbids coercing a crashed judge into score 0 or PASS.
            return ArenaVerdict::Unverified {
                reason: format!("judge_crashed_none_not_zero:{err}"),
            };
        }
    }
    let required = min_replicates.max(1);
    if outcomes.len() < required {
        return ArenaVerdict::Unverified {
            reason: format!(
                "insufficient_judge_replicates:got={} need={required}",
                outcomes.len()
            ),
        };
    }

    let mut scores: Vec<u32> = outcomes
        .iter()
        .filter_map(|o| match o {
            ArenaJudgeOutcome::Scored(s) => Some(*s),
            ArenaJudgeOutcome::JudgeCrashed(_) => None,
        })
        .collect();
    scores.sort_unstable();
    let replicates = scores.len();
    let single_replicate = replicates == 1;
    let median_score = scores[replicates / 2];

    if median_score >= ARENA_PASS_SCORE_THRESHOLD {
        ArenaVerdict::Pass {
            median_score,
            replicates,
            single_replicate,
        }
    } else {
        ArenaVerdict::Fail {
            median_score,
            replicates,
            single_replicate,
            reason: format!(
                "score_below_pass_threshold:{median_score}<{ARENA_PASS_SCORE_THRESHOLD}"
            ),
        }
    }
}
