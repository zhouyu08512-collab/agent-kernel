use studio_voice::pcm_replay_ring::PcmUtterance;
use studio_voice::submission_gate::{
    screen_audio, screen_text, HoldReason, SpokenSentences, MIN_ACTIVE_SPEECH_SAMPLES,
    MIN_SUBMIT_SAMPLES,
};

fn recording(parts: &[(usize, i16)]) -> PcmUtterance {
    let pcm: Vec<u8> = parts
        .iter()
        .flat_map(|(samples, amplitude)| {
            (0..*samples).map(|i| if i % 2 == 0 { *amplitude } else { -*amplitude })
        })
        .flat_map(i16::to_le_bytes)
        .collect();
    PcmUtterance::try_from_pcm16("cap", pcm, 16_000).expect("recording")
}

fn spoken(sentences: &[&str]) -> SpokenSentences {
    let mut memory = SpokenSentences::default();
    for sentence in sentences {
        memory.remember(sentence);
    }
    memory
}

#[test]
fn contract_submission_gate_positive_real_speech_and_replies_pass() {
    assert_eq!(
        (MIN_SUBMIT_SAMPLES, MIN_ACTIVE_SPEECH_SAMPLES),
        (4_480, 1_920)
    );
    assert_eq!(screen_audio(&recording(&[(4_480, 3_000)])), None);
    assert_eq!(
        screen_audio(&recording(&[(16_000, 20), (3_200, 3_000), (4_800, 20)])),
        None,
        "a short word inside its lead-in and pause is still speech"
    );
    for text in [
        "帮我打开日历。",
        "嗯，帮我看一下。",
        "好的。",
        "停",
        "3 加 5 等于几？",
        "um, open the file",
        "OK",
    ] {
        assert_eq!(screen_text(text, None), None, "{text}");
    }

    let serena = spoken(&["要我现在打开日历吗？", "可以随时叫停。"]);
    for text in ["停", "取消。", "Stop!", "先别开日历，帮我查明天的天气"] {
        assert_eq!(screen_text(text, Some(&serena)), None, "{text}");
    }
    assert_eq!(
        screen_text("打开日历", None),
        None,
        "repeating Serena after she finished is a real request"
    );
}

#[test]
fn contract_submission_gate_negative_noise_fillers_and_echo_are_held() {
    for (audio, reason) in [
        (recording(&[(4_479, 3_000)]), HoldReason::AudioTooShort),
        (recording(&[(32_000, 0)]), HoldReason::NoSpeech),
        (recording(&[(32_000, 60)]), HoldReason::NoSpeech),
        (
            recording(&[(16_000, 0), (640, 30_000), (16_000, 200)]),
            HoldReason::NoSpeech,
        ),
    ] {
        assert_eq!(screen_audio(&audio), Some(reason));
    }
    for text in ["", "  。！", "…"] {
        assert_eq!(screen_text(text, None), Some(HoldReason::NothingHeard));
    }
    for text in ["嗯。", "呃。", "um", "嗯嗯嗯", "Uh, hmm.", "啊，哦。"] {
        assert_eq!(
            screen_text(text, None),
            Some(HoldReason::FillerOnly),
            "{text}"
        );
    }

    let serena = spoken(&["今天有三个会议，第一个在上午十点。", "要我提醒你吗？"]);
    for text in [
        "今天有三个会议",
        "第一个在上午十点要我提醒你吗",
        "今天有三个会一第一个在上午十点",
        "会议",
    ] {
        assert_eq!(
            screen_text(text, Some(&serena)),
            Some(HoldReason::PlaybackEcho),
            "{text}"
        );
    }
    let mut crowded = serena;
    for _ in 0..8 {
        crowded.remember("新的一句话。");
    }
    assert_eq!(
        screen_text("今天有三个会议", Some(&crowded)),
        None,
        "old sentences are forgotten"
    );
}
