//! 设备睡眠/唤醒状态查询。
//!
//! 数据源：`lipc-get-prop com.lab126.powerd state`
//!   - `active`       → 设备处于唤醒（运行）状态
//!   - `screenSaver`  → 设备处于待机/屏保状态（实测 Kindle 2022 待机时返回此值）
//!   - `suspended`    → 设备处于深度休眠（睡眠）状态
//!
//! 说明：设备待机时应用进程几乎被冻结，无法主动刷新屏幕；但主循环恢复后
//! 会立即（每 5 秒轮询）重新查询状态并刷新左下角标识。

use std::process::Command;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SleepState {
    /// 唤醒 / 运行中
    Awake,
    /// 休眠中
    Asleep,
    /// 查询失败
    Unknown,
}

/// 查询设备当前是否处于唤醒状态。
pub fn query() -> SleepState {
    let out = Command::new("lipc-get-prop")
        .args(["com.lab126.powerd", "state"])
        .output();
    match out {
        Ok(o) if o.status.success() => {
            let s = String::from_utf8_lossy(&o.stdout);
            let s = s.trim();
            // 实测 Kindle 2022 待机时 powerd.state = "screenSaver"；
            // 深度休眠为 "suspended"。两者都算「已待机」。
            if s.contains("suspend") || s.contains("Sleep")
                || s.contains("screenSaver") || s.contains("ScreenSaver") {
                SleepState::Asleep
            } else if s.contains("active") || s.contains("Active") {
                SleepState::Awake
            } else {
                SleepState::Unknown
            }
        }
        _ => SleepState::Unknown,
    }
}

/// 左下角状态标识的显示文本。
pub fn label(s: SleepState) -> &'static str {
    match s {
        SleepState::Awake => "运行中",
        SleepState::Asleep => "已休眠",
        SleepState::Unknown => "",
    }
}
