//! 极简 Web 管理服务器（手写 HTTP，无外部依赖）。
//!
//! 提供手机浏览器访问的管理页面，用 tab 切换维护：
//!   - 待办 todos.json（增删改、勾选完成）
//!   - SSH 配置（端口、免密、密码）
//!
//! 接口：
//!   GET  /web        → 静态 HTML 页面（src/web.html）
//!   GET  /web/api    → 返回当前配置 + 待办（JSON）
//!   POST /web/ssh    → 保存 SSH 配置（JSON body）
//!   POST /web/todos  → 保存待办（JSON body）
//!   GET  /web/city   → 返回当前天气城市（JSON）
//!   POST /web/city   → 保存天气城市（JSON body {"city":"..."}）
//!
//! 【独立进程模式】参照 SSH：Web 服务跑在独立 webserver 二进制里，
//! GUI 只负责 spawn/kill 它。这样 GUI 退出后 Web 仍可访问（只要没关闭开关）。

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use serde_json::Value;

use crate::settings::{self, Settings};
use crate::ssh;
use crate::todo;
use crate::webfs;

/// 独立 webserver 二进制路径。
const WEBSERVER_BIN: &str = "/mnt/us/myCalendar/bin/webserver";
/// pid 文件（区别于 dropbear 的）。
const PIDFILE: &str = "/tmp/mycal_webserver.pid";

/// 开启 Web：spawn 独立 webserver 进程（setsid 脱离，GUI 退出后仍存活）。
pub fn start(port: u16) -> Result<(), String> {
    stop(); // 先停旧的
    // Kindle 防火墙 INPUT 默认 DROP，先打洞
    ssh::ensure_firewall_hole(port).map_err(|e| format!("防火墙放行 {port} 失败: {e}"))?;

    if !Path::new(WEBSERVER_BIN).exists() {
        return Err(format!("缺少 {WEBSERVER_BIN}"));
    }

    // setsid 脱离会话（GUI 退出不被 SIGHUP 杀掉）。
    // pid 必须在 shell 内用 $$ 写：exec 让 webserver 替换 shell（pid 不变），
    // 这样 pid 文件里的才是真正的 webserver pid。
    // 不能用 `setsid cmd & echo $!`——$! 是中间 shell 的 pid，与实际进程不符。
    let port_str = port.to_string();
    let _ = fs::remove_file(PIDFILE); // 先清旧 pid，避免 exec 失败时残留
    let script = format!(
        "setsid sh -c 'echo $$ > {PIDFILE}; exec {WEBSERVER_BIN} {port_str}' > /mnt/us/myCalendar/webserver.log 2>&1 < /dev/null &"
    );
    let _ = Command::new("sh")
        .arg("-c")
        .arg(&script)
        .output()
        .map_err(|e| format!("启动 webserver 失败: {e}"))?;
    // 短暂等待确认进程真的起来了
    std::thread::sleep(Duration::from_millis(300));
    if !is_running() {
        return Err("webserver 启动后立即退出，请查看 webserver.log".to_string());
    }
    Ok(())
}

/// 关闭 Web：kill 独立进程并清理 pid 文件。
pub fn stop() {
    if let Ok(pid_str) = fs::read_to_string(PIDFILE) {
        if let Ok(pid) = pid_str.trim().parse::<i32>() {
            let _ = Command::new("kill").arg(pid.to_string()).output();
        }
    }
    let _ = fs::remove_file(PIDFILE);
}

/// Web 是否运行中（pid 文件存在且进程存活）。
pub fn is_running() -> bool {
    let Ok(pid_str) = fs::read_to_string(PIDFILE) else {
        return false;
    };
    let Ok(pid) = pid_str.trim().parse::<i32>() else {
        return false;
    };
    Path::new(&format!("/proc/{pid}")).exists()
}

