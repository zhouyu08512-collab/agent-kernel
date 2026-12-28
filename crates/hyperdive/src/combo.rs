use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ComboTrackOp {
    KeyDown {
        key: String,
    },
    KeyUp {
        key: String,
    },
    KeyTap {
        key: String,
        #[serde(default)]
        hold_ms: Option<u64>,
    },
    MouseDown {
        #[serde(default)]
        button: Option<String>,
    },
    MouseUp {
        #[serde(default)]
        button: Option<String>,
    },
    MouseBurst {
        #[serde(default)]
        button: Option<String>,
        count: u32,
        interval_ms: u64,
        #[serde(default)]
        hold_ms: Option<u64>,
    },
    MouseDelta {
        dx: f64,
        dy: f64,
        duration_ms: u64,
        #[serde(default)]
        easing: Option<String>,
    },
    ReleaseAll,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ComboTrackEvent {
    pub at_ms: u64,
    pub action: ComboTrackOp,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ComboSequence {
    pub name: String,
    #[serde(default)]
    pub target_app_filter: Option<String>,
    #[serde(default = "default_tick_hz")]
    pub tick_hz: u32,
    #[serde(default = "default_max_total_ms")]
    pub max_total_ms: u64,
    pub events: Vec<ComboTrackEvent>,
}

fn default_tick_hz() -> u32 {
    120
}

fn default_max_total_ms() -> u64 {
    2500
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct HeldStateSnapshot {
    pub keys: Vec<String>,
    pub mouse_buttons: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ComboExecutionReport {
    pub ok: bool,
    pub combo_name: String,
    pub events_emitted: usize,
    pub elapsed_ms: f64,
    pub jitter_p50_ms: f64,
    pub jitter_p95_ms: f64,
    pub aborted: bool,
    pub abort_reason: Option<String>,
    pub held_after: HeldStateSnapshot,
}

#[derive(Debug, Clone)]
pub struct ComboRegistry {
    path: PathBuf,
    combos: BTreeMap<String, ComboSequence>,
}

impl ComboRegistry {
    pub fn load_or_default(path: PathBuf) -> Self {
        let mut reg = Self {
            path,
            combos: BTreeMap::new(),
        };
        for preset in builtin_game_combos() {
            reg.combos.insert(preset.name.clone(), preset);
        }
        if reg.path.exists() {
            if let Ok(raw) = std::fs::read_to_string(&reg.path) {
                if let Ok(list) = serde_json::from_str::<Vec<ComboSequence>>(&raw) {
                    for item in list {
                        reg.combos.insert(item.name.clone(), item);
                    }
                }
            }
        }
        reg
    }

    pub fn list(&self) -> Vec<ComboSequence> {
        self.combos.values().cloned().collect()
    }

    /// Explicit exact-name lookup only (no keyword / substring auto-triggering).
    pub fn get(&self, name: &str) -> Option<&ComboSequence> {
        let needle = name.trim().to_ascii_lowercase();
        self.combos
            .values()
            .find(|c| c.name.to_ascii_lowercase() == needle)
    }

    pub fn save_custom(&mut self, combo: ComboSequence) -> Result<(), String> {
        let name = combo.name.trim().to_string();
        if name.is_empty() {
            return Err("combo_name_empty".to_string());
        }
        self.combos.insert(name, combo);
        persist_combos(&self.path, &self.list())
    }
}

fn persist_combos(path: &Path, list: &[ComboSequence]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create_combo_dir:{e}"))?;
    }
    let data = serde_json::to_string_pretty(list).map_err(|e| format!("serialize_combos:{e}"))?;
    std::fs::write(path, data).map_err(|e| format!("write_combos:{e}"))
}

pub fn builtin_game_combos() -> Vec<ComboSequence> {
    vec![
        ComboSequence {
            name: "fps_sprint_ads_sweep_burst".into(),
            target_app_filter: None,
            tick_hz: 120,
            max_total_ms: 2500,
            events: vec![
                ComboTrackEvent {
                    at_ms: 0,
                    action: ComboTrackOp::KeyDown { key: "w".into() },
                },
                ComboTrackEvent {
                    at_ms: 0,
                    action: ComboTrackOp::KeyDown {
                        key: "shift".into(),
                    },
                },
                ComboTrackEvent {
                    at_ms: 60,
                    action: ComboTrackOp::MouseDown {
                        button: Some("right".into()),
                    },
                },
                ComboTrackEvent {
                    at_ms: 80,
                    action: ComboTrackOp::MouseDelta {
                        dx: 240.0,
                        dy: -12.0,
                        duration_ms: 220,
                        easing: Some("smooth".into()),
                    },
                },
                ComboTrackEvent {
                    at_ms: 110,
                    action: ComboTrackOp::KeyTap {
                        key: "space".into(),
                        hold_ms: Some(30),
                    },
                },
                ComboTrackEvent {
                    at_ms: 140,
                    action: ComboTrackOp::MouseBurst {
                        button: Some("left".into()),
                        count: 5,
                        interval_ms: 75,
                        hold_ms: Some(25),
                    },
                },
                ComboTrackEvent {
                    at_ms: 260,
                    action: ComboTrackOp::KeyTap {
                        key: "e".into(),
                        hold_ms: Some(30),
                    },
                },
                ComboTrackEvent {
                    at_ms: 560,
                    action: ComboTrackOp::MouseUp {
                        button: Some("right".into()),
                    },
                },
                ComboTrackEvent {
                    at_ms: 580,
                    action: ComboTrackOp::KeyTap {
                        key: "r".into(),
                        hold_ms: Some(35),
                    },
                },
                ComboTrackEvent {
                    at_ms: 650,
                    action: ComboTrackOp::KeyUp {
                        key: "shift".into(),
                    },
                },
                ComboTrackEvent {
                    at_ms: 650,
                    action: ComboTrackOp::KeyUp { key: "w".into() },
                },
            ],
        },
        ComboSequence {
            name: "fps_jump_shoot_strafe".into(),
            target_app_filter: None,
            tick_hz: 120,
            max_total_ms: 1800,
            events: vec![
                ComboTrackEvent {
                    at_ms: 0,
                    action: ComboTrackOp::KeyDown { key: "d".into() },
                },
                ComboTrackEvent {
                    at_ms: 0,
                    action: ComboTrackOp::KeyTap {
                        key: "space".into(),
                        hold_ms: Some(35),
                    },
                },
                ComboTrackEvent {
                    at_ms: 35,
                    action: ComboTrackOp::MouseBurst {
                        button: Some("left".into()),
                        count: 4,
                        interval_ms: 85,
                        hold_ms: Some(24),
                    },
                },
                ComboTrackEvent {
                    at_ms: 220,
                    action: ComboTrackOp::KeyUp { key: "d".into() },
                },
                ComboTrackEvent {
                    at_ms: 230,
                    action: ComboTrackOp::KeyDown { key: "a".into() },
                },
                ComboTrackEvent {
                    at_ms: 480,
                    action: ComboTrackOp::KeyUp { key: "a".into() },
                },
            ],
        },
        ComboSequence {
            name: "fps_turn_right_90".into(),
            target_app_filter: None,
            tick_hz: 120,
            max_total_ms: 800,
            events: vec![ComboTrackEvent {
                at_ms: 0,
                action: ComboTrackOp::MouseDelta {
                    dx: 360.0,
                    dy: 0.0,
                    duration_ms: 220,
                    easing: Some("smooth".into()),
                },
            }],
        },
        ComboSequence {
            name: "fps_turn_left_90".into(),
            target_app_filter: None,
            tick_hz: 120,
            max_total_ms: 800,
            events: vec![ComboTrackEvent {
                at_ms: 0,
                action: ComboTrackOp::MouseDelta {
                    dx: -360.0,
                    dy: 0.0,
                    duration_ms: 220,
                    easing: Some("smooth".into()),
                },
            }],
        },
        ComboSequence {
            name: "fps_turn_180".into(),
            target_app_filter: None,
            tick_hz: 120,
            max_total_ms: 1000,
            events: vec![ComboTrackEvent {
                at_ms: 0,
                action: ComboTrackOp::MouseDelta {
                    dx: 720.0,
                    dy: 0.0,
                    duration_ms: 300,
                    easing: Some("smooth".into()),
                },
            }],
        },
        ComboSequence {
            name: "fps_burst_5_reload".into(),
            target_app_filter: None,
            tick_hz: 120,
            max_total_ms: 1500,
            events: vec![
                ComboTrackEvent {
                    at_ms: 0,
                    action: ComboTrackOp::MouseBurst {
                        button: Some("left".into()),
                        count: 5,
                        interval_ms: 80,
                        hold_ms: Some(25),
                    },
                },
                ComboTrackEvent {
                    at_ms: 460,
                    action: ComboTrackOp::KeyTap {
                        key: "r".into(),
                        hold_ms: Some(35),
                    },
                },
            ],
        },
    ]
}
