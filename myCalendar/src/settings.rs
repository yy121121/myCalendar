//! 应用配置持久化（JSON 文件）。
//!
//! 存放于 /mnt/us/myCalendar/settings.json，随应用目录一起被用户保留。
//! 配置项：
//!   clock_interval_secs   时钟刷新间隔（秒）
//!   weather_interval_secs 天气刷新间隔（秒）
//!   ssh_enabled           SSH 服务开关
//!   ssh_port              SSH 监听端口
//!   ssh_no_password       免密登录（true=无密码 dropbear -n；false=密码认证）
//!   ssh_password          密码（非免密时使用，root 密码）
//!   web_enabled           Web 管理服务开关
//!   web_port              Web 管理端口
//!   night_mode            夜间模式（黑白反色）开关
//!   city                  天气城市（中文名带县/市/区后缀，或经纬度 纬度,经度）

use std::fs;

use serde::{Deserialize, Serialize};

const CONF_PATH: &str = "/mnt/us/myCalendar/settings.json";

/// 时钟刷新间隔的候选值（秒）
pub const CLOCK_INTERVALS: [u32; 5] = [60, 300, 600, 1800, 3600];
/// 天气刷新间隔的候选值（秒）：每天 / 每半天
pub const WEATHER_INTERVALS: [u32; 2] = [86400, 43200];

/// 默认配置
pub const DEFAULT_CLOCK_INTERVAL: u32 = 60;
pub const DEFAULT_WEATHER_INTERVAL: u32 = 86400;
pub const DEFAULT_SSH_PORT: u16 = 2222;
pub const DEFAULT_WEB_PORT: u16 = 8080;
/// 默认 SSH 密码（与当前设备 root 密码一致；新机器密码模式会自动 chpasswd 设成它）
pub const DEFAULT_SSH_PASSWORD: &str = "1";
/// 默认天气城市（wttr.in 中文名带后缀最准）
pub const DEFAULT_CITY: &str = "长沙";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default = "d_clock")]
    pub clock_interval_secs: u32,
    #[serde(default = "d_weather")]
    pub weather_interval_secs: u32,
    #[serde(default)]
    pub ssh_enabled: bool,
    #[serde(default = "d_ssh_port")]
    pub ssh_port: u16,
    #[serde(default = "d_ssh_no_password")]
    pub ssh_no_password: bool,
    #[serde(default = "d_password")]
    pub ssh_password: String,
    #[serde(default)]
    pub web_enabled: bool,
    #[serde(default = "d_web_port")]
    pub web_port: u16,
    /// 夜间模式：界面输出级黑白反色（0↔255）
    #[serde(default)]
    pub night_mode: bool,
    /// 天气城市：wttr.in 查询用，中文名带县/市/区后缀或"纬度,经度"
    #[serde(default = "d_city")]
    pub city: String,
}

fn d_clock() -> u32 {
    DEFAULT_CLOCK_INTERVAL
}
fn d_weather() -> u32 {
    DEFAULT_WEATHER_INTERVAL
}
fn d_ssh_port() -> u16 {
    DEFAULT_SSH_PORT
}
fn d_ssh_no_password() -> bool {
    true
}
fn d_web_port() -> u16 {
    DEFAULT_WEB_PORT
}
fn d_password() -> String {
    DEFAULT_SSH_PASSWORD.to_string()
}
fn d_city() -> String {
    DEFAULT_CITY.to_string()
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            clock_interval_secs: DEFAULT_CLOCK_INTERVAL,
            weather_interval_secs: DEFAULT_WEATHER_INTERVAL,
            ssh_enabled: false,
            ssh_port: DEFAULT_SSH_PORT,
            ssh_no_password: true,
            ssh_password: DEFAULT_SSH_PASSWORD.to_string(),
            web_enabled: false,
            web_port: DEFAULT_WEB_PORT,
            night_mode: false,
            city: DEFAULT_CITY.to_string(),
        }
    }
}

impl Settings {
    /// 把非法值规整到合理范围（防止手改 JSON 写入非法值）
    fn sanitize(mut self) -> Self {
        if !CLOCK_INTERVALS.contains(&self.clock_interval_secs) {
            self.clock_interval_secs = DEFAULT_CLOCK_INTERVAL;
        }
        if !WEATHER_INTERVALS.contains(&self.weather_interval_secs) {
            self.weather_interval_secs = DEFAULT_WEATHER_INTERVAL;
        }
        if self.ssh_port == 0 {
            self.ssh_port = DEFAULT_SSH_PORT;
        }
        if self.web_port == 0 {
            self.web_port = DEFAULT_WEB_PORT;
        }
        if self.city.trim().is_empty() {
            self.city = DEFAULT_CITY.to_string();
        }
        self
    }
}

/// 读取配置；文件不存在或解析失败时返回默认值
pub fn load() -> Settings {
    let Ok(text) = fs::read_to_string(CONF_PATH) else {
        return Settings::default();
    };
    match serde_json::from_str::<Settings>(&text) {
        Ok(s) => s.sanitize(),
        Err(_) => Settings::default(),
    }
}

/// 保存配置（原子写：先写临时文件再 rename，避免断电写坏）
pub fn save(s: &Settings) -> Result<(), String> {
    let json = serde_json::to_string_pretty(s).map_err(|e| format!("序列化失败: {e}"))?;
    let tmp = format!("{CONF_PATH}.tmp");
    fs::write(&tmp, json.as_bytes()).map_err(|e| format!("写临时文件失败: {e}"))?;
    fs::rename(&tmp, CONF_PATH).map_err(|e| format!("替换配置文件失败: {e}"))?;
    Ok(())
}

/// 时钟间隔的可读标签
pub fn clock_label(secs: u32) -> &'static str {
    match secs {
        60 => "每分钟",
        300 => "每五分钟",
        600 => "每十分钟",
        1800 => "每半小时",
        3600 => "每小时",
        _ => "每分钟",
    }
}

/// 天气间隔的可读标签
pub fn weather_label(secs: u32) -> &'static str {
    match secs {
        86400 => "每天",
        43200 => "每半天",
        _ => "每天",
    }
}
