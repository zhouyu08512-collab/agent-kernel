use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopMode {
    Observe,
    AssistPublicAx,
    DriveMouseOnly,
    DriveMixed,
    HighSpeedBench,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MotionProfile {
    SmoothGlide,
    HighSpeedDirect,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DesktopLogicalPt {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CapturePx {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ModelImgPx {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowLocalPt {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LogicalRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl LogicalRect {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !self.x.is_finite()
            || !self.y.is_finite()
            || !self.width.is_finite()
            || !self.height.is_finite()
        {
            return Err("rect_non_finite");
        }
        if self.width <= 0.0 || self.height <= 0.0 {
            return Err("rect_non_positive_size");
        }
        Ok(())
    }

    pub fn right(&self) -> f64 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f64 {
        self.y + self.height
    }

    pub fn contains_point(&self, pt: DesktopLogicalPt) -> bool {
        pt.x.is_finite()
            && pt.y.is_finite()
            && pt.x >= self.x
            && pt.x <= self.right()
            && pt.y >= self.y
            && pt.y <= self.bottom()
    }

    pub fn contains_rect(&self, inner: &LogicalRect) -> bool {
        const EPS: f64 = 1e-6;
        inner.x + EPS >= self.x
            && inner.y + EPS >= self.y
            && inner.right() <= self.right() + EPS
            && inner.bottom() <= self.bottom() + EPS
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturePxRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecureMaskState {
    VerifiedClear,
    Masked,
    Unverifiable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopActionRisk {
    Routine,
    HighRisk,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopSessionLease {
    pub lease_id: String,
    pub workspace_id: String,
    pub thread_id: String,
    pub granted_estop_epoch: u64,
    pub granted_at_ms: u64,
    pub active: bool,
}

impl DesktopSessionLease {
    pub fn is_valid(&self, current_estop_epoch: u64) -> bool {
        self.active && self.granted_estop_epoch == current_estop_epoch
    }
}

/// Classifies whether a desktop action target/goal requires secondary click confirmation
/// even when a routine single-session desktop lease is active.
pub fn classify_desktop_risk(
    target_app_or_url: &str,
    goal: &str,
) -> (DesktopActionRisk, Option<&'static str>) {
    let target_l = target_app_or_url.to_ascii_lowercase();
    let goal_l = goal.to_ascii_lowercase();

    const HIGH_RISK_APPS: &[(&str, &str)] = &[
        ("com.apple.terminal", "high_risk_system_app:terminal"),
        ("com.googlecode.iterm2", "high_risk_system_app:iterm"),
        ("dev.warp.warp-stable", "high_risk_system_app:warp"),
        (
            "com.apple.systempreferences",
            "high_risk_system_app:system_settings",
        ),
        (
            "com.apple.systemsettings",
            "high_risk_system_app:system_settings",
        ),
        ("com.apple.keychainaccess", "high_risk_system_app:keychain"),
        ("com.apple.diskutility", "high_risk_system_app:disk_utility"),
        ("com.1password", "high_risk_system_app:password_manager"),
        ("com.bitwarden", "high_risk_system_app:password_manager"),
    ];
    for (needle, reason) in HIGH_RISK_APPS {
        if target_l.contains(needle) {
            return (DesktopActionRisk::HighRisk, Some(reason));
        }
    }

    const HIGH_RISK_GOAL_PHRASES: &[(&str, &str)] = &[
        ("银行卡", "high_risk_action:bank_card"),
        ("信用卡", "high_risk_action:bank_card"),
        ("身份证", "high_risk_action:identity"),
        ("护照", "high_risk_action:identity"),
        ("验证码", "high_risk_action:credentials"),
        ("上传", "high_risk_action:upload"),
        ("外发", "high_risk_action:upload"),
        ("提交个人", "high_risk_action:identity"),
        ("upload", "high_risk_action:upload"),
        ("passport", "high_risk_action:identity"),
        ("identity card", "high_risk_action:identity"),
        ("bank card", "high_risk_action:bank_card"),
        ("credit card", "high_risk_action:bank_card"),
        ("付款", "high_risk_action:payment"),
        ("支付", "high_risk_action:payment"),
        ("结账", "high_risk_action:payment"),
        ("转账", "high_risk_action:payment"),
        ("下单", "high_risk_action:payment"),
        ("购买", "high_risk_action:payment"),
        ("清空废纸篓", "high_risk_action:destructive_delete"),
        ("永久删除", "high_risk_action:destructive_delete"),
        ("删除文件", "high_risk_action:destructive_delete"),
        ("删掉", "high_risk_action:destructive_delete"),
        ("格式化", "high_risk_action:destructive_system"),
        ("抹掉磁盘", "high_risk_action:destructive_system"),
        ("系统设置", "high_risk_action:system_settings"),
        ("修改权限", "high_risk_action:system_permissions"),
        ("钥匙串", "high_risk_action:credentials"),
        ("输入密码", "high_risk_action:credentials"),
        ("payment", "high_risk_action:payment"),
        ("checkout", "high_risk_action:payment"),
        ("wire transfer", "high_risk_action:payment"),
        ("purchase", "high_risk_action:payment"),
        ("empty trash", "high_risk_action:destructive_delete"),
        ("permanently delete", "high_risk_action:destructive_delete"),
        ("delete file", "high_risk_action:destructive_delete"),
        ("erase disk", "high_risk_action:destructive_system"),
        ("format drive", "high_risk_action:destructive_system"),
        ("system settings", "high_risk_action:system_settings"),
        ("keychain", "high_risk_action:credentials"),
        ("enter password", "high_risk_action:credentials"),
    ];
    for (needle, reason) in HIGH_RISK_GOAL_PHRASES {
        if goal_l.contains(needle) {
            return (DesktopActionRisk::HighRisk, Some(reason));
        }
    }
    (DesktopActionRisk::Routine, None)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VisualAtomicAction {
    Click {
        x: i32,
        y: i32,
    },
    RightClick {
        x: i32,
        y: i32,
    },
    DoubleClick {
        x: i32,
        y: i32,
    },
    Key {
        key: String,
    },
    TypeText {
        text: String,
    },
    Hotkey {
        key: String,
        modifiers: Vec<String>,
    },
    Drag {
        from_x: i32,
        from_y: i32,
        to_x: i32,
        to_y: i32,
    },
    Scroll {
        x: i32,
        y: i32,
        dx: i32,
        dy: i32,
    },
    OpenApp {
        app_name: String,
    },
}

fn is_valid_visual_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    if matches!(
        k.as_str(),
        "space"
            | "return"
            | "enter"
            | "escape"
            | "esc"
            | "tab"
            | "backspace"
            | "delete"
            | "left"
            | "right"
            | "up"
            | "down"
            | "home"
            | "end"
            | "pageup"
            | "pagedown"
            | "f1"
            | "f2"
            | "f3"
            | "f4"
            | "f5"
            | "f6"
            | "f7"
            | "f8"
            | "f9"
            | "f10"
            | "f11"
            | "f12"
    ) {
        return true;
    }
    let mut chars = k.chars();
    matches!(
        (chars.next(), chars.next()),
        (Some(c), None) if c.is_ascii_alphanumeric() || matches!(c, '-' | '=' | '[' | ']' | '\\' | ';' | '\'' | ',' | '.' | '/' | '`')
    )
}

fn is_valid_modifier(m: &str) -> bool {
    matches!(
        m.to_ascii_lowercase().as_str(),
        "command" | "cmd" | "meta" | "control" | "ctrl" | "option" | "alt" | "shift"
    )
}

fn point_in_safe_margin(x: i32, y: i32, frame_width: u32, frame_height: u32) -> bool {
    x >= 2 && y >= 2 && x < (frame_width as i32) - 2 && y < (frame_height as i32) - 2
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VisualTurnDisposition {
    Act,
    Wait,
    Done,
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VisualDecision {
    pub observation: String,
    pub progress: String,
    pub milestone: String,
    pub status: VisualTurnDisposition,
    pub actions: Vec<VisualAtomicAction>,
    pub pause_ms: u64,
}

impl VisualDecision {
    pub fn validate(&self, frame_width: u32, frame_height: u32) -> Result<(), &'static str> {
        if frame_width < 4 || frame_height < 4 {
            return Err("invalid_frame_dimensions");
        }
        if self.actions.len() > 8
            || self.observation.len() > 2048
            || self.progress.len() > 2048
            || self.milestone.len() > 1024
        {
            return Err("invalid_decision_length");
        }
        let valid_disposition = match self.status {
            VisualTurnDisposition::Act => !self.actions.is_empty(),
            VisualTurnDisposition::Wait
            | VisualTurnDisposition::Done
            | VisualTurnDisposition::Blocked => self.actions.is_empty(),
        };
        if !valid_disposition {
            return Err("invalid_disposition_actions_mismatch");
        }
        for action in &self.actions {
            match action {
                VisualAtomicAction::Click { x, y }
                | VisualAtomicAction::RightClick { x, y }
                | VisualAtomicAction::DoubleClick { x, y } => {
                    if !point_in_safe_margin(*x, *y, frame_width, frame_height) {
                        return Err("click_out_of_safe_viewport_margin");
                    }
                }
                VisualAtomicAction::Key { key } => {
                    if !is_valid_visual_key(key) {
                        return Err("unsafe_key_in_visual_decision");
                    }
                }
                VisualAtomicAction::TypeText { text } => {
                    if text.is_empty() || text.chars().count() > 1000 || text.contains('\0') {
                        return Err("invalid_type_text_in_visual_decision");
                    }
                }
                VisualAtomicAction::Hotkey { key, modifiers } => {
                    if !is_valid_visual_key(key)
                        || modifiers.is_empty()
                        || modifiers.len() > 4
                        || !modifiers.iter().all(|m| is_valid_modifier(m))
                    {
                        return Err("invalid_hotkey_in_visual_decision");
                    }
                }
                VisualAtomicAction::Drag {
                    from_x,
                    from_y,
                    to_x,
                    to_y,
                } => {
                    if !point_in_safe_margin(*from_x, *from_y, frame_width, frame_height)
                        || !point_in_safe_margin(*to_x, *to_y, frame_width, frame_height)
                    {
                        return Err("drag_out_of_safe_viewport_margin");
                    }
                }
                VisualAtomicAction::Scroll { x, y, dx, dy } => {
                    if !point_in_safe_margin(*x, *y, frame_width, frame_height)
                        || (*dx == 0 && *dy == 0)
                        || dx.unsigned_abs() > 2000
                        || dy.unsigned_abs() > 2000
                    {
                        return Err("invalid_scroll_in_visual_decision");
                    }
                }
                VisualAtomicAction::OpenApp { app_name } => {
                    let trimmed = app_name.trim();
                    if trimmed.is_empty()
                        || trimmed.len() > 128
                        || trimmed.contains('\0')
                        || trimmed.contains('/')
                        || trimmed.contains("..")
                    {
                        return Err("invalid_open_app_in_visual_decision");
                    }
                }
            }
        }
        Ok(())
    }
}