/// 独立 webserver 二进制调用：阻塞监听 HTTP 请求，永不返回（除非进程被杀）。
pub fn serve_forever(port: u16) -> std::io::Result<()> {
    // 独立进程自己再确保一次防火墙放行（幂等）
    let _ = ssh::ensure_firewall_hole(port);
    let listener = TcpListener::bind(("0.0.0.0", port))?;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = handle(stream);
            }
            Err(e) => {
                // 独立进程无优雅停止需求，连接错误稍等重试，避免忙循环
                eprintln!("[web] accept 错误: {e}");
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

/// 读一个 HTTP 请求（header + body）。返回 (method, path, header, body)。
fn read_request(stream: &mut TcpStream) -> std::io::Result<(String, String, String, Vec<u8>)> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut req = Vec::new();
    let mut buf = [0u8; 2048];
    let mut header_end = None;
    while header_end.is_none() {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            break;
        }
        req.extend_from_slice(&buf[..n]);
        header_end = req.windows(4).position(|w| w == b"\r\n\r\n");
        if req.len() > 16384 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "header too large"));
        }
    }
    let header_end = header_end.unwrap_or(req.len());
    let header = String::from_utf8_lossy(&req[..header_end]).to_string();
    let mut body = req[(header_end + 4).min(req.len())..].to_vec();

    // 解析 Content-Length，读完整 body
    let mut content_length = 0usize;
    for line in header.lines() {
        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            content_length = v.trim().parse().unwrap_or(0);
        }
    }
    while body.len() < content_length {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&buf[..n]);
    }

    let mut first = header.lines().next().unwrap_or("").split_whitespace();
    let method = first.next().unwrap_or("").to_string();
    let path = first.next().unwrap_or("/").to_string();
    Ok((method, path, header, body))
}

/// 从 URL 中提取 query 参数值（简单实现，仅处理 &key=value，不做完整 URL 解码）
fn query_param(path: &str, key: &str) -> Option<String> {
    let q = path.split_once('?')?.1;
    for pair in q.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(url_decode(v));
            }
        }
    }
    None
}

/// 最简 URL 解码：把 %XX 转成字节，+ 转空格
fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => { out.push(b' '); i += 1; }
            b'%' if i + 2 < bytes.len() => {
                let h = hex_val(bytes[i + 1]);
                let l = hex_val(bytes[i + 2]);
                if let (Some(h), Some(l)) = (h, l) {
                    out.push((h << 4) | l);
                    i += 3;
                } else {
                    out.push(bytes[i]); i += 1;
                }
            }
            b => { out.push(b); i += 1; }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn handle(mut stream: TcpStream) -> std::io::Result<()> {
    let (method, path, header, body) = match read_request(&mut stream) {
        Ok(v) => v,
        Err(_) => {
            let _ = stream.write_all(&http_response("400 Bad Request", "text/plain", "bad request"));
            return Ok(());
        }
    };

    // 路径去掉 query 部分用于路由匹配
    let route = path.split_once('?').map(|(p, _)| p).unwrap_or(&path);
    let resp = match (method.as_str(), route) {
        ("GET", "/web") | ("GET", "/") => {
            http_response("200 OK", "text/html; charset=utf-8", include_str!("web.html"))
        }
        ("GET", "/web/api") => {
            http_response("200 OK", "application/json; charset=utf-8", &api_json())
        }
        ("GET", "/web/city") => {
            let cfg = settings::load();
            let v = serde_json::json!({"city": cfg.city});
            http_response("200 OK", "application/json; charset=utf-8", &v.to_string())
        }
        ("POST", "/web/city") => match save_city(&body) {
            Ok(()) => http_response("200 OK", "application/json", "{\"ok\":true}"),
            Err(e) => http_response("400 Bad Request", "application/json", &format!("{{\"ok\":false,\"error\":\"{e}\"}}")),
        },
        ("POST", "/web/ssh") => match save_ssh(&body) {
            Ok(()) => http_response("200 OK", "application/json", "{\"ok\":true}"),
            Err(e) => http_response("400 Bad Request", "application/json", &format!("{{\"ok\":false,\"error\":\"{e}\"}}")),
        },
        ("POST", "/web/todos") => match save_todos(&body) {
            Ok(()) => http_response("200 OK", "application/json", "{\"ok\":true}"),
            Err(e) => http_response("400 Bad Request", "application/json", &format!("{{\"ok\":false,\"error\":\"{e}\"}}")),
        },
        // ---------- 文件管理 ----------
        ("GET", "/web/fs/list") => {
            let p = query_param(&path, "path").unwrap_or_default();
            match webfs::list(&p) {
                Ok(json) => http_response("200 OK", "application/json; charset=utf-8", &json),
                Err(e) => http_response("400 Bad Request", "application/json; charset=utf-8", &format!("{{\"ok\":false,\"error\":{}}}", json_string(&e))),
            }
        }
        ("GET", "/web/fs/count") => {
            let p = query_param(&path, "path").unwrap_or_default();
            match webfs::count(&p) {
                Ok(json) => http_response("200 OK", "application/json; charset=utf-8", &json),
                Err(e) => http_response("400 Bad Request", "application/json; charset=utf-8", &format!("{{\"ok\":false,\"error\":{}}}", json_string(&e))),
            }
        }
        ("POST", "/web/fs/mkdir") => match webfs::mkdir(&body) {
            Ok(()) => http_response("200 OK", "application/json", "{\"ok\":true}"),
            Err(e) => http_response("400 Bad Request", "application/json; charset=utf-8", &format!("{{\"ok\":false,\"error\":{}}}", json_string(&e))),
        },
        ("POST", "/web/fs/delete") => match webfs::delete(&body) {
            Ok(()) => http_response("200 OK", "application/json", "{\"ok\":true}"),
            Err(e) => http_response("400 Bad Request", "application/json; charset=utf-8", &format!("{{\"ok\":false,\"error\":{}}}", json_string(&e))),
        },
        ("POST", "/web/fs/upload") => {
            let dir = query_param(&path, "path").unwrap_or_else(|| "/mnt/us".to_string());
            let ct = header
                .lines()
                .find(|l| l.to_ascii_lowercase().starts_with("content-type:"))
                .and_then(|l| l.split_once(':'))
                .map(|(_, v)| v.trim().to_string())
                .unwrap_or_default();
            match webfs::boundary_from_content_type(&ct) {
                Some(boundary) => match webfs::upload(&boundary, &body, &dir) {
                    Ok(n) => http_response("200 OK", "application/json", &format!("{{\"ok\":true,\"saved\":{n}}}")),
                    Err(e) => http_response("400 Bad Request", "application/json; charset=utf-8", &format!("{{\"ok\":false,\"error\":{}}}", json_string(&e))),
                },
                None => http_response("400 Bad Request", "application/json", "{\"ok\":false,\"error\":\"缺少 multipart boundary\"}"),
            }
        }
        _ => http_response("404 Not Found", "text/plain", "not found"),
    };

    stream.write_all(&resp)
}

