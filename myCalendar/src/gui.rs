//! 墨水屏 GUI 框架：封装 Slint Platform、局部渲染、触摸分发与主循环。
//!
//! 应用只需：定义 .slint 界面 -> Gui::init -> Gui::run(更新回调)。

use std::cell::Cell;
use std::fs::{File, OpenOptions};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use slint::platform::software_renderer::{
    LineBufferProvider, MinimalSoftwareWindow, RepaintBufferType,
};

use crate::fb::{Framebuffer, Gray8Pixel, UPDATE_MODE_FULL, UPDATE_MODE_PARTIAL, WF_GC16, WF_GLR16};
use crate::input::{TouchEvent, TouchInput};

/// 逻辑画布尺寸：main.slint 的所有坐标都按这个尺寸写死。
/// 渲染时 Slint 在逻辑尺寸上作画，再等比缩放贴到真实 fb，实现跨机型铺满。
pub const LOGICAL_W: usize = 1072;
pub const LOGICAL_H: usize = 1448;

/// 请求下一次渲染做全屏刷新（用于天气刷新等大变化场景，避免局部刷新的残影/图片问题）。
static NEED_FULL_REFRESH: AtomicBool = AtomicBool::new(false);

pub fn request_full_refresh() {
    NEED_FULL_REFRESH.store(true, Ordering::SeqCst);
}

// ---- 唤醒管道：后台线程唤醒阻塞在 poll(2) 上的主循环 ----
// 用 pipe 而非 eventfd：musl 交叉编译下两者都可用，但 pipe 更直观。
// 后台线程（天气拉取完成、lipc 待机事件）往写端丢一个字节，主循环 poll 立即返回。
#[derive(Clone)]
pub struct Waker {
    write: Arc<OwnedFd>,
}

impl Waker {
    /// 唤醒主循环（可跨线程调用；写失败静默忽略，管道满时主循环本就会被唤醒）。
    pub fn wake(&self) {
        let byte = 1u8;
        unsafe {
            libc::write(
                self.write.as_raw_fd(),
                &byte as *const u8 as *const libc::c_void,
                1,
            );
        }
    }
}

fn make_wakeup_pipe() -> Result<(OwnedFd, Waker), std::io::Error> {
    let mut fds: [libc::c_int; 2] = [0; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // 两端都设 O_NONBLOCK：读端 drain 不阻塞，写端在管道满时不卡住后台线程。
    for &fd in &fds {
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags >= 0 {
            unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) };
        }
    }
    let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let write = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    Ok((read, Waker { write: Arc::new(write) }))
}

/// 排空唤醒管道（主循环被唤醒后调用，避免残留字节导致下次 poll 立即返回空转）。
fn drain_wakeup(fd: &OwnedFd) {
    let mut buf = [0u8; 64];
    loop {
        let n = unsafe {
            libc::read(
                fd.as_raw_fd(),
                buf.as_mut_ptr() as *mut libc::c_void,
                buf.len(),
            )
        };
        if n <= 0 { break; }
    }
}

struct KindPlatform {
    window: Rc<MinimalSoftwareWindow>,
    start: Instant,
}

impl slint::platform::Platform for KindPlatform {
    fn create_window_adapter(
        &self,
    ) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }

    fn duration_since_start(&self) -> Duration {
        self.start.elapsed()
    }
}

#[derive(Clone, Copy)]
struct DirtyRect {
    left: usize,
    top: usize,
    right: usize,
    bottom: usize,
    empty: bool,
}

impl Default for DirtyRect {
    fn default() -> Self {
        DirtyRect {
            left: usize::MAX,
            top: usize::MAX,
            right: 0,
            bottom: 0,
            empty: true,
        }
    }
}

struct FbRenderer<'a> {
    /// 真实 framebuffer（UI 坐标已在 .slint 里按 sx/sy 缩放，Slint 直接按物理尺寸渲染）
    fb: &'a mut Framebuffer,
    dirty: &'a mut DirtyRect,
    /// 夜间模式：把渲染结果二值化后黑白反色（0↔255）。
    /// 在输出级统一处理，文字、按钮图标、天气图标、自绘状态栏都会一起反色，
    /// 不需要给每个 UI 元素准备两套颜色或两套图片。
    invert: bool,
}

