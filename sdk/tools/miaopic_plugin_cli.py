#!/usr/bin/env python3
"""
MiaoPic v3 Plugin Developer CLI (`miaopic_plugin_cli.py`).

Zero-dependency helper tool (Python 3.8+) for scaffolding, validating,
packaging (`.mplugin`), and locally testing MiaoPic Sidecar plugins.

Commands:
    init      <dir> --id <plugin.id> --name <title> [--lang python|node|rust]
    validate  <dir>
    pack      <dir> [-o <output.mplugin>]
    test-rpc  <dir> --action <action_id> [--assets a1,a2] [--sample-image <path>]
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import zipfile
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

SDK_ROOT = Path(__file__).resolve().parent.parent

KNOWN_PERMISSIONS = {
    "library:read",
    "library:write",
    "meta:write",
    "metadata:write",
    "kv:write",
    "media:process",
    "search:extend",
    "ui:panel",
    "ui:previewer",
    "fs:read",
    "fs:write",
    "network",
    "clipboard",
}
KNOWN_PLACEMENTS = {
    "inspector",
    "contextMenu",
    "multiSelectBar",
    "commandPalette",
    "previewBar",
}
RESERVED_SEARCH_FIELDS = {"W", "H", "R", "S", "F", "T", "C", "D", "HDR", "META"}
SKIP_DIRS = {".git", "__pycache__", "target", ".venv", "venv", ".idea", ".vscode"}
SKIP_FILES = {".DS_Store", "Thumbs.db"}

ID_RE = re.compile(r"^[a-z0-9][a-z0-9._-]{2,63}$")
SEMVER_RE = re.compile(r"^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$")
SEARCH_KEY_RE = re.compile(r"^[A-Za-z][A-Za-z0-9_]{0,15}$")


def validate_manifest_dir(plugin_dir: Path) -> Tuple[Optional[Dict[str, Any]], List[str], List[str]]:
    errors: List[str] = []
    warnings: List[str] = []
    manifest_path = plugin_dir / "manifest.json"
    if not manifest_path.is_file():
        return None, [f"未找到 manifest.json: {manifest_path}"], warnings

    try:
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    except Exception as exc:
        return None, [f"manifest.json JSON 语法错误: {exc}"], warnings

    if not isinstance(manifest, dict):
        return None, ["manifest.json 顶层必须为 JSON 对象"], warnings

    pid = str(manifest.get("id", ""))
    if not ID_RE.match(pid):
        errors.append(f"非法 id={pid!r}（需 3~64 位小写字母/数字/._- 且以字母或数字开头）")

    name = str(manifest.get("name", "")).strip()
    if not name or len(name) > 64:
        errors.append("name 需为 1~64 个字符")

    ver = str(manifest.get("version", ""))
    if not SEMVER_RE.match(ver):
        errors.append(f"version={ver!r} 不符合 SemVer（如 1.0.0）")

    if manifest.get("apiVersion") != "1.0":
        errors.append(f"apiVersion 必须为 '1.0'（实际: {manifest.get('apiVersion')!r}）")

    if not str(manifest.get("minAppVersion", "")).strip():
        errors.append("minAppVersion 不能为空（建议 '>=3.0.0'）")

    main = str(manifest.get("main", "")).strip()
    if not main:
        errors.append("main 入口路径不能为空")
    else:
        p = Path(main)
        if p.is_absolute() or ".." in p.parts:
            errors.append(f"main 存在绝对路径或路径穿越风险: {main!r}")
        else:
            direct = plugin_dir / main
            direct_exe = plugin_dir / f"{main}.exe"
            if not direct.is_file() and not direct_exe.is_file():
                warnings.append(f"入口文件尚未存在于插件目录内: {main}（若为原生插件请先编译）")

    rt = manifest.get("runtime")
    if rt is not None and rt not in {"native", "python", "node"}:
        errors.append(f"无效 runtime={rt!r}（可选: native / python / node）")

    perms = manifest.get("permissions", [])
    if not isinstance(perms, list):
        errors.append("permissions 必须为字符串数组")
    else:
        seen_p = set()
        for perm in perms:
            if perm not in KNOWN_PERMISSIONS:
                errors.append(f"未知权限: {perm!r}")
            elif perm in seen_p:
                errors.append(f"重复声明权限: {perm!r}")
            seen_p.add(perm)

    events = manifest.get("activationEvents", [])
    if not isinstance(events, list) or len(events) == 0:
        errors.append("activationEvents 至少包含一项")

    contributes = manifest.get("contributes") or {}
    if isinstance(contributes, dict):
        seen_act = set()
        for act in contributes.get("actions") or []:
            aid = str(act.get("id", "")).strip()
            if not aid or not str(act.get("title", "")).strip():
                errors.append("contributes.actions 存在缺少 id 或 title 的条目")
            elif aid in seen_act:
                errors.append(f"重复动作 id: {aid!r}")
            seen_act.add(aid)
            pls = act.get("placements") or []
            if not pls:
                errors.append(f"动作 {aid!r} 至少需要一个 placement")
            for pl in pls:
                if pl not in KNOWN_PLACEMENTS:
                    errors.append(f"动作 {aid!r} 使用了未知挂载点: {pl!r}")
            seen_inp = set()
            for inp in act.get("inputs") or []:
                ik = str(inp.get("key", "")).strip()
                it = str(inp.get("type", ""))
                if not ik or not str(inp.get("title", "")).strip():
                    errors.append(f"动作 {aid!r} 存在缺少 key 或 title 的输入项")
                elif ik in seen_inp:
                    errors.append(f"动作 {aid!r} 重复声明输入项: {ik!r}")
                seen_inp.add(ik)
                if it not in {"select", "number", "boolean", "string", "folder", "saveFile"}:
                    errors.append(f"动作 {aid!r} 输入项 {ik!r} 类型不支持: {it!r}")
                if it == "select" and not (inp.get("options") or []):
                    errors.append(f"动作 {aid!r} 下拉输入项 {ik!r} 必须提供 options")
            cw = act.get("confirmWhen")
            if isinstance(cw, dict):
                if not str(cw.get("field", "")).strip() or not str(cw.get("equals", "")).strip() or not str(cw.get("title", "")).strip():
                    errors.append(f"动作 {aid!r} 的 confirmWhen 缺少 field/equals/title")

        seen_sf = set()
        for sf in contributes.get("searchFields") or []:
            fk = str(sf.get("fieldKey", "")).strip()
            if not SEARCH_KEY_RE.match(fk):
                errors.append(f"searchField {fk!r} 格式非法")
            elif fk.upper() in RESERVED_SEARCH_FIELDS:
                errors.append(f"searchField {fk!r} 与内置 Omni-Bar 字段冲突")
            elif fk.upper() in seen_sf:
                errors.append(f"重复 searchField: {fk!r}")
            seen_sf.add(fk.upper())

        seen_set = set()
        for st in contributes.get("settings") or []:
            sk = str(st.get("key", "")).strip()
            st_type = str(st.get("type", ""))
            if not sk or not str(st.get("title", "")).strip():
                errors.append("contributes.settings 存在缺少 key 或 title 的条目")
            elif sk in seen_set:
                errors.append(f"重复设置项 key: {sk!r}")
            seen_set.add(sk)
            if st_type not in {"string", "secret", "number", "boolean", "select"}:
                errors.append(f"设置项 {sk!r} 类型不支持: {st_type!r}")
            if st_type == "select" and not (st.get("options") or []):
                errors.append(f"下拉设置项 {sk!r} 必须提供 options")

    return manifest, errors, warnings


def cmd_init(args: argparse.Namespace) -> int:
    target = Path(args.dir).resolve()
    pid = args.id.strip()
    if not ID_RE.match(pid):
        print(f"[ERROR] 非法插件 ID: {pid!r}（需为 3~64 位小写字母/数字/._-）", file=sys.stderr)
        return 1
    if target.exists() and any(target.iterdir()):
        print(f"[ERROR] 目标目录非空: {target}", file=sys.stderr)
        return 1
    target.mkdir(parents=True, exist_ok=True)

    lang = args.lang
    action_id = "run-action"
    main_file = {"python": "plugin.py", "node": "index.mjs", "rust": f"bin/{pid.replace('.', '-')}.exe"}[lang]

    manifest: Dict[str, Any] = {
        "$schema": "../../sdk/schema/manifest.schema.json",
        "id": pid,
        "name": args.name,
        "version": "1.0.0",
        "description": f"{args.name} — MiaoPic v3 插件",
        "author": args.author,
        "license": "MIT",
        "apiVersion": "1.0",
        "minAppVersion": ">=3.0.0",
        "runtime": "native" if lang == "rust" else lang,
        "main": main_file,
        "metaLabels": {
            "demo.summary": "插件分析摘要",
        },
        "permissions": ["library:read", "meta:write", "kv:write"],
        "activationEvents": [f"onAction:{action_id}"],
        "contributes": {
            "actions": [
                {
                    "id": action_id,
                    "title": f"运行 {args.name}",
                    "icon": "sparkles",
                    "placements": ["inspector", "contextMenu", "multiSelectBar", "commandPalette"],
                    "selection": "any",
                }
            ],
            "settings": [
                {
                    "key": "prefix",
                    "title": "摘要前缀",
                    "description": "写入扩展元数据时的前缀文本",
                    "type": "string",
                    "default": "MiaoPic",
                }
            ],
        },
    }
    (target / "manifest.json").write_text(
        json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )

    if lang == "python":
        shutil.copy2(SDK_ROOT / "python" / "miaopic_sdk.py", target / "miaopic_sdk.py")
        (target / "plugin.py").write_text(
            '#!/usr/bin/env python3\n'
            'from miaopic_sdk import ActionContext, ActionOutcome, MetaEntry, MiaoPlugin\n\n'
            'plugin = MiaoPlugin()\n\n\n'
            f'@plugin.action("{action_id}")\n'
            'def on_run(ctx: ActionContext) -> ActionOutcome:\n'
            '    if not ctx.asset_ids:\n'
            '        return ActionOutcome.info("请先选择至少一张图片")\n'
            '    prefix = str(ctx.setting("prefix", "MiaoPic"))\n'
            '    assets = ctx.host.get_asset_details(ctx.asset_ids)\n'
            '    for i, a in enumerate(assets, start=1):\n'
            '        ctx.host.report_progress(f"处理中 {i}/{len(assets)}", i * 100.0 / len(assets))\n'
            '        w, h = a.get("naturalWidth", 0), a.get("naturalHeight", 0)\n'
            '        ctx.host.set_asset_meta(a["id"], [\n'
            '            MetaEntry.text("demo.summary", f"{prefix}: {w}x{h} ({a.get(\'ext\', \'\').upper()})")\n'
            '        ])\n'
            '    return ActionOutcome.ok(f"已完成 {len(assets)} 项素材处理").refresh_inspector()\n\n\n'
            'if __name__ == "__main__":\n'
            '    plugin.run()\n',
            encoding="utf-8",
        )
    elif lang == "node":
        shutil.copy2(SDK_ROOT / "node" / "miaopic-sdk.mjs", target / "miaopic-sdk.mjs")
        (target / "index.mjs").write_text(
            "import { ActionOutcome, MetaEntry, MiaoPlugin } from './miaopic-sdk.mjs';\n\n"
            "const plugin = new MiaoPlugin();\n\n"
            f"plugin.action('{action_id}', async (ctx) => {{\n"
            "  if (ctx.assetIds.length === 0) {\n"
            "    return ActionOutcome.info('请先选择至少一张图片');\n"
            "  }\n"
            "  const prefix = String(ctx.setting('prefix', 'MiaoPic'));\n"
            "  const assets = await ctx.host.getAssetDetails(ctx.assetIds);\n"
            "  for (let i = 0; i < assets.length; i++) {\n"
            "    const a = assets[i];\n"
            "    ctx.host.reportProgress(`处理中 ${i + 1}/${assets.length}`, ((i + 1) * 100) / assets.length);\n"
            "    await ctx.host.setAssetMeta(a.id, [\n"
            "      MetaEntry.text('demo.summary', `${prefix}: ${a.naturalWidth}x${a.naturalHeight}`),\n"
            "    ]);\n"
            "  }\n"
            "  return ActionOutcome.ok(`已完成 ${assets.length} 项素材处理`).refreshInspector();\n"
            "});\n\n"
            "await plugin.run();\n",
            encoding="utf-8",
        )
    else:
        crate_name = pid.replace(".", "-")
        (target / "Cargo.toml").write_text(
            f'[package]\nname = "{crate_name}"\nversion = "1.0.0"\nedition = "2021"\n\n'
            '[dependencies]\n'
            'miaopic-plugin-sdk = { path = "../../../crates/miaopic-plugin-sdk" }\n'
            'serde_json = "1"\n',
            encoding="utf-8",
        )
        (target / "src").mkdir(exist_ok=True)
        (target / "src" / "main.rs").write_text(
            'use miaopic_plugin_sdk::{ActionContext, ActionOutcome, MetaEntry, PluginApp};\n\n'
            'fn main() {\n'
            '    PluginApp::new()\n'
            f'        .action("{action_id}", |ctx: &mut ActionContext| {{\n'
            '            if ctx.asset_ids.is_empty() {\n'
            '                return Ok(ActionOutcome::info("请先选择至少一张图片"));\n'
            '            }\n'
            '            let prefix = ctx.setting_str("prefix").unwrap_or("MiaoPic").to_string();\n'
            '            let assets = ctx.host.get_asset_details(&ctx.asset_ids)?;\n'
            '            for a in &assets {\n'
            '                let text = format!("{prefix}: {}x{}", a.natural_width, a.natural_height);\n'
            '                ctx.host.set_asset_meta(&a.id, &[MetaEntry::text("demo.summary", text)])?;\n'
            '            }\n'
            '            Ok(ActionOutcome::ok(format!("已完成 {} 项素材处理", assets.len())).refresh_inspector())\n'
            '        }})\n'
            '        .run();\n'
            '}\n',
            encoding="utf-8",
        )

    print(f"[OK] 已创建 {lang} 插件脚手架: {target}")
    return 0


def cmd_validate(args: argparse.Namespace) -> int:
    plugin_dir = Path(args.dir).resolve()
    manifest, errors, warnings = validate_manifest_dir(plugin_dir)
    for w in warnings:
        print(f"[WARN] {w}")
    if errors:
        for e in errors:
            print(f"[ERROR] {e}", file=sys.stderr)
        return 1
    assert manifest is not None
    print(f"[OK] 清单校验通过: {manifest['id']} v{manifest['version']} ({manifest['name']})")
    return 0


def cmd_pack(args: argparse.Namespace) -> int:
    plugin_dir = Path(args.dir).resolve()
    manifest, errors, warnings = validate_manifest_dir(plugin_dir)
    for w in warnings:
        print(f"[WARN] {w}")
    if errors or manifest is None:
        for e in errors:
            print(f"[ERROR] {e}", file=sys.stderr)
        return 1

    out_path = (
        Path(args.output).resolve()
        if args.output
        else plugin_dir.parent / f"{manifest['id']}-v{manifest['version']}.mplugin"
    )
    out_path.parent.mkdir(parents=True, exist_ok=True)

    file_count = 0
    with zipfile.ZipFile(out_path, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=6) as zf:
        for root, dirs, files in os.walk(plugin_dir):
            dirs[:] = sorted(d for d in dirs if d not in SKIP_DIRS)
            for fname in sorted(files):
                if fname in SKIP_FILES or fname.endswith(".mplugin"):
                    continue
                fpath = Path(root) / fname
                if fpath.resolve() == out_path:
                    continue
                arcname = fpath.relative_to(plugin_dir).as_posix()
                zf.write(fpath, arcname)
                file_count += 1

    size_kb = out_path.stat().st_size / 1024.0
    print(f"[OK] 已打包 {file_count} 个文件 -> {out_path} ({size_kb:.1f} KB)")
    return 0


def cmd_test_rpc(args: argparse.Namespace) -> int:
    plugin_dir = Path(args.dir).resolve()
    manifest, errors, _ = validate_manifest_dir(plugin_dir)
    if errors or manifest is None:
        for e in errors:
            print(f"[ERROR] {e}", file=sys.stderr)
        return 1

    main = str(manifest["main"])
    rt = manifest.get("runtime")
    if not rt:
        low = main.lower()
        rt = "python" if low.endswith(".py") else ("node" if low.endswith((".js", ".mjs", ".cjs")) else "native")

    if rt == "python":
        cmd = [sys.executable, "-u", str(plugin_dir / main)]
    elif rt == "node":
        cmd = ["node", str(plugin_dir / main)]
    else:
        exe = plugin_dir / main
        if not exe.is_file() and (plugin_dir / f"{main}.exe").is_file():
            exe = plugin_dir / f"{main}.exe"
        cmd = [str(exe)]
    cmd += list(manifest.get("args") or []) + ["--plugin", manifest["id"]]

    asset_ids = [s.strip() for s in args.assets.split(",") if s.strip()]
    settings = json.loads(args.settings) if args.settings else {}
    for st in (manifest.get("contributes") or {}).get("settings") or []:
        settings.setdefault(st["key"], st.get("default"))

    sample_path = str(Path(args.sample_image).resolve()) if args.sample_image else str(plugin_dir / "sample.png")
    mock_kv: Dict[str, Any] = {}
    mock_meta: Dict[str, List[Dict[str, Any]]] = {}

    env = os.environ.copy()
    env.update(
        {
            "MIAOPIC_PLUGIN_ID": manifest["id"],
            "MIAOPIC_PLUGIN_DIR": str(plugin_dir),
            "MIAOPIC_PLUGIN_API_VERSION": "1.0",
            "MIAOPIC_APP_VERSION": "3.0.0",
            "MIAOPIC_READ_ONLY": "0",
            "PYTHONIOENCODING": "utf-8",
            "PYTHONUTF8": "1",
        }
    )

    proc = subprocess.Popen(
        cmd,
        cwd=str(plugin_dir),
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        env=env,
    )
    assert proc.stdin and proc.stdout and proc.stderr

    init_req = {
        "jsonrpc": "2.0",
        "id": 1,
        "method": "action.run",
        "params": {
            "pluginId": manifest["id"],
            "actionId": args.action,
            "assetIds": asset_ids,
            "placement": args.placement,
            "currentFolderId": None,
            "settings": settings,
            "options": {},
        },
    }
    print(f"[HOST -> PLUGIN] {json.dumps(init_req, ensure_ascii=False)}")
    proc.stdin.write(json.dumps(init_req, ensure_ascii=False) + "\n")
    proc.stdin.flush()

    final_resp = None
    for line in proc.stdout:
        line = line.strip()
        if not line:
            continue
        frame = json.loads(line)
        if "method" in frame and "id" not in frame:
            print(f"[NOTIFY] {frame['method']}: {json.dumps(frame.get('params'), ensure_ascii=False)}")
            continue
        if "method" in frame and "id" in frame:
            m = frame["method"]
            p = frame.get("params") or {}
            print(f"[RPC CALL] #{frame['id']} {m}({json.dumps(p, ensure_ascii=False)})")
            if m == "host.info":
                res: Any = {
                    "appVersion": "3.0.0",
                    "apiVersion": "1.0",
                    "pluginId": manifest["id"],
                    "pluginDir": str(plugin_dir),
                    "dataDir": None,
                    "readOnly": False,
                    "libraryOpen": True,
                    "permissions": manifest.get("permissions", []),
                }
            elif m == "library.getAssetDetails":
                res = [
                    {
                        "id": aid,
                        "fileName": f"{aid}.png",
                        "ext": "png",
                        "fileHash": "0" * 64,
                        "fileSize": 102400,
                        "naturalWidth": 3840,
                        "naturalHeight": 2160,
                        "aspectRatio": 3840 / 2160,
                        "colorMode": "RGB",
                        "bitDepth": 8,
                        "iccProfile": "sRGB",
                        "hdrType": "none",
                        "rating": 4,
                        "note": "",
                        "sourceUrl": "",
                        "importedAt": 1700000000000,
                        "mtimeMs": 1700000000000,
                        "rootName": "MockRoot",
                        "absPath": sample_path,
                        "isOffline": False,
                        "tags": [],
                        "folders": [],
                        "palettes": [],
                    }
                    for aid in (p.get("assetIds") or [])
                ]
            elif m == "meta.setAssetMeta":
                aid = p.get("assetId", "")
                entries = p.get("entries") or []
                mock_meta[aid] = entries
                res = {"written": len(entries)}
            elif m == "meta.listAssetMeta":
                res = mock_meta.get(p.get("assetId", ""), [])
            elif m == "library.updateAssetMeta":
                res = {"updated": len(p.get("assetIds") or [])}
            elif m == "kv.set":
                mock_kv[p["key"]] = p.get("value")
                res = {"ok": True}
            elif m == "kv.get":
                res = mock_kv.get(p["key"])
            elif m == "kv.list":
                res = [{"key": k, "value": v, "updatedAt": 0} for k, v in mock_kv.items()]
            else:
                res = {}
            reply = {"jsonrpc": "2.0", "id": frame["id"], "result": res}
            proc.stdin.write(json.dumps(reply, ensure_ascii=False) + "\n")
            proc.stdin.flush()
            continue
        if frame.get("id") == 1:
            final_resp = frame
            break

    proc.stdin.close()
    stderr_out = proc.stderr.read().strip()
    proc.wait(timeout=5)
    if stderr_out:
        print(f"[STDERR]\n{stderr_out}")
    print(f"[FINAL RESPONSE]\n{json.dumps(final_resp, ensure_ascii=False, indent=2)}")
    return 0 if final_resp and "error" not in final_resp else 1


def main() -> int:
    parser = argparse.ArgumentParser(description="MiaoPic v3 Plugin Developer CLI")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_init = sub.add_parser("init", help="创建新插件脚手架")
    p_init.add_argument("dir", help="输出目录")
    p_init.add_argument("--id", required=True, help="插件唯一 ID（如 acme.my-plugin）")
    p_init.add_argument("--name", required=True, help="插件显示名称")
    p_init.add_argument("--lang", choices=["python", "node", "rust"], default="python")
    p_init.add_argument("--author", default="MiaoPic Plugin Developer")
    p_init.set_defaults(func=cmd_init)

    p_val = sub.add_parser("validate", help="校验插件清单与结构")
    p_val.add_argument("dir", help="插件目录")
    p_val.set_defaults(func=cmd_validate)

    p_pack = sub.add_parser("pack", help="打包为 .mplugin 可导入插件包")
    p_pack.add_argument("dir", help="插件目录")
    p_pack.add_argument("-o", "--output", help="输出 .mplugin 文件路径")
    p_pack.set_defaults(func=cmd_pack)

    p_test = sub.add_parser("test-rpc", help="使用本地 Mock 宿主调试插件动作")
    p_test.add_argument("dir", help="插件目录")
    p_test.add_argument("--action", required=True, help="要触发的 actionId")
    p_test.add_argument("--assets", default="mock_asset_1", help="逗号分隔的模拟素材 ID")
    p_test.add_argument("--placement", default="inspector")
    p_test.add_argument("--settings", default="", help="覆盖设置 JSON 字符串")
    p_test.add_argument("--sample-image", default="", help="模拟素材绑定的本地真实图片路径")
    p_test.set_defaults(func=cmd_test_rpc)

    args = parser.parse_args()
    return int(args.func(args))


if __name__ == "__main__":
    sys.exit(main())
