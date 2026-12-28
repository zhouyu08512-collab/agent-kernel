const OPENING_MIN_CHARS: usize = 4;
const OPENING_SOFT_CHARS: usize = 8;
const FOLLOWING_MIN_CHARS: usize = 8;
const FOLLOWING_SOFT_CHARS: usize = 42;
const LONGEST_SENTENCE_CHARS: usize = 90;
const LONGEST_HELD_MARKUP: usize = 400;
const TINY_CLAUSE_MAX_CHARS: usize = 16;
const MERGED_CLAUSE_MAX_CHARS: usize = 130;

const CLOSERS: &str = "”’」』）)】》\"'";
const PAUSES: &str = "。！？；，、：.!?;,:…";

const CJK_MEASURE_UNITS: &[&str] = &[
    "摄氏度",
    "华氏度",
    "百分点",
    "百分比",
    "平方米",
    "人民币",
    "分钟",
    "小时",
    "毫秒",
    "微秒",
    "纳秒",
    "星期",
    "个月",
    "季度",
    "厘米",
    "毫米",
    "千米",
    "公里",
    "公分",
    "千克",
    "公斤",
    "毫升",
    "千瓦",
    "赫兹",
    "字节",
    "回合",
    "美元",
    "港币",
    "欧元",
    "日元",
    "英镑",
    "像素",
    "分贝",
    "英寸",
    "英尺",
    "盎司",
    "度",
    "个",
    "位",
    "名",
    "人",
    "次",
    "遍",
    "回",
    "轮",
    "步",
    "项",
    "条",
    "行",
    "页",
    "段",
    "句",
    "字",
    "词",
    "篇",
    "章",
    "节",
    "款",
    "件",
    "套",
    "份",
    "张",
    "本",
    "册",
    "组",
    "批",
    "类",
    "种",
    "级",
    "层",
    "楼",
    "栋",
    "间",
    "台",
    "部",
    "架",
    "辆",
    "只",
    "支",
    "根",
    "把",
    "块",
    "片",
    "颗",
    "粒",
    "滴",
    "杯",
    "瓶",
    "盒",
    "箱",
    "包",
    "袋",
    "元",
    "角",
    "毛",
    "分",
    "万",
    "亿",
    "千",
    "百",
    "倍",
    "成",
    "折",
    "秒",
    "时",
    "天",
    "日",
    "周",
    "月",
    "年",
    "岁",
    "米",
    "克",
    "斤",
    "两",
    "吨",
    "升",
    "亩",
    "瓦",
    "伏",
    "安",
    "兆",
    "点",
    "号",
    "期",
    "集",
    "话",
    "场",
    "局",
    "盘",
    "磅",
    "帧",
    "档",
    "星",
];

pub fn contains_cjk(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(
            c as u32,
            0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x3000..=0x303F | 0xFF00..=0xFFEF
        )
    })
}

pub fn detect_tts_language(text: &str) -> &'static str {
    if contains_cjk(text) {
        "Chinese"
    } else {
        "English"
    }
}

fn has_english_prose_word(text: &str) -> bool {
    let mut run = 0usize;
    for ch in text.chars() {
        if ch.is_ascii_alphabetic() {
            run += 1;
            if run >= 2 {
                return true;
            }
        } else {
            run = 0;
        }
    }
    false
}

fn starts_with_cjk_measure_unit(chars: &[char]) -> Option<&'static str> {
    if chars.is_empty() {
        return None;
    }
    let rest: String = chars.iter().take(4).collect();
    CJK_MEASURE_UNITS
        .iter()
        .copied()
        .find(|unit| rest.starts_with(unit))
}