impl LineBufferProvider for FbRenderer<'_> {
    type TargetPixel = Gray8Pixel;

    fn process_line(
        &mut self,
        line: usize,
        range: std::ops::Range<usize>,
        render_fn: impl FnOnce(&mut [Self::TargetPixel]),
    ) {
        let stride = self.fb.stride;
        let buf = self.fb.buffer();
        let start = line * stride + range.start;
        let end = line * stride + range.end;
        render_fn(&mut buf[start..end]);

        // 夜间模式：逐灰度取反（255-v），保留抗锯齿层次。
        // 不做二值化：纯黑白会让小字的灰边消失，产生锯齿且难以辨认。
        if self.invert {
            for p in &mut buf[start..end] {
                p.0 = 255 - p.0;
            }
        }

        self.dirty.left = self.dirty.left.min(range.start);
        self.dirty.top = self.dirty.top.min(line);
        self.dirty.right = self.dirty.right.max(range.end);
        self.dirty.bottom = self.dirty.bottom.max(line);
        self.dirty.empty = false;
    }
}

/// 左下角待机状态字模：300x44 的 8bpp 灰度（白底、灰色"已休眠"）。
/// 由 ui/standby.bin 嵌入，样式与 main.slint 的 power_state_text 一致
/// （x=44,y=1386,w=300,h=44，font-size=26，color #757570→灰度116）。
/// 待机瞬间进程即将冻结，来不及走 Slint 渲染，必须直接写 fb。
const STANDBY_BITMAP: &[u8] = include_bytes!("../ui/standby.bin");
const STATUS_X: usize = 44;
const STATUS_Y: usize = 1386;
const STATUS_W: usize = 300;
const STATUS_H: usize = 44;

/// 墨水屏 GUI 框架上下文。
pub struct Gui {
    /// 单实例锁文件：持有它直到进程退出，防止第二个 gui 实例同时写 fb
    /// （两个进程各自 clear_white/局部刷新会互相覆盖，翻页全刷时把对方刷白的上半屏固化到屏幕）。
    /// flock 随进程退出自动释放，异常崩溃也不会残留锁。
    _instance_lock: File,
    fb: Framebuffer,
    touch: TouchInput,
    window: Rc<MinimalSoftwareWindow>,
    /// 物理/设计缩放比（给待机字模等绕过 Slint 的直接绘制用；
    /// 常规 UI 已在 .slint 里按 sx/sy 缩放，无需离屏画布）
    scale_x: f32,
    scale_y: f32,
    first_frame: bool,
    /// 本帧是否收到触摸事件（供主循环感知用户交互，如唤醒）
    touch_flag: Rc<Cell<bool>>,
    /// 后台 lipc 监视器置位：收到 goingToScreenSaver 事件（即将待机）。
    /// 主循环每帧检查，为 true 时抢在冻结前把左下角画成"已休眠"。
    /// 事件是单次置位、swap 后自动清零，不会重复触发。
    standby_flag: Arc<AtomicBool>,
    /// 后台 lipc 监视器置位：收到 outOfScreenSaver 事件（设备已唤醒）。
    /// 主循环每帧检查，为 true 时触发整窗全刷，覆盖系统唤醒时画的"正在唤醒..."横幅残留。
    wake_flag: Arc<AtomicBool>,
    /// 唤醒管道读端（加入 poll）；写端 Waker 供后台线程/应用层唤醒主循环
    wake_read: OwnedFd,
    waker: Waker,
    /// 夜间模式开关（黑白反色）。用 AtomicBool 便于应用层回调持有副本切换。
    night_mode: Arc<AtomicBool>,
    /// 当前 framebuffer 内容实际处于哪种模式。切换瞬间直接翻转整屏 fb，
    /// 不依赖 Slint 的 dirty region（request_redraw 不会扩大脏区，只重绘指示线那一小块）。
    applied_night: bool,
}

