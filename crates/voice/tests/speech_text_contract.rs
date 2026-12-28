use studio_voice::speech_text::{
    merge_tiny_clauses, normalize_spoken_units, speech_sentences, split_spoken_clauses,
    IncrementalSentenceSplitter,
};

const REPLY: &str =
    "好的，今天有 **三件事**：先跑测试，再发 [会议记录](https://example.com/a,b.md)。\n\n\
## 步骤\n\n\
1. 运行 `cargo test`，大约需要 12:30 分钟，共 1,234 项。\n\
2. 打开 https://example.com/x?y=1,2 查看结果。\n\n\
| 项目 | 状态 |\n|---|:-:|\n| 编译，链接 | 通过。 |\n\n\
```rust\nfn main() { println!(\"不要读我。\"); }\n```\n\n\
- [x] 版本是 3.14，已经发布 ✅\n\
- 图片 ![示意图。](a.png) 在后面\n\n\
---\n\n\
最后，请确认 file_name 没有写错！<br>谢谢。\n\n\
<<handoff: engineer | 需要改代码。>>";

const STREAMED_SPOKEN: &[&str] = &[
    "好的，今天有 三件事：",
    "先跑测试，再发 会议记录。",
    "步骤，1、运行 cargo test，大约需要 12:30 分钟，共 1,234 项。",
    "2、打开 查看结果。",
    "代码已整理好。版本是 3.14，已经发布。",
    "图片 在后面，最后，请确认 file name 没有写错！",
    "谢谢。",
];

fn stream(text: &str, piece: usize) -> Vec<String> {
    let mut splitter = IncrementalSentenceSplitter::new();
    let chars: Vec<char> = text.chars().collect();
    let mut sentences: Vec<String> = chars
        .chunks(piece)
        .flat_map(|part| splitter.push_delta(&part.iter().collect::<String>()))
        .collect();
    sentences.extend(splitter.finish());
    assert_eq!(splitter.emitted_count(), sentences.len());
    sentences
}

#[test]
fn contract_speech_text_positive_reads_the_whole_reply_without_markup_however_it_arrives() {
    for piece in [1, 2, 3, 5, 7, 11, 64] {
        assert_eq!(stream(REPLY, piece), STREAMED_SPOKEN, "delta size {piece}");
    }
    // speech_sentences preserves the fast opening clause and merges subsequent <16-char clauses.
    let batch = speech_sentences(REPLY);
    assert_eq!(batch[0], STREAMED_SPOKEN[0]);
    assert!(
        batch.len() < STREAMED_SPOKEN.len(),
        "tiny following clauses should merge: {batch:?}"
    );
    assert!(batch.concat().contains("代码已整理好。"));
    assert!(!batch.concat().contains("不要读我"));
}

#[test]
fn contract_speech_text_positive_opens_fast_then_prefers_whole_sentences() {
    let mut splitter = IncrementalSentenceSplitter::new();
    assert_eq!(splitter.clone().push_delta("看完了。"), ["看完了。"]);
    assert!(splitter.push_delta("好的，").is_empty());
    assert_eq!(splitter.push_delta("我看过了，"), ["好的，我看过了，"]);
    assert!(splitter.push_delta("一共有三处需要修改，").is_empty());
    assert_eq!(
        splitter.push_delta("都不难。"),
        ["一共有三处需要修改，都不难。"]
    );
    let long = "这一句特别长所以不能一直等到句号才开始合成否则用户会听到明显的停顿这里已经超过四十二个字了，";
    assert_eq!(splitter.push_delta(long), [long]);
    let endless = "没有任何标点".repeat(40);
    let pieces = stream(&endless, 3);
    assert!(pieces.iter().all(|p| p.chars().count() <= 90));
    assert_eq!(pieces.concat(), endless);
}

#[test]
fn contract_speech_text_negative_unsafe_punctuation_never_splits() {
    for text in [
        "总价是 1,234,567 元整",
        "会议在明天 12:30 开始",
        "会议在明天 12：30 开始",
        "圆周率大约等于 3.1415926",
        "请打开 studio_runtime.rs 看一下",
        "比分是 3~5 分的差距左右",
    ] {
        assert_eq!(stream(text, 1).len(), 1, "{text}: {:?}", stream(text, 1));
    }
    assert_eq!(
        stream("见[第一章，第二节。说明](https://a.b/c)的内容。", 1),
        ["见第一章，第二节。", "说明的内容。"]
    );
}

