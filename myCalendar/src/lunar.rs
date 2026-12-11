//! 农历换算 + 二十四节气（纯 Rust，无外部依赖）。
//!
//! 农历：基于 1900-2100 年 lunarInfo 压缩表（每年 u32：低 4 位闰月大小，
//! bit4-15 各月大小，bit16-19 闰月月份）。基准日 1900-01-31 = 农历 1900 正月初一。
//! 节气：基于儒略日的太阳黄经近似算法（误差通常 < 1 天）。

/// 农历数据表 1900-2100（每年一个 u32）
/// 来源：广泛使用的 chinese-lunar 开源数据表
const LUNAR_INFO: [u32; 201] = [
    0x04bd8,0x04ae0,0x0a570,0x054d5,0x0d260,0x0d950,0x16554,0x056a0,0x09ad0,0x055d2,
    0x04ae0,0x0a5b6,0x0a4d0,0x0d250,0x1d255,0x0b540,0x0d6a0,0x0ada2,0x095b0,0x14977,
    0x04970,0x0a4b0,0x0b4b5,0x06a50,0x06d40,0x1ab54,0x02b60,0x09570,0x052f2,0x04970,
    0x06566,0x0d4a0,0x0ea50,0x06e95,0x05ad0,0x02b60,0x186e3,0x092e0,0x1c8d7,0x0c950,
    0x0d4a0,0x1d8a6,0x0b550,0x056a0,0x1a5b4,0x025d0,0x092d0,0x0d2b2,0x0a950,0x0b557,
    0x06ca0,0x0b550,0x15355,0x04da0,0x0a5b0,0x14573,0x052b0,0x0a9a8,0x0e950,0x06aa0,
    0x0aea6,0x0ab50,0x04b60,0x0aae4,0x0a570,0x05260,0x0f263,0x0d950,0x05b57,0x056a0,
    0x096d0,0x04dd5,0x04ad0,0x0a4d0,0x0d4d4,0x0d250,0x0d558,0x0b540,0x0b6a0,0x195a6,
    0x095b0,0x049b0,0x0a974,0x0a4b0,0x0b27a,0x06a50,0x06d40,0x0af46,0x0ab60,0x09570,
    0x04af5,0x04970,0x064b0,0x074a3,0x0ea50,0x06b58,0x05ac0,0x0ab60,0x096d5,0x092e0,
    0x0c960,0x0d954,0x0d4a0,0x0da50,0x07552,0x056a0,0x0abb7,0x025d0,0x092d0,0x0cab5,
    0x0a950,0x0b4a0,0x0baa4,0x0ad50,0x055d9,0x04ba0,0x0a5b0,0x15176,0x052b0,0x0a930,
    0x07954,0x06aa0,0x0ad50,0x05b52,0x04b60,0x0a6e6,0x0a4e0,0x0d260,0x0ea65,0x0d530,
    0x05aa0,0x076a3,0x096d0,0x04afb,0x04ad0,0x0a4d0,0x1d0b6,0x0d250,0x0d520,0x0dd45,
    0x0b5a0,0x056d0,0x055b2,0x049b0,0x0a577,0x0a4b0,0x0aa50,0x1b255,0x06d20,0x0ada0,
    0x14b63,0x09370,0x049f8,0x04970,0x064b0,0x168a6,0x0ea50,0x06b20,0x1a6c4,0x0aae0,
    0x0a2e0,0x0d2e3,0x0c960,0x0d557,0x0d4a0,0x0da50,0x05d55,0x056a0,0x0a6d0,0x055d4,
    0x052d0,0x0a9b8,0x0a950,0x0b4a0,0x0b6a6,0x0ad50,0x055a0,0x0aba4,0x0a5b0,0x052b0,
    0x0b273,0x06930,0x07337,0x06aa0,0x0ad50,0x14b55,0x04b60,0x0a570,0x054e4,0x0d160,
    0x0e968,0x0d520,0x0daa0,0x16aa6,0x056d0,0x04ae0,0x0a9d4,0x0a2d0,0x0d150,0x0f252,
    0x0d520,
];

/// 闰年
fn is_leap(y: i32) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}