/// Normalizes spoken temperature units, numeric ranges, and percentages for a single clause.
///
/// - Temperature symbols (`℃`/`°C`/`℉`/`°F`) expand to natural spoken units.
/// - `~` and `～` numeric ranges always expand to `"到"`.
/// - `-` numeric ranges expand to `"到"` ONLY when bounded like a real range and followed
///   by a CJK measure word/unit (e.g. `2-4个`, `10-20分钟`, `3-5度`), preserving identifiers
///   and dates such as `UTF-8`, `gpt-5-2`, `v1-2`, and `2026-12-27`.
/// - `%` expands to `"百分之<num>"` per individual clause only when `contains_cjk(clause)` is true.
pub fn normalize_spoken_units(clause: &str) -> String {
    let clause_is_cjk = contains_cjk(clause);
    let cjk_temp = clause_is_cjk || !has_english_prose_word(clause);
    let s = if cjk_temp {
        clause
            .replace("℃", "度")
            .replace("°C", "度")
            .replace("℉", "华氏度")
            .replace("°F", "华氏度")
    } else {
        clause
            .replace("℃", " degrees Celsius")
            .replace("°C", " degrees Celsius")
            .replace("℉", " degrees Fahrenheit")
            .replace("°F", " degrees Fahrenheit")
    };

    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len() + 16);
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if (ch == '~' || ch == '～' || ch == '-') && i > 0 && i + 1 < chars.len() {
            let prev = chars[i - 1];
            let next = chars[i + 1];
            if prev.is_ascii_digit() && next.is_ascii_digit() {
                if ch == '~' || ch == '～' {
                    out.push('到');
                    i += 1;
                    continue;
                }
                if is_cjk_unit_hyphen_range(&chars, i) {
                    out.push('到');
                    i += 1;
                    continue;
                }
            }
        }
        if clause_is_cjk && ch == '%' && i > 0 && chars[i - 1].is_ascii_digit() {
            let mut digits_rev = String::new();
            while let Some(last) = out.chars().last() {
                if last.is_ascii_digit() || last == '.' {
                    out.pop();
                    digits_rev.push(last);
                } else {
                    break;
                }
            }
            let num: String = digits_rev.chars().rev().collect();
            out.push_str("百分之");
            out.push_str(&num);
            i += 1;
            continue;
        }
        out.push(ch);
        i += 1;
    }
    out
}

fn is_cjk_unit_hyphen_range(chars: &[char], hyphen_idx: usize) -> bool {
    // Walk left across the left numeric token (digits and optional decimal point).
    let mut left_start = hyphen_idx;
    while left_start > 0 {
        let c = chars[left_start - 1];
        if c.is_ascii_digit()
            || (c == '.' && left_start >= 2 && chars[left_start - 2].is_ascii_digit())
        {
            left_start -= 1;
        } else {
            break;
        }
    }
    // Reject identifier/version/date chains such as `gpt-5-2`, `v1-2`, `2026-12-27`, `a_1-2`.
    if left_start > 0 {
        let before = chars[left_start - 1];
        if before == '-'
            || before.is_ascii_alphabetic()
            || before == '_'
            || before == '/'
            || before == '.'
        {
            return false;
        }
    }
    let left_int_digits = chars[left_start..hyphen_idx]
        .iter()
        .take_while(|c| c.is_ascii_digit())
        .count();

    // Walk right across the right numeric token.
    let mut right_end = hyphen_idx + 1;
    while right_end < chars.len() {
        let c = chars[right_end];
        if c.is_ascii_digit()
            || (c == '.' && right_end + 1 < chars.len() && chars[right_end + 1].is_ascii_digit())
        {
            right_end += 1;
        } else {
            break;
        }
    }
    // Reject chained hyphen forms like `2026-12-27` or `1-2-3`.
    if right_end < chars.len() && chars[right_end] == '-' {
        return false;
    }

    // Allow at most one space between the right number and the CJK unit.
    let unit_start = if right_end < chars.len() && chars[right_end] == ' ' {
        right_end + 1
    } else {
        right_end
    };
    let Some(unit) = starts_with_cjk_measure_unit(&chars[unit_start..]) else {
        return false;
    };
    // Guard against year-month/day expressions like `2026-12月`.
    !(left_int_digits == 4 && matches!(unit, "月" | "日" | "号"))
}

