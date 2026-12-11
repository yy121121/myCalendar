#!/usr/bin/env python3
"""一键打包「我的日历」为可直接安装到 Kindle 的发布包。

用法（一般由 make_release.bat 调用，也可手动运行）：
    python make_release.py            # 编译 + 打包（默认）
    python make_release.py --no-build # 跳过编译，用 target 里已有的二进制

产物：
    release/我的日历_安装包_v<版本号>.zip   （版本号来自 ../VERSION，每次打包后自动 +0.1）
      ├─ myCalendar/            → 整个目录拷到 Kindle 的 /mnt/us/
      │   ├─ bin/gui            (armv7 musl 主程序)
      │   ├─ bin/webserver      (armv7 musl Web 服务)
      │   ├─ start.sh
      │   ├─ icons/*.png        (19 个天气图标)
      │   ├─ book-cover.png
      │   ├─ todos.json         (示例待办，引导体验，可后续编辑)
      │   └─ settings.json      (默认配置)
      └─ documents/我的日历.sh  → 拷到 Kindle 的 /mnt/us/documents/

安装方法（解压 zip 后）：
    把 myCalendar/ 整个目录放到 /mnt/us/
    把 documents/我的日历.sh 放到 /mnt/us/documents/
    重启 Kindle，主界面出现《我的日历》书图标，点它启动。
"""
import argparse
import os
import shutil
import subprocess
import sys
import zipfile
from datetime import datetime

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))  # myCalendar/
RELEASE = os.path.join(ROOT, "release")
TARGET_DIR = os.path.join(ROOT, "target", "armv7-unknown-linux-musleabihf", "release")
STAGE = os.path.join(RELEASE, "_stage")
VERSION_FILE = os.path.join(ROOT, "VERSION")

APP_NAME = "我的日历"
APP_ID = "myCalendar"
TRIPLE = "armv7-unknown-linux-musleabihf"


def read_version():
    """读 VERSION 文件，返回 '主.次' 字符串，如 '1.0'。"""
    try:
        with open(VERSION_FILE, encoding="utf-8") as f:
            v = f.read().strip()
        major, minor = v.split(".")
        return f"{int(major)}.{int(minor)}"
    except Exception:
        return "1.0"


def write_version(version):
    with open(VERSION_FILE, "w", newline="\n", encoding="utf-8") as f:
        f.write(version + "\n")


def bump_version(version):
    """版本号 +0.1：1.0→1.1，1.9→2.0（整数运算避免浮点误差）。"""
    major, minor = version.split(".")
    major, minor = int(major), int(minor)
    major += (minor + 1) // 10
    minor = (minor + 1) % 10
    return f"{major}.{minor}"


def zip_path_for(version):
    return os.path.join(RELEASE, f"{APP_NAME}_安装包_v{version}.zip")


ZIP_PATH = None  # 在 main() 里按当前版本确定

START_SH = """#!/bin/sh
# 启动 我的日历（叠加模式：暂停 framework 窗口管理器，退出后恢复）
# 状态栏（pillow）保持启用，系统会在顶部实时绘制电池/信号图标；
# 应用内容从 y=95 开始，不与状态栏重叠。
#
# 【防重入】Kindle 每次点击书图标都会跑一个新的 start.sh。若上一次的 gui
# 仍存活并持有 gui.lock，新实例会因锁冲突秒退；秒退后本脚本仍会往下执行
# CONT awesome + 回主页，framework 随即把主页画到 fb 上盖住日历 ——
# 用户看到的就是“点图标没反应/无法启动”。故启动前先清理残留实例和锁。
if pidof gui >/dev/null 2>&1; then
    killall gui 2>/dev/null
    sleep 1
fi
rm -f /mnt/us/myCalendar/gui.lock

killall -STOP awesome
usleep 500000
/mnt/us/myCalendar/bin/gui
killall -CONT awesome
lipc-set-prop com.lab126.appmgrd start app://com.lab126.booklet.home
"""

BOOK_SH = f"""#!/bin/sh
# Name: {APP_NAME}
# Author: tiger
# Icon: /mnt/us/myCalendar/book-cover.png
# DontUseFBInk
exec sh /mnt/us/myCalendar/start.sh
"""

