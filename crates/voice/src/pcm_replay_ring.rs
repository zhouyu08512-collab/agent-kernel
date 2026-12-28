use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use studio_glacier::egress_client::sha256_hex;

pub const CAPTURE_SAMPLE_RATE_HZ: u32 = 16_000;
pub const DEFAULT_RING_CAPACITY_BYTES: usize = 16 * 1024 * 1024;
const BYTES_PER_SAMPLE: usize = 2;
const MAX_CAPTURE_ID_LEN: usize = 64;
const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PcmRejection {
    InvalidCaptureId,
    InvalidBase64,
    OddByteLength,
    TooShort { samples: usize },
    UnsupportedSampleRate(u32),
    CaptureInFlight(String),
    CaptureNotRetained(String),
    ExceedsRingCapacity { bytes: usize, capacity: usize },
    RingFullOfInFlightCaptures,
}

impl PcmRejection {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidCaptureId => "invalid_capture_id",
            Self::InvalidBase64 => "invalid_pcm_base64",
            Self::OddByteLength => "pcm_not_16bit_aligned",
            Self::TooShort { .. } => "audio_too_short",
            Self::UnsupportedSampleRate(_) => "unsupported_sample_rate",
            Self::CaptureInFlight(_) => "capture_in_flight",
            Self::CaptureNotRetained(_) => "capture_not_retained",
            Self::ExceedsRingCapacity { .. } => "audio_too_long",
            Self::RingFullOfInFlightCaptures => "voice_replay_ring_busy",
        }
    }
}

impl fmt::Display for PcmRejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for PcmRejection {}

#[derive(Clone, PartialEq, Eq)]
pub struct PcmUtterance {
    capture_id: String,
    pcm: Arc<[u8]>,
    sha256: String,
}

impl fmt::Debug for PcmUtterance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PcmUtterance")
            .field("capture_id", &self.capture_id)
            .field("samples", &self.sample_count())
            .field("sha256", &self.sha256)
            .finish()
    }
}