/// Merges `<16`-char tiny clauses with adjacent phrases (up to 130 combined chars) so short
/// confirmations share speaker and prosody context instead of fragmenting synthesis.
pub fn merge_tiny_clauses(clauses: Vec<String>) -> Vec<String> {
    let mut merged: Vec<String> = Vec::with_capacity(clauses.len());
    for clause in clauses {
        let should_merge = merged.last().is_some_and(|prev| {
            let prev_len = prev.chars().count();
            let cur_len = clause.chars().count();
            (cur_len < TINY_CLAUSE_MAX_CHARS || prev_len < TINY_CLAUSE_MAX_CHARS)
                && (prev_len + cur_len < MERGED_CLAUSE_MAX_CHARS)
        });
        if should_merge {
            if let Some(last) = merged.last_mut() {
                if !last.ends_with(' ')
                    && clause
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_alphanumeric())
                {
                    last.push(' ');
                }
                last.push_str(&clause);
                continue;
            }
        }
        merged.push(clause);
    }
    merged
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pause {
    Full,
    Soft,
    SoftWhenLong,
}

enum Cut {
    At(usize),
    NeedsNextChar,
    None,
}

#[derive(Debug, Clone)]
pub struct IncrementalSentenceSplitter {
    raw: String,
    clean: String,
    at_line_start: bool,
    just_ended_sentence: bool,
    saw_cjk: bool,
    saw_ascii_alpha: bool,
    code_fence: Option<String>,
    emitted: usize,
}

impl Default for IncrementalSentenceSplitter {
    fn default() -> Self {
        Self {
            raw: String::new(),
            clean: String::new(),
            at_line_start: true,
            just_ended_sentence: true,
            saw_cjk: false,
            saw_ascii_alpha: false,
            code_fence: None,
            emitted: 0,
        }
    }
}