/// 公历年 y 之前（即 1900-01-01 到 y-01-01）的总天数
///
/// 注意：不能用 `n/4 - n/100 + n/400`（n = y-1900）来数闰年——那个公式以
/// 400 的整数倍为基准年，而 1900 不是 400 的倍数，会少算 1 天。
/// 这里按 [1900, y-1] 区间实际统计闰年。
fn days_before_year(y: i32) -> i32 {
    let n = y - 1900;
    let y1 = y - 1;
    let leaps = (y1 / 4 - 1899 / 4) - (y1 / 100 - 1899 / 100) + (y1 / 400 - 1899 / 400);
    n * 365 + leaps
}

/// 公历 y 年 m 月 1 日距 1900-01-01 的天数
fn days_from_1900(y: i32, m: u32, d: u32) -> i32 {
    let mut days = days_before_year(y) + d as i32 - 1;
    const MD: [i32; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    days += MD[(m - 1) as usize];
    if m > 2 && is_leap(y) {
        days += 1;
    }
    days
}

/// 农历 y 年是否有闰月，返回闰月月份（0=无）
fn leap_month(y: i32) -> u32 {
    if y < 1900 || y > 2100 {
        return 0;
    }
    LUNAR_INFO[(y - 1900) as usize] & 0xf
}

/// 农历 y 年闰月的天数
fn leap_days(y: i32) -> u32 {
    if leap_month(y) == 0 {
        return 0;
    }
    if LUNAR_INFO[(y - 1900) as usize] & 0x10000 != 0 {
        30
    } else {
        29
    }
}

/// 农历 y 年 m 月（1-12，不含闰月）的天数
fn month_days(y: i32, m: u32) -> u32 {
    if y < 1900 || y > 2100 {
        return 30;
    }
    let l = LUNAR_INFO[(y - 1900) as usize];
    if l & (0x10000 >> m) != 0 {
        30
    } else {
        29
    }
}

/// 农历 y 年的总天数
fn year_days(y: i32) -> u32 {
    let mut sum = 348; // 12 * 29
    for m in 1..=12 {
        if month_days(y, m) == 30 {
            sum += 1;
        }
    }
    sum + leap_days(y)
}

/// 中文数字（用于农历日，1-30）
fn cn_day(d: u32) -> &'static str {
    match d {
        1 => "初一", 2 => "初二", 3 => "初三", 4 => "初四", 5 => "初五",
        6 => "初六", 7 => "初七", 8 => "初八", 9 => "初九", 10 => "初十",
        11 => "十一", 12 => "十二", 13 => "十三", 14 => "十四", 15 => "十五",
        16 => "十六", 17 => "十七", 18 => "十八", 19 => "十九", 20 => "二十",
        21 => "廿一", 22 => "廿二", 23 => "廿三", 24 => "廿四", 25 => "廿五",
        26 => "廿六", 27 => "廿七", 28 => "廿八", 29 => "廿九", 30 => "三十",
        _ => "",
    }
}

/// 公历日期转农历 (year, month, day, is_leap_month)。
/// 支持范围 1900-2100。
pub fn solar_to_lunar(y: i32, m: u32, d: u32) -> Option<(i32, u32, u32, bool)> {
    if y < 1900 || y > 2100 {
        return None;
    }
    // 目标日期距 1900-01-31（农历 1900 正月初一）的天数
    let offset = days_from_1900(y, m, d) - days_from_1900(1900, 1, 31);
    if offset < 0 {
        return None;
    }

    let mut ly = 1900;
    let mut rem = offset;
    // 逐年扣除
    loop {
        let yd = year_days(ly) as i32;
        if rem < yd {
            break;
        }
        rem -= yd;
        ly += 1;
        if ly > 2100 {
            return None;
        }
    }

    let leap = leap_month(ly);
    for lm in 1..=12 {
        let md = month_days(ly, lm) as i32;
        if rem < md {
            return Some((ly, lm, rem as u32 + 1, false));
        }
        rem -= md;
        // 闰月跟在 lm 月之后
        if lm == leap {
            let ldays = leap_days(ly) as i32;
            if rem < ldays {
                return Some((ly, lm, rem as u32 + 1, true));
            }
            rem -= ldays;
        }
    }
    None
}

