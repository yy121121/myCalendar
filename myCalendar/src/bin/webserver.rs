//! 独立 Web 管理服务进程。
//!
//! 由 GUI 的「Web 管理」开关 spawn（setsid 脱离），GUI 退出后仍继续运行。
//! 用法：webserver <端口>
//! 关闭由 GUI 通过 pid 文件 kill。

fn main() {
    let port: u16 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(8080);
    eprintln!("[webserver] 启动，端口 {port}");
    if let Err(e) = my_calendar::http::serve_forever(port) {
        eprintln!("[webserver] 服务失败: {e}");
        std::process::exit(1);
    }
}