impl IncrementalSentenceSplitter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_delta(&mut self, delta: &str) -> Vec<String> {
        self.raw.push_str(delta);
        self.advance(false)
    }

    pub fn finish(&mut self) -> Vec<String> {
        let mut ready = self.advance(true);
        let rest = std::mem::take(&mut self.clean);
        ready.extend(self.accept(&rest));
        ready
    }

    pub fn emitted_count(&self) -> usize {
        self.emitted
    }

    fn advance(&mut self, last: bool) -> Vec<String> {
        let raw = std::mem::take(&mut self.raw);
        let mut ready = Vec::new();
        let mut read = 0;
        while read < raw.len() {
            let Some(consumed) = self.read_token(&raw[read..], last) else {
                break;
            };
            read += consumed;
            while let Some(sentence) = self.cut_sentence(last) {
                ready.extend(self.accept(&sentence));
            }
        }
        self.raw = raw[read..].to_string();
        ready
    }

    fn accept(&mut self, clean: &str) -> Option<String> {
        let sentence = polish(clean);
        let speakable = sentence.chars().any(char::is_alphanumeric);
        self.emitted += usize::from(speakable);
        speakable.then_some(sentence)
    }

    fn cut_sentence(&mut self, last: bool) -> Option<String> {
        let at = match find_cut(&self.clean, self.emitted == 0, last) {
            Cut::At(at) => at,
            Cut::NeedsNextChar | Cut::None => return None,
        };
        let rest = self.clean.split_off(at);
        let sentence = std::mem::replace(&mut self.clean, rest);
        if sentence
            .trim_end()
            .ends_with(['。', '！', '？', '!', '?', '.', '\n'])
        {
            self.just_ended_sentence = true;
        }
        Some(sentence)
    }

    fn read_token(&mut self, rest: &str, last: bool) -> Option<usize> {
        if let Some(fence) = &self.code_fence {
            let line = whole_line(rest, last)?;
            let marks = line.trim();
            if marks.starts_with(fence.as_str()) && marks.trim_start_matches(&fence[..1]).is_empty()
            {
                self.code_fence = None;
                let placeholder = if self.saw_cjk || !self.saw_ascii_alpha {
                    "代码已整理好。"
                } else {
                    "Code block is ready."
                };
                if !self.clean.is_empty() && !self.clean.ends_with([' ', '\n']) {
                    self.clean.push(' ');
                }
                self.clean.push_str(placeholder);
                self.clean.push('\n');
                self.just_ended_sentence = true;
                self.at_line_start = true;
            }
            return Some(line.len());
        }
        if self.at_line_start {
            match self.read_line_prefix(rest, last) {
                LinePrefix::Consumed(len) => return Some(len),
                LinePrefix::NeedsMore => return None,
                LinePrefix::Text => self.at_line_start = false,
            }
        }
        self.read_inline(rest, last)
    }

    fn read_line_prefix(&mut self, rest: &str, last: bool) -> LinePrefix {
        let body = rest.trim_start_matches([' ', '\t']);
        let indent = rest.len() - body.len();
        let Some(first) = body.chars().next() else {
            return if last {
                LinePrefix::Consumed(rest.len())
            } else {
                LinePrefix::NeedsMore
            };
        };
        let or_wait = |len: Option<usize>| len.map_or(LinePrefix::NeedsMore, LinePrefix::Consumed);
        match first {
            '`' | '~' => {
                let marks = body.len() - body.trim_start_matches(first).len();
                if marks == body.len() && !last {
                    return LinePrefix::NeedsMore;
                }
                if marks < 3 {
                    return LinePrefix::Text;
                }
                let Some(line) = whole_line(body, last) else {
                    return LinePrefix::NeedsMore;
                };
                if line[marks..].contains('`') {
                    return LinePrefix::Text;
                }
                self.code_fence = Some(body[..marks].to_string());
                LinePrefix::Consumed(indent + line.len())
            }
            '|' => or_wait(whole_line(body, last).map(|line| indent + line.len())),
            '#' => {
                let marks = body.len() - body.trim_start_matches('#').len();
                match body[marks..].chars().next() {
                    None if !last => LinePrefix::NeedsMore,
                    Some(' ' | '\t') => LinePrefix::Consumed(indent + marks + 1),
                    _ => LinePrefix::Text,
                }
            }
            '>' | '•' => LinePrefix::Consumed(indent + first.len_utf8()),
            '-' | '*' | '+' | '_' | '=' => {
                let after = body.trim_start_matches(['-', '*', '+', '_', '=', '|', ':', ' ']);
                let rule = body.len() - after.len();
                if after.is_empty() && !last {
                    return LinePrefix::NeedsMore;
                }
                if (after.is_empty() || after.starts_with('\n')) && body[..rule].trim().len() >= 3 {
                    return LinePrefix::Consumed(indent + rule + usize::from(!after.is_empty()));
                }
                if body[1..].starts_with(' ') {
                    return LinePrefix::Consumed(indent + 2);
                }
                LinePrefix::Text
            }
            '0'..='9' => {
                let digits =
                    body.len() - body.trim_start_matches(|c: char| c.is_ascii_digit()).len();
                let mut after = body[digits..].chars();
                match (after.next(), after.next()) {
                    (None, _) | (Some('.' | ')'), None) if !last => LinePrefix::NeedsMore,
                    (Some('.' | ')'), Some(' ')) => {
                        self.clean.push_str(&body[..digits]);
                        self.clean.push('、');
                        self.just_ended_sentence = false;
                        LinePrefix::Consumed(indent + digits + 2)
                    }
                    _ => LinePrefix::Text,
                }
            }
            _ => LinePrefix::Text,
        }
    }

    fn read_inline(&mut self, rest: &str, last: bool) -> Option<usize> {
        let mut chars = rest.chars();
        let first = chars.next()?;
        let next = chars.next();
        let next_known = next.is_some() || last;
        match first {
            '\n' => {
                self.say('\n');
                self.at_line_start = true;
                Some(1)
            }
            '\\' | '!' | '_' | '~' if !next_known => None,
            '\\' => match next {
                Some(escaped) if escaped.is_ascii_punctuation() => {
                    self.say(escaped);
                    Some(1 + escaped.len_utf8())
                }
                _ => Some(1),
            },
            '!' if next == Some('[') => self.read_bracket(&rest[1..], last, true).map(|n| n + 1),
            '[' => self.read_bracket(rest, last, false),
            '<' => self.read_angle(rest, next, last),
            '`' | '*' | '\r' => Some(1),
            '~' if next == Some('~') => Some(2),
            '_' => {
                let inside_word = self.clean.ends_with(|c: char| c.is_ascii_alphanumeric())
                    && next.is_some_and(|c| c.is_ascii_alphanumeric());
                if inside_word {
                    self.say(' ');
                }
                Some(1)
            }
            '|' => {
                self.say(' ');
                Some(1)
            }
            'a'..='z' | 'A'..='Z' => self.read_word(rest, last),
            _ => {
                if !is_decoration(first) {
                    self.say(first);
                }
                Some(first.len_utf8())
            }
        }
    }

    fn read_word(&mut self, rest: &str, last: bool) -> Option<usize> {
        let after = rest.trim_start_matches(|c: char| c.is_ascii_alphabetic());
        let word = &rest[..rest.len() - after.len()];
        if !last && (after.is_empty() || "://".starts_with(after)) {
            return None;
        }
        if after.starts_with("://") || (word.eq_ignore_ascii_case("www") && after.starts_with('.'))
        {
            let ends = |c: char| c.is_whitespace() || !c.is_ascii() || ")>]\"'`".contains(c);
            let end = rest.find(ends).or(last.then_some(rest.len()))?;
            return Some(
                rest[..end]
                    .trim_end_matches(['.', ',', ';', ':', '!', '?', '*'])
                    .len(),
            );
        }
        word.chars().for_each(|c| self.say(c));
        Some(word.len())
    }

    fn read_bracket(&mut self, rest: &str, last: bool, image: bool) -> Option<usize> {
        let give_up = last || rest.contains('\n') || rest.len() > LONGEST_HELD_MARKUP;
        let Some(close) = matching(rest, '[', ']') else {
            return give_up.then_some(1);
        };
        let label = &rest[1..close];
        let after = &rest[close + 1..];
        let mut end = close + 1;
        let mut has_url = false;
        match after.chars().next() {
            None if !last => return None,
            Some('(') => match matching(after, '(', ')') {
                Some(target) => {
                    end += target + 1;
                    has_url = true;
                }
                None if !give_up => return None,
                None => {}
            },
            Some('[') => match matching(after, '[', ']') {
                Some(target) if after[1..target].chars().all(char::is_alphanumeric) => {
                    end += target + 1;
                }
                _ => {}
            },
            _ => {}
        }
        let is_mark = matches!(label, " " | "x" | "X")
            || label.starts_with('^')
            || (end == close + 1 && label.chars().all(|c| c.is_ascii_digit()));
        if !image && !is_mark {
            let clean_trimmed = self.clean.trim_end();
            let before_is_boundary = if clean_trimmed.is_empty() {
                self.just_ended_sentence
            } else {
                clean_trimmed.ends_with(['。', '！', '？', '!', '?', '.', '\n'])
            };
            if has_url && before_is_boundary {
                let is_trailing = trailing_line_only_citations(&rest[end..], last, give_up)?;
                if is_trailing {
                    return Some(end);
                }
            }
            label
                .chars()
                .filter(|c| !matches!(c, '*' | '`' | '[' | ']') && !is_decoration(*c))
                .for_each(|c| self.say(c));
        }
        Some(end)
    }

    fn read_angle(&mut self, rest: &str, next: Option<char>, last: bool) -> Option<usize> {
        let give_up = last || rest.contains('\n') || rest.len() > LONGEST_HELD_MARKUP;
        let (closing, is_markup) = match next {
            None if !last => return None,
            Some('<') => (">>", true),
            Some(c) => (">", c.is_ascii_alphabetic() || matches!(c, '/' | '!')),
            None => (">", false),
        };
        if is_markup {
            match rest.find(closing) {
                Some(end) if !rest[..end].contains('\n') => {
                    if rest[1..end].to_ascii_lowercase().starts_with("br") {
                        self.say('\n');
                    }
                    return Some(end + closing.len());
                }
                _ if !give_up => return None,
                _ => {}
            }
        }
        self.say('<');
        Some(1)
    }

    fn say(&mut self, ch: char) {
        let ch = if ch == '\t' { ' ' } else { ch };
        if matches!(
            ch as u32,
            0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x3000..=0x303F | 0xFF00..=0xFFEF
        ) {
            self.saw_cjk = true;
        } else if ch.is_ascii_alphabetic() {
            self.saw_ascii_alpha = true;
        }
        if matches!(ch, '。' | '！' | '？' | '!' | '?' | '.' | '\n') {
            self.just_ended_sentence = true;
        } else if !ch.is_whitespace() && !CLOSERS.contains(ch) {
            self.just_ended_sentence = false;
        }
        let repeated_space = ch == ' ' && self.clean.ends_with([' ', '\n']);
        if !repeated_space && !(self.clean.is_empty() && ch.is_whitespace()) {
            self.clean.push(ch);
        }
    }
}

