//! fbprobe — 确定 rotate=3 下 framebuffer 坐标到物理屏幕的映射方向。
//! 在 fb 左上角 (0,0) 画一个 150x150 黑块，其余全白，GC16 全刷。

use std::fs::OpenOptions;
use std::mem;
use std::os::unix::io::AsRawFd;
use std::ptr;

use libc::{c_int, ioctl, mmap, munmap};

const FBIOGET_VSCREENINFO: i32 = 0x4600;
const FBIOGET_FSCREENINFO: i32 = 0x4602;
const MXCFB_SEND_UPDATE_MTK: i32 = 0x4060_462E;
const MXCFB_WAIT_FOR_UPDATE_SUBMISSION: i32 = 0x4004_4637;

const UPDATE_MODE_FULL: u32 = 1;
const MTK_WAVEFORM_MODE_GC16: u32 = 2;
const TEMP_USE_AMBIENT: i32 = 4096;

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

fn main() {
    let fb = match OpenOptions::new().read(true).write(true).open("/dev/fb0") {
        Ok(f) => f,
        Err(e) => {
            eprintln!("open /dev/fb0 failed: {e}");
            return;
        }
    };
    let fd = fb.as_raw_fd() as c_int;

    let mut var: FbVarScreeninfo = unsafe { mem::zeroed() };
    unsafe { ioctl(fd, FBIOGET_VSCREENINFO, &mut var) };

    let mut fix: FbFixScreeninfo = unsafe { mem::zeroed() };
    unsafe { ioctl(fd, FBIOGET_FSCREENINFO, &mut fix) };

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

    let buf = unsafe { std::slice::from_raw_parts_mut(base as *mut u8, map_len) };

    // 全白
    for p in buf.iter_mut() {
        *p = 255;
    }
    // fb 左上角竖条：x 0..80, y 0..400（高 400 宽 80）
    for y in 0..400usize {
        for x in 0..80usize {
            buf[y * stride + x] = 0;
        }
    }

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
    upd.hist_bw_waveform_mode = 1;
    upd.hist_gray_waveform_mode = MTK_WAVEFORM_MODE_GC16;

    let ret = unsafe { ioctl(fd, MXCFB_SEND_UPDATE_MTK, &mut upd) };
    println!("SEND_UPDATE_MTK ret = {ret}");

    let mut marker: u32 = 1;
    let ret = unsafe { ioctl(fd, MXCFB_WAIT_FOR_UPDATE_SUBMISSION, &mut marker) };
    println!("WAIT ret = {ret}");

    std::thread::sleep(std::time::Duration::from_secs(5));
    unsafe { munmap(base, map_len) };
    println!("done");
}
