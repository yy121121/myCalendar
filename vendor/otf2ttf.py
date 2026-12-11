#!/usr/bin/env python3
"""OTF(CID-keyed CFF) -> TTF(glyf) 转换，修复 slint 软件渲染器对 CFF fallback 的兼容问题。"""
import sys
from fontTools.ttLib import TTFont, newTable
from fontTools.pens.cu2quPen import Cu2QuPen
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib.tables._g_l_y_f import Glyph

MAX_ERR = 1.0


def main(src, dst):
    font = TTFont(src)
    glyphOrder = font.getGlyphOrder()
    glyphSet = font.getGlyphSet()
    print(f"glyph 总数: {len(glyphOrder)}")
    print(f"前 8 个 glyph 名: {glyphOrder[:8]}")

    # CFF 三次曲线 -> glyf 二次曲线
    glyphs = {}
    for name in glyphOrder:
        if name == ".notdef":
            continue
        g = glyphSet[name]
        pen = TTGlyphPen(glyphOrder)
        qpen = Cu2QuPen(pen, MAX_ERR, reverse_direction=True)
        g.draw(qpen)
        glyphs[name] = pen.glyph()

    glyphs[".notdef"] = Glyph()

    glyf = newTable("glyf")
    glyf.glyphs = glyphs
    glyf.glyphOrder = glyphOrder

    # 先算每个 glyph 的 bounds（maxp.recalc 需要 xMin 等）
    for g in glyphs.values():
        g.recalcBounds(glyf)

    loca = newTable("loca")

    font["glyf"] = glyf
    font["loca"] = loca

    # maxp 重算
    font["maxp"].recalc(font)

    # head：indexToLocFormat 由 loca 在 save 时决定，先给短格式
    font["head"].indexToLocFormat = 0

    # post 表 -> 3.0（不存 glyph 名）
    post = font["post"]
    post.formatType = 3.0
    post.extraNames = []
    post.mapping = {}

    # 删除 CFF 相关表
    for tag in ["CFF ", "CFF2", "VORG", "DSIG"]:
        if tag in font:
            del font[tag]

    font.save(dst)
    print(f"saved -> {dst}")


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