/// 把字符串转成 JSON 字符串字面量（含引号），避免错误消息里的特殊字符破坏 JSON
fn json_string(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"error\"".to_string())
}

/// 构造 HTTP 响应字节。
fn http_response(status: &str, content_type: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.as_bytes().len()
    )
    .into_bytes()
}

/// GET /web/api：返回当前配置 + 待办。
fn api_json() -> String {
    let cfg = settings::load();
    let data = todo::load();
    let v = serde_json::json!({
        "ssh_port": cfg.ssh_port,
        "ssh_no_password": cfg.ssh_no_password,
        "ssh_password": cfg.ssh_password,
        "web_port": cfg.web_port,
        "city": cfg.city,
        "todos": data.todos,
    });
    v.to_string()
}

/// POST /web/ssh：保存 SSH 配置。body 为 JSON {port, no_password, password}。
fn save_ssh(body: &[u8]) -> Result<(), String> {
    let v: Value = serde_json::from_slice(body).map_err(|e| format!("JSON 解析失败: {e}"))?;
    let mut cfg: Settings = settings::load();
    if let Some(p) = v.get("port").and_then(Value::as_u64) {
        cfg.ssh_port = p as u16;
    }
    if let Some(n) = v.get("no_password").and_then(Value::as_bool) {
        cfg.ssh_no_password = n;
    }
    if let Some(pw) = v.get("password").and_then(Value::as_str) {
        cfg.ssh_password = pw.to_string();
    }
    settings::save(&cfg)?;

    // 若 SSH 已开启，立即按新配置重启生效
    if cfg.ssh_enabled {
        let _ = ssh::start(cfg.ssh_port, cfg.ssh_no_password, &cfg.ssh_password);
    }
    Ok(())
}

/// POST /web/city：保存天气城市。body 为 JSON {"city":"..."}。
fn save_city(body: &[u8]) -> Result<(), String> {
    let v: Value = serde_json::from_slice(body).map_err(|e| format!("JSON 解析失败: {e}"))?;
    let city = v.get("city").and_then(Value::as_str)
        .ok_or_else(|| "缺少 city 字段".to_string())?
        .trim().to_string();
    if city.is_empty() {
        return Err("城市名不能为空".to_string());
    }
    if city.len() > 64 {
        return Err("城市名过长".to_string());
    }
    let mut cfg: Settings = settings::load();
    cfg.city = city;
    settings::save(&cfg)
}

/// POST /web/todos：保存待办。body 为 JSON 数组。
fn save_todos(body: &[u8]) -> Result<(), String> {
    let todos: Vec<todo::Todo> =
        serde_json::from_slice(body).map_err(|e| format!("JSON 解析失败: {e}"))?;
    todo::save(&todos)
}
