#!/usr/bin/env python3
"""MiaoPic v3 Plugin Developer CLI (`miaopic_plugin_cli.py`): init | validate | pack | test-rpc."""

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
from typing import Any, Dict, List, Optional, Set, Tuple

SDK_ROOT = Path(__file__).resolve().parent.parent

SUPPORTED_API_VERSIONS = {"1.0", "1.1"}
KNOWN_PERMISSIONS = {
    "library:read", "library:write", "metadata:write", "meta:write", "kv:write",
    "media:process", "search:extend", "ui:panel", "ui:previewer", "fs:read", "fs:write",
    "network", "clipboard", "ai:invoke", "ai:generate", "board:read", "board:write",
    "annotation:write",
}
KNOWN_PLACEMENTS = {"inspector", "contextMenu", "multiSelectBar", "commandPalette", "previewBar"}
RESERVED_SEARCH_FIELDS = {
    "W", "H", "R", "S", "F", "T", "C", "D", "HDR", "META",
    "MODEL", "LORA", "SRC", "OCR", "GEN", "STEPS", "CFG", "SAMPLER", "SEED",
    "ISO", "CAMERA", "LENS", "FOCAL", "APERTURE", "SHUTTER",
}
SKIP_DIRS = {".git", "__pycache__", "target", ".venv", "venv", ".idea", ".vscode"}
SKIP_FILES = {".DS_Store", "Thumbs.db"}

ID_RE = re.compile(r"^[a-z0-9][a-z0-9._-]{2,63}$")
SEMVER_RE = re.compile(r"^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$")
SEARCH_KEY_RE = re.compile(r"^[A-Za-z][A-Za-z0-9_]{0,15}$")

SCAFFOLD_TEMPLATES = {
    "python": ("plugin.py", """#!/usr/bin/env python3
from miaopic_sdk import ActionContext, ActionOutcome, MetaEntry, MiaoPlugin

plugin = MiaoPlugin()


@plugin.action("{action_id}")
def on_run(ctx: ActionContext) -> ActionOutcome:
    if not ctx.asset_ids:
        return ActionOutcome.info("请先选择至少一张图片")
    prefix = str(ctx.setting("prefix", "MiaoPic"))
    assets = ctx.host.get_asset_details(ctx.asset_ids)
    for i, a in enumerate(assets, start=1):
        ctx.host.report_progress(f"处理中 {{i}}/{{len(assets)}}", i * 100.0 / len(assets))
        w, h = a.get("naturalWidth", 0), a.get("naturalHeight", 0)
        ctx.host.set_asset_meta(a["id"], [MetaEntry.text("demo.summary", f"{{prefix}}: {{w}}x{{h}} ({{a.get('ext', '').upper()}})")])
    return ActionOutcome.ok(f"已完成 {{len(assets)}} 项素材处理").refresh_inspector()


if __name__ == "__main__":
    plugin.run()
"""),
    "node": ("index.mjs", """import {{ ActionOutcome, MetaEntry, MiaoPlugin }} from './miaopic-sdk.mjs';

const plugin = new MiaoPlugin();
plugin.action('{action_id}', async (ctx) => {{
  if (ctx.assetIds.length === 0) return ActionOutcome.info('请先选择至少一张图片');
  const prefix = String(ctx.setting('prefix', 'MiaoPic'));
  const assets = await ctx.host.getAssetDetails(ctx.assetIds);
  for (let i = 0; i < assets.length; i++) {{
    const a = assets[i];
    ctx.host.reportProgress(`处理中 ${{i + 1}}/${{assets.length}}`, ((i + 1) * 100) / assets.length);
    await ctx.host.setAssetMeta(a.id, [MetaEntry.text('demo.summary', `${{prefix}}: ${{a.naturalWidth}}x${{a.naturalHeight}}`)]);
  }}
  return ActionOutcome.ok(`已完成 ${{assets.length}} 项素材处理`).refreshInspector();
}});
await plugin.run();
"""),
    "rust": ("src/main.rs", """use miaopic_plugin_sdk::{{ActionContext, ActionOutcome, MetaEntry, PluginApp}};

fn main() {{
    PluginApp::new()
        .action("{action_id}", |ctx: &mut ActionContext| {{
            if ctx.asset_ids.is_empty() {{ return Ok(ActionOutcome::info("请先选择至少一张图片")); }}
            let prefix = ctx.setting_str("prefix").unwrap_or("MiaoPic").to_string();
            let assets = ctx.host.get_asset_details(&ctx.asset_ids)?;
            for a in &assets {{
                let text = format!("{{prefix}}: {{}}x{{}}", a.natural_width, a.natural_height);
                ctx.host.set_asset_meta(&a.id, &[MetaEntry::text("demo.summary", text)])?;
            }}
            Ok(ActionOutcome::ok(format!("已完成 {{}} 项素材处理", assets.len())).refresh_inspector())
        }})
        .run();
}}
"""),
}


