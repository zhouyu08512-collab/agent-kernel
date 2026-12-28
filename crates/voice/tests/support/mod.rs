#![allow(dead_code)]

use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use studio_glacier::egress_client::sha256_hex;
use studio_voice::live_voice_daemon::{AnchorRequirement, VoiceEngineSpec};
use studio_voice::pcm_replay_ring::PcmUtterance;
use studio_voice::voice_anchor::AnchorLock;
use studio_voice::voice_stage::VoiceStageBudget;

pub const GPU_OUT_OF_MEMORY: &str = "[METAL] Command buffer execution failed: Insufficient Memory (00000008:kIOGPUCommandBufferCallbackErrorOutOfMemory)";

const FAKE_MLX_CORE: &str = r#"
gpu, cpu = "gpu", "cpu"
float32, bfloat16, uint32 = "float32", "bfloat16", "uint32"
floating = "floating"
_default = gpu


class array:
    def __init__(self, dtype):
        self.dtype = dtype

    def astype(self, dtype):
        return array(dtype)


def issubdtype(dtype, _kind):
    return dtype in (float32, bfloat16)


def set_default_device(device):
    global _default
    _default = device


def default_device():
    return _default


def clear_cache():
    pass
"#;

const FAKE_MLX_NN: &str = r#"
from . import core as mx


class Module(dict):
    def named_modules(self):
        return [("", self)]

    def load_weights(self, *_args):
        self["scales"] = mx.array(mx.bfloat16)
        self["quantized"] = mx.array(mx.uint32)
        return self
"#;

const MOCK_PRELUDE: &str = r#"
import array, base64, functools, hashlib, json, math, os, queue, signal, sys, tempfile, threading, time, wave

HERE = os.path.dirname(os.path.abspath(__file__))
try:
    import mlx.core as mx
    import mlx.nn as nn
    DEVICE = mx.default_device()
except ImportError:
    mx = nn = None
    DEVICE = "gpu"
with open(os.path.join(HERE, "spawns.log"), "a") as handle:
    handle.write(DEVICE + "\n")



def record_cache_clear():
    with open(os.path.join(HERE, "cache.log"), "a") as handle:
        handle.write("cleared\n")


if mx is not None:
    mx.clear_cache = record_cache_clear

PROTO_OUT = sys.stdout
sys.stdout = sys.stderr
LOCK = threading.Lock()
MODEL = nn.Module() if nn else None


def emit(obj):
    with LOCK:
        PROTO_OUT.write(json.dumps(obj) + "\n")
        PROTO_OUT.flush()


def cfg(key, default=None):
    with open(os.path.join(HERE, "behaviour.json")) as handle:
        current = json.load(handle)
    return current.get(DEVICE + "_" + key, current.get(key, default))


def maybe_fail(point):
    fault = cfg("fault_at_" + point)
    if fault is None:
        return
    if fault.startswith("die:"):
        sys.stderr.write(fault[4:] + "\n")
        sys.stderr.flush()
        os.kill(os.getpid(), signal.SIGKILL)
    raise RuntimeError(fault)


def load_model():
    time.sleep(cfg("load_delay", 0))
    maybe_fail("load")
    if MODEL is not None:
        MODEL.load_weights()
"#;

const MOCK_ASR: &str = r#"
def transcribe(req):
    maybe_fail("infer")
    pcm = base64.b64decode(req["pcm_base64"])
    fd, path = tempfile.mkstemp(prefix="ak_asr_", suffix=".wav")
    os.close(fd)
    with wave.open(path, "wb") as out:
        out.setnchannels(1)
        out.setsampwidth(2)
        out.setframerate(int(req["sample_rate"]))
        out.writeframes(pcm)
    with open(os.path.join(HERE, "tmp_wavs.log"), "a") as handle:
        handle.write(path + "\n")
    time.sleep(cfg("infer_delay", 0))
    with open(path, "rb") as source:
        digest = hashlib.sha256(source.read()).hexdigest()
    os.unlink(path)
    if cfg("hears_other_audio"):
        digest = "0" * 64
    text = cfg("transcript") or "heard-" + hashlib.sha256(pcm).hexdigest()[:16]
    dtype = MODEL["scales"].dtype if MODEL else "none"
    return {"id": req["id"], "ok": True, "text": text, "audio_sha256": digest,
            "model": "mock-asr-" + DEVICE + "-" + dtype, "elapsed_ms": 1.5}


