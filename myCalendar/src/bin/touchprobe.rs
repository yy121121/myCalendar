//! touchprobe — 探测 Kindle 触摸屏（goodix-ts, /dev/input/event1）的事件协议。
//! 阻塞读取，收集 40 个事件后退出。

use std::fs::File;
use std::io::Read;
use std::os::unix::io::AsRawFd;

use libc::{c_int, ioctl};

const EVIOCGABS_BASE: u32 = 0x8018_4540; // _IOR('E', 0x40, struct input_absinfo)

const ABS_X: i32 = 0x00;
const ABS_Y: i32 = 0x01;
const ABS_MT_POSITION_X: i32 = 0x35;
const ABS_MT_POSITION_Y: i32 = 0x36;

const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_ABS: u16 = 0x03;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct InputAbsinfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct InputEvent {
    time_sec: i32,
    time_usec: i32,
    type_: u16,
    code: u16,
    value: i32,
}

fn eviocgabs(abs: i32) -> i32 {
    (EVIOCGABS_BASE + abs as u32) as i32
}

fn main() {
    let mut f = match File::open("/dev/input/event1") {
        Ok(f) => f,
        Err(e) => {
            eprintln!("open event1 failed: {e}");
            return;
        }
    };
    let fd = f.as_raw_fd() as c_int;

    for (name, abs) in [
        ("ABS_X", ABS_X),
        ("ABS_Y", ABS_Y),
        ("ABS_MT_POSITION_X", ABS_MT_POSITION_X),
        ("ABS_MT_POSITION_Y", ABS_MT_POSITION_Y),
    ] {
        let mut info = InputAbsinfo::default();
        let ret = unsafe { ioctl(fd, eviocgabs(abs), &mut info) };
        if ret == 0 {
            println!("{name}: min={} max={}", info.minimum, info.maximum);
        }
    }

    println!("--- touch the screen now (collecting 40 events) ---");

    let mut buf = [0u8; std::mem::size_of::<InputEvent>()];
    let mut count = 0usize;
    while count < 40 {
        match f.read_exact(&mut buf) {
            Ok(()) => {
                let ev = unsafe { std::ptr::read(buf.as_ptr() as *const InputEvent) };
                let t = match ev.type_ {
                    EV_SYN => "SYN",
                    EV_KEY => "KEY",
                    EV_ABS => "ABS",
                    _ => "?",
                };
                println!("type={t}({}) code={} value={}", ev.type_, ev.code, ev.value);
                count += 1;
            }
            Err(e) => {
                eprintln!("read err: {e}");
                break;
            }
        }
    }
    println!("done ({count} events)");
}