def _check_typed_fields(items: List[Dict[str, Any]], allowed: Set[str], scope: str, errors: List[str]) -> None:
    seen: Set[str] = set()
    for it in items:
        key, ftype = str(it.get("key", "")).strip(), str(it.get("type", ""))
        if not key or not str(it.get("title", "")).strip():
            errors.append(f"{scope}存在缺少 key 或 title 的条目")
        elif key in seen:
            errors.append(f"{scope}重复声明: {key!r}")
        seen.add(key)
        if ftype not in allowed:
            errors.append(f"{scope} {key!r} 类型不支持: {ftype!r}")
        if ftype == "select" and not (it.get("options") or []):
            errors.append(f"{scope}下拉项 {key!r} 必须提供 options")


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

    pid, name, ver = str(manifest.get("id", "")), str(manifest.get("name", "")).strip(), str(manifest.get("version", ""))
    for ok, msg in [
        (bool(ID_RE.match(pid)), f"非法 id={pid!r}（需 3~64 位小写字母/数字/._- 且以字母或数字开头）"),
        (1 <= len(name) <= 64, "name 需为 1~64 个字符"),
        (bool(SEMVER_RE.match(ver)), f"version={ver!r} 不符合 SemVer（如 1.0.0）"),
        (manifest.get("apiVersion") in SUPPORTED_API_VERSIONS, f"apiVersion 必须为 '1.0' 或 '1.1'（实际: {manifest.get('apiVersion')!r}）"),
        (bool(str(manifest.get("minAppVersion", "")).strip()), "minAppVersion 不能为空（建议 '>=1.0.0'）"),
        (manifest.get("runtime") in (None, "native", "python", "node"), f"无效 runtime={manifest.get('runtime')!r}（可选: native / python / node）"),
        (isinstance(manifest.get("activationEvents"), list) and bool(manifest.get("activationEvents")), "activationEvents 至少包含一项"),
    ]:
        if not ok:
            errors.append(msg)

    main = str(manifest.get("main", "")).strip()
    if not main:
        errors.append("main 入口路径不能为空")
    elif Path(main).is_absolute() or ".." in Path(main).parts:
        errors.append(f"main 存在绝对路径或路径穿越风险: {main!r}")
    elif not (plugin_dir / main).is_file() and not (plugin_dir / f"{main}.exe").is_file():
        warnings.append(f"入口文件尚未存在于插件目录内: {main}（若为原生插件请先编译）")

    perms = manifest.get("permissions", [])
    if not isinstance(perms, list):
        errors.append("permissions 必须为字符串数组")
    else:
        seen_p: Set[str] = set()
        for perm in perms:
            if perm not in KNOWN_PERMISSIONS:
                errors.append(f"未知权限: {perm!r}")
            elif perm in seen_p:
                errors.append(f"重复声明权限: {perm!r}")
            seen_p.add(perm)

    contributes = manifest.get("contributes") or {}
    if isinstance(contributes, dict):
        seen_act: Set[str] = set()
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
            errors.extend(f"动作 {aid!r} 使用了未知挂载点: {pl!r}" for pl in pls if pl not in KNOWN_PLACEMENTS)
            _check_typed_fields(act.get("inputs") or [], {"select", "number", "boolean", "string", "folder", "saveFile"}, f"动作 {aid!r} 输入项", errors)
            cw = act.get("confirmWhen")
            if isinstance(cw, dict) and any(not str(cw.get(k, "")).strip() for k in ("field", "equals", "title")):
                errors.append(f"动作 {aid!r} 的 confirmWhen 缺少 field/equals/title")

        seen_sf: Set[str] = set()
        search_fields = contributes.get("searchFields") or []
        if search_fields and isinstance(perms, list) and "search:extend" not in perms:
            errors.append("声明了 contributes.searchFields，但缺少必需权限 'search:extend'")
        for sf in search_fields:
            fk = str(sf.get("fieldKey", "")).strip()
            if not SEARCH_KEY_RE.match(fk):
                errors.append(f"searchField {fk!r} 格式非法")
            elif fk.upper() in RESERVED_SEARCH_FIELDS:
                errors.append(f"searchField {fk!r} 与内置 Omni-Bar 字段冲突")
            elif fk.upper() in seen_sf:
                errors.append(f"重复 searchField: {fk!r}")
            seen_sf.add(fk.upper())

        _check_typed_fields(contributes.get("settings") or [], {"string", "secret", "number", "boolean", "select"}, "contributes.settings", errors)

    return manifest, errors, warnings


