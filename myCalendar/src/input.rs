//! 触摸输入（evdev，协议 B，自动探测触摸设备）。
//!
//! 协议：ABS_MT_POSITION_X/Y 坐标，ABS_MT_SLOT 多指槽位，ABS_MT_TRACKING_ID 判断按下/抬起，
//! SYN_REPORT 为帧结束。
//!
//! 设备探测：先用 /sys/class/input/eventN/device/name 关键词筛出候选（已实测
//! 2022=event1 goodix-ts、Oasis3=event8 cyttsp5_mt），再用 EVIOCGBIT 校验该设备
//! 确实上报 ABS_MT_POSITION_X 能力位——关键词负责"找得到"，能力位负责"认得准"。
//!
//! 增强（对照 slint-backend-kindle）：
//! - EVIOCGABS 读轴最大值，把原始坐标按比例映射到屏幕；2022 实测 max==屏幕尺寸，恒等变换。
//! - ABS_MT_SLOT 锁定第一根手指，忽略后续手指，避免双指时指针在两指间跳。
//! - EVIOCGRAB 独占设备，Drop 自动释放；grab 失败降级为警告，不阻断启动。

use std::fs::OpenOptions;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;

const EV_SYN: u16 = 0x00;
const EV_ABS: u16 = 0x03;

const ABS_MT_SLOT: u16 = 0x2f;          // 47
const ABS_MT_POSITION_X: u16 = 53;      // 0x35
const ABS_MT_POSITION_Y: u16 = 54;      // 0x36
const ABS_MT_TRACKING_ID: u16 = 57;     // 0x39

const SYN_REPORT: u16 = 0;