/// Checks whether everything remaining on the current line consists solely of whitespace
/// and/or additional markdown `[label](url)` citation links.
fn trailing_line_only_citations(tail: &str, last: bool, give_up: bool) -> Option<bool> {
    let mut rest = tail;
    loop {
        rest = rest.trim_start_matches([' ', '\t', '\r']);
        if rest.is_empty() {
            return if last || give_up { Some(true) } else { None };
        }
        if rest.starts_with('\n') {
            return Some(true);
        }
        if !rest.starts_with('[') {
            return Some(false);
        }
        let Some(close) = matching(rest, '[', ']') else {
            return if last || give_up || rest.contains('\n') {
                Some(false)
            } else {
                None
            };
        };
        let after = &rest[close + 1..];
        match after.chars().next() {
            None => return if last || give_up { Some(false) } else { None },
            Some('(') => match matching(after, '(', ')') {
                Some(target) => {
                    rest = &after[target + 1..];
                }
                None => {
                    return if last || give_up || after.contains('\n') {
                        Some(false)
                    } else {
                        None
                    };
                }
            },
            _ => return Some(false),
        }
    }
}

/// Splits text into speakable clauses, preserving the opening clause for fast first-audio
/// startup while merging subsequent `<16`-char tiny clauses for smooth prosody.
pub fn speech_sentences(text: &str) -> Vec<String> {
    let mut splitter = IncrementalSentenceSplitter::new();
    let mut sentences = splitter.push_delta(text);
    sentences.extend(splitter.finish());
    if sentences.len() <= 2 {
        return sentences;
    }
    let first = sentences.remove(0);
    let mut out = Vec::with_capacity(sentences.len() + 1);
    out.push(first);
    out.extend(merge_tiny_clauses(sentences));
    out
}

