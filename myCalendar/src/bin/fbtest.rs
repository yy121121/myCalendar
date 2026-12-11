//! fbtest — Kindle 2022 (MT8110 Bellatrix, cava) framebuffer + e-ink 刷新验证程序
//!
//! 阶段 3 验证：确认 hwtcon_v2 驱动下，用 mxcfb 兼容 ioctl 触发 e-ink 刷新。
//! 流程：读 fb 信息 -> mmap -> 画测试图案 -> GC16 全刷 -> DU 局部刷。

use std::fs::OpenOptions;
use std::mem;
use std::os::unix::io::AsRawFd;
use std::ptr;

use libc::{c_int, ioctl, mmap, munmap};

// ---- ioctl 命令号（来自 KOReader ffi/mxcfb_kindle_h.lua 实测值）----
// libc 在该目标上把 ioctl 的 request 声明为 i32；这些值均 < 2^31，可直接表示。
const FBIOGET_VSCREENINFO: i32 = 0x4600;
const FBIOGET_FSCREENINFO: i32 = 0x4602;
const MXCFB_SEND_UPDATE_MTK: i32 = 0x4060_462E; // 1080051246
const MXCFB_WAIT_FOR_UPDATE_SUBMISSION: i32 = 0x4004_4637; // 1074021943

// ---- update mode ----
const UPDATE_MODE_PARTIAL: u32 = 0;
const UPDATE_MODE_FULL: u32 = 1;

// ---- MTK 波形模式 ----
const MTK_WAVEFORM_MODE_DU: u32 = 1;
const MTK_WAVEFORM_MODE_GC16: u32 = 2;
#[allow(dead_code)]
const MTK_WAVEFORM_MODE_GL16: u32 = 3;
#[allow(dead_code)]
const MTK_WAVEFORM_MODE_GLR16: u32 = 4;
#[allow(dead_code)]
const MTK_WAVEFORM_MODE_GLD16: u32 = 5;
#[allow(dead_code)]
const MTK_WAVEFORM_MODE_A2: u32 = 6;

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
    smem_start: u32, // unsigned long = 4 字节（armv7）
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

fn main() {
    let fb = match OpenOptions::new().read(true).write(true).open("/dev/fb0") {
        Ok(f) => f,
        Err(e) => {
            eprintln!("open /dev/fb0 failed: {e}");
            return;
        }
    };
    let fd = fb.as_raw_fd() as c_int;

    // ---- 读 var info ----
    let mut var: FbVarScreeninfo = unsafe { mem::zeroed() };
    if unsafe { ioctl(fd, FBIOGET_VSCREENINFO, &mut var) } != 0 {
        eprintln!("FBIOGET_VSCREENINFO failed");
        return;
    }
    println!(
        "var: xres={} yres={} xres_virtual={} yres_virtual={} xoffset={} yoffset={}",
        var.xres, var.yres, var.xres_virtual, var.yres_virtual, var.xoffset, var.yoffset
    );
    println!(
        "     bpp={} grayscale={} nonstd={} rotate={} colorspace={}",
        var.bits_per_pixel, var.grayscale, var.nonstd, var.rotate, var.colorspace
    );

    // ---- 读 fix info ----
    let mut fix: FbFixScreeninfo = unsafe { mem::zeroed() };
    if unsafe { ioctl(fd, FBIOGET_FSCREENINFO, &mut fix) } != 0 {
        eprintln!("FBIOGET_FSCREENINFO failed");
        return;
    }
    let id = String::from_utf8_lossy(&fix.id);
    println!(
        "fix: id={} smem_len={} line_length={} type={} visual={}",
        id.trim_end_matches('\0'),
        fix.smem_len,
        fix.line_length,
        fix.type_,
        fix.visual
    );

    // ---- mmap framebuffer ----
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
        eprintln!("mmap failed");
        return;
    }
    let stride = fix.line_length as usize;
    let width = var.xres_virtual as usize;
    let height = var.yres_virtual as usize;
    println!("mmap ok: len={map_len} stride={stride} w={width} h={height}");

    let buf = unsafe { std::slice::from_raw_parts_mut(base as *mut u8, map_len) };

    // ---- 画测试图案 ----
    // 全部清成白 (255)
    for p in buf.iter_mut() {
        *p = 255;
    }
    // 顶部黑色横条
    for y in 0..200.min(height) {
        for x in 0..width {
            buf[y * stride + x] = 0;
        }
    }
    // 灰度渐变条（左黑右白）
    for y in 200..400.min(height) {
        for x in 0..width {
            let g = (x * 255 / width.max(1)) as u8;
            buf[y * stride + x] = g;
        }
    }
    // 棋盘格
    for y in 400..600.min(height) {
        for x in 0..width {
            let v = if (x / 50 + y / 50) % 2 == 0 { 0 } else { 255 };
            buf[y * stride + x] = v;
        }
    }

    // ---- GC16 全刷 ----
    let mut upd: MxcfbUpdateDataMtk = unsafe { mem::zeroed() };
    upd.update_region = MxcfbRect {
        top: 0,
        left: 0,
        width: var.xres,
        height: var.yres,
    };
    upd.waveform_mode = MTK_WAVEFORM_MODE_GC16;
    upd.update_mode = UPDATE_MODE_FULL;
    upd.update_marker = 1;
    upd.temp = TEMP_USE_AMBIENT;
    upd.hist_bw_waveform_mode = MTK_WAVEFORM_MODE_DU;
    upd.hist_gray_waveform_mode = MTK_WAVEFORM_MODE_GC16;

    println!("sizeof(mxcfb_update_data_mtk) = {}", mem::size_of::<MxcfbUpdateDataMtk>());
    println!("sending GC16 full update ...");
    let ret = unsafe { ioctl(fd, MXCFB_SEND_UPDATE_MTK, &mut upd) };
    println!("  SEND_UPDATE_MTK(GC16 full) ret = {ret}");

    let mut marker: u32 = 1;
    let ret = unsafe { ioctl(fd, MXCFB_WAIT_FOR_UPDATE_SUBMISSION, &mut marker) };
    println!("  WAIT_FOR_UPDATE_SUBMISSION ret = {ret}");

    std::thread::sleep(std::time::Duration::from_secs(3));

    // ---- DU 局部刷（在渐变区中央画一个白块）----
    let cx = 300usize;
    let cy = 200usize;
    let bw = 300usize;
    let bh = 300usize;
    for y in cy..(cy + bh).min(height) {
        for x in cx..(cx + bw).min(width) {
            buf[y * stride + x] = 255;
        }
    }
    let mut upd2: MxcfbUpdateDataMtk = unsafe { mem::zeroed() };
    upd2.update_region = MxcfbRect {
        top: cy as u32,
        left: cx as u32,
        width: bw as u32,
        height: bh as u32,
    };
    upd2.waveform_mode = MTK_WAVEFORM_MODE_DU;
    upd2.update_mode = UPDATE_MODE_PARTIAL;
    upd2.update_marker = 2;
    upd2.temp = TEMP_USE_AMBIENT;
    upd2.hist_bw_waveform_mode = MTK_WAVEFORM_MODE_DU;
    upd2.hist_gray_waveform_mode = MTK_WAVEFORM_MODE_GC16;

    println!("sending DU partial update ...");
    let ret = unsafe { ioctl(fd, MXCFB_SEND_UPDATE_MTK, &mut upd2) };
    println!("  SEND_UPDATE_MTK(DU partial) ret = {ret}");

    std::thread::sleep(std::time::Duration::from_secs(3));

    unsafe { munmap(base, map_len) };
    println!("done");
}
