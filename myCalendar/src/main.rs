use std::fs;
use std::process::Command;

fn main() {
    println!("Hello from Kindle!");
    println!("==============================");

    // 打印内核信息
    if let Ok(out) = Command::new("uname").arg("-a").output() {
        println!("[uname -a]\n{}", String::from_utf8_lossy(&out.stdout).trim());
    }

    // 打印 CPU 前几行
    if let Ok(s) = fs::read_to_string("/proc/cpuinfo") {
        println!("[cpuinfo 前 6 行]");
        for line in s.lines().take(6) {
            println!("  {}", line);
        }
    }

    // 打印内存
    if let Ok(out) = Command::new("cat").arg("/proc/meminfo").output() {
        let s = String::from_utf8_lossy(&out.stdout);
        for line in s.lines().take(2) {
            println!("  {}", line);
        }
    }

    println!("==============================");
    println!("交叉编译链路已打通：Rust 程序成功运行在 Kindle 上。");
}
