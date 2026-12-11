# 我的日历

在**越狱 Kindle** 上运行的墨水屏应用 —— 时间天气、万年历、待办事项三合一。
纯 Rust + Slint 编写，单个静态二进制，拷进设备即用，无需安装任何依赖或外部服务器。

## 功能特性

- **时间 + 天气**：大字号时钟，当前城市实时天气（数据源 wttr.in，城市可自定义）
- **万年历**：公历 + 农历 + 二十四节气，翻月/翻年，初一显示月份名、闰月标注
- **待办事项**：本机存储，多级子项、父子联动勾选、半选态、分页、完成划线
- **夜间模式**：黑白反色，暗光阅读更舒适
- **前光 / 色温**：阅读灯亮度调节；Oasis 3 额外支持自然光色温
- **内置 Web 管理**：手机浏览器连 Kindle，即可管理待办、改天气城市（无需电脑）
- **内置 SSH**：一键开关 SSH 远程登录
- **数据自持**：待办与配置全部存本机，无需任何外部服务器

## 界面预览

**主界面**：时间天气、万年历、待办三段式同屏

<p align="center">
  <img src="pic/我的日历说明_01.png" width="420" alt="主界面" />
</p>

**三段式界面**：时钟天气 / 万年历（农历节气）/ 待办事项

<p align="center">
  <img src="pic/我的日历说明_02.png" width="420" alt="三段式界面" />
</p>

**右下角快捷按钮**：夜间模式、前光、设置、刷新、退出

<p align="center">
  <img src="pic/我的日历说明_03.png" width="420" alt="右下角按钮" />
</p>

**设置界面**：时钟/天气刷新间隔、天气城市、SSH、Web 管理

<p align="center">
  <img src="pic/我的日历说明_04.png" width="420" alt="设置界面" />
</p>

**安装流程**：下载解压 → 拷贝到 Kindle → 重启启动

<p align="center">
  <img src="pic/我的日历说明_05.png" width="420" alt="安装流程" />
</p>

## 支持设备

| 设备 | 屏幕分辨率 | 状态 |
|------|-----------|------|
| Kindle 2022（第 11 代，cava） | 1072 × 1448 | ✅ 实测 |
| Kindle Oasis 3 | 1264 × 1680 | ✅ 实测 |
| Kindle Paperwhite 6（2024，第 12 代） | 1264 × 1680 | ✅ 网友实测 |

程序运行时自动探测 framebuffer 驱动变体（Legacy / Rex / Zelda / MTK），同一二进制通吃多款机型。

## 安装

前提：**越狱的 Kindle**（armv7l）。

1. 到 [Releases](../../releases) 下载最新的 `我的日历_安装包_vX.Y.zip`
2. 解压，把 `myCalendar/` 整个目录拷到 Kindle 的 `/mnt/us/`
3. 把 `documents/我的日历.sh` 拷到 Kindle 的 `/mnt/us/documents/`
4. 断开 USB，Kindle 书架会自动显示《我的日历》，点书图标启动

## 技术栈

- **Rust** · 交叉编译到 `armv7-unknown-linux-musleabihf`
- **cargo-zigbuild** · 交叉编译工具链

## 打赏

如果这个项目对你有用，欢迎扫码请我喝杯咖啡（完全自愿，金额随意）：

<p align="center">
  <img src="pic/微信收款.png" width="220" alt="微信打赏" />
  &nbsp;&nbsp;&nbsp;&nbsp;
  <img src="pic/支付宝收款.png" width="220" alt="支付宝打赏" />
</p>

## 许可证

[MIT](LICENSE)
