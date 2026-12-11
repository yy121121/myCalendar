//! 前光（背光）与色温控制。
//!
//! Kindle 各机型两套机制，必须按机型选对，否则灯不亮/档位错乱：
//!
//! A) lipc 模式（Oasis 3 等带自然光的机型）：
//!    - 亮度：lipc 属性 com.lab126.powerd 的 flIntensity（0~24 档）
//!    - 色温：lipc 属性 com.lab126.powerd 的 currentAmberLevel（0~24 档）
//!    framework 内部把档位映射到真实硬件（Oasis3 是 max77796-bl 亮度 +
//!    lm3697-bl0/bl1 暖光），并在调色温时自动联动保持总亮度恒定。
//!    【关键】绝不能自己直写 sysfs 节点绕过 framework——那会破坏联动，
//!    且直写 lm3697-bl1 只是暖光副灯，表现为"低档位不亮、色温像调亮度"。
//!    KOReader 的 KindlePowerD:setIntensityHW/setWarmthHW 也是走这两个 lipc 属性。
//!
//! B) sysfs 模式（Kindle 2022 / MT8110 等）：
//!    - 亮度：/sys/devices/platform/sgm3756/backlight/sgm3756/brightness (0~2047)
//!    - 无 lipc flIntensity 属性，只能直写节点，用幂函数把 0~24 档映射到 PWM。
//!    【坑】绝不能用 /sys/class/leds/mmc0::/brightness——那是 SD 卡指示灯。

use std::fs;
use std::process::Command;

/// 亮度档位数量：0~24 共 25 档（与 Kindle 系统一致）
pub const LEVELS: u32 = 25;

// ==================== 模式探测 ====================

/// lipc 属性能否读到整数
fn lipc_read_int(prop: &str) -> Option<u32> {
    let out = Command::new("lipc-get-prop")
        .args(["-i", "com.lab126.powerd", prop])
        .output()
        .ok()?;
    if !out.status.success() { return None; }
    String::from_utf8_lossy(&out.stdout).trim().parse::<u32>().ok()
}