#[test]
fn contract_speech_text_negative_markup_alone_is_silence() {
    for text in [
        "```\n代码。没有结尾",
        "| a | b |\n|---|---|\n| 一。 | 二。 |",
        "https://example.com/path",
        "![图。](x.png)",
        "✅ 🎉 —— ……",
        "***\n---\n",
        "<<handoff: reviewer | 请复核。>>",
        "  \n\n ",
        "",
    ] {
        for piece in [1, 4, 100] {
            assert!(
                stream(text, piece).is_empty(),
                "{text}: {:?}",
                stream(text, piece)
            );
        }
    }
    // Nested closed fence emits only the spoken placeholder, never inner code text.
    for piece in [1, 4, 100] {
        assert_eq!(
            stream("````md\n```\n里面的围栏。\n```\n````", piece),
            ["代码已整理好。"]
        );
    }
    assert_eq!(
        speech_sentences("1 < 2，而且 [没有闭合"),
        ["1 < 2，而且 没有闭合"]
    );
    assert_eq!(
        speech_sentences("**重点**\n正文在这里。"),
        ["重点。", "正文在这里。"]
    );
}

#[test]
fn contract_speech_text_positive_normalizes_spoken_units_and_ranges_safely() {
    assert_eq!(normalize_spoken_units("需要2-4个步骤"), "需要2到4个步骤");
    assert_eq!(normalize_spoken_units("等待10-20分钟"), "等待10到20分钟");
    assert_eq!(normalize_spoken_units("气温3-5度"), "气温3到5度");
    assert_eq!(normalize_spoken_units("今天3-5℃"), "今天3到5度");
    assert_eq!(normalize_spoken_units("今天3-5°C"), "今天3到5度");
    assert_eq!(normalize_spoken_units("大约2~4次"), "大约2到4次");
    assert_eq!(normalize_spoken_units("范围10～20"), "范围10到20");
    assert_eq!(
        normalize_spoken_units("成功率达到了95.5%"),
        "成功率达到了百分之95.5"
    );
    assert_eq!(normalize_spoken_units("华氏温度72°F"), "华氏温度72华氏度");
}

#[test]
fn contract_speech_text_negative_never_corrupts_identifiers_dates_or_english_percentages() {
    // Critical Debater B audit cases: NEVER turn UTF-8, gpt-5-2, v1-2, or ISO dates into "到".
    for unchanged in [
        "使用 UTF-8 编码",
        "模型是 gpt-5-2 版本",
        "升级到 v1-2 之后",
        "发布日期是 2026-12-27。",
        "归档于 2026-12月 结束",
        "plain range 2-4 without cjk unit",
        "CPU usage is 42%.",
    ] {
        assert_eq!(normalize_spoken_units(unchanged), unchanged, "{unchanged}");
    }

    // Per-clause '%' evaluation: CJK clause expands '%', English clause in the SAME message does NOT!
    let mixed = "中文成功率提升了 98.5%。CPU usage stays at 42% right now.";
    for piece in [1, 5, 64] {
        assert_eq!(
            stream(mixed, piece),
            [
                "中文成功率提升了 百分之98.5。",
                "CPU usage stays at 42% right now."
            ],
            "delta size {piece}"
        );
    }
}

#[test]
fn contract_speech_text_positive_strips_trailing_citations_and_merges_tiny_clauses() {
    // Trailing citations after sentence punctuation are stripped across all chunk sizes.
    let cited = "今天已经完成构建。[构建日志](https://ci.example/1) [报告](https://ci.example/2)\n接下来请看 [设计文档](https://docs.example/spec) 的细节。";
    for piece in [1, 3, 11, 128] {
        assert_eq!(
            stream(cited, piece),
            ["今天已经完成构建。", "接下来请看 设计文档 的细节。"],
            "delta size {piece}"
        );
    }

    // Standalone citation on its own line is stripped; inline leading link is kept.
    assert!(stream("[仅来源链接](https://example.com)\n", 1).is_empty());
    assert_eq!(
        stream("[首页](https://example.com) 已经更新完毕。", 1),
        ["首页 已经更新完毕。"]
    );

    // Code block placeholder switches to English for English-only prose.
    assert_eq!(
        stream("Here is the fix.\n```rs\nfn ok() {}\n```", 3),
        ["Here is the fix.", "Code block is ready."]
    );

    // <16-char tiny-clause merging combines short confirmations without exceeding 130 chars.
    assert_eq!(
        split_spoken_clauses("好的。我看过了。现在开始处理。"),
        ["好的。我看过了。现在开始处理。"]
    );
    assert_eq!(
        merge_tiny_clauses(vec!["OK.".into(), "Next step starts now.".into()]),
        ["OK. Next step starts now."]
    );
    let long_a = "这是一个超过二十个字而且已经足够完整的独立中文句子。";
    let long_b = "这是另一个同样超过二十个字而且不需要合并的完整中文句子。";
    assert_eq!(
        merge_tiny_clauses(vec![long_a.into(), long_b.into()]),
        [long_a, long_b]
    );
}
