# MiaoPic v3 插件开发说明

> 本文档面向 MiaoPic v3 插件开发者，完整覆盖插件架构、多语言 SDK、清单契约（`manifest.json`）、全量 Host JSON-RPC 2.0 协议、打包导入流程及本地调试指南。

---

## 目录

1. [架构与安全模型](#1-架构与安全模型)
2. [5 分钟快速上手](#2-5-分钟快速上手)
3. [插件目录结构与导入方式](#3-插件目录结构与导入方式)
4. [`manifest.json` 完整规范](#4-manifestjson-完整规范)
5. [官方插件 SDK 使用指南（Python / Node.js / Rust）](#5-官方插件-sdk-使用指南python--nodejs--rust)
6. [底层 JSON-RPC 2.0 通信协议参考（跨语言）](#6-底层-json-rpc-20-通信协议参考跨语言)
7. [Omni-Bar 扩展检索字段开发](#7-omni-bar-扩展检索字段开发)
8. [开发工具 CLI（脚手架 / 校验 / 打包 / 本地联调）](#8-开发工具-cli脚手架--校验--打包--本地联调)
9. [调试、安全规范与最佳实践](#9-调试安全规范与最佳实践)
10. [常见问题（FAQ）](#10-常见问题faq)

---

## 1. 架构与安全模型

MiaoPic v3 采用 **Sidecar 独立进程隔离 + stdio NDJSON JSON-RPC 2.0** 插件架构，彻底摆脱 Electron/Node.js 内核强绑定，同时确保主界面（Qt 6 Quick + Rust）始终流畅稳定：

```text
┌────────────────────────────────────────────────────────────────────┐
│                       MiaoPic v3 桌面宿主                           │
│  Qt 6 Quick (QML) ──▶ PluginController ──▶ miaopic-ffi (C ABI)     │
│                                                  │                 │
│                                      miaopic-core::plugin::host    │
│                                        ├─ 权限矩阵校验 (manifest)   │
│                                        ├─ 只读库保护 (readOnly)     │
│                                        ├─ 超时 / 主动中止熔断       │
│                                        └─ Windows Job Object 沙箱   │
└───────────────────────────────────────┬────────────────────────────┘
                                        │ stdin / stdout (NDJSON JSON-RPC 2.0)
                                        ▼
┌────────────────────────────────────────────────────────────────────┐
│                    隔离 Sidecar 插件子进程                          │
│     Native (Rust/Go/C++)  |  Python 3  |  Node.js 18+              │
│     ├─ 读取 stdin 中的 `action.run` 请求                            │
│     ├─ 通过 stdout/stdin 双向回调宿主 RPC（绝不直连 SQLite！）        │
│     └─ 返回 `ActionRunResult` 后正常退出                            │
└────────────────────────────────────────────────────────────────────┘
```

### 核心安全红线

1. **禁止直连数据库**：插件子进程绝不接收 `library.db` 路径，所有读取、写标签/星标/分组、写扩展元数据与 KV 存储均须通过宿主权限校验的 JSON-RPC 回调完成。
2. **最小权限原则**：`manifest.json` 必须显式声明所需 `permissions`；用户在「插件管理」导入插件时会先看到完整的权限预检卡片，未声明权限的 RPC 调用会被宿主以 `ERR_PERMISSION_DENIED (-32003)` 拒绝。
3. **进程树强杀隔离**：Windows 侧通过 Job Object（`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`）托管插件进程树；一旦超时、用户点击「中止」或插件崩溃，宿主立即回收整个子进程树，绝不残留僵尸进程，也绝不拖垮主窗口。
4. **只读素材库保护**：当素材库以只读模式打开时，所有写入类 RPC 会返回 `RPC_ERR_READ_ONLY (-32004)`，环境变量 `MIAOPIC_READ_ONLY=1` 亦会提前告知插件。
5. **隔离持久化**：插件配置保存在 SQLite `plugin_kv(plugin_id, key, value_json)`，素材扩展字段保存在 `plugin_asset_meta(asset_id, plugin_id, meta_key, meta_value, num_value)`；不同插件命名空间严格隔离，清理数据或卸载时可一键归零。

---

## 2. 5 分钟快速上手

仓库已内置零依赖开发者 CLI 工具 `v3/sdk/tools/miaopic_plugin_cli.py` 与三套语言 SDK：

| 运行时 | SDK 路径 | 适用场景 |
|---|---|---|
| **Python 3.8+** | `v3/sdk/python/miaopic_sdk.py` | 零编译、AI/数据处理脚本、快速原型（单文件零外部依赖） |
| **Node.js 18+** | `v3/sdk/node/miaopic-sdk.mjs` + `.d.ts` | 前端/TS 开发者、Web API 集成（零外部依赖 ESM） |
| **Rust (Native)** | `v3/crates/miaopic-plugin-sdk` | 极致性能、免解释器独立分发（官方内置插件即基于此 SDK） |

### 第一步：生成插件脚手架

```powershell
# 生成 Python 插件脚手架（也可指定 --lang node 或 --lang rust）
python v3/sdk/tools/miaopic_plugin_cli.py init my-first-plugin `
  --id acme.hello-plugin `
  --name "我的第一个插件" `
  --lang python `
  --author "YourName"
```

### 第二步：本地校验与 Mock 宿主联调（无需启动 MiaoPic）

```powershell
# 校验 manifest.json 与入口文件
python v3/sdk/tools/miaopic_plugin_cli.py validate my-first-plugin

# 启动模拟宿主执行动作并打印完整 RPC 交互日志
python v3/sdk/tools/miaopic_plugin_cli.py test-rpc my-first-plugin `
  --action run-action `
  --assets asset_001,asset_002
```

### 第三步：打包为 `.mplugin` 并在 MiaoPic 中导入

```powershell
# 打包生成 acme.hello-plugin-v1.0.0.mplugin
python v3/sdk/tools/miaopic_plugin_cli.py pack my-first-plugin
```

打开 MiaoPic → 点击左侧导轨 **「插件管理」** 图标 → 执行以下任意一种导入方式：
- 点击弹窗右上角 **「导入插件」** → **「导入插件包 (.mplugin / .zip)...」** 选择 `.mplugin` 文件；
- 或点击 **「导入本地插件文件夹...」** 直接选择开发目录 `my-first-plugin/`；
- 或直接将 `.mplugin` / `.zip` / 插件文件夹 **拖放到「插件管理」窗口内**。

核对导入预检卡片中的名称、运行时与申请权限后，点击 **「确认导入插件」** 即可立即生效，无需重启软件！

---

## 3. 插件目录结构与导入方式

### 标准插件目录布局

```text
acme.my-plugin/
├── manifest.json          # 必需：声明式插件清单
├── plugin.py              # 入口脚本（或 index.mjs / bin/my-plugin.exe）
├── miaopic_sdk.py         # 建议随包附带单文件 SDK，确保用户环境零依赖
└── README.md              # 可选说明文档
```

### 支持的导入源与安装规则

| 导入源 | 说明 |
|---|---|
| `.mplugin` / `.zip` | 标准 ZIP 归档（支持 Stored/Deflate）；`manifest.json` 可位于压缩包根目录或唯一一层顶层目录内（如 `my-plugin/manifest.json`） |
| 插件文件夹 | 直接选择含 `manifest.json` 的目录，宿主会安全复制全部文件（自动跳过 `.git`、`__pycache__`、`.DS_Store`） |
| `manifest.json` 文件 | 选择某目录下的 `manifest.json`，宿主自动将其父目录作为插件源导入 |

- **安装目标路径**：所有导入的第三方插件均隔离安装在用户数据目录的 `plugins/<plugin.id>/` 下（可在「插件管理」右上角点击文件夹图标一键在资源管理器中打开；也可通过环境变量 `MIAOPIC_PLUGINS_DIR` 自定义）。
- **覆盖升级**：导入相同 `id` 的新版本时，预检卡片会自动显示 `v1.0.0 → v1.1.0` 升级提示；宿主采用「临时暂存目录 `.staging-*` → 二次校验 → 原子切换 + 失败自动回滚」策略，避免半安装损坏。
- **安全限制**：禁止与官方内置插件 `id` 重名；拒绝 Zip Slip（`..`、绝对路径、盘符）、拒绝符号链接、限制单包最多 2000 个文件且解压总大小不超过 128 MB。

---

## 4. `manifest.json` 完整规范

在编辑器中添加 `"$schema": "../../sdk/schema/manifest.schema.json"`（仓库路径 `v3/sdk/schema/manifest.schema.json`）即可获得完整的自动补全与静态校验。

### 4.1 顶层字段

| 字段 | 必填 | 类型 | 说明 |
|---|---|---|---|
| `id` | 是 | `string` | 全局唯一标识，正则 `^[a-z0-9][a-z0-9._-]{2,63}$`（推荐 `组织.插件名`，如 `acme.ai-tagger`） |
| `name` | 是 | `string` | 插件显示名称（1~64 字符） |
| `version` | 是 | `string` | SemVer 版本号（如 `1.0.0`、`1.2.0-beta.1`） |
| `apiVersion` | 是 | `string` | 固定为 `"1.0"` |
| `minAppVersion` | 是 | `string` | 最低宿主版本约束（如 `">=3.0.0"`） |
| `main` | 是 | `string` | 相对插件目录的入口路径（禁止绝对路径与 `..` 穿越） |
| `permissions` | 是 | `string[]` | 权限声明列表（不可重复、不可包含未注册权限） |
| `activationEvents` | 是 | `string[]` | 激活事件列表（至少 1 项，如 `["onAction:my-action"]`） |
| `runtime` | 否 | `"native" \| "python" \| "node"` | 运行时类型；省略时按 `main` 后缀自动推断（`.py`→`python`，`.js/.mjs/.cjs`→`node`，其余→`native`） |
| `args` | 否 | `string[]` | 附加命令行参数，在 `--plugin <id>` 之前传入入口 |
| `description` | 否 | `string` | 插件简介（≤ 300 字符） |
| `author` | 否 | `string` | 作者或组织名称 |
| `license` | 否 | `string` | 开源协议（如 `MIT`、`GPL-3.0`） |
| `homepage` / `repository` | 否 | `string` | 项目主页或仓库地址 |
| `timeoutMs` | 否 | `integer` | 默认动作超时上限（毫秒，范围 `1000..=120000`，默认 `15000`） |
| `metaLabels` | 否 | `Record<string, string>` | 扩展元数据键名 → 检查器中文显示名映射，如 `{ "spec.tier": "分辨率档位" }` |
| `contributes` | 否 | `object` | 扩展贡献点（`actions`、`inspectorPanels`、`settings`、`searchFields`、`formats`） |

### 4.2 权限矩阵（`permissions`）

| 权限名 | 风险级别 | 允许调用的 Host RPC / 能力 |
|---|---|---|
| `library:read` | 低（只读） | `library.getAssetDetails`、`library.queryAssets`、`library.listFolders`、`library.listTags`、`meta.listAssetMeta`、`kv.get`、`kv.list` |
| `library:write` | **高（写库）** | `library.updateAssetMeta`（星标/备注/来源/标签）、`library.assignFolders`、`library.createFolder` |
| `meta:write`（同义 `metadata:write`） | 中 | `meta.setAssetMeta`、`meta.deleteAssetMeta`（仅限写入本插件命名空间） |
| `kv:write` | 低 | `kv.set`、`kv.delete`、`kv.get`、`kv.list`（仅限本插件隔离 KV） |
| `media:process` | 中 | `media.probe`、`media.extractColors`、`media.exportImage`、`media.magickStatus`、`media.configureMagick` |
| `search:extend` | 低 | 注册 `contributes.searchFields` 至 Omni-Bar 指令检索 |
| `fs:read` | 中 | 配合 `media.*` 使用外部 `sourcePath` 参数 |
| `fs:write` | **高（写盘）** | 配合 `media.exportImage` 写出转码/缩放后的图像文件 |
| `network` | **高（联网）** | 声明插件会访问外部网络接口（导入预检卡片高亮提示用户） |
| `ui:panel` / `ui:previewer` / `clipboard` | 预留扩展 | 预留的 UI 面板/预览器/剪贴板声明权限 |

> `host.info` 无需任何权限即可调用。

### 4.3 `contributes.actions`（界面动作挂载点）

```json
"actions": [
  {
    "id": "analyze-spec",
    "title": "分析分辨率与画幅规格",
    "description": "计算像素总量、画幅比与清晰度档位",
    "icon": "sparkles",
    "placements": ["inspector", "contextMenu", "multiSelectBar", "commandPalette", "previewBar"],
    "whenExtensions": ["png", "jpg", "jpeg", "webp"],
    "selection": "any",
    "timeoutMs": 30000
  }
]
```

| `placements` 取值 | 显示位置 |
|---|---|
| `inspector` | 右侧悬浮/固定检查器的「插件扩展与元信息」区块（按当前素材后缀过滤 `whenExtensions`） |
| `contextMenu` | 画廊素材右键菜单（1~3 项直出，>3 项自动折叠到「⚡ 插件动作」子菜单；按 `selection` 与 `whenExtensions` 过滤） |
| `multiSelectBar` | 多选 ≥2 张素材时底部悬浮多选条的「插件」弹出栏 |
| `commandPalette` | 全局命令面板（快捷键 `Ctrl+P` 或 `J`）中带「插件」徽章的快捷命令 |
| `previewBar` | 全屏灯箱大图预览（Lightbox）底部栏的「⚡ 插件」入口 |

- `selection` 可选值：`"single"`（仅单选显示）、`"multiple"`（仅多选 ≥2 显示）、`"any"`（默认，不限制数量）、`"none"`（无需选中素材）。
- `whenExtensions`：小写无点扩展名数组（如 `["png", "jpg"]`）；省略表示适用于全部格式。
- **`inputs`（可选，声明式执行前参数弹窗）**：支持 `select` / `number` / `boolean` / `string` / `folder` / `saveFile` 类型，可配置 `optionLabels`、`min` / `max` / `step`、`required` 与条件可见 `visibleWhen: { "<depKey>": ["<val>"] }`；当用户从任意挂载点点击动作时，宿主自动渲染 Monolith Glass 参数弹窗并将用户填写结果通过 `params.options` 传入插件。
- **`confirmWhen`（可选，高危参数二次确认规则）**：形如 `{ field, equals, title, message, confirmButton, confirmKey }`；当表单某字段命中 `equals` 时（如 `saveMode === "overwrite"`），宿主强制切换至红色高危二次确认步骤，仅在用户再次点击确认按钮后才将 `[confirmKey]: true` 注入 `params.options` 并执行。

### 4.4 `contributes.settings`（声明式插件设置）

声明后，「插件管理」卡片会自动出现 **「设置」** 折叠面板，用户无需手写配置文件即可可视化修改并隔离保存到当前素材库的 `plugin_kv["settings"]`；每次动作执行时，宿主会自动把 **清单默认值 + 已保存值** 合并后注入 `action.run` 的 `params.settings`！

```json
"settings": [
  {
    "key": "autoTag",
    "title": "自动写入标签",
    "description": "处理完成后自动添加标签",
    "type": "boolean",
    "default": true
  },
  {
    "key": "apiKey",
    "title": "API 密钥",
    "description": "输入时自动以密码掩码隐藏",
    "type": "secret",
    "default": ""
  },
  {
    "key": "quality",
    "title": "压缩质量",
    "type": "number",
    "default": 88,
    "min": 50,
    "max": 100
  },
  {
    "key": "mode",
    "title": "处理模式",
    "type": "select",
    "options": ["fast", "balanced", "quality"],
    "default": "balanced"
  }
]
```

支持五种 `type`：`string`、`secret`（密码框）、`number`、`boolean`、`select`（需提供 `options`）。

### 4.5 `contributes.searchFields`（Omni-Bar 自定义指令）

需同时声明 `"search:extend"` 权限：

```json
"searchFields": [
  {
    "fieldKey": "MP",
    "label": "百万像素",
    "metaKey": "spec.megapixels",
    "valueType": "number",
    "supportedOps": ["=", "+", "-", "~", "!"],
    "hint": "MP+12 检索 1200 万像素以上高分辨率素材"
  }
]
```

- `fieldKey`：1~16 位字母开头的 ASCII 标识（大小写不敏感），**不可与内置保留字段冲突**（`W` / `H` / `R` / `S` / `F` / `T` / `C` / `D` / `HDR` / `META`）。
- 启用该插件后，Omni-Bar 提示浮层会自动展示该字段快捷标签，用户可直接输入 `MP+12`、`MP=8~24`、`A/MP+12 F=PNG` 组合检索，并支持保存为智能文件夹！

---

## 5. 官方插件 SDK 使用指南（Python / Node.js / Rust）

### 5.1 Python SDK（`v3/sdk/python/miaopic_sdk.py`）

零第三方依赖，直接把 `miaopic_sdk.py` 复制到插件目录与 `plugin.py` 同级即可。完整示例见 `v3/sdk/examples/resolution-tagger-python/`。

```python
from miaopic_sdk import ActionContext, ActionOutcome, MetaEntry, MiaoPlugin

plugin = MiaoPlugin()


@plugin.action("analyze-spec")
def on_analyze(ctx: ActionContext) -> ActionOutcome:
    if not ctx.asset_ids:
        return ActionOutcome.info("请先选择至少一张图片")

    auto_tag = bool(ctx.setting("autoTag", True))
    assets = ctx.host.get_asset_details(ctx.asset_ids)

    for idx, asset in enumerate(assets, start=1):
        ctx.host.report_progress(f"处理中 {idx}/{len(assets)}", idx * 100.0 / len(assets))
        w, h = asset["naturalWidth"], asset["naturalHeight"]
        mp = round((w * h) / 1_000_000.0, 2)

        ctx.host.set_asset_meta(asset["id"], [
            MetaEntry.number("spec.megapixels", mp, f"{mp:.2f} MP"),
            MetaEntry.text("spec.tier", "4K" if max(w, h) >= 3840 else "HD"),
        ])
        if auto_tag and not ctx.read_only:
            ctx.host.update_asset_meta([asset["id"]], add_tags=["已分析"])

    return (
        ActionOutcome.ok(f"已完成 {len(assets)} 项素材处理", {"count": len(assets)})
        .refresh_inspector()
        .refresh_library(auto_tag)
    )


if __name__ == "__main__":
    plugin.run()
```

### 5.2 Node.js / TypeScript SDK（`v3/sdk/node/`）

零第三方依赖 ESM（Node 18+），附带完整 TypeScript 类型声明 `miaopic-sdk.d.ts`。完整示例见 `v3/sdk/examples/aspect-inspector-node/`。

```javascript
import { ActionOutcome, MetaEntry, MiaoPlugin } from './miaopic-sdk.mjs';

const plugin = new MiaoPlugin();

plugin.action('inspect-palette', async (ctx) => {
  if (ctx.assetIds.length === 0) {
    return ActionOutcome.info('请先选择至少一张图片');
  }

  const assets = await ctx.host.getAssetDetails(ctx.assetIds);
  for (let i = 0; i < assets.length; i++) {
    const asset = assets[i];
    ctx.host.reportProgress(`分析配色 ${i + 1}/${assets.length}`, ((i + 1) * 100) / assets.length);

    const colors = asset.palettes?.length
      ? asset.palettes
      : await ctx.host.mediaExtractColors({ assetId: asset.id });

    if (colors.length > 0) {
      await ctx.host.setAssetMeta(asset.id, [
        MetaEntry.text('palette.primary', colors[0].hex),
      ]);
    }
  }

  return ActionOutcome.ok(`已提取 ${assets.length} 张素材主色调`).refreshInspector();
});

await plugin.run();
```

### 5.3 Rust SDK（`v3/crates/miaopic-plugin-sdk`）

强类型、零额外运行时、毫秒级冷启动，官方内置插件 `miaopic-plugin-sidecar` 即直接基于本 crate 构建。完整模板见 `v3/sdk/examples/rust-starter/`。

`Cargo.toml`：
```toml
[package]
name = "demo-rust-starter"
version = "1.0.0"
edition = "2021"

[dependencies]
miaopic-plugin-sdk = { path = "../../../crates/miaopic-plugin-sdk" }
serde_json = "1"
```

`src/main.rs`：
```rust
use miaopic_plugin_sdk::{ActionContext, ActionOutcome, MetaEntry, PluginApp};

fn main() {
    PluginApp::new()
        .action("compute-summary", |ctx: &mut ActionContext| {
            if ctx.asset_ids.is_empty() {
                return Ok(ActionOutcome::info("请先选择至少一张图片"));
            }
            let assets = ctx.host.get_asset_details(&ctx.asset_ids)?;
            for asset in &assets {
                let mp = (asset.natural_width as f64 * asset.natural_height as f64) / 1_000_000.0;
                ctx.host.set_asset_meta(
                    &asset.id,
                    &[MetaEntry::number("rust.megapixels", format!("{mp:.2} MP"), mp)],
                )?;
            }
            Ok(ActionOutcome::ok(format!("已处理 {} 项素材", assets.len())).refresh_inspector())
        })
        .run();
}
```

编译后将产物 `target/release/demo-rust-starter.exe` 复制到插件目录 `bin/demo-rust-starter.exe`，再执行 `miaopic_plugin_cli.py pack` 打包为 `.mplugin` 即可。

---

## 6. 底层 JSON-RPC 2.0 通信协议参考（跨语言）

若您希望使用 Go、C#、C++、Zig 等其他语言开发原生 Sidecar 插件，只需按本节规范通过标准输入输出（`stdin` / `stdout`）读写 **UTF-8 单行 NDJSON（每帧以 `\n` 结尾，单行上限 8 MB）** 即可。

> **重要**：`stdout` 专用于 JSON-RPC 协议帧，严禁向 `stdout` 打印普通调试日志！调试信息请统一输出至 `stderr`（宿主会并发排空并截取前 64 KB 作为崩溃诊断信息）。

### 6.1 宿主注入的环境变量与启动参数

宿主拉起插件进程时，工作目录设为插件根目录，末尾附加参数 `--plugin <plugin_id>`，并注入如下环境变量：

| 环境变量 | 示例值 | 说明 |
|---|---|---|
| `MIAOPIC_PLUGIN_ID` | `acme.my-plugin` | 当前插件 ID |
| `MIAOPIC_PLUGIN_DIR` | `C:\...\plugins\acme.my-plugin` | 插件安装目录绝对路径 |
| `MIAOPIC_PLUGIN_DATA_DIR` | `C:\...\plugin-data\acme.my-plugin` | 宿主为本插件分配的独立可写数据目录（放缓存/模型等） |
| `MIAOPIC_PLUGIN_API_VERSION` | `1.0` | API 契约版本 |
| `MIAOPIC_APP_VERSION` | `3.0.0` | 宿主版本号 |
| `MIAOPIC_READ_ONLY` | `0` 或 `1` | 当前素材库是否处于只读模式 |

Python 运行时还会自动注入 `PYTHONIOENCODING=utf-8`、`PYTHONUTF8=1`、`PYTHONDONTWRITEBYTECODE=1` 并以 `-u` 无缓冲模式启动。

### 6.2 Host → Plugin 初始请求（`id = 1`）

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "action.run",
  "params": {
    "pluginId": "demo.resolution-tagger",
    "actionId": "analyze-spec",
    "assetIds": ["01JABC..."],
    "placement": "inspector",
    "currentFolderId": "01JFLD...",
    "settings": { "autoTag": true, "min4kLongEdge": 3840 },
    "options": {}
  }
}
```

### 6.3 Plugin → Host 同步 RPC 方法全表（20 项）

插件在返回 `id = 1` 最终响应之前，可顺序发起任意次请求（自定义递增 `id`，如 `100, 101, ...`），每次发送一行后从 `stdin` 读取对应 `id` 的响应帧。

#### 宿主信息

| 方法名 | 所需权限 | 入参 | 返回值 |
|---|---|---|---|
| `host.info` | 无 | `{}` | `{ appVersion, apiVersion, pluginId, pluginDir, dataDir, readOnly, libraryOpen, permissions }` |

#### 素材库只读

| 方法名 | 所需权限 | 入参 | 返回值 |
|---|---|---|---|
| `library.getAssetDetails` | `library:read` | `{ assetIds: string[] }` | `AssetDetail[]`（含 `id, fileName, ext, fileHash, fileSize, naturalWidth, naturalHeight, aspectRatio, colorMode, bitDepth, iccProfile, hdrType, rating, note, sourceUrl, importedAt, mtimeMs, rootName, absPath, isOffline, tags, folders, palettes`） |
| `library.queryAssets` | `library:read` | `{ queryText?, folderId?, tagIds?, minRating?, limit?, offset? }`（`limit` 上限 500） | `{ total: number, items: AssetCard[] }` |
| `library.listFolders` | `library:read` | `{}` | 递归文件夹树 `FolderNode[]` |
| `library.listTags` | `library:read` | `{}` | `TagInfo[]`（含 `id, name, groupName, color, assetCount`） |

#### 素材库受控写入（只读库禁止）

| 方法名 | 所需权限 | 入参 | 返回值 |
|---|---|---|---|
| `library.updateAssetMeta` | `library:write` | `{ assetIds: string[], rating?, note?, sourceUrl?, addTags?, removeTags? }` | `{ updated: number }`（自动同步 FTS5 索引并标记刷新画廊） |
| `library.assignFolders` | `library:write` | `{ assetIds: string[], folderIds: string[], mode: "add" \| "replace" \| "remove" }` | `{ affected: number }` |
| `library.createFolder` | `library:write` | `{ parentId?: string, name: string }` | `{ id, parentId, name, path }` |

#### 插件素材扩展元数据（`plugin_asset_meta`，按 `pluginId` 隔离）

| 方法名 | 所需权限 | 入参 | 返回值 |
|---|---|---|---|
| `meta.setAssetMeta` | `meta:write` | `{ assetId: string, entries: [{ metaKey, metaValue, numValue }] }` | `{ written: number }` |
| `meta.listAssetMeta` | `library:read` | `{ assetId: string }` | `[{ metaKey, metaValue, numValue, updatedAt }]` |
| `meta.deleteAssetMeta` | `meta:write` | `{ assetId: string, metaKeys?: string[] }`（省略 `metaKeys` 删除该素材上本插件全部元数据） | `{ deleted: number }` |

#### 插件隔离 KV 存储（`plugin_kv`，按 `pluginId` 隔离）

| 方法名 | 所需权限 | 入参 | 返回值 |
|---|---|---|---|
| `kv.get` | `library:read` 或 `kv:write` | `{ key: string }` | 任意 JSON 值，不存在返回 `null` |
| `kv.set` | `kv:write` | `{ key: string, value: any }` | `{ ok: true }` |
| `kv.delete` | `kv:write` | `{ key: string }` | `{ deleted: boolean }` |
| `kv.list` | `library:read` 或 `kv:write` | `{}` | `[{ key, value, updatedAt }]` |

#### 宿主 Rust 媒体管线

| 方法名 | 所需权限 | 入参 | 返回值 |
|---|---|---|---|
| `media.probe` | `media:process` + (`library:read` 或 `fs:read`) | `{ assetId? , sourcePath? }` | `{ format, width, height, aspectRatio, fileSize, supportsAlpha }` |
| `media.extractColors` | `media:process` + (`library:read` 或 `fs:read`) | `{ assetId? , sourcePath? }` | `[{ rank, hex, labL, labA, labB, ratio }]` |
| `media.exportImage` | `media:process` + `fs:write` + (`library:read` 或 `fs:read`；覆盖素材库原图时另需 `library:write`) | `{ assetId?, sourcePath?, outputPath, format?: "webp"\|"jpg"\|"png"\|"bmp"\|"tiff"\|"gif"\|"avif"\|"heic"\|"jxl"\|"ico", quality?: 1..100, lossless?: bool, maxEdge?: u32, hdrToSdr?: bool, toneMap?: "auto"\|"agx"\|"bt2390"\|"aces"\|"reinhard"\|"clamp", exposureEv?: -4..4, backgroundHex?: "#FFFFFF", overwriteOriginal?: bool, overwriteConfirmed?: bool }` | `{ outputPath, width, height, bytes, format, hdrConverted, sourceHdrKind, toneMapUsed, overwritten, removedOriginalPath }` |
| `media.magickStatus` | `media:process` | `{}` | `{ available, binPath, source, configDir, maxConcurrency }` |
| `media.configureMagick` | `media:process` | `{ userPath?, maxConcurrency? }` | 同 `media.magickStatus` |

### 6.4 单向通知帧（无 `id`，宿主不回复）

```json
{"jsonrpc":"2.0","method":"host.progress","params":{"percent":45.0,"message":"正在分析第 9/20 张..."}}
{"jsonrpc":"2.0","method":"host.log","params":{"level":"info","message":"loaded preset"}}
```

### 6.5 Plugin → Host 最终响应（`id = 1`）

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "result": {
    "ok": true,
    "summary": "已分析 12 项素材并写入扩展属性",
    "details": { "processed": 12 },
    "refreshInspector": true,
    "refreshLibrary": false,
    "toastTone": "success"
  }
}
```

- `refreshInspector`：为 `true` 时刷新右侧检查器插件元数据区（若本次执行中调用过 `meta.setAssetMeta`/`meta.deleteAssetMeta`，宿主也会自动置 `true`）。
- `refreshLibrary`：为 `true` 时刷新主画廊、文件夹树、标签与检查器详情（若调用过 `library.updateAssetMeta`/`library.assignFolders`/`library.createFolder`，宿主也会自动置 `true`）。
- `toastTone`：可选 `"success"` | `"info"` | `"warning"` | `"error"`，控制宿主顶部 Toast 提示样式。

### 6.6 标准错误码对照表

| 错误码 | 常量 | 含义 |
|---|---|---|
| `-32700` | `RPC_ERR_PARSE` | JSON 语法解析失败 |
| `-32600` | `RPC_ERR_INVALID_REQUEST` | 非法 JSON-RPC 帧 |
| `-32601` | `RPC_ERR_METHOD_NOT_FOUND` | 未知的 RPC 方法或未注册的 actionId |
| `-32602` | `RPC_ERR_INVALID_PARAMS` | 参数缺失或类型不匹配 |
| `-32603` | `RPC_ERR_INTERNAL` | 宿主内部或 SQLite 执行异常 |
| `-32003` | `RPC_ERR_PERMISSION_DENIED` | 插件未在 `manifest.json` 中声明所需权限 |
| `-32004` | `RPC_ERR_READ_ONLY` | 素材库处于只读模式，拒绝写操作 |
| `-32005` | `RPC_ERR_CANCELLED` | 动作被用户中止 |
| `-32006` | `RPC_ERR_NOT_FOUND` | 目标素材/资源不存在 |
| `-32007` | `RPC_ERR_IO` | 本地文件读取/写出失败或卷离线 |

---

## 7. Omni-Bar 扩展检索字段开发

插件写入 `plugin_asset_meta` 的任意字段均立即可被 Omni-Bar 检索：

1. **通用 `META:` 语法（零配置开箱即用）**：
   - 文本模糊匹配：`META:ai.model=sdxl`、`META:ai.model=sdxl,flux`（逗号表示 OR）、`META:ai.model!sd15`（排除）
   - 数值比较与区间（依赖写入时的 `numValue`）：`META:ai.steps+20`、`META:exif.iso=800~3200`
2. **注册短指令字段（`contributes.searchFields`）**：
   - 在 `manifest.json` 中添加 `"search:extend"` 权限与 `contributes.searchFields`；
   - 宿主启用该插件后自动将其注册到 Omni-Bar 词法器与提示浮层；
   - 用户可直接敲入 `MODEL=sdxl STEPS+25` 或 `MP+12` 进行秒级索引检索（命中 `idx_plugin_meta_lookup` / `idx_plugin_meta_num`）。

---

## 8. 开发工具 CLI（脚手架 / 校验 / 打包 / 本地联调）

`v3/sdk/tools/miaopic_plugin_cli.py` 无需安装任何第三方 Python 包：

```powershell
# 1. 创建脚手架（支持 python / node / rust）
python v3/sdk/tools/miaopic_plugin_cli.py init ./my-plugin --id acme.demo --name "示例插件" --lang python

# 2. 校验 manifest.json 与入口文件
python v3/sdk/tools/miaopic_plugin_cli.py validate ./my-plugin

# 3. 打包为标准 .mplugin 文件（默认输出至父目录 <id>-v<version>.mplugin）
python v3/sdk/tools/miaopic_plugin_cli.py pack ./my-plugin -o ./dist/acme.demo.mplugin

# 4. 本地 Mock 宿主调试（可指定自定义设置与真实样本图片路径）
python v3/sdk/tools/miaopic_plugin_cli.py test-rpc ./my-plugin `
  --action run-action `
  --assets asset1,asset2 `
  --settings '{"prefix":"Test"}' `
  --sample-image v3/test-fixtures/test.png
```

---

## 9. 调试、安全规范与最佳实践

1. **正确处理空选区与离线素材**：
   - 从命令面板或「插件管理」面板点击动作时，`assetIds` 可能为空，插件应友好返回 `ActionOutcome.info("请先选择至少一张图片")` 而非抛出异常。
   - 遍历素材前检查 `asset.isOffline` 与磁盘文件是否存在，跳过离线卷素材并在 `summary` 中汇报跳过数。
2. **兼顾只读素材库**：
   - 当 `ctx.read_only` 为 `True` 时跳过 `kv.set` / `library.updateAssetMeta` 等写操作，或给出明确提示。
3. **合理配置 `timeoutMs` 与分批处理**：
   - 默认单次动作超时为 15 秒；批量调用网络 AI API 或重型计算时，可在 `manifest.json` 顶层或单个 action 上配置 `timeoutMs`（最高 120000 ms），并在循环中定期发送 `host.progress` 通知。
4. **随包内嵌单文件 SDK**：
   - Python 插件建议将 `miaopic_sdk.py`、Node.js 插件建议将 `miaopic-sdk.mjs` 直接放进插件目录随 `.mplugin` 一起打包，避免终端用户手动配置依赖路径。
5. **自定义 `metaLabels`**：
   - 写入 `plugin_asset_meta` 时推荐使用 `<模块>.<字段>` 命名规范（如 `spec.megapixels`），并在 `manifest.json` 的 `metaLabels` 中提供可读中文标题，右侧检查器会自动美化展示。
6. **避免污染 `stdout`**：
   - 严禁在插件代码中直接调用 `print(...)` / `console.log(...)` / `println!(...)`；如需打印调试日志，请写往 `sys.stderr` / `console.error` / `eprintln!`。

---

## 10. 常见问题（FAQ）

**Q1：导入 Python 或 Node.js 插件后卡片显示「缺少组件」？**
- 鼠标查看卡片中的橙色 `未就绪：` 诊断提示：若提示未检测到解释器，请确认目标机器已安装 Python 3（且已加入系统 `PATH`，或设置环境变量 `MIAOPIC_PYTHON` 指向 `python.exe`）或 Node.js 18+；若希望终端用户零环境依赖，推荐使用 Rust SDK 编译为原生 `.exe` 分发。

**Q2：插件报错 `返回非法 JSON-RPC 帧`？**
- 99% 是因为插件或第三方库向 `stdout` 输出了非 JSON 文本（例如 `print("debug")` 或库警告信息）。请把所有日志重定向至 `stderr`。

**Q3：为什么导入提示与官方插件 ID 冲突？**
- 为防止第三方包劫持内置 EXIF/AI 与 ImageMagick 插件，宿主禁止使用与官方插件相同的 `id`。请为第三方插件采用独立的反向域名或组织前缀（如 `yourname.my-tool`）。

**Q4：卸载第三方插件会删除本地素材图片吗？**
- 绝对不会。卸载仅删除用户插件目录中的 `<plugin.id>/` 文件夹，并清理当前素材库 `plugin_kv` 与 `plugin_asset_meta` 表中属于该插件的隔离记录，绝不触碰原图文件。
