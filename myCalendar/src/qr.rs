//! 二维码生成（qrcode crate，纯 Rust，可交叉编译）。
//!
//! 提供两种输出：
//!   - `encode`：扁平布尔矩阵（true=深色模块）
//!   - `to_png`：灰度 PNG 字节（8bpp，stored deflate，无需 zlib）

use qrcode::QrCode;

/// 生成二维码，返回 (边长模块数, 扁平布尔数组)。
pub fn encode(text: &str) -> Option<(usize, Vec<bool>)> {
    let code = QrCode::new(text.as_bytes()).ok()?;
    let n = code.width();
    let colors = code.to_colors();
    let bits: Vec<bool> = colors.iter().map(|c| *c == qrcode::Color::Dark).collect();
    Some((n, bits))
}

/// 生成灰度 PNG 字节（8bpp，深色模块=黑、浅色=白）。
/// `scale` 为每个模块放大倍数，最终像素尺寸 = n * scale。
pub fn to_png(n: usize, bits: &[bool], scale: usize) -> Option<Vec<u8>> {
    if bits.len() != n * n {
        return None;
    }
    let size = n * scale;
    // 原始图像数据：每行 = filter byte(0) + size 像素
    let row_len = 1 + size;
    let mut raw = vec![0u8; row_len * size];
    for y in 0..size {
        let row_off = y * row_len;
        for x in 0..size {
            let dark = bits[(y / scale) * n + (x / scale)];
            raw[row_off + 1 + x] = if dark { 0 } else { 255 };
        }
    }

    // IDAT 必须是完整 zlib 流：2字节 zlib 头 + deflate(stored) + 4字节 adler32。
    // 之前只写了裸 deflate，PNG 解码器报 "BadZlibHeader"。
    let mut zlib = vec![0x78, 0x01]; // zlib 头：CM=8, CINFO=7, FCHECK 使 0x7801 % 31 == 0
    let mut off = 0;
    while off < raw.len() {
        let chunk = (raw.len() - off).min(65535);
        zlib.push(if off + chunk >= raw.len() { 1 } else { 0 }); // BFINAL=1/0, BTYPE=00(stored)
        zlib.extend_from_slice(&(chunk as u16).to_le_bytes());
        zlib.extend_from_slice(&(!(chunk as u16) & 0xffff).to_le_bytes());
        zlib.extend_from_slice(&raw[off..off + chunk]);
        off += chunk;
    }
    // adler32 校验（大端），作用于原始未压缩数据
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());
    let idat = zlib;

    // 组装 PNG
    let mut png = Vec::with_capacity(raw.len() + 64);
    png.extend_from_slice(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(size as u32).to_be_bytes());
    ihdr.extend_from_slice(&(size as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 0, 0, 0, 0]); // 位深8 / 灰度 / 压缩0 / 滤波0 / 交错0
    write_chunk(&mut png, b"IHDR", &ihdr);
    write_chunk(&mut png, b"IDAT", &idat);
    write_chunk(&mut png, b"IEND", &[]);
    Some(png)
}

fn write_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

/// zlib 流用的 adler32 校验和。
fn adler32(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in data {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}