DEFAULT_SETTINGS = """{
  "clock_interval_secs": 60,
  "weather_interval_secs": 86400,
  "ssh_enabled": false,
  "ssh_port": 2222,
  "ssh_no_password": true,
  "ssh_password": "1",
  "web_enabled": false,
  "web_port": 8080,
  "night_mode": false,
  "city": "长沙"
}
"""

# 新装机器的示例待办：引导用户体验勾选、多级子项、夜间模式、Web 管理等功能，
# 避免首次打开一片空白。用户可在 Web 页面自由增删改，不影响后续使用。
SAMPLE_TODOS = """[
  {
    "id": "demo1",
    "text": "欢迎使用「我的日历」",
    "done": false,
    "done_at": "",
    "subtasks": [
      {"id": "demo1-s1", "text": "点右下角齿轮，进入设置", "done": true, "done_at": "2026-12-10 14:00"},
      {"id": "demo1-s2", "text": "点灯泡按钮，调节前光与色温", "done": false, "done_at": ""},
      {"id": "demo1-s3", "text": "点月亮按钮，体验夜间模式", "done": false, "done_at": ""}
    ]
  },
  {
    "id": "demo2",
    "text": "这是一条已完成的示例，自动加删除线",
    "done": true,
    "done_at": "2026-12-10 14:05",
    "subtasks": []
  },
  {
    "id": "demo3",
    "text": "手机扫码，用网页管理待办",
    "done": false,
    "done_at": "",
    "subtasks": [
      {"id": "demo3-s1", "text": "设置里开启「Web 管理」", "done": false, "done_at": ""},
      {"id": "demo3-s2", "text": "手机浏览器打开链接，即可增删改", "done": false, "done_at": ""}
    ]
  }
]
"""


def find_python_and_env():
    """构造带 cargo/zig 的 PATH 环境。"""
    home = os.path.expanduser("~")
    cargo_bin = os.path.join(home, ".cargo", "bin")
    zig_bin = os.path.join(home, ".local", "zig")
    env = os.environ.copy()
    env["PATH"] = cargo_bin + os.pathsep + zig_bin + os.pathsep + env.get("PATH", "")
    cargo = os.path.join(cargo_bin, "cargo.exe" if os.name == "nt" else "cargo")
    return cargo, env


def build(cargo, env):
    """交叉编译 gui + webserver 两个二进制。"""
    print("[1/4] 交叉编译 gui + webserver（约 40 秒，请稍候）...")
    if not os.path.exists(cargo):
        raise RuntimeError(f"找不到 cargo: {cargo}")
    subprocess.run(
        [cargo, "zigbuild", "--release", "--target", TRIPLE,
         "--bin", "gui", "--bin", "webserver"],
        cwd=ROOT, env=env, check=True,
    )
    print("      编译完成")


