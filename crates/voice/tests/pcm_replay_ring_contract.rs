mod support;

use studio_voice::pcm_replay_ring::{
    decode_base64, encode_base64, PcmRejection, PcmReplayRing, PcmUtterance,
};
use support::utterance;

const BYTES_PER_MS: usize = 32;

#[test]
fn contract_pcm_replay_ring_positive_replays_identical_audio_and_never_evicts_the_current_sentence()
{
    for len in 0..64usize {
        let raw: Vec<u8> = (0..len).map(|i| (i * 91 + 7) as u8).collect();
        let encoded = encode_base64(&raw);
        if len > 0 {
            assert_eq!(decode_base64(&encoded).as_deref(), Some(raw.as_slice()));
        }
    }
    assert_eq!(
        encode_base64(b"any carnal pleas"),
        "YW55IGNhcm5hbCBwbGVhcw=="
    );

    let spoken = utterance("cap-1", 100);
    let decoded = PcmUtterance::try_from_base64("cap-1", &spoken.to_base64(), 16_000).expect("b64");
    assert_eq!(decoded, spoken);
    assert_eq!(spoken.sample_count(), 1600);
    assert_eq!(spoken.duration().as_millis(), 100);

    let mut ring = PcmReplayRing::with_capacity(250 * BYTES_PER_MS);
    ring.begin(spoken.clone()).expect("first");
    ring.begin(utterance("cap-2", 100)).expect("second");
    ring.retain_for_replay("cap-2");
    ring.begin(utterance("cap-3", 100))
        .expect("third evicts idle");
    let ids: Vec<String> = ring.captures().into_iter().map(|c| c.capture_id).collect();
    assert_eq!(ids, ["cap-1", "cap-3"]);

    ring.retain_for_replay("cap-1");
    let replay = ring.begin_replay("cap-1").expect("replay");
    assert_eq!(replay.pcm(), spoken.pcm());
    assert_eq!(replay.sha256(), spoken.sha256());
    ring.release("cap-1");
    ring.release("cap-3");
    assert_eq!(ring.retained_bytes(), 0);
}

#[test]
fn contract_pcm_replay_ring_negative_rejects_bad_audio_and_double_dispatch() {
    let ok = vec![0u8; 640];
    let reject = |id: &str, pcm: Vec<u8>, rate: u32| {
        PcmUtterance::try_from_pcm16(id, pcm, rate).expect_err("rejected")
    };
    assert_eq!(
        reject("", ok.clone(), 16_000),
        PcmRejection::InvalidCaptureId
    );
    assert_eq!(
        reject("a/../b", ok.clone(), 16_000),
        PcmRejection::InvalidCaptureId
    );
    assert_eq!(
        reject("cap", ok.clone(), 48_000),
        PcmRejection::UnsupportedSampleRate(48_000)
    );
    assert_eq!(
        reject("cap", vec![0; 641], 16_000),
        PcmRejection::OddByteLength
    );
    assert_eq!(
        reject("cap", vec![0; 638], 16_000),
        PcmRejection::TooShort { samples: 319 }
    );
    for bad in ["", "abc", "ab=c", "a===", "####", "QUJD\n", "QR=="] {
        assert_eq!(decode_base64(bad), None, "{bad:?}");
    }

    let mut ring = PcmReplayRing::with_capacity(150 * BYTES_PER_MS);
    ring.begin(utterance("cap-1", 100)).expect("first");
    assert_eq!(
        ring.begin(utterance("cap-1", 100)).unwrap_err(),
        PcmRejection::CaptureInFlight("cap-1".to_string())
    );
    assert_eq!(
        ring.begin_replay("cap-1").unwrap_err(),
        PcmRejection::CaptureInFlight("cap-1".to_string())
    );
    assert_eq!(
        ring.begin(utterance("cap-2", 100)).unwrap_err(),
        PcmRejection::RingFullOfInFlightCaptures
    );
    assert!(matches!(
        ring.begin(utterance("cap-3", 500)).unwrap_err(),
        PcmRejection::ExceedsRingCapacity { .. }
    ));
    assert_eq!(
        ring.begin_replay("never-seen").unwrap_err(),
        PcmRejection::CaptureNotRetained("never-seen".to_string())
    );
    assert_eq!(ring.captures().len(), 1);
}
