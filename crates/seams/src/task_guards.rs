use crate::LogicalRect;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalcOp {
    Add,
    Sub,
    Mul,
    Div,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CalcToken {
    Number(String),
    Op(CalcOp),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CalcGuardVerdict {
    Ready {
        tokens: Vec<CalcToken>,
        expected_value_scaled: String,
    },
    PauseAmbiguousLeadingZero {
        raw_token: String,
        choices: Vec<String>,
    },
    RefuseDivisionByZero,
    RefuseInvalidExpression(&'static str),
}

pub fn analyze_calculator_expression(raw: &str) -> CalcGuardVerdict {
    let mut tokens = Vec::new();
    let mut current_num = String::new();

    for ch in raw.chars() {
        if ch.is_whitespace() || ch == ',' {
            continue;
        }
        if ch.is_ascii_digit() || ch == '.' {
            current_num.push(ch);
            continue;
        }
        let op = match ch {
            '+' => Some(CalcOp::Add),
            '-' | '−' => Some(CalcOp::Sub),
            '*' | '×' => Some(CalcOp::Mul),
            '/' | '÷' => Some(CalcOp::Div),
            _ => None,
        };
        let Some(parsed_op) = op else {
            return CalcGuardVerdict::RefuseInvalidExpression("unexpected_character");
        };
        if current_num.is_empty() {
            return CalcGuardVerdict::RefuseInvalidExpression("missing_operand_before_operator");
        }
        tokens.push(CalcToken::Number(std::mem::take(&mut current_num)));
        tokens.push(CalcToken::Op(parsed_op));
    }

    if current_num.is_empty() {
        return CalcGuardVerdict::RefuseInvalidExpression("trailing_operator_or_empty");
    }
    tokens.push(CalcToken::Number(current_num));

    for tok in &tokens {
        if let CalcToken::Number(n) = tok {
            if n.matches('.').count() > 1 || n == "." {
                return CalcGuardVerdict::RefuseInvalidExpression("malformed_decimal");
            }
            if n.len() > 1 && n.starts_with('0') && !n.starts_with("0.") {
                let decimal_candidate = format!("0.{}", &n[1..]);
                let int_candidate = n.trim_start_matches('0');
                let int_str = if int_candidate.is_empty() {
                    "0".to_string()
                } else {
                    int_candidate.to_string()
                };
                return CalcGuardVerdict::PauseAmbiguousLeadingZero {
                    raw_token: n.clone(),
                    choices: vec![
                        format!("按小数:{decimal_candidate}"),
                        format!("按整数:{int_str}"),
                    ],
                };
            }
        }
    }

    match evaluate_with_precedence(&tokens) {
        Ok(val) => CalcGuardVerdict::Ready {
            tokens,
            expected_value_scaled: format_calc_result(val),
        },
        Err(CalcEvalError::DivisionByZero) => CalcGuardVerdict::RefuseDivisionByZero,
        Err(CalcEvalError::Invalid) => CalcGuardVerdict::RefuseInvalidExpression("eval_failed"),
    }
}

pub fn calculator_display_matches(observed_display: &str, expected_digits: &str) -> bool {
    let cleaned_obs: String = observed_display
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ',' && *c != '\u{00A0}')
        .collect();
    let cleaned_exp: String = expected_digits
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ',')
        .collect();
    !cleaned_obs.is_empty() && cleaned_obs == cleaned_exp
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestructiveSceneState {
    pub modal_or_splash_blocking: bool,
    pub unsaved_changes_present: bool,
    pub scene_marker_before: String,
    pub scene_marker_after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DestructiveActionVerdict {
    AllowProceed,
    PauseFirstRunOrModal,
    PauseUnsavedWorkRequiresHumanConfirmation,
    NotVerifiedSceneUnchanged,
}

pub fn guard_destructive_new_scene(state: &DestructiveSceneState) -> DestructiveActionVerdict {
    if state.modal_or_splash_blocking {
        return DestructiveActionVerdict::PauseFirstRunOrModal;
    }
    if state.unsaved_changes_present {
        return DestructiveActionVerdict::PauseUnsavedWorkRequiresHumanConfirmation;
    }
    if let Some(after) = &state.scene_marker_after {
        if after == &state.scene_marker_before || after.trim().is_empty() {
            return DestructiveActionVerdict::NotVerifiedSceneUnchanged;
        }
    }
    DestructiveActionVerdict::AllowProceed
}

#[derive(Debug, Clone, PartialEq)]
pub struct CanvasDrawingPrecondition {
    pub has_active_drawing_canvas: bool,
    pub canvas_bounds: Option<LogicalRect>,
    pub drag_points_inside_canvas: usize,
    pub independent_shape_verified: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CanvasDrawVerdict {
    VerifiedDrawing,
    RefuseNoDrawingCanvas,
    RefuseInsufficientDragTrajectory,
    RefuseIndependentShapeNotVerified,
}

pub fn verify_canvas_drawing_outcome(pre: &CanvasDrawingPrecondition) -> CanvasDrawVerdict {
    if !pre.has_active_drawing_canvas {
        return CanvasDrawVerdict::RefuseNoDrawingCanvas;
    }
    let Some(bounds) = pre.canvas_bounds else {
        return CanvasDrawVerdict::RefuseNoDrawingCanvas;
    };
    if bounds.validate().is_err() || bounds.width < 32.0 || bounds.height < 32.0 {
        return CanvasDrawVerdict::RefuseNoDrawingCanvas;
    }
    if pre.drag_points_inside_canvas < 4 {
        return CanvasDrawVerdict::RefuseInsufficientDragTrajectory;
    }
    if !pre.independent_shape_verified {
        return CanvasDrawVerdict::RefuseIndependentShapeNotVerified;
    }
    CanvasDrawVerdict::VerifiedDrawing
}

enum CalcEvalError {
    DivisionByZero,
    Invalid,
}

fn evaluate_with_precedence(tokens: &[CalcToken]) -> Result<f64, CalcEvalError> {
    let mut vals: Vec<f64> = Vec::new();
    let mut ops: Vec<CalcOp> = Vec::new();

    for tok in tokens {
        match tok {
            CalcToken::Number(s) => {
                let v = s.parse::<f64>().map_err(|_| CalcEvalError::Invalid)?;
                if !v.is_finite() {
                    return Err(CalcEvalError::Invalid);
                }
                if let Some(CalcOp::Mul | CalcOp::Div) = ops.last().copied() {
                    let op = ops.pop().unwrap();
                    let lhs = vals.pop().ok_or(CalcEvalError::Invalid)?;
                    let res = match op {
                        CalcOp::Mul => lhs * v,
                        CalcOp::Div => {
                            if v == 0.0 {
                                return Err(CalcEvalError::DivisionByZero);
                            }
                            lhs / v
                        }
                        _ => unreachable!(),
                    };
                    vals.push(res);
                } else {
                    vals.push(v);
                }
            }
            CalcToken::Op(op) => ops.push(*op),
        }
    }

    let mut acc = *vals.first().ok_or(CalcEvalError::Invalid)?;
    for (op, rhs) in ops.into_iter().zip(vals.into_iter().skip(1)) {
        match op {
            CalcOp::Add => acc += rhs,
            CalcOp::Sub => acc -= rhs,
            CalcOp::Mul | CalcOp::Div => return Err(CalcEvalError::Invalid),
        }
    }
    if !acc.is_finite() {
        return Err(CalcEvalError::Invalid);
    }
    Ok(acc)
}

fn format_calc_result(v: f64) -> String {
    if (v.fract()).abs() < 1e-12 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{v:.10}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

pub const CALCULATOR_BUNDLE: &str = "com.apple.calculator";
pub const NOTES_BUNDLE: &str = "com.apple.Notes";
pub const BLENDER_BUNDLE: &str = "org.blenderfoundation.blender";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalGuard {
    Ready {
        expected_display: Option<String>,
        needs_saved_scene: bool,
    },
    ChooseLeadingZero {
        raw_token: String,
        choices: Vec<String>,
    },
    Refuse(&'static str),
}

pub fn is_valid_bundle_id(id: &str) -> bool {
    id.len() <= 155
        && id.contains('.')
        && !id.starts_with(['.', '-'])
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

// Security invariant: a web task may only open a plain web address; a name or password hidden before "@" would show one site and open another.
pub fn is_web_task_url(url: &str) -> bool {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    let Some(rest) = rest else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    url.len() <= 2048
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
        && !host.contains(['@', '\\'])
        && host.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '[')
}

pub fn guard_goal(bundle_id: &str, goal: &str) -> GoalGuard {
    if bundle_id.eq_ignore_ascii_case(CALCULATOR_BUNDLE) {
        return guard_calculator_goal(goal);
    }
    GoalGuard::Ready {
        expected_display: None,
        needs_saved_scene: bundle_id.eq_ignore_ascii_case(BLENDER_BUNDLE)
            && asks_to_replace_scene(goal),
    }
}

pub fn resolve_leading_zero(goal: &str, choice: &str) -> Option<String> {
    let scan = scan_arithmetic(goal);
    for span in &scan.spans {
        for part in &span.parts {
            let SpanPart::Number { text, start, end } = part else {
                continue;
            };
            let CalcGuardVerdict::PauseAmbiguousLeadingZero { choices, .. } =
                analyze_calculator_expression(text)
            else {
                continue;
            };
            if !choices.iter().any(|c| c == choice) {
                return None;
            }
            let (_, literal) = choice.split_once(':')?;
            return Some(format!("{}{literal}{}", &goal[..*start], &goal[*end..]));
        }
    }
    None
}

pub fn calculator_display_agrees(observed_display: &str, expected: &str) -> bool {
    let observed = observed_display.replace(['−', '–'], "-");
    if calculator_display_matches(&observed, expected) {
        return true;
    }
    if !expected.contains('.') {
        return false;
    }
    let cleaned: String = observed
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ',')
        .collect();
    let digits = cleaned.chars().filter(char::is_ascii_digit).count();
    match (cleaned.parse::<f64>(), expected.parse::<f64>()) {
        (Ok(seen), Ok(want)) => digits >= 9 && (seen - want).abs() <= 1e-9 * want.abs().max(1.0),
        _ => false,
    }
}

fn guard_calculator_goal(goal: &str) -> GoalGuard {
    let scan = scan_arithmetic(goal);
    let mut expected = None;
    for span in &scan.spans {
        match analyze_calculator_expression(&span.normalized()) {
            CalcGuardVerdict::PauseAmbiguousLeadingZero { raw_token, choices } => {
                return GoalGuard::ChooseLeadingZero { raw_token, choices };
            }
            CalcGuardVerdict::RefuseDivisionByZero => {
                return GoalGuard::Refuse("division_by_zero");
            }
            CalcGuardVerdict::Ready {
                expected_value_scaled,
                ..
            } => expected = Some(expected_value_scaled),
            CalcGuardVerdict::RefuseInvalidExpression(_) => {}
        }
    }
    GoalGuard::Ready {
        expected_display: expected.filter(|_| scan.certain && scan.spans.len() == 1),
        needs_saved_scene: false,
    }
}

fn asks_to_replace_scene(goal: &str) -> bool {
    const REPLACING: &[&str] = &[
        "新建场景",
        "新建一个场景",
        "新建文件",
        "新场景",
        "新文件",
        "新的场景",
        "新的文件",
        "打开文件",
        "打开新文件",
        "恢复默认",
        "清空场景",
        "重置场景",
        "退出 blender",
        "关闭 blender",
        "file→new",
        "file -> new",
        "new file",
        "new scene",
        "open file",
        "open .blend",
        "revert file",
        "quit blender",
        "reset scene",
    ];
    let lower = goal.to_ascii_lowercase();
    REPLACING.iter().any(|w| lower.contains(w))
}

#[derive(Debug)]
enum SpanPart {
    Number {
        text: String,
        start: usize,
        end: usize,
    },
    Op(char),
}

#[derive(Debug, Default)]
struct ArithmeticSpan {
    parts: Vec<SpanPart>,
}

impl ArithmeticSpan {
    fn normalized(&self) -> String {
        self.parts
            .iter()
            .map(|p| match p {
                SpanPart::Number { text, .. } => text.clone(),
                SpanPart::Op(op) => op.to_string(),
            })
            .collect()
    }
}

#[derive(Debug)]
struct ArithmeticScan {
    spans: Vec<ArithmeticSpan>,
    certain: bool,
}

fn scan_arithmetic(goal: &str) -> ArithmeticScan {
    const OPS: &[(&str, char)] = &[
        ("加上", '+'),
        ("减去", '-'),
        ("乘以", '×'),
        ("除以", '÷'),
        ("加", '+'),
        ("减", '-'),
        ("乘", '×'),
        ("+", '+'),
        ("＋", '+'),
        ("-", '-'),
        ("−", '-'),
        ("–", '-'),
        ("*", '×'),
        ("×", '×'),
        ("x", '×'),
        ("X", '×'),
        ("/", '÷'),
        ("÷", '÷'),
    ];
    const COUNTERS: &[&str] = &["次", "下", "个", "秒", "遍", "步", "分钟", "行", "号"];
    const UNSUPPORTED: &[char] = &[
        '(', ')', '（', '）', '%', '^', '√', '²', '³', '!', '除', '方', '根',
    ];

    let mut scan = ArithmeticScan {
        spans: Vec::new(),
        certain: !goal.contains(UNSUPPORTED),
    };
    let mut current = ArithmeticSpan::default();
    let mut rest_at = 0;
    if goal.contains("除以") && !goal.replace("除以", "").contains(UNSUPPORTED) {
        scan.certain = true;
    }

    while let Some(ch) = goal[rest_at..].chars().next() {
        if to_digit(ch).is_some() {
            let (text, end) = read_number(goal, rest_at);
            let is_counter = current.parts.is_empty()
                && COUNTERS
                    .iter()
                    .any(|c| goal[end..].trim_start().starts_with(c));
            if text.matches('.').count() > 1 {
                scan.certain = false;
                current.parts.clear();
            } else if !is_counter {
                if matches!(current.parts.last(), Some(SpanPart::Number { .. })) {
                    scan.spans.push(std::mem::take(&mut current));
                }
                current.parts.push(SpanPart::Number {
                    text,
                    start: rest_at,
                    end,
                });
            }
            rest_at = end;
            continue;
        }
        if ch.is_whitespace() || matches!(ch, '(' | ')' | '（' | '）') {
            rest_at += ch.len_utf8();
            continue;
        }
        let after_number = matches!(current.parts.last(), Some(SpanPart::Number { .. }));
        let op = OPS
            .iter()
            .find(|(word, _)| after_number && goal[rest_at..].starts_with(word));
        if let Some((word, symbol)) = op {
            current.parts.push(SpanPart::Op(*symbol));
            rest_at += word.len();
            continue;
        }
        if matches!(current.parts.last(), Some(SpanPart::Op(_))) {
            current.parts.pop();
            scan.certain = false;
        }
        if !current.parts.is_empty() {
            scan.spans.push(std::mem::take(&mut current));
        }
        rest_at += ch.len_utf8();
    }
    if matches!(current.parts.last(), Some(SpanPart::Op(_))) {
        current.parts.pop();
        scan.certain = false;
    }
    if !current.parts.is_empty() {
        scan.spans.push(current);
    }
    scan
}

fn to_digit(ch: char) -> Option<char> {
    match ch {
        '0'..='9' => Some(ch),
        '０'..='９' => char::from_digit(ch as u32 - '０' as u32, 10),
        _ => None,
    }
}

fn read_number(goal: &str, start: usize) -> (String, usize) {
    let mut text = String::new();
    let mut end = start;
    let mut chars = goal[start..].char_indices().peekable();
    while let Some((offset, ch)) = chars.next() {
        let next_is_digit = chars.peek().is_some_and(|(_, c)| to_digit(*c).is_some());
        if let Some(d) = to_digit(ch) {
            text.push(d);
        } else if matches!(ch, '.' | '．') && next_is_digit {
            text.push('.');
        } else if !(ch == ',' && next_is_digit) {
            break;
        }
        end = start + offset + ch.len_utf8();
    }
    (text, end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready(goal: &str) -> Option<String> {
        match guard_goal(CALCULATOR_BUNDLE, goal) {
            GoalGuard::Ready {
                expected_display, ..
            } => expected_display,
            other => panic!("{goal}: {other:?}"),
        }
    }

    #[test]
    fn contract_task_guards_positive_reads_arithmetic_from_plain_words() {
        for (goal, want) in [
            ("打开计算器并依次点击 13578", Some("13578")),
            ("算一下 2+3×4", Some("14")),
            ("计算 2x3 等于多少", Some("6")),
            ("计算１２加上３", Some("15")),
            ("用计算器算 10 除以 4", Some("2.5")),
            ("算 1,200 * 2", Some("2400")),
            ("点击清除 3 次", None),
            ("算 (2+3)*4", None),
            ("算 50% 是多少", None),
            ("算 2+3 再算 4*5", None),
            ("2 除 4", None),
            ("算 2+", None),
            ("看看版本 1.2.3", None),
        ] {
            assert_eq!(ready(goal).as_deref(), want, "{goal}");
        }
    }

    #[test]
    fn contract_task_guards_positive_leading_zero_choice_rewrites_only_that_number() {
        let goal = "先清空，再算 2×04＝?";
        let GoalGuard::ChooseLeadingZero { raw_token, choices } =
            guard_goal(CALCULATOR_BUNDLE, goal)
        else {
            panic!("expected a choice");
        };
        assert_eq!(raw_token, "04");
        assert_eq!(choices, ["按小数:0.4", "按整数:4"]);
        assert_eq!(
            resolve_leading_zero(goal, "按小数:0.4").as_deref(),
            Some("先清空，再算 2×0.4＝?")
        );
        assert_eq!(resolve_leading_zero(goal, "好的"), None);
        assert_eq!(resolve_leading_zero("算 2×4", "按整数:4"), None);

        let twice = resolve_leading_zero("算 01+02", "按整数:1").unwrap();
        assert_eq!(twice, "算 1+02");
        assert!(matches!(
            guard_goal(CALCULATOR_BUNDLE, &twice),
            GoalGuard::ChooseLeadingZero { raw_token, .. } if raw_token == "02"
        ));
    }

    #[test]
    fn contract_task_guards_negative_refuses_zero_division_and_avoids_false_positives() {
        for goal in ["算 6/0", "6 除以 0", "(2+3)÷0.0"] {
            assert_eq!(
                guard_goal(CALCULATOR_BUNDLE, goal),
                GoalGuard::Refuse("division_by_zero"),
                "{goal}"
            );
        }
        for (bundle, goal, saved) in [
            (NOTES_BUNDLE, "写下今天看的动画和漫画", false),
            (NOTES_BUNDLE, "note down how to withdraw funds", false),
            (NOTES_BUNDLE, "write drawer spec", false),
            (NOTES_BUNDLE, "记下 6/0 这个式子", false),
            (BLENDER_BUNDLE, "File→New→General", true),
            (BLENDER_BUNDLE, "新建一个场景", true),
            (BLENDER_BUNDLE, "open the shader editor", false),
            (BLENDER_BUNDLE, "close sidebar", false),
            (BLENDER_BUNDLE, "把立方体移到右边", false),
        ] {
            assert_eq!(
                guard_goal(bundle, goal),
                GoalGuard::Ready {
                    expected_display: None,
                    needs_saved_scene: saved
                },
                "{goal}"
            );
        }
    }

    #[test]
    fn contract_task_guards_display_check_is_exact_except_long_decimals() {
        assert!(calculator_display_agrees("13,578", "13578"));
        assert!(calculator_display_agrees("−5", "-5"));
        assert!(calculator_display_agrees(
            "3.33333333333333",
            "3.3333333333"
        ));
        assert!(!calculator_display_agrees("3.33", "3.3333333333"));
        assert!(!calculator_display_agrees("13579", "13578"));
        assert!(!calculator_display_agrees("", "0"));
    }

    #[test]
    fn contract_task_guards_bundle_ids_cannot_smuggle_flags_or_paths() {
        assert!(is_valid_bundle_id("com.apple.calculator"));
        for bad in [
            "",
            "calculator",
            "-b.x",
            "../a.b",
            "com.apple/x",
            "a.b c",
            "a.b\n",
        ] {
            assert!(!is_valid_bundle_id(bad), "{bad:?}");
        }
    }
}
