//! framebuffer 封装：打开 /dev/fb0、mmap、灰度像素类型、e-ink 刷新。
//!
//! 阶段 3 结论：Kindle 2022（MT8110 Bellatrix）fb 驱动为 hwtcon_v2，
//! 刷新走 mxcfb 兼容 ioctl（MXCFB_SEND_UPDATE_MTK = 0x4060462E）。

use std::fs::{File, OpenOptions};
use std::os::unix::io::AsRawFd;
use std::ptr;

use libc::{c_int, ioctl, mmap, munmap};

use slint::platform::software_renderer::{PremultipliedRgbaColor, TargetPixel};

// ---- ioctl 命令号 ----
const FBIOGET_VSCREENINFO: i32 = 0x4600;
const FBIOGET_FSCREENINFO: i32 = 0x4602;
// 各 Kindle 机型的 EPDC 更新 ioctl（结构体大小不同，命令号也不同）
const MXCFB_SEND_UPDATE: i32 = 0x4048_462E;       // Legacy 72B：老设备
const MXCFB_SEND_UPDATE_REX: i32 = 0x4050_462E;   // Rex 80B：PW10+
const MXCFB_SEND_UPDATE_ZELDA: i32 = 0x4058_462E; // Zelda 88B：Oasis 2/3
const MXCFB_SEND_UPDATE_MTK: i32 = 0x4060_462E;   // MTK 96B：Basic2022/PW5/Scribe
const MXCFB_WAIT_FOR_UPDATE_SUBMISSION: i32 = 0x4004_4637;
// _IOWR('F', 0x2f, struct mxcfb_update_marker_data) = 0xc008462f。
// 超过 i32::MAX，musl 的 ioctl request 是 c_int，用 u32 as i32 保留位模式。
// 阻塞直到 EPDC 把指定 marker 的波形跑完（待机前用，防止面板停留在半刷新状态）。
const MXCFB_WAIT_FOR_UPDATE_COMPLETE: i32 = 0xc008_462fu32 as i32;

// ---- update mode ----
pub const UPDATE_MODE_PARTIAL: u32 = 0;
pub const UPDATE_MODE_FULL: u32 = 1;

// ---- MTK 波形模式 ----
pub const WF_DU: u32 = 1; // 快速无闪（局部）
pub const WF_GC16: u32 = 2; // 高清全刷（会闪）
pub const WF_GL16: u32 = 3;
pub const WF_GLR16: u32 = 4; // UI/REAGL
pub const WF_GLD16: u32 = 5;
pub const WF_A2: u32 = 6; // 极速

const TEMP_USE_AMBIENT: i32 = 4096;