time.sleep(cfg("ready_delay", 0))
if cfg("exit_before_ready"):
    sys.stderr.write(cfg("exit_before_ready") + "\n")
    raise SystemExit(3)
emit({"event": "ready", "default_model": "mock-asr"})
for raw in sys.stdin:
    req = json.loads(raw)
    cmd = req.get("cmd")
    try:
        if cmd == "preload":
            load_model()
            emit({"id": req["id"], "ok": True, "loaded": True})
        elif cmd == "transcribe":
            emit(transcribe(req))
        else:
            emit({"id": req.get("id"), "ok": False, "error": "unknown_cmd"})
    except Exception as exc:
        emit({"id": req["id"], "ok": False, "error": str(exc)})
"#;

const MOCK_TTS: &str = r#"
JOBS = queue.Queue()
CANCELLED = set()


@functools.lru_cache
def tone(level, samples):
    return array.array("f", (level * math.sin(i / 9) for i in range(samples))).tobytes()


def read_commands():
    for raw in sys.stdin:
        msg = json.loads(raw)
        if msg["type"] == "cancel":
            CANCELLED.add(msg["id"])
            emit({"type": "cancelled_ack", "id": msg["id"]})
        elif msg["type"] == "ping":
            if not cfg("ignore_ping"):
                emit({"type": "pong", "id": msg["id"]})
        else:
            JOBS.put(msg)
    os._exit(0)


threading.Thread(target=read_commands, daemon=True).start()
with open(os.path.join(HERE, "anchor.log"), "a") as handle:
    handle.write(os.environ.get("AGENT_KERNEL_ANCHOR_WAV", "") + "\n")
try:
    load_model()
except Exception as exc:
    emit({"type": "fatal", "error": "model load failed: " + str(exc)})
    raise SystemExit(1)
if cfg("touch_anchor_during_load"):
    with open(os.environ["AGENT_KERNEL_ANCHOR_WAV"], "r+b") as handle:
        handle.seek(100)
        handle.write(b"\xff\xff")
emit({"type": "ready", "sample_rate": cfg("sample_rate", 24000), "anchor_sha256": cfg("anchor_sha256")})
while True:
    job = JOBS.get()
    rid = job["id"]
    with open(os.path.join(HERE, "jobs.log"), "a") as handle:
        handle.write(json.dumps(job) + "\n")
    try:
        total = cfg("chunks", 2)
        for idx in range(total):
            time.sleep(cfg("first_chunk_delay", 0) if idx == 0 else cfg("chunk_delay", 0))
            if rid in CANCELLED:
                break
            if idx == cfg("fault_after_chunks", 0):
                maybe_fail("infer")
            samples, raw = 4, (job["text"] + "|" + str(idx)).encode()
            if cfg("tone") is not None:
                samples = 9600
                raw = tone(cfg("tone"), samples)
            emit({"type": "chunk", "id": rid, "chunk_idx": idx + cfg("skip_chunks", 0), "sample_rate": 24000,
                  "samples": samples, "ttfb_ms": 7, "pcm_f32_b64": base64.b64encode(raw).decode()})
        emit({"type": "cancelled" if rid in CANCELLED else "done", "id": rid})
    except Exception as exc:
        emit({"type": "error", "id": rid, "error": str(exc)})
"#;

pub struct MockEngines {
    pub dir: PathBuf,
}

impl MockEngines {
    pub fn new(tag: &str, behaviour: Value) -> Self {
        let dir = unique_tmp_dir(tag);
        fs::write(dir.join("mock_asr.py"), format!("{MOCK_PRELUDE}{MOCK_ASR}"))
            .expect("write mock asr");
        fs::write(dir.join("mock_tts.py"), format!("{MOCK_PRELUDE}{MOCK_TTS}"))
            .expect("write mock tts");
        fs::write(dir.join("anchor.wav"), anchor_wav(24_000)).expect("write anchor");
        let engines = Self { dir };
        engines.set_behaviour(behaviour);
        engines
    }

