//! 应用内 SSH（dropbear）开关。
//!
//! 背景：Kindle 越狱后 root 账号已存在，SSH 服务本质就是"跑一个 dropbear 进程"。
//! 之前依赖 KOReader 的 SSH 插件（/mnt/us/koreader/dropbear，用 `-n` 补丁做无密码登录）。
//! 本模块让应用自身管理 SSH，不依赖 KOReader：
//!   - 二进制：/mnt/us/myCalendar/dropbear（从 KOReader 复制，v2026.92）
//!   - 认证：免密（`-n`）或密码认证（先 chpasswd 设 root 密码）
//!   - host key：/mnt/us/myCalendar/settings/SSH/dropbear_{ecdsa,ed25519}_host_key
//!
//! 关键坑（实测）：
//!   - Kindle 防火墙 INPUT 默认 DROP，SSH 端口必须用 iptables 打洞放行，
//!     否则客户端连接会超时（SYN 被丢弃）。KOReader 启动时也会打洞。
//!   - busybox 的 pkill 不支持 -x 精确匹配，必须用 `pkill dropbear`。
//!   - /etc 是只读 ext3，改 root 密码必须先 `mntroot rw`。

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

/// dropbear 二进制（已复制到应用目录，脱离 KOReader）。
const DROPBEAR: &str = "/mnt/us/myCalendar/dropbear";
/// 运行目录（host key 的相对路径基准）。
const WORKDIR: &str = "/mnt/us/myCalendar";
/// pid 文件（区别于 KOReader 的 /tmp/dropbear_koreader.pid）。
const PIDFILE: &str = "/tmp/dropbear_mycalendar.pid";

/// 开启 SSH：先清理旧 dropbear（含 KOReader 的，接管端口）→ 打洞防火墙 → 启动 dropbear。
/// `no_password` 为 true 时免密登录（dropbear `-n`）；为 false 时密码认证（先设 root 密码）。
pub fn start(port: u16, no_password: bool, password: &str) -> Result<(), String> {
    if !no_password && password.is_empty() {
        return Err("密码模式需要设置密码".to_string());
    }

    // 0. 确保 dropbear 二进制存在：新设备安装包可能未包含，自动从 KOReader 复制
    ensure_dropbear_binary()?;
    ensure_key_dir()?;

    // 1. 停掉所有 dropbear：先停自己的，再 pkill 清理 KOReader 的（接管端口）
    stop();
    let _ = Command::new("pkill").arg("dropbear").output();
    let _ = std::fs::remove_file("/tmp/dropbear_koreader.pid");
    std::thread::sleep(Duration::from_millis(500)); // 等端口释放

    // 2. 防火墙打洞（幂等：已存在则跳过）
    ensure_firewall_hole(port)?;

    // 3. 密码模式：设置 root 密码（/etc 只读，先 mntroot rw）
    if !no_password {
        set_root_password(password)?;
    }

    // 4. 启动 dropbear：用 -R 让 dropbear 自动生成 host key。
    // 【坑】不能显式指定 -r 一个不存在的 key 路径——Oasis3 上会导致
    // "Address family not supported by protocol" 这种误导性错误并启动失败。
    // 实测 KOReader 同款用法：-E -R -p<port> -P <pidfile> [-n]
    let port_str = port.to_string();
    let mut args = vec![
        "-E",
        "-R",
        "-p",
        &port_str,
        "-P",
        PIDFILE,
    ];
    if no_password {
        args.push("-n");
    }
    // dropbear 是常驻服务进程（不会退出），必须用 spawn 而非 output，
    // 否则 output() 会永久阻塞、卡死主循环。spawn 后立即返回，dropbear 在后台常驻。
    let _child = Command::new(DROPBEAR)
        .args(&args)
        .current_dir(WORKDIR)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("dropbear 启动失败: {e}"))?;
    Ok(())
}

