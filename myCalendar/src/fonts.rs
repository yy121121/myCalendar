//! 运行时字体注册：把完整「思源黑体（Noto Sans SC）」注册为 Slint 的 Hani（汉字）fallback。
//!
//! 为什么需要：Slint 的 `EmbedForSoftwareRenderer` 会把 .slint 里嵌入的字体
//! 按源码出现的字符做子集化，任意动态拼接的中文（日期、待办）会缺字。
//! 运行时注册完整字体可彻底解决——任意汉字都能渲染，不依赖占位字符。
//!
//! 字体：思源黑体 Noto Sans SC Medium（OFL 1.1 开源许可，无版权风险），
//! 覆盖 GB 18030 简体中文全集 + 常用拉丁/符号，约 3.1 万 glyph。
//!
//! 【关键】字体的 family 名被改成了 "MyCal Sans SC"（而非 "Noto Sans SC"）：
//! 若保留原名，Slint 编译期会在宿主机的系统字体里找到 Noto Sans SC 并嵌入「子集」，
//! 运行时该子集（族名相同）优先级高于这里注册的完整字体，导致动态汉字缺字。
//! 改成系统里不存在的名字后，编译期找不到、不内嵌，完全走本文件的运行时完整字体。
//!
//! 【关键】Noto 官方是 OTF(CID-keyed CFF)，Slint 软件渲染器对 CFF 支持有缺陷
//! （动态汉字会丢字），已用 fontTools 转成 TTF(glyf)（脚本 vendor/otf2ttf.py）。
//! 代价：约 9.3MB 编进二进制并常驻内存（设备可用约 105MB，可接受）。
//! 已在真机验证：日期、天气、待办及「蘑菇懒惰椭圆鑫鱻麤龘」等生僻字全部正常显示。

use std::sync::Arc;

use slint::fontique_011::fontique;

const FONT_BYTES: &[u8] = include_bytes!("../ui/fonts/MyCalSansSC-Medium.ttf");

/// 注册完整字体为汉字 fallback。应在创建任何 Slint 窗口之前调用。
/// 返回注册的字体数量（0 表示注册失败）。
pub fn register_cjk_fonts() -> usize {
    let blob = fontique::Blob::new(Arc::new(FONT_BYTES.to_vec()));
    let mut collection = slint::fontique_011::shared_collection();
    let fonts = collection.register_fonts(blob, None);
    if fonts.is_empty() {
        eprintln!("[fonts] WARNING: failed to register MyCal Sans SC");
        return 0;
    }
    let script = fontique::Script::from_bytes(*b"Hani");
    collection.append_fallbacks(
        fontique::FallbackKey::new(script, None),
        fonts.iter().map(|x| x.0),
    );
    eprintln!("[fonts] registered {} CJK font(s) as Hani fallback", fonts.len());
    fonts.len()
}