/// Splits full text into speakable clauses and merges all `<16`-char tiny clauses
/// (including the opening clause) for consistent prosody across batch synthesis.
pub fn split_spoken_clauses(text: &str) -> Vec<String> {
    let mut splitter = IncrementalSentenceSplitter::new();
    let mut sentences = splitter.push_delta(text);
    sentences.extend(splitter.finish());
    merge_tiny_clauses(sentences)
}

enum LinePrefix {
    Consumed(usize),
    NeedsMore,
    Text,
}

fn whole_line(text: &str, last: bool) -> Option<&str> {
    match text.find('\n') {
        Some(end) => Some(&text[..=end]),
        None => last.then_some(text),
    }
}

fn matching(text: &str, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    for (at, ch) in text.char_indices() {
        if ch == '\n' {
            return None;
        } else if ch == open {
            depth += 1;
        } else if ch == close {
            depth -= 1;
            if depth == 0 {
                return Some(at);
            }
        }
    }
    None
}

fn find_cut(clean: &str, opening: bool, last: bool) -> Cut {
    let mut length = 0;
    let mut previous = None;
    let mut last_space = None;
    let mut chars = clean.char_indices().peekable();
    while let Some((at, ch)) = chars.next() {
        let next = chars.peek().map(|(_, c)| *c);
        let end = at + ch.len_utf8();
        length += usize::from(!ch.is_whitespace());
        if ch == '\n' {
            let enough = if opening { 2 } else { FOLLOWING_MIN_CHARS };
            if length >= enough {
                return Cut::At(end);
            }
        }
        if ch == ' ' {
            last_space = Some(end);
        }
        if let Some(pause) = pause_after(ch) {
            let enough = match (pause, opening) {
                (Pause::Full, true) => OPENING_MIN_CHARS,
                (Pause::Soft, true) => OPENING_SOFT_CHARS,
                (Pause::Full, false) => FOLLOWING_MIN_CHARS,
                (Pause::Soft | Pause::SoftWhenLong, _) => FOLLOWING_SOFT_CHARS,
            };
            if length >= enough {
                let in_number =
                    previous.is_some_and(|c: char| c.is_ascii_digit()) && matches!(ch, '：' | '，');
                match next {
                    None if (ch.is_ascii() || in_number) && !last => return Cut::NeedsNextChar,
                    Some(n) if ch.is_ascii() && (n.is_ascii_alphanumeric() || n == '/') => {}
                    Some(n) if in_number && n.is_ascii_digit() => {}
                    Some(n) if CLOSERS.contains(n) => return Cut::At(end + n.len_utf8()),
                    _ => return Cut::At(end),
                }
            }
        }
        if length >= LONGEST_SENTENCE_CHARS {
            return Cut::At(last_space.unwrap_or(end));
        }
        previous = Some(ch);
    }
    Cut::None
}