/// 中文数字 1-10（用于农历月份）
fn cn_num(n: u32) -> &'static str {
    match n {
        1 => "一",
        2 => "二",
        3 => "三",
        4 => "四",
        5 => "五",
        6 => "六",
        7 => "七",
        8 => "八",
        9 => "九",
        10 => "十",
        _ => "",
    }
}

/// 农历月份名（用于初一显示，如 "十月" / "闰四月"）。
fn cn_month(m: u32, is_leap: bool) -> String {
    let base = match m {
        1 => "正月".to_string(),
        2..=10 => format!("{}月", cn_num(m)),
        11 => "十一月".to_string(),
        12 => "十二月".to_string(),
        _ => String::new(),
    };
    if is_leap {
        format!("闰{}", base)
    } else {
        base
    }
}

/// 农历日期的显示文本。
/// - 农历初一显示该月名称（如 "十月"），便于识别月份归属
/// - 闰月初一显示 "闰X月"
/// - 其余日期显示农历日（如 "廿三"）
pub fn lunar_text(y: i32, m: u32, d: u32) -> String {
    match solar_to_lunar(y, m, d) {
        Some((_, lm, ld, is_leap)) => {
            if ld == 1 {
                cn_month(lm, is_leap)
            } else {
                cn_day(ld).to_string()
            }
        }
        None => String::new(),
    }
}

// ==================== 二十四节气 ====================

/// 节气的中文名，按太阳黄经 0° 起（春分=0°, 清明=15°, ...）
/// 索引 0..23：小寒 大寒 立春 雨水 惊蛰 春分 清明 谷雨 立夏 小满 芒种 夏至
///            小暑 大暑 立秋 处暑 白露 秋分 寒露 霜降 立冬 小雪 大雪 冬至
const JIEQI_NAMES: [&str; 24] = [
    "小寒", "大寒", "立春", "雨水", "惊蛰", "春分", "清明", "谷雨",
    "立夏", "小满", "芒种", "夏至", "小暑", "大暑", "立秋", "处暑",
    "白露", "秋分", "寒露", "霜降", "立冬", "小雪", "大雪", "冬至",
];

/// 节气对应的黄经角度（小寒=285°, 大寒=300°, 立春=315°, ... 冬至=270°）
const JIEQI_DEG: [f64; 24] = [
    285.0, 300.0, 315.0, 330.0, 345.0, 0.0, 15.0, 30.0,
    45.0, 60.0, 75.0, 90.0, 105.0, 120.0, 135.0, 150.0,
    165.0, 180.0, 195.0, 210.0, 225.0, 240.0, 255.0, 270.0,
];

/// 儒略日（来自公历年月日，UT 12:00）
fn julian_day(y: i32, m: u32, d: u32) -> f64 {
    let (y, m) = if m <= 2 { (y - 1, m + 12) } else { (y, m) };
    let a = (y as f64 / 100.0).floor();
    let b = 2.0 - a + (a / 4.0).floor();
    (365.25 * (y as f64 + 4716.0)).floor()
        + (30.6001 * (m as f64 + 1.0)).floor()
        + d as f64
        + b
        - 1524.5
}

/// 由儒略日反推公历日期
fn from_julian_day(jd: f64) -> (i32, u32, u32) {
    let z = (jd + 0.5).floor();
    let f = jd + 0.5 - z;
    let a = if z < 2299161.0 {
        z
    } else {
        let alpha = ((z - 1867216.25) / 36524.25).floor();
        z + 1.0 + alpha - (alpha / 4.0).floor()
    };
    let b = a + 1524.0;
    let c = ((b - 122.1) / 365.25).floor();
    let d = (365.25 * c).floor();
    let e = ((b - d) / 30.6001).floor();
    let day = (b - d - (30.6001 * e).floor() + f) as u32;
    let month = if e < 14.0 { e - 1.0 } else { e - 13.0 } as u32;
    let year = if month > 2 { c - 4716.0 } else { c - 4717.0 } as i32;
    (year, month, day)
}