impl Gui {
    /// 初始化 framebuffer、触摸与 Slint Platform。
    /// 注意：全局 Platform 只能设置一次，单窗口应用调用一次即可。
    pub fn init() -> Result<Self, Box<dyn std::error::Error>> {
        // ---- 单实例锁：必须先拿到锁再碰 framebuffer ----
        // 若已有 gui 实例在跑，第二个实例直接退出，避免两个进程交替 clear_white()
        // 和局部刷新，导致翻页/全刷时上半屏（时间、日历）被刷成空白。
        let instance_lock = OpenOptions::new()
            .create(true)
            .write(true)
            .open("/mnt/us/myCalendar/gui.lock")
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other,
                format!("open gui.lock: {e}")))?;
        // LOCK_EX | LOCK_NB：拿不到锁立即失败，不等待
        if unsafe { libc::flock(instance_lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "另一个 gui 实例已在运行（gui.lock 被占用），本实例退出",
            ).into());
        }

        // 唤醒管道：先建好，standby 监视线程与后台任务共用同一个 Waker
        let (wake_read, waker) = make_wakeup_pipe()
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other,
                format!("make_wakeup_pipe: {e}")))?;

        let mut fb = Framebuffer::open()
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;

        // 缩放比：UI 坐标在 .slint 里按 sx/sy 缩放，由 Slint 直接按物理尺寸渲染。
        // 这里保存比例供待机字模等绕过 Slint 的直绘使用。
        let scale_x = fb.width as f32 / LOGICAL_W as f32;
        let scale_y = fb.height as f32 / LOGICAL_H as f32;

        // 触摸设备按真实 fb 尺寸做坐标映射（轴原始值 → 屏幕像素）
        let touch = TouchInput::open(fb.width, fb.height)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
        let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
        eprintln!(
            "[gui] UI {LOGICAL_W}x{LOGICAL_H} --sx {scale_x:.3} / sy {scale_y:.3}--> fb {}x{}",
            fb.width, fb.height
        );

        // 清掉叠加模式下系统 UI 留在显存里的旧画面（含状态栏残留）。
        // 状态栏由 pillow 独立进程实时重绘，会把顶部 90px 画回电池/信号图标。
        fb.clear_white();

        slint::platform::set_platform(Box::new(KindPlatform {
            window: window.clone(),
            start: Instant::now(),
        }))?;

        // ---- 后台 lipc 监视线程：监听 goingToScreenSaver ----
        // Kindle 待机前 powerd 会发该事件，此时应用进程还没冻结（实测有短暂 grace）。
        // 监视线程只负责置标志，真正画字模在主循环做（避免跨线程共享裸指针 fb）。
        let standby_flag = Arc::new(AtomicBool::new(false));
        {
            let flag = standby_flag.clone();
            let standby_waker = waker.clone();
            std::thread::spawn(move || {
                // lipc-wait-event 每次收到事件就退出，用循环持续监听。
                // 只监听 com.lab126.powerd 的 goingToScreenSaver。
                loop {
                    // 不加 -m：收到 goingToScreenSaver 立即退出，.output() 才能返回。
                    // -s 600：10 分钟无事件也超时退出，循环重建（避免僵尸/资源泄漏）。
                    let Ok(out) = std::process::Command::new("lipc-wait-event")
                        .args([
                            "-s", "600",
                            "com.lab126.powerd", "goingToScreenSaver",
                        ])
                        .output()
                    else {
                        std::thread::sleep(Duration::from_secs(2));
                        continue;
                    };
                    let text = String::from_utf8_lossy(&out.stdout);
                    if text.contains("goingToScreenSaver") {
                        flag.store(true, Ordering::SeqCst);
                        // 主循环阻塞在 poll(-1) 时必须被叫醒，否则来不及抢画字模
                        standby_waker.wake();
                        eprintln!("[standby] 收到 goingToScreenSaver 事件");
                    }
                }
            });
        }

        // ---- 后台 lipc 监视线程：监听 outOfScreenSaver（唤醒）----
        // 开盖唤醒时系统会画"正在唤醒..."黑底白字横幅，应用进程在待机期间被冻结，
        // 唤醒后必须整窗全刷一次覆盖它（局部刷只刷脏区，清不掉系统横幅）。
        let wake_flag = Arc::new(AtomicBool::new(false));
        {
            let flag = wake_flag.clone();
            let wake_waker = waker.clone();
            std::thread::spawn(move || {
                loop {
                    let Ok(out) = std::process::Command::new("lipc-wait-event")
                        .args([
                            "-s", "600",
                            "com.lab126.powerd", "outOfScreenSaver",
                        ])
                        .output()
                    else {
                        std::thread::sleep(Duration::from_secs(2));
                        continue;
                    };
                    let text = String::from_utf8_lossy(&out.stdout);
                    if text.contains("outOfScreenSaver") {
                        flag.store(true, Ordering::SeqCst);
                        wake_waker.wake();
                        eprintln!("[wake] 收到 outOfScreenSaver 事件");
                    }
                }
            });
        }

        Ok(Gui {
            _instance_lock: instance_lock,
            fb,
            touch,
            window,
            scale_x,
            scale_y,
            first_frame: true,
            touch_flag: Rc::new(Cell::new(false)),
            standby_flag,
            wake_flag,
            wake_read,
            waker: waker.clone(),
            night_mode: Arc::new(AtomicBool::new(false)),
            applied_night: false,
        })
    }

    /// 暴露唤醒句柄（可 clone 到后台线程）：后台任务完成后 wake() 让主循环立即刷新。
    pub fn waker(&self) -> Waker {
        self.waker.clone()
    }

    /// 夜间模式标志的句柄（可 clone 到回调中切换）。
    /// 切换后请调用 request_full_refresh()，让下一帧整窗重绘 + GC16 全刷。
    pub fn night_flag(&self) -> Arc<AtomicBool> {
        self.night_mode.clone()
    }

    /// 返回触摸标志的句柄。调用方可在主循环里读取/清除它，
    /// 用于感知用户交互（设备被触摸唤醒时需要刷新状态显示）。
    pub fn touch_flag(&self) -> Rc<Cell<bool>> {
        self.touch_flag.clone()
    }

    /// UI 坐标缩放比（供 .slint 的 sx/sy 属性设置）
    pub fn scale(&self) -> (f32, f32) {
        (self.scale_x, self.scale_y)
    }

    /// 将窗口设为真实 fb 物理尺寸。UI 坐标已在 .slint 里按 sx/sy 缩放，
    /// 无需离屏画布；调用方需在 init 后设置 App.sx/App.sy 两个属性。
    pub fn fullscreen(&mut self) {
        let w = self.fb.width as u32;
        let h = self.fb.height as u32;
        self.window.set_size(slint::PhysicalSize::new(w, h));
    }


    /// 检测待机事件：若收到 goingToScreenSaver，抢在进程冻结前把左下角
    /// 直接画成「已休眠」字模并局部刷新。返回 true 表示本次发生了待机画屏
    /// （上层应同步把 power_state_text 设为「已休眠」，防止 Slint 重绘覆盖）。
    pub fn poll_standby(&mut self) -> bool {
        if !self.standby_flag.swap(false, Ordering::SeqCst) {
            return false;
        }
        // 先等上一帧波形跑完再动显存：若 EPDC 仍在 DMA 旧内容，此时直写会被
        // 半刷覆盖，待机冻结后屏幕上留下残影。best-effort，失败不影响抢画。
        self.fb.wait_for_update_complete();
        // 直接写 fb：把字模拷到左下角，逻辑坐标按缩放比换算到物理位置。
        // 用 GC16 保证一次刷干净（待机最后画面，宁可闪一次）。
        let sx = self.scale_x;
        let sy = self.scale_y;
        let invert = self.night_mode.load(Ordering::Relaxed);
        let px = (STATUS_X as f32 * sx) as usize;
        let py = (STATUS_Y as f32 * sy) as usize;
        let pw = (STATUS_W as f32 * sx).ceil() as usize;
        let ph = (STATUS_H as f32 * sy).ceil() as usize;
        {
            let stride = self.fb.stride;
            let buf = self.fb.buffer();
            for dy in 0..ph {
                let src_row = ((dy as f32 / sy) as usize).min(STATUS_H - 1);
                let src = &STANDBY_BITMAP[src_row * STATUS_W..(src_row + 1) * STATUS_W];
                for dx in 0..pw {
                    let src_col = ((dx as f32 / sx) as usize).min(STATUS_W - 1);
                    // 待机字模绕过 Slint，不走 process_line，夜间模式需在这里同步反色。
                    let v = if invert { 255 - src[src_col] } else { src[src_col] };
                    buf[(py + dy) * stride + px + dx].0 = v;
                }
            }
        }
        self.fb.refresh(
            WF_GC16,
            UPDATE_MODE_FULL,
            px as u32,
            py as u32,
            pw as u32,
            ph as u32,
        );
        eprintln!("[standby] goingToScreenSaver: 左下角已画「已休眠」");
        true
    }

    /// 检测唤醒事件：收到 outOfScreenSaver 即返回 true（单次置位，swap 后清零）。
    /// 上层据此触发整窗全刷，覆盖系统唤醒时画的"正在唤醒..."横幅残留。
    pub fn poll_wake(&mut self) -> bool {
        self.wake_flag.swap(false, Ordering::SeqCst)
    }

    /// 读取并分发触摸事件到 Slint 窗口。
    pub fn poll_input(&mut self) {
        let events = self.touch.poll();
        if !events.is_empty() {
            self.touch_flag.set(true);
        }
        // 窗口已按物理尺寸设置、UI 坐标也已缩放，触摸直接用物理坐标。
        // Slint 的 LogicalPosition 在 scale_factor=1 时等于物理像素。
        for te in events {
            match te {
                TouchEvent::Press { x, y } => {
                    self.window
                        .dispatch_event(slint::platform::WindowEvent::PointerPressed {
                            position: slint::LogicalPosition::new(x as f32, y as f32),
                            button: slint::platform::PointerEventButton::Left,
                        });
                }
                TouchEvent::Move { x, y } => {
                    self.window
                        .dispatch_event(slint::platform::WindowEvent::PointerMoved {
                            position: slint::LogicalPosition::new(x as f32, y as f32),
                        });
                }
                TouchEvent::Release { x, y } => {
                    self.window
                        .dispatch_event(slint::platform::WindowEvent::PointerReleased {
                            position: slint::LogicalPosition::new(x as f32, y as f32),
                            button: slint::platform::PointerEventButton::Left,
                        });
                }
            }
        }
    }

    /// 局部渲染脏区域并刷新 e-ink（首帧 GC16 全刷，后续 GLR16 局部刷）。
    /// UI 坐标已在 .slint 里乘 sx/sy，Slint 按物理尺寸渲染，脏区天然是物理坐标。
    pub fn render(&mut self) {
        let force_full = NEED_FULL_REFRESH.swap(false, Ordering::SeqCst);
        let invert = self.night_mode.load(Ordering::Relaxed);

        if invert != self.applied_night {
            // 模式切换：直接翻转整屏显存，再 GC16 全刷。
            // 关键：Slint 的 request_redraw() 只让 draw_if_needed 进入渲染，
            // 并不会扩大 ReusedBuffer 的 dirty region——切换时只有指示线那一小块会
            // 被重绘，其余区域还是旧画面（用户看到"只闪一下没反色，点设置才慢慢反"）。
            // 这里按与 process_line 相同的规则（逐灰度取反）翻转整屏，
            // 后续脏区渲染用同一个 invert 标志，两者结果一致。
            for p in self.fb.buffer().iter_mut() {
                p.0 = 255 - p.0;
            }
            self.applied_night = invert;
            self.first_frame = true;
            self.window.request_redraw();
        } else if force_full {
            self.first_frame = true;
            self.window.request_redraw();
        }

        let mut dirty = DirtyRect::default();
        {
            let renderer = FbRenderer { fb: &mut self.fb, dirty: &mut dirty, invert };
            self.window.draw_if_needed(|r| {
                r.render_by_line(renderer);
            });
        }

        if self.first_frame {
            // 模式切换时整屏已翻转，即使 Slint 没有脏区也必须全刷。
            self.fb.refresh_full(WF_GC16);
            self.first_frame = false;
            return;
        }

        if dirty.empty {
            return;
        }

        {
            let x = dirty.left as u32;
            let y = dirty.top as u32;
            let w = (dirty.right - dirty.left) as u32;
            let h = (dirty.bottom - dirty.top + 1) as u32;
            // 关键：局部刷必须用 PARTIAL。UPDATE_MODE_FULL 会让驱动对整个面板
            // 走一遍波形（即使 region 是脏区），表现为整屏闪一下。
            self.fb.refresh(WF_GLR16, UPDATE_MODE_PARTIAL, x, y, w, h);
        }
    }

    /// 主循环（poll 驱动，空闲时阻塞让 CPU 休眠）：
    ///   更新定时器 → 应用更新 → 触摸 → 待机抢画 → 渲染 → poll 阻塞等待唤醒。
    ///
    /// `update` 每轮调用一次，返回 **下一次必须醒来的时刻** `Option<Instant>`
    /// （应用的时钟/天气/电源周期任务靠它驱动；界面无 Slint Timer，不能只依赖
    /// duration_until_next_timer_update，否则周期任务永不触发）。返回 None 表示
    /// 无周期任务，poll 可无限阻塞，仅靠触摸/唤醒管道醒来。
    /// `on_standby` 在收到 goingToScreenSaver 抢画后调用一次。
    pub fn run(
        &mut self,
        mut update: impl FnMut() -> Option<Instant>,
        mut on_standby: impl FnMut(),
    ) -> ! {
        loop {
            slint::platform::update_timers_and_animations();
            let app_deadline = update();
            self.poll_input();
            if self.poll_standby() {
                on_standby();
            }
            if self.poll_wake() {
                // 设备已唤醒：整窗全刷，覆盖系统唤醒时画的"正在唤醒..."横幅残留。
                request_full_refresh();
                eprintln!("[wake] 唤醒：整窗全刷覆盖系统横幅");
            }
            self.render();

            // 计算 poll 超时：取应用 deadline 与 Slint timer 中更早者；都没有则 -1 永久阻塞。
            let mut timeout_ms: libc::c_int = -1;
            let now = Instant::now();
            let mut earliest: Option<Instant> = app_deadline;
            if let Some(d) = slint::platform::duration_until_next_timer_update() {
                let t = now.checked_add(d).unwrap_or(now);
                earliest = Some(earliest.map_or(t, |e| e.min(t)));
            }
            if let Some(deadline) = earliest {
                let remain = deadline.saturating_duration_since(Instant::now());
                // 至少 1ms：0 会让 poll 立即返回并空转烧 CPU。
                timeout_ms = remain.as_millis().clamp(1, libc::c_int::MAX as u128) as libc::c_int;
            }

            // [0] 触摸 fd  [1] 唤醒管道读端
            let mut fds = [
                libc::pollfd { fd: self.touch.fd(), events: libc::POLLIN, revents: 0 },
                libc::pollfd { fd: self.wake_read.as_raw_fd(), events: libc::POLLIN, revents: 0 },
            ];
            let ret = unsafe {
                libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms)
            };
            if ret < 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                eprintln!("[gui] poll 失败: {err}，退化为短暂睡眠");
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            // fd 异常（设备被拔/管道损坏）时避免死等，短暂睡眠后重试。
            let err_bits = libc::POLLERR | libc::POLLHUP | libc::POLLNVAL;
            if (fds[0].revents | fds[1].revents) & err_bits != 0 {
                std::thread::sleep(Duration::from_millis(100));
            }
            if fds[1].revents & libc::POLLIN != 0 {
                drain_wakeup(&self.wake_read);
            }
        }
    }
}

/// 恢复 Kindle framework（回到主界面），供退出回调直接调用。
pub fn restore_framework() {
    let _ = std::process::Command::new("initctl")
        .args(["start", "lab126_gui"])
        .status();
}
