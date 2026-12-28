use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineAnchor {
    pub line: usize,
    pub text: String,
    pub before: Option<String>,
    pub after: Option<String>,
    pub blob_oid: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AnchorState {
    Current { line: usize },
    Moved { line: usize },
    AnchorMissing,
}

impl AnchorState {
    pub fn line(self) -> Option<usize> {
        match self {
            Self::Current { line } | Self::Moved { line } => Some(line),
            Self::AnchorMissing => None,
        }
    }
}

pub fn anchor_at(content: &str, line: usize, blob_oid: &str) -> Option<LineAnchor> {
    let lines: Vec<&str> = content.lines().collect();
    let idx = line.checked_sub(1)?;
    Some(LineAnchor {
        line,
        text: (*lines.get(idx)?).to_string(),
        before: neighbour(&lines, idx.checked_sub(1)),
        after: neighbour(&lines, Some(idx + 1)),
        blob_oid: blob_oid.to_string(),
    })
}

pub fn resolve_anchor(content: &str, blob_oid: &str, anchor: &LineAnchor) -> AnchorState {
    if blob_oid == anchor.blob_oid {
        return AnchorState::Current { line: anchor.line };
    }
    let lines: Vec<&str> = content.lines().collect();
    let score = |idx: usize| {
        usize::from(neighbour(&lines, idx.checked_sub(1)) == anchor.before)
            + usize::from(neighbour(&lines, Some(idx + 1)) == anchor.after)
    };
    let mut best: Vec<usize> = Vec::new();
    let mut best_score = 1;
    for (idx, _) in lines.iter().enumerate().filter(|(_, l)| **l == anchor.text) {
        let found = score(idx);
        if found > best_score {
            best.clear();
            best_score = found;
        }
        if found == best_score {
            best.push(idx);
        }
    }
    // RATIONALE: a line that matches in several places is reported as lost instead of guessing where the note belongs.
    match best.as_slice() {
        [idx] if idx + 1 == anchor.line => AnchorState::Current { line: anchor.line },
        [idx] => AnchorState::Moved { line: idx + 1 },
        _ => AnchorState::AnchorMissing,
    }
}

fn neighbour(lines: &[&str], idx: Option<usize>) -> Option<String> {
    idx.and_then(|i| lines.get(i)).map(|l| (*l).to_string())
}