// _IOW('E', 0x90, int)：独占 grab 输入设备
const EVIOCGRAB: libc::c_ulong = 0x4004_4590;
// _IOR('E', 0x40 + axis, struct input_absinfo[24B])：读绝对轴范围
fn eviocgabs(axis: u8) -> libc::c_ulong {
    (2 << 30) | (24 << 16) | ((b'E' as libc::c_ulong) << 8) | (0x40 + axis as libc::c_ulong)
}
// EVIOCGBIT(EV_ABS=3, 8)：读 ABS 能力位，8 字节足以覆盖 bit 0x35
fn eviocgbit_abs() -> libc::c_ulong {
    (2 << 30) | (8 << 16) | ((b'E' as libc::c_ulong) << 8) | (0x20 + EV_ABS as libc::c_ulong)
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

#[repr(C)]
#[derive(Default)]
struct InputAbsinfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

#[derive(Debug, Clone, Copy)]
pub enum TouchEvent {
    Press { x: f32, y: f32 },
    Move { x: f32, y: f32 },
    Release { x: f32, y: f32 },
}

pub struct TouchInput {
    file: std::fs::File,
    fd: libc::c_int,
    /// 屏幕物理尺寸（来自 fb），用于把原始触摸坐标按比例映射
    screen_w: f32,
    screen_h: f32,
    max_x: f32,
    max_y: f32,
    /// 当前事件所描述的协议 B 槽位；首指隐式 slot 0
    active_slot: i32,
    /// 锁定的"指针手指"槽位；为 None 表示当前无手指按下
    tracked_slot: Option<i32>,
    /// 已向 Slint 派发过 Press，SYN 时决定发 Press 还是 Move
    pressed: bool,
    /// 本帧是否收到过有效的跟踪事件（用于 gui 侧 touch_flag）
    saw_event: bool,
    /// 当前帧收到的原始 X/Y（事件里 X/Y 与 SYN 分离，SYN 时统一换算派发）
    pending_x: Option<i32>,
    pending_y: Option<i32>,
    /// 最近一次换算后的屏幕坐标（Release 时沿用最后位置）
    cur_x: f32,
    cur_y: f32,
}

impl TouchInput {
    /// 探测候选设备名（按关键词，排除电源键/传感器等）。
    fn find_candidate() -> Option<(String, String)> {
        for n in 0..32 {
            let name_path = format!("/sys/class/input/event{n}/device/name");
            let Ok(name) = std::fs::read_to_string(&name_path) else { continue };
            let lower = name.to_ascii_lowercase();
            let excluded = lower.contains("key") || lower.contains("power")
                || lower.contains("button") || lower.contains("sensor")
                || lower.contains("hall") || lower.contains("als")
                || lower.contains("accel") || lower.contains("bma");
            let touch_like = lower.contains("touch") || lower.contains("_mt")
                || lower.contains("-mt") || lower.contains("ts")
                || lower.contains("goodix") || lower.contains("cyttsp");
            let dev = format!("/dev/input/event{n}");
            if !excluded && touch_like && std::path::Path::new(&dev).exists() {
                return Some((dev, name.trim().to_string()));
            }
        }
        None
    }

    /// EVIOCGBIT 校验设备确实上报 ABS_MT_POSITION_X。
    fn has_mt_position_x(fd: libc::c_int) -> bool {
        let mut bits = [0u8; 8];
        // EVIOCGBIT 成功时返回读取的字节数（8），不是 0 —— 用 >= 0 判断。
        let ret = unsafe { libc::ioctl(fd, eviocgbit_abs() as _, bits.as_mut_ptr()) };
        ret >= 0 && (bits[6] & (1 << 5)) != 0 // bit 0x35: byte 6, bit 5
    }

    fn query_axis_max(fd: libc::c_int, axis: u8) -> Option<i32> {
        let mut info = InputAbsinfo::default();
        let ret = unsafe { libc::ioctl(fd, eviocgabs(axis) as _, &mut info as *mut InputAbsinfo) };
        if ret < 0 || info.maximum <= 0 { None } else { Some(info.maximum) }
    }

    /// 打开触摸设备。screen_w/h 来自真实 framebuffer 尺寸。
    pub fn open(screen_w: usize, screen_h: usize) -> Result<Self, String> {
        let (dev, name) = Self::find_candidate()
            .ok_or_else(|| "未找到触摸设备（扫描 event0..31）".to_string())?;

        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&dev)
            .map_err(|e| format!("open {dev}: {e}"))?;
        let fd = file.as_raw_fd();

        // 能力位复核：若设备名匹配但不上报 ABS_MT_POSITION_X，判为误匹配。
        if !Self::has_mt_position_x(fd) {
            return Err(format!("{dev} ({name}) 未上报 ABS_MT_POSITION_X，跳过"));
        }

        let max_x = Self::query_axis_max(fd, ABS_MT_POSITION_X as u8).unwrap_or(screen_w as i32);
        let max_y = Self::query_axis_max(fd, ABS_MT_POSITION_Y as u8).unwrap_or(screen_h as i32);

        // 独占 grab：失败仅警告（某些机型内核不支持，不阻断启动）。
        let ret = unsafe { libc::ioctl(fd, EVIOCGRAB as _, 1 as libc::c_int) };
        if ret < 0 {
            eprintln!("[input] EVIOCGRAB 失败（{}），继续非独占读取", std::io::Error::last_os_error());
        } else {
            eprintln!("[input] 已独占触摸设备");
        }

        eprintln!(
            "[input] 触摸设备: {dev} ({name}) 轴 max=({max_x},{max_y}) screen=({screen_w},{screen_h})"
        );

        Ok(TouchInput {
            file,
            fd,
            screen_w: screen_w as f32,
            screen_h: screen_h as f32,
            max_x: max_x as f32,
            max_y: max_y as f32,
            active_slot: 0,
            tracked_slot: None,
            pressed: false,
            saw_event: false,
            pending_x: None,
            pending_y: None,
            cur_x: 0.0,
            cur_y: 0.0,
        })
    }

    /// 原始 fd，供主循环 poll(2) 使用。
    pub fn fd(&self) -> libc::c_int {
        self.fd
    }

    /// 取走"本轮是否收到触摸"标志（gui 侧用于唤醒时刷新电源/电量显示）。
    pub fn take_saw_event(&mut self) -> bool {
        std::mem::replace(&mut self.saw_event, false)
    }

    /// 读取并解析所有待处理事件，返回触摸事件列表（逻辑坐标已是屏幕物理像素）。
    pub fn poll(&mut self) -> Vec<TouchEvent> {
        let mut out = Vec::new();
        let mut buf = [0u8; std::mem::size_of::<InputEvent>()];
        let size = buf.len();
        loop {
            match self.file.read(&mut buf) {
                Ok(n) if n == size => {
                    let ev = unsafe { std::ptr::read_unaligned(buf.as_ptr() as *const InputEvent) };
                    self.process(ev, &mut out);
                }
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
        out
    }

    fn scale_x(&self, raw: i32) -> f32 {
        raw as f32 * self.screen_w / self.max_x
    }
    fn scale_y(&self, raw: i32) -> f32 {
        raw as f32 * self.screen_h / self.max_y
    }

    fn process(&mut self, ev: InputEvent, out: &mut Vec<TouchEvent>) {
        match (ev.type_, ev.code) {
            (EV_ABS, ABS_MT_SLOT) => {
                self.active_slot = ev.value;
            }
            (EV_ABS, ABS_MT_POSITION_X) if self.tracked_slot == Some(self.active_slot) => {
                // 坐标在 SYN_REPORT 时用（此处先存原始值，避免每帧重复换算）
                self.pending_x = Some(ev.value);
            }
            (EV_ABS, ABS_MT_POSITION_Y) if self.tracked_slot == Some(self.active_slot) => {
                self.pending_y = Some(ev.value);
            }
            (EV_ABS, ABS_MT_TRACKING_ID) => {
                if ev.value < 0 {
                    // 当前槽位手指抬起：只有锁定手指抬起才结束这一笔
                    if self.tracked_slot == Some(self.active_slot) {
                        self.tracked_slot = None;
                        if self.pressed {
                            let x = self.cur_x;
                            let y = self.cur_y;
                            out.push(TouchEvent::Release { x, y });
                            self.pressed = false;
                            self.saw_event = true;
                        }
                    }
                } else if self.tracked_slot.is_none() {
                    // 第一根按下的手指锁定为指针
                    self.tracked_slot = Some(self.active_slot);
                }
            }
            (EV_SYN, SYN_REPORT) => {
                // 分别 take：即使某帧只更新了 X 或 Y，另一轴沿用上次坐标，
                // 避免 TRACKING_ID 先于 X/Y 到达时漏掉首次 Press。
                if let Some(rx) = self.pending_x.take() {
                    self.cur_x = self.scale_x(rx);
                }
                if let Some(ry) = self.pending_y.take() {
                    self.cur_y = self.scale_y(ry);
                }
                if self.tracked_slot.is_some() {
                    if self.pressed {
                        out.push(TouchEvent::Move { x: self.cur_x, y: self.cur_y });
                    } else {
                        out.push(TouchEvent::Press { x: self.cur_x, y: self.cur_y });
                        self.pressed = true;
                    }
                    self.saw_event = true;
                }
            }
            _ => {}
        }
    }
}

impl Drop for TouchInput {
    fn drop(&mut self) {
        // 释放独占，避免残留 grab 影响系统其它进程
        unsafe { libc::ioctl(self.fd, EVIOCGRAB as _, 0 as libc::c_int) };
    }
}