def _load_validated(dir_arg: str, show_warnings: bool = True) -> Tuple[Path, Optional[Dict[str, Any]]]:
    plugin_dir = Path(dir_arg).resolve()
    manifest, errors, warnings = validate_manifest_dir(plugin_dir)
    if show_warnings:
        for w in warnings:
            print(f"[WARN] {w}")
    if errors or manifest is None:
        for e in errors:
            print(f"[ERROR] {e}", file=sys.stderr)
        return plugin_dir, None
    return plugin_dir, manifest


def cmd_init(args: argparse.Namespace) -> int:
    target, pid, lang = Path(args.dir).resolve(), args.id.strip(), args.lang
    if not ID_RE.match(pid):
        print(f"[ERROR] 非法插件 ID: {pid!r}（需为 3~64 位小写字母/数字/._-）", file=sys.stderr)
        return 1
    if target.exists() and any(target.iterdir()):
        print(f"[ERROR] 目标目录非空: {target}", file=sys.stderr)
        return 1
    target.mkdir(parents=True, exist_ok=True)

    action_id, crate_name = "run-action", pid.replace(".", "-")
    main_file = {"python": "plugin.py", "node": "index.mjs", "rust": f"bin/{crate_name}.exe"}[lang]
    manifest: Dict[str, Any] = {
        "$schema": "../../sdk/schema/manifest.schema.json",
        "id": pid, "name": args.name, "version": "1.0.0",
        "description": f"{args.name} — MiaoPic v3 插件", "author": args.author, "license": "MIT",
        "apiVersion": "1.0", "minAppVersion": ">=1.0.0",
        "runtime": "native" if lang == "rust" else lang, "main": main_file,
        "metaLabels": {"demo.summary": "插件分析摘要"},
        "permissions": ["library:read", "meta:write", "kv:write"],
        "activationEvents": [f"onAction:{action_id}"],
        "contributes": {
            "actions": [{
                "id": action_id, "title": f"运行 {args.name}", "icon": "sparkles",
                "placements": ["inspector", "contextMenu", "multiSelectBar", "commandPalette"], "selection": "any",
            }],
            "settings": [{
                "key": "prefix", "title": "摘要前缀", "description": "写入扩展元数据时的前缀文本",
                "type": "string", "default": "MiaoPic",
            }],
        },
    }
    (target / "manifest.json").write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")

    sdk_copy = {"python": ("python", "miaopic_sdk.py"), "node": ("node", "miaopic-sdk.mjs")}.get(lang)
    if sdk_copy:
        shutil.copy2(SDK_ROOT / sdk_copy[0] / sdk_copy[1], target / sdk_copy[1])
    else:
        (target / "Cargo.toml").write_text(
            f'[package]\nname = "{crate_name}"\nversion = "1.0.0"\nedition = "2021"\n\n'
            '[dependencies]\nmiaopic-plugin-sdk = { path = "../../../crates/miaopic-plugin-sdk" }\nserde_json = "1"\n',
            encoding="utf-8",
        )
    rel_out, tpl = SCAFFOLD_TEMPLATES[lang]
    out_file = target / rel_out
    out_file.parent.mkdir(parents=True, exist_ok=True)
    out_file.write_text(tpl.format(action_id=action_id), encoding="utf-8")
    print(f"[OK] 已创建 {lang} 插件脚手架: {target}")
    return 0


def cmd_validate(args: argparse.Namespace) -> int:
    _, manifest = _load_validated(args.dir)
    if manifest is None:
        return 1
    print(f"[OK] 清单校验通过: {manifest['id']} v{manifest['version']} ({manifest['name']})")
    return 0