// ---- MTK 结构体（repr(C)，与内核 mxcfb_update_data_mtk 严格一致，96 字节）----
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct MxcfbRect {
    top: u32,
    left: u32,
    width: u32,
    height: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct MxcfbAltBufferData {
    phys_addr: u32,
    width: u32,
    height: u32,
    alt_update_region: MxcfbRect,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct MxcfbSwipeData {
    direction: u32,
    steps: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct MxcfbUpdateDataMtk {
    update_region: MxcfbRect,
    waveform_mode: u32,
    update_mode: u32,
    update_marker: u32,
    temp: i32,
    flags: u32,
    dither_mode: i32,
    quant_bit: i32,
    alt_buffer_data: MxcfbAltBufferData,
    swipe_data: MxcfbSwipeData,
    hist_bw_waveform_mode: u32,
    hist_gray_waveform_mode: u32,
    ts_pxp: u32,
    ts_epdc: u32,
}

// ---- 其他机型的 mxcfb_update_data 变体（来自 slint-backend-kindle 的权威 ABI）----
// Legacy 72B：老 Kindle。字段顺序与 MTK 不同（hist_* 在 temp 之前）
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct MxcfbUpdateDataLegacy {
    update_region: MxcfbRect,
    waveform_mode: u32,
    update_mode: u32,
    update_marker: u32,
    hist_bw_waveform_mode: u32,
    hist_gray_waveform_mode: u32,
    temp: i32,
    flags: u32,
    alt_buffer_data: MxcfbAltBufferData,
}

// Rex 80B：PW10+
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct MxcfbUpdateDataRex {
    update_region: MxcfbRect,
    waveform_mode: u32,
    update_mode: u32,
    update_marker: u32,
    temp: i32,
    flags: u32,
    dither_mode: i32,
    quant_bit: i32,
    alt_buffer_data: MxcfbAltBufferData,
    hist_bw_waveform_mode: u32,
    hist_gray_waveform_mode: u32,
}

// Zelda 88B：Oasis 2/3（KOA2/KOA3）—— 与 MTK 相同但无 swipe_data
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct MxcfbUpdateDataZelda {
    update_region: MxcfbRect,
    waveform_mode: u32,
    update_mode: u32,
    update_marker: u32,
    temp: i32,
    flags: u32,
    dither_mode: i32,
    quant_bit: i32,
    alt_buffer_data: MxcfbAltBufferData,
    hist_bw_waveform_mode: u32,
    hist_gray_waveform_mode: u32,
    ts_pxp: u32,
    ts_epdc: u32,
}

// 编译期校验结构体大小
const _: () = assert!(std::mem::size_of::<MxcfbUpdateDataLegacy>() == 72);
const _: () = assert!(std::mem::size_of::<MxcfbUpdateDataRex>() == 80);
const _: () = assert!(std::mem::size_of::<MxcfbUpdateDataZelda>() == 88);
const _: () = assert!(std::mem::size_of::<MxcfbUpdateDataMtk>() == 96);

#[repr(C)]
#[derive(Default)]
struct FbBitfield {
    offset: u32,
    length: u32,
    msb_right: u32,
}

#[repr(C)]
#[derive(Default)]
struct FbVarScreeninfo {
    xres: u32,
    yres: u32,
    xres_virtual: u32,
    yres_virtual: u32,
    xoffset: u32,
    yoffset: u32,
    bits_per_pixel: u32,
    grayscale: u32,
    red: FbBitfield,
    green: FbBitfield,
    blue: FbBitfield,
    transp: FbBitfield,
    nonstd: u32,
    activate: u32,
    height: u32,
    width: u32,
    accel_flags: u32,
    pixclock: u32,
    left_margin: u32,
    right_margin: u32,
    upper_margin: u32,
    lower_margin: u32,
    hsync_len: u32,
    vsync_len: u32,
    sync: u32,
    vmode: u32,
    rotate: u32,
    colorspace: u32,
    reserved: [u32; 4],
}

#[repr(C)]
#[derive(Default)]
struct FbFixScreeninfo {
    id: [u8; 16],
    smem_start: u32,
    smem_len: u32,
    type_: u32,
    type_aux: u32,
    visual: u32,
    xpanstep: u16,
    ypanstep: u16,
    ywrapstep: u16,
    line_length: u32,
    mmio_start: u32,
    mmio_len: u32,
    accel: u32,
    capabilities: u16,
    reserved: [u16; 2],
}

// ---- 8bpp 灰度像素，实现 Slint 的 TargetPixel ----
#[repr(transparent)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Gray8Pixel(pub u8);

impl TargetPixel for Gray8Pixel {
    fn blend(&mut self, color: PremultipliedRgbaColor) {
        let alpha = color.alpha as u32;
        let inv = 255 - alpha;
        // premultiplied color 转灰度
        let cgray = (color.red as u32 * 299 + color.green as u32 * 587 + color.blue as u32 * 114) / 1000;
        let cur = self.0 as u32;
        self.0 = ((cgray + cur * inv / 255) & 0xff) as u8;
    }

    fn from_rgb(r: u8, g: u8, b: u8) -> Self {
        let gray = (r as u32 * 299 + g as u32 * 587 + b as u32 * 114) / 1000;
        Gray8Pixel(gray as u8)
    }

    // 透明背景用白色（墨水屏白底）
    fn background() -> Self {
        Gray8Pixel(255)
    }
}

// ---- Framebuffer ----
pub struct Framebuffer {
    _file: File,
    fd: c_int,
    base: *mut u8,
    map_len: usize,
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    marker: u32,
    /// 缓存本机支持的更新 ioctl 变体：0=未探测，1=Legacy，2=Rex，3=Zelda，4=MTK，5=不支持
    update_variant: std::cell::Cell<u8>,
}

impl Framebuffer {
    pub fn open() -> Result<Self, String> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/fb0")
            .map_err(|e| format!("open /dev/fb0: {e}"))?;
        let fd = file.as_raw_fd() as c_int;

        let mut var: FbVarScreeninfo = unsafe { std::mem::zeroed() };
        if unsafe { ioctl(fd, FBIOGET_VSCREENINFO, &mut var) } != 0 {
            return Err("FBIOGET_VSCREENINFO failed".into());
        }
        let mut fix: FbFixScreeninfo = unsafe { std::mem::zeroed() };
        if unsafe { ioctl(fd, FBIOGET_FSCREENINFO, &mut fix) } != 0 {
            return Err("FBIOGET_FSCREENINFO failed".into());
        }

        let map_len = fix.smem_len as usize;
        let base = unsafe {
            mmap(
                ptr::null_mut(),
                map_len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        if base == libc::MAP_FAILED {
            return Err("mmap failed".into());
        }

        let width = var.xres as usize;
        let height = var.yres as usize;
        let stride = fix.line_length as usize;
        println!(
            "fb: {width}x{height} stride={stride} bpp={} map_len={map_len}",
            var.bits_per_pixel
        );

        Ok(Framebuffer {
            _file: file,
            fd,
            base: base as *mut u8,
            map_len,
            width,
            height,
            stride,
            marker: 0,
            update_variant: std::cell::Cell::new(0),
        })
    }

    /// 返回可视区缓冲。
    /// 注意：长度必须按 stride*height，不能用 width*height——
    /// 部分设备（如 Oasis 3）stride(1280) > 可视宽(1264) 有行尾 padding，
    /// Slint renderer 按 stride 算行偏移，若 slice 只有 width*height 会在最后一行越界 panic。
    pub fn buffer(&mut self) -> &mut [Gray8Pixel] {
        unsafe {
            let ptr = self.base as *mut Gray8Pixel;
            std::slice::from_raw_parts_mut(ptr, self.stride * self.height)
        }
    }

    /// 把整个可视区填成白色（255）。
    /// 用于清除叠加模式下系统 UI 留在显存里的残留画面。
    pub fn clear_white(&mut self) {
        for p in self.buffer().iter_mut() {
            p.0 = 255;
        }
    }

    /// 触发一次 e-ink 刷新。
    /// 首次调用时探测本机内核接受的 ioctl 变体（Legacy/Rex/Zelda/MTK），之后缓存复用。
    /// 这样同一二进制可兼容所有 Kindle 机型（老设备、Oasis 2/3、MTK 新设备）。
    pub fn refresh(&mut self, waveform: u32, update_mode: u32, x: u32, y: u32, w: u32, h: u32) {
        self.marker = self.marker.wrapping_add(1);
        if self.marker == 0 {
            self.marker = 1;
        }
        let region = MxcfbRect { top: y, left: x, width: w, height: h };
        let marker = self.marker;
        let temp = TEMP_USE_AMBIENT;
        // 波形映射：调用方传的是 MTK 波形值；非 MTK 设备上 GLR16(4) 实际是 A2
        // （1bit 专用，8bpp 灰度会显示异常），改用 GL16(5) 更稳。DU/GC16 两家通用不变。
        let mut waveform = waveform;
        let cached = self.update_variant.get();
        // 未探测前也按 4->5 映射：GL16(5) 对所有机型都是合法灰度波形
        let is_non_mtk = cached == 0 || cached == 1 || cached == 2 || cached == 3;
        if is_non_mtk && waveform == WF_GLR16 {
            waveform = WF_GL16;
        }
        let variant = self.update_variant.get();
        if variant == 0 {
            // 探测顺序：Legacy -> Rex -> Zelda -> MTK（旧 ABI 优先）
            let order = [1u8, 2, 3, 4];
            let mut found = 5u8; // 默认不支持
            for &v in &order {
                if self.try_update(v, region, waveform, update_mode, marker, temp) {
                    found = v;
                    break;
                }
            }
            self.update_variant.set(found);
            eprintln!("[fb] 探测到更新 ioctl 变体: {found}（1=Legacy 2=Rex 3=Zelda 4=MTK 5=不支持）");
        } else if variant != 5 {
            self.try_update(variant, region, waveform, update_mode, marker, temp);
        }
    }

    /// 用指定变体发一次更新，返回 ioctl 是否成功
    fn try_update(&self, variant: u8, region: MxcfbRect, waveform: u32, mode: u32, marker: u32, temp: i32) -> bool {
        match variant {
            1 => {
                // Legacy：hist_* 在 temp 之前
                let mut u = MxcfbUpdateDataLegacy::default();
                u.update_region = region;
                u.waveform_mode = waveform;
                u.update_mode = mode;
                u.update_marker = marker;
                u.hist_bw_waveform_mode = WF_DU;
                u.hist_gray_waveform_mode = WF_GC16;
                u.temp = temp;
                unsafe { ioctl(self.fd, MXCFB_SEND_UPDATE, &mut u) == 0 }
            }
            2 => {
                let mut u = MxcfbUpdateDataRex::default();
                u.update_region = region;
                u.waveform_mode = waveform;
                u.update_mode = mode;
                u.update_marker = marker;
                u.temp = temp;
                u.hist_bw_waveform_mode = WF_DU;
                u.hist_gray_waveform_mode = WF_GC16;
                unsafe { ioctl(self.fd, MXCFB_SEND_UPDATE_REX, &mut u) == 0 }
            }
            3 => {
                let mut u = MxcfbUpdateDataZelda::default();
                u.update_region = region;
                u.waveform_mode = waveform;
                u.update_mode = mode;
                u.update_marker = marker;
                u.temp = temp;
                u.hist_bw_waveform_mode = WF_DU;
                u.hist_gray_waveform_mode = WF_GC16;
                unsafe { ioctl(self.fd, MXCFB_SEND_UPDATE_ZELDA, &mut u) == 0 }
            }
            4 => {
                let mut u = MxcfbUpdateDataMtk::default();
                u.update_region = region;
                u.waveform_mode = waveform;
                u.update_mode = mode;
                u.update_marker = marker;
                u.temp = temp;
                u.hist_bw_waveform_mode = WF_DU;
                u.hist_gray_waveform_mode = WF_GC16;
                unsafe { ioctl(self.fd, MXCFB_SEND_UPDATE_MTK, &mut u) == 0 }
            }
            _ => false,
        }
    }

    /// 全屏刷新。
    pub fn refresh_full(&mut self, waveform: u32) {
        let (w, h) = (self.width as u32, self.height as u32);
        self.refresh(waveform, UPDATE_MODE_FULL, 0, 0, w, h);
    }

    /// 等待上一次刷新提交完成。
    pub fn wait_submission(&mut self) {
        let mut marker = self.marker;
        unsafe {
            ioctl(self.fd, MXCFB_WAIT_FOR_UPDATE_SUBMISSION, &mut marker);
        }
    }

    /// 阻塞直到最近一次 UPDATE 的波形在面板上跑完。
    ///
    /// 待机（goingToScreenSaver）抢画字模前调用：确保上一帧 e-ink 刷新已完全落屏，
    /// 避免系统把屏幕冻结在半刷新状态导致残影。用最近一次 marker（而非固定 1），
    /// 这样等待的是本应用刚发出的那次刷新。ioctl 失败一律忽略（纯防御，best-effort）：
    /// 部分机型/内核不支持该命令时不能影响正常待机流程。
    pub fn wait_for_update_complete(&self) {
        // struct mxcfb_update_marker_data { u32 update_marker; u32 collision_test; }
        #[repr(C)]
        struct MarkerData {
            update_marker: u32,
            collision_test: u32,
        }
        let mut data = MarkerData {
            update_marker: self.marker,
            collision_test: 0,
        };
        let ret = unsafe { ioctl(self.fd, MXCFB_WAIT_FOR_UPDATE_COMPLETE, &mut data) };
        if ret != 0 {
            eprintln!("[fb] WAIT_FOR_UPDATE_COMPLETE 不支持或失败 (ret={ret})，跳过等待");
        }
    }
}

impl Drop for Framebuffer {
    fn drop(&mut self) {
        unsafe {
            munmap(self.base as *mut _, self.map_len);
        }
    }
}
