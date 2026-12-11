fn main() {
    // 版本号来自项目根目录的 VERSION 文件（单一数据源）。
    // 打包脚本每次成功打包后会把版本 +0.1 写回该文件。
    println!("cargo:rerun-if-changed=VERSION");
    let version = std::fs::read_to_string("VERSION")
        .ok()
        .and_then(|s| {
            let v = s.trim().to_string();
            if v.is_empty() { None } else { Some(v) }
        })
        .unwrap_or_else(|| "1.0".to_string());
    println!("cargo:rustc-env=APP_VERSION={version}");
    println!("cargo:rustc-env=APP_VERSION_DISPLAY=v{version}");

    slint_build::compile_with_config(
        "ui/main.slint",
        slint_build::CompilerConfiguration::new()
            .embed_resources(slint_build::EmbedResourcesKind::EmbedForSoftwareRenderer)
            .with_sdf_fonts(true),
    )
    .unwrap();

    // 注入编译日期（UTC），供「关于」对话框显示。
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (y, m, d) = civil_from_days(secs / 86400);
    println!("cargo:rustc-env=BUILD_DATE={:04}-{:02}-{:02}", y, m, d);
}

/// UNIX 天数 → 公历日期（Howard Hinnant civil_from_days 算法，纯标准库无依赖）。
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}
