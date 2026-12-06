#!/usr/bin/env python3
"""
思源黑体可变字体 (NotoSansSC-VariableFont_wght.ttf) 桌面端裁剪脚本
- 保留完整 wght 可变轴
- 默认包含：ASCII + 常用 UI/数学/箭头符号 + GB2312 一二级汉字与全角标点 (6,763 字)
- 支持传入额外文本文件（如 8105 通用规范汉字表、项目 .qml/.rs/.cpp 文件）增量补字
"""

import argparse
import os
import tempfile
from pathlib import Path
from fontTools import subset


def collect_base_chars() -> set[str]:
    chars = set()

    # 1. 基本拉丁字母、数字、半角符号 (ASCII) 与 Latin-1 补充（含 × ÷ ± © ® 等）
    for cp in range(0x0020, 0x007F):
        chars.add(chr(cp))
    for cp in range(0x00A0, 0x0100):
        chars.add(chr(cp))

    # 2. 常用标点、货币、箭头、数学符号、全角/半角形式、CJK 标点
    unicode_ranges = [
        (0x2000, 0x206F),  # General Punctuation (— … “ ” ‘ ’ •)
        (0x20A0, 0x20CF),  # Currency Symbols (€ ￥ 等)
        (0x2190, 0x21FF),  # Arrows (← ↑ → ↓)
        (0x25A0, 0x25FF),  # Geometric Shapes (■ □ ▲ ● ○)
        (0x3000, 0x303F),  # CJK Symbols and Punctuation (、 。 《 》 「 」 【 】)
        (0xFF00, 0xFFEF),  # Halfwidth and Fullwidth Forms (， ！ ？ ： ； （ ）)
    ]
    for start, end in unicode_ranges:
        for cp in range(start, end + 1):
            chars.add(chr(cp))

    # 3. 提取 GB2312 全部字符（含 6,763 个一二级常用汉字及全角符号）
    for high in range(0xA1, 0xF8):
        for low in range(0xA1, 0xFF):
            try:
                ch = bytes([high, low]).decode("gb2312")
                chars.add(ch)
            except UnicodeDecodeError:
                continue

    return chars


def collect_extra_chars(extra_paths: list[str]) -> set[str]:
    chars = set()
    for p in extra_paths:
        path = Path(p)
        if not path.exists():
            print(f"[警告] 跳过不存在的路径: {path}")
            continue
        if path.is_dir():
            for file in path.rglob("*"):
                if file.suffix.lower() in {".qml", ".ts", ".rs", ".cpp", ".h", ".txt", ".json"}:
                    try:
                        chars.update(file.read_text(encoding="utf-8", errors="ignore"))
                    except OSError:
                        pass
        else:
            chars.update(path.read_text(encoding="utf-8", errors="ignore"))
    return chars


def subset_font(input_ttf: str, output_ttf: str, extra_files: list[str], keep_hinting: bool):
    chars = collect_base_chars()
    if extra_files:
        extra = collect_extra_chars(extra_files)
        chars.update(extra)

    # 过滤掉不可见控制字符
    text_content = "".join(sorted(c for c in chars if ord(c) >= 0x20))
    print(f"[信息] 目标保留字符总数: {len(text_content)}")

    with tempfile.NamedTemporaryFile("w", encoding="utf-8", suffix=".txt", delete=False) as tmp:
        tmp.write(text_content)
        tmp_path = tmp.name

    try:
        args = [
            input_ttf,
            f"--text-file={tmp_path}",
            f"--output-file={output_ttf}",
            "--layout-features=*",  # 保留 OpenType 排版特性（如 tnum 等宽数字）
            "--glyph-names",        # 保留字形名便于调试
            "--symbol-cmap",
            "--legacy-cmap",
            "--notdef-glyph",
            "--notdef-outline",
            "--recommended-glyphs",
            "--name-IDs=*",         # 保留完整字体名称与 SIL OFL 版权信息
            "--name-legacy",
            "--name-languages=*",
        ]
        if not keep_hinting:
            args.append("--no-hinting")

        print(f"[信息] 正在裁剪 {input_ttf} -> {output_ttf} ...")
        subset.main(args)

        orig_mb = os.path.getsize(input_ttf) / (1024 * 1024)
        out_mb = os.path.getsize(output_ttf) / (1024 * 1024)
        print(
            f"[完成] 裁剪成功！体积变化: {orig_mb:.2f} MB -> {out_mb:.2f} MB "
            f"(减少 {(1 - out_mb / orig_mb) * 100:.1f}%)"
        )
    finally:
        if os.path.exists(tmp_path):
            os.remove(tmp_path)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="裁剪 NotoSansSC-VF.ttf 以适配桌面端软件打包")
    parser.add_argument("input", help="原始 NotoSansSC-VariableFont_wght.ttf 路径")
    parser.add_argument(
        "-o", "--output", default="NotoSansSC-VF-Subset.ttf", help="输出文件路径"
    )
    parser.add_argument(
        "-e",
        "--extra",
        nargs="*",
        default=[],
        help="可选：额外扫描的文件或目录（如通用规范汉字表 txt、项目 qml/ 目录）",
    )
    parser.add_argument(
        "--keep-hinting",
        action="store_true",
        help="保留 TrueType Hinting 指令（默认剥离以减小体积）",
    )
    args = parser.parse_args()
    subset_font(args.input, args.output, args.extra, args.keep_hinting)