fn lipc_write_int(prop: &str, value: u32) -> Result<(), String> {
    let out = Command::new("lipc-set-prop")
        .args(["-i", "com.lab126.powerd", prop, &value.to_string()])
        .output()
        .map_err(|e| format!("lipc-set-prop {prop} 失败: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// 是否走 lipc 亮度模式（Oasis3 等）：存在 flIntensity 属性即认为支持
fn lipc_brightness_mode() -> bool {
    lipc_read_int("flIntensity").is_some()
}

// ==================== sysfs 模式（Kindle 2022 等）====================

/// 候选的前光亮度节点（按优先级，均为真正的背光节点；绝不含 mmc0 LED）
const CANDIDATES: [&str; 4] = [
    "/sys/devices/platform/sgm3756/backlight/sgm3756/brightness",
    "/sys/class/backlight/lm3697-bl1/brightness",
    "/sys/class/backlight/max77796-bl/brightness",
    "/sys/devices/system/fl_tps6116x/fl_tps6116x0/fl_intensity",
];

fn probe() -> Option<(String, u32)> {
    for path in CANDIDATES {
        if !fs::metadata(path).is_ok() { continue; }
        if let Ok(s) = fs::read_to_string(path) {
            if s.trim().is_empty() { continue; }
            let dir = path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
            let max = fs::read_to_string(format!("{dir}/max_brightness"))
                .ok().and_then(|s| s.trim().parse::<u32>().ok())
                .unwrap_or(255);
            return Some((path.to_string(), max));
        }
    }
    None
}

/// 档位 → 硬件 PWM（幂函数感知线性化，仅 sysfs 模式用）
fn value_for_level_sysfs(level: u32, max: u32) -> u32 {
    if max == 0 || level == 0 { return 0; }
    let l = level.min(LEVELS - 1) as f32 / (LEVELS - 1) as f32;
    (max as f32 * l.powf(1.8)).round() as u32
}

/// 硬件 PWM → 档位（仅 sysfs 模式用）
fn level_for_value_sysfs(value: u32, max: u32) -> u32 {
    if max == 0 || value == 0 { return 0; }
    let r = (value as f32 / max as f32).clamp(0.0, 1.0);
    (r.powf(1.0 / 1.8) * (LEVELS - 1) as f32).round() as u32
}

// ==================== 亮度公开接口 ====================

/// 当前亮度档位（0~24）
pub fn current_level() -> u32 {
    if lipc_brightness_mode() {
        return lipc_read_int("flIntensity").unwrap_or(0).min(LEVELS - 1);
    }
    if let Some((path, max)) = probe() {
        if let Ok(s) = fs::read_to_string(&path) {
            if let Ok(v) = s.trim().parse::<u32>() {
                return level_for_value_sysfs(v, max);
            }
        }
    }
    0
}

/// 兼容旧调用：当前值（lipc 模式直接返回档位）
pub fn current() -> Option<u32> {
    if lipc_brightness_mode() {
        return lipc_read_int("flIntensity").map(|v| v.min(LEVELS - 1));
    }
    probe().and_then(|(path, _)| fs::read_to_string(&path).ok()?.trim().parse::<u32>().ok())
}

/// 最大亮度（lipc 模式返回 24 档；sysfs 返回节点 max）
pub fn max_brightness() -> u32 {
    if lipc_brightness_mode() { return LEVELS - 1; }
    probe().map(|(_, m)| m).unwrap_or(255)
}

/// 设置亮度档位（0~24）
pub fn set_level(level: u32) -> Result<(), String> {
    let level = level.min(LEVELS - 1);
    if lipc_brightness_mode() {
        return lipc_write_int("flIntensity", level);
    }
    let (path, max) = probe().ok_or_else(|| "未找到前光控制节点".to_string())?;
    let v = value_for_level_sysfs(level, max);
    fs::write(&path, format!("{v}")).map_err(|e| format!("写入 {path} 失败: {e}"))
}

/// 设置亮度档位（别名，供现有调用）
pub fn set(value: u32) -> Result<(), String> {
    set_level(value)
}

/// 兼容旧调用：值 → 档位
pub fn level_for_value(value: u32) -> u32 {
    if lipc_brightness_mode() { return value.min(LEVELS - 1); }
    probe().map(|(_, m)| level_for_value_sysfs(value, m)).unwrap_or(0)
}

/// 开关背光：亮 -> 灭，灭 -> 亮（记住上次档位）。返回 (是否开启, 当前档位)
pub fn toggle(last_on: Option<u32>) -> (bool, Option<u32>) {
    let cur = current_level();
    if cur > 0 {
        let _ = set_level(0);
        (false, Some(cur))
    } else {
        let level = last_on.unwrap_or(LEVELS / 2).min(LEVELS - 1);
        let _ = set_level(level);
        (true, Some(level))
    }
}

/// 亮度档位占比（0.0~1.0），滑动条位置与档位线性对应
pub fn level_ratio(level: u32) -> f32 {
    level.min(LEVELS - 1) as f32 / (LEVELS - 1) as f32
}

/// 档位文本（0~24）
pub fn level_text(level: u32) -> String {
    format!("{}", level.min(LEVELS - 1))
}

/// 通过 lipc 请求框架设置前光（保留兼容）
pub fn set_via_framework(value: u32) -> bool {
    lipc_write_int("flIntensity", value.min(LEVELS - 1)).is_ok()
}

// ==================== 色温（自然光，仅 Oasis 3 等支持）====================

/// 检测本机是否支持色温控制（currentAmberLevel 属性可读）
pub fn amber_available() -> bool {
    lipc_read_int("currentAmberLevel").is_some()
}

/// 当前色温档位（0~24），失败返回 0
pub fn amber_level() -> u32 {
    lipc_read_int("currentAmberLevel").unwrap_or(0).min(LEVELS - 1)
}

/// 设置色温档位（0~24）：走 lipc，framework 自动联动白光/暖光保持总亮度
pub fn set_amber(level: u32) -> Result<(), String> {
    lipc_write_int("currentAmberLevel", level.min(LEVELS - 1))
}