def cmd_pack(args: argparse.Namespace) -> int:
    plugin_dir, manifest = _load_validated(args.dir)
    if manifest is None:
        return 1
    out_path = Path(args.output).resolve() if args.output else plugin_dir.parent / f"{manifest['id']}-v{manifest['version']}.mplugin"
    out_path.parent.mkdir(parents=True, exist_ok=True)

    file_count = 0
    packed_names: Set[str] = set()
    with zipfile.ZipFile(out_path, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=6) as zf:
        for root, dirs, files in os.walk(plugin_dir):
            dirs[:] = sorted(d for d in dirs if d not in SKIP_DIRS)
            for fname in sorted(files):
                if fname not in SKIP_FILES and not fname.endswith(".mplugin"):
                    fpath = Path(root) / fname
                    if fpath.resolve() != out_path:
                        rel = fpath.relative_to(plugin_dir).as_posix()
                        zf.write(fpath, rel)
                        packed_names.add(rel.lower())
                        file_count += 1
        main = str(manifest.get("main", "")).lower()
        rt = manifest.get("runtime") or (
            "python" if main.endswith(".py") else "node" if main.endswith((".js", ".mjs", ".cjs")) else "native"
        )
        sdk_bundle = {"python": ("python", "miaopic_sdk.py"), "node": ("node", "miaopic-sdk.mjs")}.get(rt)
        if sdk_bundle and sdk_bundle[1].lower() not in packed_names:
            canon_sdk = SDK_ROOT / sdk_bundle[0] / sdk_bundle[1]
            if canon_sdk.is_file():
                zf.write(canon_sdk, sdk_bundle[1])
                file_count += 1
    print(f"[OK] 已打包 {file_count} 个文件 -> {out_path} ({out_path.stat().st_size / 1024.0:.1f} KB)")
    return 0


def _resolve_plugin_cmd(plugin_dir: Path, manifest: Dict[str, Any]) -> List[str]:
    main = str(manifest["main"])
    rt = manifest.get("runtime") or (
        "python" if main.lower().endswith(".py") else "node" if main.lower().endswith((".js", ".mjs", ".cjs")) else "native"
    )
    if rt == "python":
        base = [sys.executable, "-u", str(plugin_dir / main)]
    elif rt == "node":
        base = ["node", str(plugin_dir / main)]
    else:
        exe = plugin_dir / main
        base = [str(exe if exe.is_file() or not (plugin_dir / f"{main}.exe").is_file() else plugin_dir / f"{main}.exe")]
    return base + list(manifest.get("args") or []) + ["--plugin", manifest["id"]]


def _mock_rpc_reply(
    method: str, params: Dict[str, Any], manifest: Dict[str, Any],
    plugin_dir: Path, sample_path: str, mock_kv: Dict[str, Any], mock_meta: Dict[str, List[Dict[str, Any]]],
) -> Any:
    if method == "host.info":
        return {
            "appVersion": "1.0.0", "apiVersion": "1.0", "pluginId": manifest["id"], "pluginDir": str(plugin_dir),
            "dataDir": None, "readOnly": False, "libraryOpen": True, "permissions": manifest.get("permissions", []),
        }
    if method == "library.getAssetDetails":
        return [{
            "id": aid, "fileName": f"{aid}.png", "ext": "png", "fileHash": "0" * 64, "fileSize": 102400,
            "naturalWidth": 3840, "naturalHeight": 2160, "aspectRatio": 3840 / 2160, "colorMode": "RGB",
            "bitDepth": 8, "iccProfile": "sRGB", "hdrType": "none", "rating": 4, "note": "", "sourceUrl": "",
            "importedAt": 1700000000000, "mtimeMs": 1700000000000, "rootName": "MockRoot",
            "absPath": sample_path, "isOffline": False, "tags": [], "folders": [], "palettes": [],
        } for aid in (params.get("assetIds") or [])]
    if method == "meta.setAssetMeta":
        entries = params.get("entries") or []
        mock_meta[params.get("assetId", "")] = entries
        return {"written": len(entries)}
    if method == "meta.listAssetMeta":
        return mock_meta.get(params.get("assetId", ""), [])
    if method == "library.updateAssetMeta":
        return {"updated": len(params.get("assetIds") or [])}
    if method == "kv.set":
        mock_kv[params["key"]] = params.get("value")
        return {"ok": True}
    if method == "kv.get":
        return mock_kv.get(params["key"])
    if method == "kv.list":
        return [{"key": k, "value": v, "updatedAt": 0} for k, v in mock_kv.items()]
    return {}


