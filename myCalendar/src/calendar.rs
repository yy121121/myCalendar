//! 公历月历计算：Sakamoto 算法求星期，生成 5/6 行动态网格。
//! 不依赖 chrono（交叉编译体积考虑）。

/// 返回星期：0=周日, 1=周一, ..., 6=周六（Sakamoto 算法）
pub fn weekday(y: i32, m: u32, d: u32) -> u32 {
    const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let mut y = y;
    if m < 3 {
        y -= 1;
    }
    ((y + y / 4 - y / 100 + y / 400 + T[(m - 1) as usize] + d as i32) % 7) as u32
}

/// 某年某月的天数（含闰年判断）
pub fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

#[derive(Clone, Debug)]
pub struct CalCell {
    pub day: String,
    pub lunar: String,
    pub in_month: bool,
    pub is_today: bool,
}

pub struct MonthView {
    pub title: String,
    pub cells: Vec<CalCell>,
}

/// 生成月视图。cells 长度 = rows * 7，rows 按实际需要（5 或 6）。
/// `lunar_fn(y, m, d)` 由调用方提供（接受可能跨月的年月），返回农历/节气文本。
pub fn build_month<F>(
    y: i32,
    m: u32,
    today: (i32, u32, u32),
    lunar_fn: F,
) -> MonthView
where
    F: Fn(i32, u32, u32) -> String,
{
    let first_wd = weekday(y, m, 1) as usize;
    let dim = days_in_month(y, m);
    let (py, pm) = if m == 1 { (y - 1, 12) } else { (y, m - 1) };
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    let pdim = days_in_month(py, pm);

    let total = first_wd + dim as usize;
    let rows = (total + 6) / 7;
    let mut cells = Vec::with_capacity(rows * 7);

    for i in 0..rows * 7 {
        let (cy, cm, cd, in_month) = if i < first_wd {
            (py, pm, pdim - first_wd as u32 + 1 + i as u32, false)
        } else if i >= total {
            (ny, nm, (i - total) as u32 + 1, false)
        } else {
            (y, m, (i - first_wd) as u32 + 1, true)
        };
        cells.push(CalCell {
            day: cd.to_string(),
            lunar: lunar_fn(cy, cm, cd),
            in_month,
            is_today: in_month && (cy, cm, cd) == today,
        });
    }

    MonthView {
        title: format!("{} 年 {} 月", y, m),
        cells,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_weekday() {
        // 2026-11-01 是周日（0）
        assert_eq!(weekday(2026, 11, 1), 0);
        // 2026-11-30 是周一（1）
        assert_eq!(weekday(2026, 11, 30), 1);
        // 2000-01-01 是周六（6）
        assert_eq!(weekday(2000, 1, 1), 6);
    }

    #[test]
    fn test_days_in_month() {
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2026, 2), 28);
        assert_eq!(days_in_month(2026, 11), 30);
    }

    #[test]
    fn test_month_rows() {
        let view = build_month(2026, 11, (2026, 11, 30), |_, _, _| String::new());
        assert_eq!(view.cells.len(), 35); // 5 行
        let view2 = build_month(2026, 8, (2026, 8, 1), |_, _, _| String::new());
        assert_eq!(view2.cells.len(), 42); // 6 行（8月1日是周六）
    }
}
