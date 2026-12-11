#!/usr/bin/env python3
"""把 main.slint 的绝对 px 坐标转换为相对缩放表达式（方案 C）。

规则：
  - 纵向属性（y / height / preferred-height）-> Npx * root.sy
  - 其余属性（x / width / font-size / border-* / preferred-width）-> Npx * root.sx
  - 已含 'root.sx' / 'root.sy' 的行跳过（幂等）
  - App 根元素加 sx/sy 两个 float 属性，Rust 侧在启动时按 fb 尺寸设置

只处理 main.slint，不碰其他文件。原文件请自行备份。
"""
import re
from pathlib import Path

SLINT = Path(__file__).resolve().parent.parent / "ui" / "main.slint"

Y_PROPS = {"y", "height", "preferred-height"}

# 匹配 "属性名:" 开头的属性声明（在一行内，属性之间用 ; 分隔）
PROP_RE = re.compile(r"\b([a-z][a-z-]*)\s*:")
# 匹配数字 px（含小数），如 44px / 0.36px
PX_RE = re.compile(r"(\d+(?:\.\d+)?)px")


def convert_line(line: str) -> str:
    if "root.sx" in line or "root.sy" in line:
        return line  # 已转换，幂等

    out = []
    i = 0
    current_prop = None
    n = len(line)
    while i < n:
        # 尝试匹配属性名:
        pm = PROP_RE.match(line, i)
        if pm:
            current_prop = pm.group(1)
            out.append(pm.group(0))
            i = pm.end()
            continue
        # 尝试匹配数字px
        xm = PX_RE.match(line, i)
        if xm:
            suffix = "* root.sy" if current_prop in Y_PROPS else "* root.sx"
            out.append(f"{xm.group(1)}px {suffix}")
            i = xm.end()
            continue
        out.append(line[i])
        i += 1

    return "".join(out)


def main():
    text = SLINT.read_text(encoding="utf-8")
    lines = text.split("\n")

    # 1) 给 App 根元素加 sx/sy 属性
    for idx, line in enumerate(lines):
        if line.strip().startswith("export component App inherits Window {"):
            indent = "    "
            lines.insert(idx + 1, f"{indent}in-out property <float> sx: 1.0;")
            lines.insert(idx + 2, f"{indent}in-out property <float> sy: 1.0;")
            break
    else:
        raise RuntimeError("未找到 App 根元素")

    # 2) 逐行转换 px
    converted = 0
    for idx, line in enumerate(lines):
        new = convert_line(line)
        if new != line:
            converted += 1
            lines[idx] = new

    SLINT.write_text("\n".join(lines), encoding="utf-8")
    print(f"已转换 {converted} 行，文件: {SLINT}")


if __name__ == "__main__":
    main()
