use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use studio_glacier::egress_client::sha256_hex;

pub const SERENA_ANCHOR_SHA256: &str =
    "ad2e61385a4f965d89a1f3ada65f11f6893c5ba941af48ceb95dac5ff35c1270";
pub const SERENA_ANCHOR_BYTES: u64 = 253_484;
pub const SERENA_SAMPLE_RATE_HZ: u32 = 24_000;
pub const MAX_ANCHOR_BYTES: u64 = 20 * 1024 * 1024;
pub const ALLOWED_SAMPLE_RATES_HZ: [u32; 5] = [16_000, 22_050, 24_000, 44_100, 48_000];

pub fn is_allowed_sample_rate(sample_rate_hz: u32) -> bool {
    ALLOWED_SAMPLE_RATES_HZ.contains(&sample_rate_hz)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnchorStatus {
    DefaultSerena,
    CustomVoice,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnchorLock {
    pub sha256: String,
    pub byte_len: u64,
    pub sample_rate_hz: u32,
}

impl AnchorLock {
    pub fn serena() -> Self {
        Self {
            sha256: SERENA_ANCHOR_SHA256.to_string(),
            byte_len: SERENA_ANCHOR_BYTES,
            sample_rate_hz: SERENA_SAMPLE_RATE_HZ,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnchorRejection {
    Missing,
    NotRegularFile,
    Unreadable(String),
    TooLarge { max: u64, got: u64 },
    SizeMismatch { expected: u64, got: u64 },
    Sha256Mismatch { got: String },
    NotPcmWav,
    UnsupportedSampleRate { got: u32 },
    SampleRateMismatch { expected: u32, got: u32 },
    EngineDisagrees(String),
}

impl AnchorRejection {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::NotRegularFile => "not_regular_file",
            Self::Unreadable(_) => "unreadable",
            Self::TooLarge { .. } => "too_large",
            Self::SizeMismatch { .. } => "size_mismatch",
            Self::Sha256Mismatch { .. } => "sha256_mismatch",
            Self::NotPcmWav => "not_pcm_wav",
            Self::UnsupportedSampleRate { .. } => "unsupported_sample_rate",
            Self::SampleRateMismatch { .. } => "sample_rate_mismatch",
            Self::EngineDisagrees(_) => "engine_disagrees",
        }
    }
}

impl fmt::Display for AnchorRejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(detail) | Self::EngineDisagrees(detail) => {
                write!(f, "{}:{detail}", self.code())
            }
            Self::TooLarge { max, got } => write!(f, "{}:max={max},got={got}", self.code()),
            Self::SizeMismatch { expected, got } => {
                write!(f, "{}:expected={expected},got={got}", self.code())
            }
            Self::UnsupportedSampleRate { got } => write!(f, "{}:got={got}", self.code()),
            Self::SampleRateMismatch { expected, got } => {
                write!(f, "{}:expected={expected},got={got}", self.code())
            }
            Self::Sha256Mismatch { got } => write!(f, "{}:got={got}", self.code()),
            Self::Missing | Self::NotRegularFile | Self::NotPcmWav => f.write_str(self.code()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedAnchor {
    pub path: PathBuf,
    pub sha256: String,
    pub sample_rate_hz: u32,
    pub status: AnchorStatus,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnchorInspection {
    pub verified: bool,
    pub status: AnchorStatus,
    pub path: Option<PathBuf>,
    pub expected_sha256: String,
    pub actual_sha256: Option<String>,
    pub sample_rate_hz: u32,
    pub warning: Option<String>,
    pub rejection: Option<String>,
}

impl AnchorInspection {
    pub fn inspect(path: Option<&Path>, lock: &AnchorLock) -> Self {
        match path
            .ok_or(AnchorRejection::Missing)
            .and_then(|p| verify_anchor(p, lock))
        {
            Ok(verified) => Self {
                verified: true,
                status: verified.status,
                path: Some(verified.path),
                expected_sha256: lock.sha256.clone(),
                actual_sha256: Some(verified.sha256),
                sample_rate_hz: verified.sample_rate_hz,
                warning: verified.warning,
                rejection: None,
            },
            Err(err) => Self {
                verified: false,
                status: AnchorStatus::Rejected,
                path: path.map(Path::to_path_buf),
                expected_sha256: lock.sha256.clone(),
                actual_sha256: None,
                sample_rate_hz: lock.sample_rate_hz,
                warning: None,
                rejection: Some(err.code().to_string()),
            },
        }
    }
}

/// Validates a voice anchor WAV file against genuine safety checks (non-symlink regular
/// file, `<= 20 MiB`, valid RIFF/WAVE PCM format tag 1, supported sample rate).
///
/// If the file matches `lock` exactly it is reported as [`AnchorStatus::DefaultSerena`];
/// otherwise any valid custom local WAV is accepted as [`AnchorStatus::CustomVoice`] with
/// a warning rather than hard-rejected.
pub fn verify_anchor(path: &Path, lock: &AnchorLock) -> Result<VerifiedAnchor, AnchorRejection> {
    let meta = fs::symlink_metadata(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => AnchorRejection::Missing,
        _ => AnchorRejection::Unreadable(e.to_string()),
    })?;
    if !meta.file_type().is_file() {
        return Err(AnchorRejection::NotRegularFile);
    }
    if meta.len() > MAX_ANCHOR_BYTES {
        return Err(AnchorRejection::TooLarge {
            max: MAX_ANCHOR_BYTES,
            got: meta.len(),
        });
    }
    let bytes = fs::read(path).map_err(|e| AnchorRejection::Unreadable(e.to_string()))?;
    if bytes.len() as u64 > MAX_ANCHOR_BYTES {
        return Err(AnchorRejection::TooLarge {
            max: MAX_ANCHOR_BYTES,
            got: bytes.len() as u64,
        });
    }
    let sample_rate_hz = wav_pcm_sample_rate(&bytes).ok_or(AnchorRejection::NotPcmWav)?;
    if !is_allowed_sample_rate(sample_rate_hz) {
        return Err(AnchorRejection::UnsupportedSampleRate {
            got: sample_rate_hz,
        });
    }
    let digest = sha256_hex(&bytes);
    let matches_default = digest == lock.sha256
        && bytes.len() as u64 == lock.byte_len
        && sample_rate_hz == lock.sample_rate_hz;
    let (status, warning) = if matches_default {
        (AnchorStatus::DefaultSerena, None)
    } else {
        (
            AnchorStatus::CustomVoice,
            Some(format!(
                "custom_voice_anchor:sha256={digest},sample_rate_hz={sample_rate_hz}"
            )),
        )
    };
    Ok(VerifiedAnchor {
        path: path.to_path_buf(),
        sha256: digest,
        sample_rate_hz,
        status,
        warning,
    })
}

fn wav_pcm_sample_rate(bytes: &[u8]) -> Option<u32> {
    const PCM_FORMAT_TAG: u16 = 1;
    if bytes.get(0..4)? != b"RIFF" || bytes.get(8..12)? != b"WAVE" {
        return None;
    }
    let mut offset = 12usize;
    loop {
        let id = bytes.get(offset..offset + 4)?;
        let len = u32::from_le_bytes(bytes.get(offset + 4..offset + 8)?.try_into().ok()?) as usize;
        let body = offset + 8;
        if id == b"fmt " {
            let format = u16::from_le_bytes(bytes.get(body..body + 2)?.try_into().ok()?);
            let rate = u32::from_le_bytes(bytes.get(body + 4..body + 8)?.try_into().ok()?);
            return (format == PCM_FORMAT_TAG).then_some(rate);
        }
        offset = body.checked_add(len)?.checked_add(len % 2)?;
    }
}