/// 确保 dropbear 二进制存在。新设备安装包可能未打包它，
/// 自动从 KOReader（越狱设备必装）复制到应用目录。
fn ensure_dropbear_binary() -> Result<(), String> {
    if Path::new(DROPBEAR).exists() {
        return Ok(());
    }
    let koreader = "/mnt/us/koreader/dropbear";
    if !Path::new(koreader).exists() {
        return Err("找不到 dropbear 二进制（应用目录与 KOReader 均无）".to_string());
    }
    std::fs::copy(koreader, DROPBEAR)
        .map_err(|e| format!("复制 dropbear 失败: {e}"))?;
    // 设置可执行权限（chmod 755）
    let _ = Command::new("chmod").args(["755", DROPBEAR]).output();
    eprintln!("[ssh] 已从 KOReader 复制 dropbear 到应用目录");
    Ok(())
}

/// 确保 host key 目录存在（dropbear -R 会在此生成 key）
fn ensure_key_dir() -> Result<(), String> {
    let dir = format!("{WORKDIR}/settings/SSH");
    if !Path::new(&dir).exists() {
        std::fs::create_dir_all(&dir).map_err(|e| format!("创建 {dir} 失败: {e}"))?;
    }
    Ok(())
}

/// 关闭 SSH：kill pid 文件记录的 dropbear 主进程并清理 pid 文件。
pub fn stop() {
    if let Ok(pid_str) = std::fs::read_to_string(PIDFILE) {
        if let Ok(pid) = pid_str.trim().parse::<i32>() {
            let _ = Command::new("kill").arg(pid.to_string()).output();
        }
    }
    let _ = std::fs::remove_file(PIDFILE);
}

/// SSH 是否正在运行（pid 文件存在且进程存活）。
pub fn is_running() -> bool {
    let Ok(pid_str) = std::fs::read_to_string(PIDFILE) else {
        return false;
    };
    let Ok(pid) = pid_str.trim().parse::<i32>() else {
        return false;
    };
    Path::new(&format!("/proc/{pid}")).exists()
}

/// 获取本机 wlan0 的 IPv4 地址（失败返回空串）。
pub fn local_ip() -> String {
    let Ok(out) = Command::new("ifconfig").arg("wlan0").output() else {
        return String::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("inet ") {
            let ip = rest.split_whitespace().next().unwrap_or("");
            let ip = ip.trim_start_matches("addr:");
            if !ip.is_empty() {
                return ip.to_string();
            }
        }
    }
    String::new()
}

/// 设置 root 密码（/etc 只读，先 mntroot rw，改完 mntroot ro）。
/// 通过 stdin 传密码，避免 shell 特殊字符转义问题。
fn set_root_password(password: &str) -> Result<(), String> {
    let _ = Command::new("mntroot").arg("rw").output();
    let result = do_chpasswd(password);
    let _ = Command::new("mntroot").arg("ro").output();
    result
}

fn do_chpasswd(password: &str) -> Result<(), String> {
    let mut child = Command::new("chpasswd")
        .arg("-c")
        .arg("SHA512")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("chpasswd 启动失败: {e}"))?;
    {
        let stdin = child.stdin.as_mut().ok_or("无法打开 chpasswd stdin")?;
        let _ = stdin.write_all(format!("root:{password}\n").as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| format!("chpasswd 等待失败: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// 确保防火墙放行指定端口（规则已存在则不重复添加）。
/// 公开给 http.rs 复用：Kindle 防火墙 INPUT 默认 DROP，任何监听端口都需打洞。
pub fn ensure_firewall_hole(port: u16) -> Result<(), String> {
    let port_str = port.to_string();
    // 先检查规则是否已存在
    let check = Command::new("iptables")
        .args([
            "-C", "INPUT", "-p", "tcp", "--dport", &port_str,
            "-m", "conntrack", "--ctstate", "NEW,ESTABLISHED", "-j", "ACCEPT",
        ])
        .output();
    if let Ok(o) = check {
        if o.status.success() {
            return Ok(()); // 已存在
        }
    }
    // 不存在则添加
    let add = Command::new("iptables")
        .args([
            "-A", "INPUT", "-p", "tcp", "--dport", &port_str,
            "-m", "conntrack", "--ctstate", "NEW,ESTABLISHED", "-j", "ACCEPT",
        ])
        .output()
        .map_err(|e| format!("iptables 执行失败: {e}"))?;
    if add.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&add.stderr).trim().to_string())
    }
}
