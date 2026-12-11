//! 天气模块：调用 wttr.in 获取指定城市天气（JSON），解析当前天气与未来 3 天预报。
//!
//! 图标与描述均基于 weatherCode 本地映射（不依赖 wttr.in 的中文字段，因其 hourly 中文有编码问题）。
//! 城市名由调用方传入（中文名带县/市/区后缀，或"纬度,经度"），curl 直接拼 URL 即可。

use std::process::Command;

use slint::SharedString;

/// 一天的预报。
pub struct DayForecast {
    pub date: SharedString,
    pub desc: SharedString,
    pub icon: SharedString,
    pub max_c: SharedString,
    pub min_c: SharedString,
}

/// 完整天气数据。
pub struct Weather {
    pub city: SharedString,
    pub temp_c: SharedString,
    pub desc: SharedString,
    pub icon: SharedString,
    pub humidity: SharedString,
    pub days: Vec<DayForecast>,
}

/// 调用 curl 获取并解析天气。city 为中文名（带县/市/区后缀）或"纬度,经度"。
pub fn fetch(city: &str) -> Result<Weather, String> {
    let city = city.trim();
    let city = if city.is_empty() { crate::settings::DEFAULT_CITY } else { city };
    // wttr.in 实测：中文城市名直接拼路径可用（curl 会处理 UTF-8），无需手动 URL 编码。
    let url = format!("https://wttr.in/{city}?format=j1&lang=zh-cn");
    let output = Command::new("curl")
        .args(["-s", "--max-time", "25", &url])
        .output()
        .map_err(|e| format!("curl 执行失败: {e}"))?;
    if !output.status.success() {
        return Err(format!("curl 退出码: {}", output.status));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    parse(&text, city)
}

fn parse(text: &str, city_display: &str) -> Result<Weather, String> {
    let v: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("JSON 解析失败: {e}"))?;

    let cur = &v["current_condition"][0];
    let temp_c = get_str(cur, "temp_C");
    let (icon, desc) = get_weather(cur);
    let humidity = get_str(cur, "humidity");

    let mut days = Vec::new();
    if let Some(arr) = v["weather"].as_array() {
        for w in arr {
            let date = get_str(w, "date");
            let date: SharedString = date.get(5..).unwrap_or(&date).into();
            let max_c = get_str(w, "maxtempC");
            let min_c = get_str(w, "mintempC");
            // 取中午 12 点（hourly[4]）的天气作为当天代表
            let noon = w["hourly"].as_array().and_then(|h| h.get(4));
            let (icon, desc) = noon.map(get_weather).unwrap_or(("cloudy", "多云"));
            days.push(DayForecast {
                date,
                desc: desc.into(),
                icon: icon.into(),
                max_c,
                min_c,
            });
        }
    }

    Ok(Weather {
        city: city_display.into(),
        temp_c,
        desc: desc.into(),
        icon: icon.into(),
        humidity,
        days,
    })
}

/// 根据 weatherCode 返回 (图标文件名, 中文描述)。
fn get_weather(v: &serde_json::Value) -> (&'static str, &'static str) {
    let code = v["weatherCode"].as_str().unwrap_or("");
    code_to_weather(code)
}

/// WorldWeatherOnline weatherCode -> (图标文件名, 中文描述)。
fn code_to_weather(code: &str) -> (&'static str, &'static str) {
    match code {
        "113" => ("sunny", "晴朗"),
        "116" => ("cloudy", "部分多云"),
        "119" => ("cloudy", "多云"),
        "122" => ("overcast", "阴天"),
        "143" | "248" | "260" => ("fog", "有雾"),
        "176" => ("rain", "零星小雨"),
        "263" | "266" => ("light_rain", "毛毛雨"),
        "293" | "296" => ("light_rain", "小雨"),
        "299" | "302" => ("moderate_rain", "中雨"),
        "305" | "308" => ("heavy_rain", "大雨"),
        "353" => ("shower", "小阵雨"),
        "356" | "359" => ("shower", "阵雨"),
        "200" => ("thunderstorm", "雷阵雨"),
        "386" | "389" => ("thunderstorm", "雷雨"),
        "392" | "395" => ("thunder_snow", "雷雪"),
        "179" | "323" | "326" => ("light_snow", "小雪"),
        "329" | "332" => ("moderate_snow", "中雪"),
        "335" | "338" => ("heavy_snow", "大雪"),
        "368" | "371" => ("snow_shower", "阵雪"),
        "317" | "320" | "362" | "365" => ("sleet", "雨夹雪"),
        "227" | "230" => ("blizzard", "暴风雪"),
        "311" | "314" | "281" | "284" => ("freezing_rain", "冻雨"),
        "350" | "374" | "377" => ("hail", "冰雹"),
        "182" | "185" => ("sleet", "雨夹雪"),
        _ => ("cloudy", "多云"),
    }
}

/// 提取字符串字段。
fn get_str(v: &serde_json::Value, key: &str) -> SharedString {
    v[key].as_str().unwrap_or("").into()
}
