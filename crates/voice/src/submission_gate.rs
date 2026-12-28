use crate::pcm_replay_ring::PcmUtterance;
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};

pub const MIN_SUBMIT_SAMPLES: usize = 4_480;
pub const MIN_ACTIVE_SPEECH_SAMPLES: usize = 1_920;

const FRAME_SAMPLES: usize = 320;
const SILENCE_RMS: f64 = 0.004;
const ACTIVE_SHARE_OF_PEAK: f64 = 0.1;
const REMEMBERED_SENTENCES: usize = 8;
const ECHO_OVERLAP: f64 = 0.7;

const FILLER_CHARS: &str = "嗯啊呃哦额唔哎诶欸哼噢喔唉呀哈";
const FILLER_WORDS: &[&str] = &[
    "um", "uh", "uhm", "hm", "hmm", "mm", "mmm", "er", "ah", "oh", "eh",
];
const INTERRUPTIONS: &[&str] = &[
    "停",
    "停下",
    "停止",
    "停一下",
    "暂停",
    "取消",
    "别说了",
    "不对",
    "等等",
    "等一下",
    "stop",
    "cancel",
    "wait",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureBinding {
    pub workspace_id: String,
    pub thread_id: String,
    pub window_id: String,
    pub session_gen: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HoldReason {
    AudioTooShort,
    NoSpeech,
    NothingHeard,
    FillerOnly,
    PlaybackEcho,
    ManualReplay,
    Unbound,
}

pub fn screen_audio(utterance: &PcmUtterance) -> Option<HoldReason> {
    if utterance.sample_count() < MIN_SUBMIT_SAMPLES {
        return Some(HoldReason::AudioTooShort);
    }
    (active_speech_samples(utterance.pcm()) < MIN_ACTIVE_SPEECH_SAMPLES)
        .then_some(HoldReason::NoSpeech)
}

pub fn screen_text(text: &str, spoken_over: Option<&SpokenSentences>) -> Option<HoldReason> {
    let words = spoken_words(text);
    if words.is_empty() {
        return Some(HoldReason::NothingHeard);
    }
    if words.iter().all(|w| is_filler(w)) {
        return Some(HoldReason::FillerOnly);
    }
    spoken_over
        .is_some_and(|spoken| spoken.echoed_by(&words.concat()))
        .then_some(HoldReason::PlaybackEcho)
}

#[derive(Debug, Default)]
pub struct SpokenSentences {
    recent: VecDeque<String>,
}

impl SpokenSentences {
    pub fn remember(&mut self, sentence: &str) {
        if self.recent.len() == REMEMBERED_SENTENCES {
            self.recent.pop_front();
        }
        self.recent.push_back(spoken_words(sentence).concat());
    }

    fn echoed_by(&self, heard: &str) -> bool {
        if INTERRUPTIONS.contains(&heard) {
            return false;
        }
        let spoken: String = self.recent.iter().map(String::as_str).collect();
        let heard: Vec<char> = heard.chars().collect();
        if heard.len() < 4 {
            return spoken.contains(&heard.iter().collect::<String>());
        }
        let spoken: Vec<char> = spoken.chars().collect();
        let known: HashSet<&[char]> = spoken.windows(2).collect();
        let shared = heard.windows(2).filter(|pair| known.contains(pair)).count();
        shared as f64 >= ECHO_OVERLAP * (heard.len() - 1) as f64
    }
}

pub(crate) fn spoken_words(text: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut in_latin_word = false;
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            match words.last_mut() {
                Some(word) if in_latin_word => word.push(ch.to_ascii_lowercase()),
                _ => words.push(ch.to_ascii_lowercase().to_string()),
            }
            in_latin_word = true;
        } else {
            in_latin_word = false;
            if ch.is_alphanumeric() {
                words.push(ch.to_lowercase().collect());
            }
        }
    }
    words
}

fn is_filler(word: &str) -> bool {
    FILLER_WORDS.contains(&word) || word.chars().all(|c| FILLER_CHARS.contains(c))
}

fn active_speech_samples(pcm: &[u8]) -> usize {
    let levels: Vec<f64> = pcm
        .as_chunks::<{ FRAME_SAMPLES * 2 }>()
        .0
        .iter()
        .map(|frame| {
            let energy: f64 = frame
                .as_chunks::<2>()
                .0
                .iter()
                .map(|s| f64::from(i16::from_le_bytes(*s)) / 32_768.0)
                .map(|s| s * s)
                .sum();
            (energy / FRAME_SAMPLES as f64).sqrt()
        })
        .collect();
    let peak = levels.iter().copied().fold(0.0, f64::max);
    let threshold = SILENCE_RMS.max(peak * ACTIVE_SHARE_OF_PEAK);
    levels.iter().filter(|level| **level >= threshold).count() * FRAME_SAMPLES
}