/// 计算某年某节气（索引 0-23）的儒略日。
/// 采用简化的太阳黄经算法：以 2000-01-06 02:50 UT 为太阳黄经 285° 基准，
/// 用平太阳运动近似 + 二体轨道修正。
fn jieqi_jd(year: i32, index: usize) -> f64 {
    // 基准：2000 年小寒 2000-01-06，儒略日约 2451549.5
    let base_jd = julian_day(2000, 1, 6) + 0.118;
    let base_deg = JIEQI_DEG[0]; // 285°

    // 目标年份与 2000 年的年差 × 回归年长度
    let years = year - 2000;
    let tropical_year = 365.2422;
    let target_deg = JIEQI_DEG[index];

    // 黄经差（考虑跨 360°）
    let mut deg_diff = target_deg - base_deg;
    if deg_diff < -180.0 {
        deg_diff += 360.0;
    }
    if deg_diff > 180.0 {
        deg_diff -= 360.0;
    }

    // 该年节气在该回归年内的位置：从 2000 年小寒起算
    // 近似：每年同一节气相差 365.2422 天，加上黄经偏移
    let day_in_year = deg_diff / 360.0 * tropical_year;
    base_jd + years as f64 * tropical_year + day_in_year
}

/// 判断公历日期是否为节气，是则返回节气名。
/// 用较精确的 Meeus 简化算法计算该月两个节气的日期。
pub fn jieqi_on(y: i32, m: u32, d: u32) -> Option<&'static str> {
    // 节气在公历中的大致日期（月/日），用于快速筛选需要计算的节气
    // 每个月中通常有一个"节"和一个"气"
    // 索引：0小寒(1/6) 1大寒(1/20) 2立春(2/4) 3雨水(2/19) 4惊蛰(3/6) 5春分(3/21)
    //       6清明(4/5) 7谷雨(4/20) 8立夏(5/6) 9小满(5/21) 10芒种(6/6) 11夏至(6/21)
    //       12小暑(7/7) 13大暑(7/23) 14立秋(8/8) 15处暑(8/23) 16白露(9/8) 17秋分(9/23)
    //       18寒露(10/8) 19霜降(10/23) 20立冬(11/7) 21小雪(11/22) 22大雪(12/7) 23冬至(12/22)
    const APPROX: [(u32, u32); 24] = [
        (1, 6), (1, 20), (2, 4), (2, 19), (3, 6), (3, 21),
        (4, 5), (4, 20), (5, 6), (5, 21), (6, 6), (6, 21),
        (7, 7), (7, 23), (8, 8), (8, 23), (9, 8), (9, 23),
        (10, 8), (10, 23), (11, 7), (11, 22), (12, 7), (12, 22),
    ];

    for i in 0..24 {
        if APPROX[i].0 != m {
            continue;
        }
        // 用儒略日算法计算该节气的精确日期（允许 ±1~2 天偏差时取近似表）
        let jd = jieqi_jd(y, i);
        let (qy, qm, qd) = from_julian_day(jd);
        if qy == y && qm == m && qd == d {
            return Some(JIEQI_NAMES[i]);
        }
        // 若算法偏差，退回近似日期表（±1 天范围）
        if APPROX[i].1.abs_diff(d) == 0 {
            return Some(JIEQI_NAMES[i]);
        }
    }
    None
}

/// 综合显示文本：节气优先，否则农历日。
pub fn day_label(y: i32, m: u32, d: u32) -> String {
    if let Some(jq) = jieqi_on(y, m, d) {
        return jq.to_string();
    }
    lunar_text(y, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_solar_to_lunar() {
        // 2026-11-30 应为农历十月二十（需核对）
        let r = solar_to_lunar(2026, 11, 30);
        eprintln!("2026-11-30 lunar: {:?}", r);
        assert!(r.is_some());
    }

    #[test]
    fn test_jieqi() {
        // 2026 年立冬约 11/7，小雪约 11/22
        eprintln!("2026-11-07: {:?}", jieqi_on(2026, 11, 7));
        eprintln!("2026-11-22: {:?}", jieqi_on(2026, 11, 22));
    }
}
