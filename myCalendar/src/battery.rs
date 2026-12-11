//! 电池状态读取：从 /sys/class/power_supply 读取电量与充电状态。
//!
//! 该机型（Kindle 2022 / MT8110）在应用运行时系统不绘制状态栏，
//! 因此电量由应用自行读取并在右上角绘制。

use std::fs;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ChargeState {
    Charging,
    Full,
    OnBattery,
    Unknown,
}

#[derive(Clone, Copy, Debug)]
pub struct Battery {
    /// 电量百分比 0-100；读取失败为 -1
    pub percent: i32,
    pub state: ChargeState,
}

fn read_int(path: &str) -> Option<i32> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// 查找电池节点（带 capacity 文件的那个），本机为 bd71827_bat。
fn battery_dir() -> Option<String> {
    const BASE: &str = "/sys/class/power_supply";
    for entry in fs::read_dir(BASE).ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name().to_string_lossy().to_string();
        let dir = format!("{BASE}/{name}");
        if fs::metadata(format!("{dir}/capacity")).is_ok() {
            return Some(dir);
        }
    }
    None
}

/// 读取电池状态。
pub fn read() -> Battery {
    let Some(dir) = battery_dir() else {
        return Battery { percent: -1, state: ChargeState::Unknown };
    };
    let percent = read_int(&format!("{dir}/capacity")).unwrap_or(-1);
    let status = fs::read_to_string(format!("{dir}/status")).unwrap_or_default();
    let state = if status.contains("Charging") {
        ChargeState::Charging
    } else if status.contains("Full") {
        ChargeState::Full
    } else if status.contains("Discharging") || status.contains("Not charging") {
        ChargeState::OnBattery
    } else {
        ChargeState::Unknown
    };
    Battery { percent, state }
}