impl PcmUtterance {
    pub fn try_from_pcm16(
        capture_id: &str,
        pcm: Vec<u8>,
        sample_rate_hz: u32,
    ) -> Result<Self, PcmRejection> {
        const MIN_SAMPLES: usize = 320;
        if capture_id.is_empty()
            || capture_id.len() > MAX_CAPTURE_ID_LEN
            || !capture_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(PcmRejection::InvalidCaptureId);
        }
        if sample_rate_hz != CAPTURE_SAMPLE_RATE_HZ {
            return Err(PcmRejection::UnsupportedSampleRate(sample_rate_hz));
        }
        if !pcm.len().is_multiple_of(BYTES_PER_SAMPLE) {
            return Err(PcmRejection::OddByteLength);
        }
        let samples = pcm.len() / BYTES_PER_SAMPLE;
        if samples < MIN_SAMPLES {
            return Err(PcmRejection::TooShort { samples });
        }
        Ok(Self {
            capture_id: capture_id.to_string(),
            sha256: sha256_hex(&pcm),
            pcm: pcm.into(),
        })
    }

    pub fn try_from_base64(
        capture_id: &str,
        pcm_base64: &str,
        sample_rate_hz: u32,
    ) -> Result<Self, PcmRejection> {
        let pcm = decode_base64(pcm_base64.trim()).ok_or(PcmRejection::InvalidBase64)?;
        Self::try_from_pcm16(capture_id, pcm, sample_rate_hz)
    }

    pub fn capture_id(&self) -> &str {
        &self.capture_id
    }

    pub fn pcm(&self) -> &[u8] {
        &self.pcm
    }

    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    pub fn sample_count(&self) -> usize {
        self.pcm.len() / BYTES_PER_SAMPLE
    }

    pub fn duration(&self) -> Duration {
        Duration::from_millis(
            (self.sample_count() as u64).saturating_mul(1000) / u64::from(CAPTURE_SAMPLE_RATE_HZ),
        )
    }

    pub fn to_base64(&self) -> String {
        encode_base64(&self.pcm)
    }

    pub fn wav_sha256(&self) -> String {
        const HEADER_LEN: usize = 44;
        let data_len = self.pcm.len() as u32;
        let mut wav = Vec::with_capacity(HEADER_LEN + self.pcm.len());
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(data_len + HEADER_LEN as u32 - 8).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&CAPTURE_SAMPLE_RATE_HZ.to_le_bytes());
        wav.extend_from_slice(&(CAPTURE_SAMPLE_RATE_HZ * BYTES_PER_SAMPLE as u32).to_le_bytes());
        wav.extend_from_slice(&(BYTES_PER_SAMPLE as u16).to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.extend_from_slice(&self.pcm);
        sha256_hex(&wav)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetainedCapture {
    pub capture_id: String,
    pub duration_ms: u64,
    pub in_flight: bool,
}

#[derive(Debug)]
struct RingEntry {
    utterance: Arc<PcmUtterance>,
    in_flight: bool,
}

#[derive(Debug)]
pub struct PcmReplayRing {
    capacity_bytes: usize,
    entries: VecDeque<RingEntry>,
}

impl PcmReplayRing {
    pub fn with_capacity(capacity_bytes: usize) -> Self {
        Self {
            capacity_bytes,
            entries: VecDeque::new(),
        }
    }

    pub fn begin(&mut self, utterance: PcmUtterance) -> Result<Arc<PcmUtterance>, PcmRejection> {
        let bytes = utterance.pcm.len();
        if bytes > self.capacity_bytes {
            return Err(PcmRejection::ExceedsRingCapacity {
                bytes,
                capacity: self.capacity_bytes,
            });
        }
        if let Some(existing) = self.position(&utterance.capture_id) {
            if self.entries[existing].in_flight {
                return Err(PcmRejection::CaptureInFlight(utterance.capture_id));
            }
            self.entries.remove(existing);
        }
        while self.retained_bytes() + bytes > self.capacity_bytes {
            let oldest_idle = self
                .entries
                .iter()
                .position(|e| !e.in_flight)
                .ok_or(PcmRejection::RingFullOfInFlightCaptures)?;
            self.entries.remove(oldest_idle);
        }
        let utterance = Arc::new(utterance);
        self.entries.push_back(RingEntry {
            utterance: Arc::clone(&utterance),
            in_flight: true,
        });
        Ok(utterance)
    }

    pub fn begin_replay(&mut self, capture_id: &str) -> Result<Arc<PcmUtterance>, PcmRejection> {
        let entry = self
            .entries
            .iter_mut()
            .find(|e| e.utterance.capture_id == capture_id)
            .ok_or_else(|| PcmRejection::CaptureNotRetained(capture_id.to_string()))?;
        if entry.in_flight {
            return Err(PcmRejection::CaptureInFlight(capture_id.to_string()));
        }
        entry.in_flight = true;
        Ok(Arc::clone(&entry.utterance))
    }

    pub fn release(&mut self, capture_id: &str) {
        self.entries
            .retain(|e| e.utterance.capture_id != capture_id);
    }

    pub fn retain_for_replay(&mut self, capture_id: &str) {
        if let Some(idx) = self.position(capture_id) {
            self.entries[idx].in_flight = false;
        }
    }

    pub fn captures(&self) -> Vec<RetainedCapture> {
        self.entries
            .iter()
            .map(|e| RetainedCapture {
                capture_id: e.utterance.capture_id.clone(),
                duration_ms: e.utterance.duration().as_millis() as u64,
                in_flight: e.in_flight,
            })
            .collect()
    }

    pub fn retained_bytes(&self) -> usize {
        self.entries.iter().map(|e| e.utterance.pcm.len()).sum()
    }

    fn position(&self, capture_id: &str) -> Option<usize> {
        self.entries
            .iter()
            .position(|e| e.utterance.capture_id == capture_id)
    }
}

impl Default for PcmReplayRing {
    fn default() -> Self {
        Self::with_capacity(DEFAULT_RING_CAPACITY_BYTES)
    }
}

pub fn encode_base64(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let word = (u32::from(chunk[0]) << 16)
            | (u32::from(chunk.get(1).copied().unwrap_or(0)) << 8)
            | u32::from(chunk.get(2).copied().unwrap_or(0));
        for position in 0..4 {
            if position <= chunk.len() {
                let index = (word >> (18 - 6 * position)) & 0x3f;
                out.push(char::from(BASE64_ALPHABET[index as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let padding = bytes.iter().rev().take_while(|b| **b == b'=').count();
    if padding > 2 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    let mut word = 0u32;
    let mut bits = 0u32;
    for byte in &bytes[..bytes.len() - padding] {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        word = (word << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((word >> bits) as u8);
            word &= (1 << bits) - 1;
        }
    }
    (word == 0).then_some(out)
}
