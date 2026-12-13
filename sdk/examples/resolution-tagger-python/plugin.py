#!/usr/bin/env python3
"""
MiaoPic v3 示例 Python 插件：分辨率规格与自动打标（demo.resolution-tagger）。
演示：
- 读取素材详情（library.getAssetDetails）
- 读取声明式插件设置（ctx.setting）
- 写入自定义检查器扩展元数据（meta.setAssetMeta + manifest.metaLabels）
- 写入可被 Omni-Bar `MP+12` 检索的数值元数据（numValue）
- 可选自动写入素材标签（library.updateAssetMeta）
- 上报实时进度通知（host.report_progress）
"""

from __future__ import annotations

import math
import sys
from pathlib import Path
from typing import List, Tuple

_HERE = Path(__file__).resolve().parent
if not (_HERE / "miaopic_sdk.py").is_file():
    _SDK_PY = _HERE.parents[1] / "python"
    if _SDK_PY.is_dir() and str(_SDK_PY) not in sys.path:
        sys.path.insert(0, str(_SDK_PY))

from miaopic_sdk import ActionContext, ActionOutcome, MetaEntry, MiaoPlugin

plugin = MiaoPlugin()

COMMON_RATIOS: List[Tuple[str, float]] = [
    ("1:1", 1.0),
    ("4:3", 4.0 / 3.0),
    ("3:4", 3.0 / 4.0),
    ("3:2", 3.0 / 2.0),
    ("2:3", 2.0 / 3.0),
    ("16:9", 16.0 / 9.0),
    ("9:16", 9.0 / 16.0),
    ("21:9", 21.0 / 9.0),
    ("16:10", 16.0 / 10.0),
]


def format_aspect(w: int, h: int) -> str:
    if w <= 0 or h <= 0:
        return "未知"
    ratio = w / h
    for label, target in COMMON_RATIOS:
        if abs(ratio - target) / target <= 0.025:
            return f"{label} ({ratio:.2f})"
    g = math.gcd(w, h)
    rw, rh = w // g, h // g
    if rw <= 32 and rh <= 32:
        return f"{rw}:{rh} ({ratio:.2f})"
    return f"{ratio:.2f}:1"


def classify_tier(w: int, h: int, min_4k: int) -> str:
    long_edge = max(w, h)
    if long_edge >= 7680:
        return "8K"
    if long_edge >= min_4k:
        return "4K"
    if long_edge >= 2560:
        return "2K"
    if long_edge >= 1920:
        return "1080P"
    if long_edge > 0:
        return "标清"
    return "未知"


def classify_orientation(w: int, h: int) -> str:
    if w <= 0 or h <= 0:
        return "未知"
    ratio = w / h
    if abs(ratio - 1.0) <= 0.05:
        return "方图"
    return "横图" if w > h else "竖图"


@plugin.action("analyze-spec")
def on_analyze_spec(ctx: ActionContext) -> ActionOutcome:
    if not ctx.asset_ids:
        return ActionOutcome.info("请先选择至少一张图片再分析分辨率规格")

    auto_tag = bool(ctx.setting("autoTag", True))
    tag_prefix = str(ctx.setting("tagPrefix", "") or "").strip()
    min_4k = int(ctx.setting("min4kLongEdge", 3840) or 3840)

    assets = ctx.host.get_asset_details(ctx.asset_ids)
    total = len(assets)
    if total == 0:
        return ActionOutcome.warn("未查询到所选素材的详情记录")

    processed = 0
    tagged = 0
    for idx, asset in enumerate(assets, start=1):
        aid = asset["id"]
        w = int(asset.get("naturalWidth") or 0)
        h = int(asset.get("naturalHeight") or 0)
        ctx.host.report_progress(f"正在分析 ({idx}/{total}) {asset.get('fileName', '')}", idx * 100.0 / total)

        mp = round((w * h) / 1_000_000.0, 2) if (w > 0 and h > 0) else 0.0
        tier = classify_tier(w, h, min_4k)
        aspect = format_aspect(w, h)
        orient = classify_orientation(w, h)

        entries = [
            MetaEntry.number("spec.megapixels", mp, f"{mp:.2f} MP"),
            MetaEntry.text("spec.tier", tier),
            MetaEntry.text("spec.aspect", aspect),
            MetaEntry.text("spec.orientation", orient),
        ]
        ctx.host.set_asset_meta(aid, entries)
        processed += 1

        if auto_tag and not ctx.read_only and tier != "未知":
            tags = [f"{tag_prefix}{tier}", f"{tag_prefix}{orient}"]
            ctx.host.update_asset_meta([aid], add_tags=tags)
            tagged += 1

    if not ctx.read_only:
        ctx.host.kv_set("lastSummary", {"processed": processed, "tagged": tagged})

    msg = f"已分析 {processed} 项素材规格"
    if tagged > 0:
        msg += f"，并自动打标 {tagged} 项"
    return (
        ActionOutcome.ok(msg, {"processed": processed, "tagged": tagged})
        .refresh_inspector()
        .refresh_library(tagged > 0)
    )


if __name__ == "__main__":
    plugin.run()