    pub fn set_behaviour(&self, mut behaviour: Value) {
        if behaviour.get("anchor_sha256").is_none() {
            behaviour["anchor_sha256"] = json!(self.anchor_lock().sha256);
        }
        let staged = self.dir.join("behaviour.next");
        fs::write(&staged, behaviour.to_string()).expect("behaviour");
        fs::rename(staged, self.dir.join("behaviour.json")).expect("swap behaviour");
    }

    pub fn anchor_lock(&self) -> AnchorLock {
        lock_for(&anchor_wav(24_000), 24_000)
    }

    pub fn anchor_path(&self) -> PathBuf {
        self.dir.join("anchor.wav")
    }

    pub fn asr_spec(&self) -> VoiceEngineSpec {
        VoiceEngineSpec::asr(fake_mlx_python(), self.dir.join("mock_asr.py"))
    }

    pub fn tts_spec(&self) -> VoiceEngineSpec {
        VoiceEngineSpec::tts(
            fake_mlx_python(),
            self.dir.join("mock_tts.py"),
            AnchorRequirement {
                path: self.anchor_path(),
                lock: self.anchor_lock(),
            },
        )
    }

    pub fn spawned_devices(&self) -> Vec<String> {
        self.log_lines("spawns.log")
    }

    pub fn log_lines(&self, name: &str) -> Vec<String> {
        fs::read_to_string(self.dir.join(name))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }
}

impl Drop for MockEngines {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

pub fn unique_tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = PathBuf::from(format!(
        "/tmp/sn-voice-{tag}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

pub fn fake_mlx_python() -> PathBuf {
    static PYTHON: OnceLock<PathBuf> = OnceLock::new();
    PYTHON
        .get_or_init(|| {
            let sources = format!("{FAKE_MLX_CORE}{FAKE_MLX_NN}");
            let shared = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
                "fake-mlx-{}",
                &sha256_hex(sources.as_bytes())[..12]
            ));
            if shared.join("bin/python3").is_file() {
                return shared.join("bin/python3");
            }
            let venv = shared.with_extension(std::process::id().to_string());
            let status = Command::new("/usr/bin/python3")
                .args(["-I", "-m", "venv", "--without-pip", "--clear"])
                .arg(&venv)
                .status()
                .expect("create fake mlx venv");
            assert!(status.success());
            let site_packages = fs::read_dir(venv.join("lib"))
                .expect("venv lib")
                .flatten()
                .map(|e| e.path().join("site-packages"))
                .find(|p| p.is_dir())
                .expect("site-packages");
            let mlx = site_packages.join("mlx");
            fs::create_dir_all(&mlx).expect("fake mlx");
            fs::write(mlx.join("__init__.py"), "").expect("init");
            fs::write(mlx.join("core.py"), FAKE_MLX_CORE).expect("core");
            fs::write(mlx.join("nn.py"), FAKE_MLX_NN).expect("nn");
            if fs::rename(&venv, &shared).is_err() {
                let _ = fs::remove_dir_all(&venv);
            }
            shared.join("bin/python3")
        })
        .clone()
}

pub fn quick_budget() -> VoiceStageBudget {
    VoiceStageBudget {
        protocol: Duration::from_secs(5),
        model_load: Duration::from_secs(5),
        first_inference: Duration::from_secs(5),
        steady_inference: Duration::from_secs(5),
        tts_total: Duration::from_secs(10),
        ..VoiceStageBudget::gpu()
    }
}

pub fn utterance(capture_id: &str, millis: usize) -> PcmUtterance {
    let pcm: Vec<u8> = (0..millis * 16)
        .flat_map(|i| (((i * 37) % 9000) as i16 - 4500).to_le_bytes())
        .collect();
    PcmUtterance::try_from_pcm16(capture_id, pcm, 16_000).expect("utterance")
}

pub fn expected_transcript(utterance: &PcmUtterance) -> String {
    format!("heard-{}", &utterance.sha256()[..16])
}

pub fn anchor_wav(sample_rate: u32) -> Vec<u8> {
    let pcm: Vec<u8> = (0..2400u32)
        .flat_map(|i| (i as i16).to_le_bytes())
        .collect();
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    wav.extend_from_slice(&pcm);
    wav
}

pub fn lock_for(bytes: &[u8], sample_rate_hz: u32) -> AnchorLock {
    AnchorLock {
        sha256: sha256_hex(bytes),
        byte_len: bytes.len() as u64,
        sample_rate_hz,
    }
}