fn pause_after(ch: char) -> Option<Pause> {
    match ch {
        '。' | '！' | '？' | '；' | '.' | '!' | '?' | ';' => Some(Pause::Full),
        '，' | '：' | ',' | ':' => Some(Pause::Soft),
        '、' => Some(Pause::SoftWhenLong),
        _ => None,
    }
}

fn polish(clean: &str) -> String {
    let mut out = String::with_capacity(clean.len());
    for ch in clean
        .trim()
        .trim_start_matches(|c| CLOSERS.contains(c))
        .chars()
    {
        if ch != '\n' {
            out.push(ch);
        } else if !out.ends_with(|c| PAUSES.contains(c)) {
            out.truncate(out.trim_end().len());
            out.push('，');
        }
    }
    for empty in ["（）", "()", "【】", "《》", "「」"] {
        out = out.replace(empty, "");
    }
    out.truncate(out.trim_end().len());
    if clean.trim_end_matches(' ').ends_with('\n') && !out.ends_with(|c| PAUSES.contains(c)) {
        out.push('。');
    }
    normalize_spoken_units(out.trim_start())
}

fn is_decoration(ch: char) -> bool {
    matches!(ch, '\u{1F000}'..='\u{1FAFF}' | '\u{2600}'..='\u{27BF}' | '\u{2B00}'..='\u{2BFF}' | '\u{FE0F}' | '\u{200D}')
}