def cmd_test_rpc(args: argparse.Namespace) -> int:
    plugin_dir, manifest = _load_validated(args.dir, show_warnings=False)
    if manifest is None:
        return 1

    asset_ids = [s.strip() for s in args.assets.split(",") if s.strip()]
    settings = json.loads(args.settings) if args.settings else {}
    for st in (manifest.get("contributes") or {}).get("settings") or []:
        settings.setdefault(st["key"], st.get("default"))
    sample_path = str(Path(args.sample_image).resolve()) if args.sample_image else str(plugin_dir / "sample.png")
    mock_kv: Dict[str, Any] = {}
    mock_meta: Dict[str, List[Dict[str, Any]]] = {}

    env = {
        **os.environ,
        "MIAOPIC_PLUGIN_ID": manifest["id"], "MIAOPIC_PLUGIN_DIR": str(plugin_dir),
        "MIAOPIC_PLUGIN_API_VERSION": "1.0", "MIAOPIC_APP_VERSION": "1.0.0",
        "MIAOPIC_READ_ONLY": "0", "PYTHONIOENCODING": "utf-8", "PYTHONUTF8": "1",
    }
    proc = subprocess.Popen(
        _resolve_plugin_cmd(plugin_dir, manifest),
        cwd=str(plugin_dir), stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        text=True, encoding="utf-8", env=env,
    )
    assert proc.stdin and proc.stdout and proc.stderr

    init_req = {
        "jsonrpc": "2.0", "id": 1, "method": "action.run",
        "params": {
            "pluginId": manifest["id"], "actionId": args.action, "assetIds": asset_ids,
            "placement": args.placement, "currentFolderId": None, "settings": settings, "options": {},
        },
    }
    print(f"[HOST -> PLUGIN] {json.dumps(init_req, ensure_ascii=False)}")
    proc.stdin.write(json.dumps(init_req, ensure_ascii=False) + "\n")
    proc.stdin.flush()

    final_resp = None
    for raw in proc.stdout:
        line = raw.strip()
        if not line:
            continue
        frame = json.loads(line)
        if "method" in frame and "id" not in frame:
            print(f"[NOTIFY] {frame['method']}: {json.dumps(frame.get('params'), ensure_ascii=False)}")
        elif "method" in frame and "id" in frame:
            m, p = frame["method"], frame.get("params") or {}
            print(f"[RPC CALL] #{frame['id']} {m}({json.dumps(p, ensure_ascii=False)})")
            res = _mock_rpc_reply(m, p, manifest, plugin_dir, sample_path, mock_kv, mock_meta)
            proc.stdin.write(json.dumps({"jsonrpc": "2.0", "id": frame["id"], "result": res}, ensure_ascii=False) + "\n")
            proc.stdin.flush()
        elif frame.get("id") == 1:
            final_resp = frame
            break

    proc.stdin.close()
    stderr_out = proc.stderr.read().strip()
    proc.wait(timeout=5)
    if stderr_out:
        print(f"[STDERR]\n{stderr_out}")
    print(f"[FINAL RESPONSE]\n{json.dumps(final_resp, ensure_ascii=False, indent=2)}")
    return 0 if final_resp and "error" not in final_resp else 1


def _configure_utf8_stdio() -> None:
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            try:
                stream.reconfigure(encoding="utf-8", errors="replace")
            except Exception:
                pass


def main() -> int:
    _configure_utf8_stdio()
    parser = argparse.ArgumentParser(description="MiaoPic v3 Plugin Developer CLI")
    sub = parser.add_subparsers(dest="cmd", required=True)
    specs = [
        ("init", "创建新插件脚手架", cmd_init, [
            (("dir",), {"help": "输出目录"}),
            (("--id",), {"required": True, "help": "插件唯一 ID（如 acme.my-plugin）"}),
            (("--name",), {"required": True, "help": "插件显示名称"}),
            (("--lang",), {"choices": ["python", "node", "rust"], "default": "python"}),
            (("--author",), {"default": "MiaoPic Plugin Developer"}),
        ]),
        ("validate", "校验插件清单与结构", cmd_validate, [(("dir",), {"help": "插件目录"})]),
        ("pack", "打包为 .mplugin 可导入插件包", cmd_pack, [
            (("dir",), {"help": "插件目录"}), (("-o", "--output"), {"help": "输出 .mplugin 文件路径"}),
        ]),
        ("test-rpc", "使用本地 Mock 宿主调试插件动作", cmd_test_rpc, [
            (("dir",), {"help": "插件目录"}),
            (("--action",), {"required": True, "help": "要触发的 actionId"}),
            (("--assets",), {"default": "mock_asset_1", "help": "逗号分隔的模拟素材 ID"}),
            (("--placement",), {"default": "inspector"}),
            (("--settings",), {"default": "", "help": "覆盖设置 JSON 字符串"}),
            (("--sample-image",), {"default": "", "help": "模拟素材绑定的本地真实图片路径"}),
        ]),
    ]
    for name, help_text, func, arg_defs in specs:
        p = sub.add_parser(name, help=help_text)
        for flags, kwargs in arg_defs:
            p.add_argument(*flags, **kwargs)
        p.set_defaults(func=func)

    args = parser.parse_args()
    return int(args.func(args))


if __name__ == "__main__":
    sys.exit(main())