def stage():
    """组装暂存目录。"""
    print("[2/4] 组装文件...")
    if os.path.exists(STAGE):
        shutil.rmtree(STAGE)
    app_dir = os.path.join(STAGE, APP_ID)
    bin_dir = os.path.join(app_dir, "bin")
    docs_dir = os.path.join(STAGE, "documents")
    os.makedirs(bin_dir, exist_ok=True)
    os.makedirs(docs_dir, exist_ok=True)

    # 两个二进制
    for name in ("gui", "webserver"):
        # 交叉编译到 armv7-musl 的产物无 .exe 后缀（即使在 Windows 上编译）
        src = os.path.join(TARGET_DIR, name)
        if not os.path.exists(src):
            raise RuntimeError(f"缺少二进制 {src}，请先编译（不要 --no-build）")
        shutil.copy2(src, os.path.join(bin_dir, name))
        print(f"      bin/{name}  {os.path.getsize(src)//1024} KB")

    # dropbear（SSH 服务二进制，官方源码 2026.94 交叉编译 + -n 免密补丁）
    dropbear_src = os.path.join(ROOT, "assets", "dropbear")
    if os.path.exists(dropbear_src):
        import shutil as _sh
        _sh.copy2(dropbear_src, os.path.join(app_dir, "dropbear"))
        print("      dropbear (SSH)")
    else:
        print("      [警告] 缺少 assets/dropbear，SSH 开关会在设备端自动从 KOReader 复制")

    # 图标
    icons_src = os.path.join(ROOT, "icons")
    icons_dst = os.path.join(app_dir, "icons")
    if os.path.isdir(icons_src):
        shutil.copytree(icons_src, icons_dst)
        print(f"      icons/  {len(os.listdir(icons_dst))} 个")
    else:
        raise RuntimeError(f"缺少图标目录 {icons_src}")

    # 封面图
    cover = None
    for cand in (
        os.path.join(ROOT, "icons", "book-cover.png"),
        os.path.join(ROOT, "book-cover.png"),
    ):
        if os.path.exists(cand):
            cover = cand
            break
    if cover:
        shutil.copy2(cover, os.path.join(app_dir, "book-cover.png"))
        print("      book-cover.png")
    else:
        print("      [警告] 未找到 book-cover.png，书图标可能无封面（不影响启动）")

    # 脚本
    with open(os.path.join(app_dir, "start.sh"), "w", newline="\n", encoding="utf-8") as f:
        f.write(START_SH)
    with open(os.path.join(docs_dir, APP_NAME + ".sh"), "w", newline="\n", encoding="utf-8") as f:
        f.write(BOOK_SH)

    # 数据/配置（新机器用示例待办起步；打包只写发布包，不会覆盖设备上已有的数据）
    with open(os.path.join(app_dir, "todos.json"), "w", newline="\n", encoding="utf-8") as f:
        f.write(SAMPLE_TODOS)
    with open(os.path.join(app_dir, "settings.json"), "w", newline="\n", encoding="utf-8") as f:
        f.write(DEFAULT_SETTINGS)
    print("      start.sh / settings.json / todos.json / 书图标入口")


def pack():
    """打成 zip。"""
    print("[3/4] 打包 zip...")
    os.makedirs(RELEASE, exist_ok=True)
    if os.path.exists(ZIP_PATH):
        os.remove(ZIP_PATH)
    with zipfile.ZipFile(ZIP_PATH, "w", zipfile.ZIP_DEFLATED, compresslevel=6) as zf:
        for root, dirs, files in os.walk(STAGE):
            for name in files:
                full = os.path.join(root, name)
                arc = os.path.relpath(full, STAGE)
                zf.write(full, arc)
    size_mb = os.path.getsize(ZIP_PATH) / 1048576
    print(f"      产物: {ZIP_PATH}  ({size_mb:.1f} MB)")


def cleanup():
    shutil.rmtree(STAGE, ignore_errors=True)


def main():
    global ZIP_PATH
    ap = argparse.ArgumentParser()
    ap.add_argument("--no-build", action="store_true", help="跳过编译，用已有二进制")
    ap.add_argument("--version", dest="version", help="手动指定版本号（如 1.3），覆盖 VERSION 文件")
    ap.add_argument("--no-bump", action="store_true", help="打包后不递增版本号")
    args = ap.parse_args()

    version = args.version or read_version()
    ZIP_PATH = zip_path_for(version)

    print("=" * 56)
    print(f"  {APP_NAME} 一键打包  v{version}  {datetime.now():%Y-%m-%d %H:%M:%S}")
    print("=" * 56)
    cargo, env = find_python_and_env()
    try:
        if not args.no_build:
            build(cargo, env)
        else:
            print("[1/4] 跳过编译（使用 target 中已有二进制）")
        stage()
        pack()
    except Exception as e:
        print(f"\n[失败] {e}")
        cleanup()
        sys.exit(1)
    cleanup()

    # 打包成功后版本号 +0.1，为下一次打包做准备（--no-bump 或手动指定版本时不递增）
    if not args.no_bump and not args.version:
        new_version = bump_version(version)
        write_version(new_version)
        print(f"      版本号已递增：{version} → {new_version}（下次打包生效）")

    print("\n[4/4] 完成！安装方法：")
    print("  1. 解压 zip")
    print("  2. 把 myCalendar/ 整个目录拷到 Kindle 的 /mnt/us/")
    print("  3. 把 documents/我的日历.sh 拷到 Kindle 的 /mnt/us/documents/")
    print("  4. 重启 Kindle（或等索引），主界面点《我的日历》书图标启动")
    print("  提示：SSH/Web 开关在应用设置里；待办数据可用 Web 页面编辑")
    print("=" * 56)


if __name__ == "__main__":
    main()
