# MiaoPic 插件商店仓库配置与发布指南（`LLLEIHH/MiaoPic-Plugins`）

MiaoPic 内置插件商店采用 **「静态索引 JSON + GitHub Releases 托管 `.mplugin` 包」** 零后端架构，并在客户端严格锁定仅信任仓库 `LLLEIHH/MiaoPic-Plugins`。

## 1. 客户端安全约束（已固化于 Rust FFI 层）

- **索引地址**：固定拉取 `https://raw.githubusercontent.com/LLLEIHH/MiaoPic-Plugins/main/registry.json`（自动复用用户在「设置 → 关于/更新」中选择的下载源：自动 / 国内镜像加速 / GitHub 官方直连，并带有本地离线缓存降级）。
- **下载地址白名单**：仅允许
  ```text
  https://github.com/LLLEIHH/MiaoPic-Plugins/releases/download/<tag>/<file>.mplugin
  ```
  任何其他仓库、非 HTTPS、路径穿越、查询参数或非 `.mplugin` 后缀均会被直接拦截。
- **端到端防篡改校验**：
  1. 强制校验 `registry.json` 中的 64 位 `sha256`、`size` 及 ZIP 文件头魔数；
  2. 下载后调用 `inspect_plugin_source` 读取包内真实 `manifest.json`，强核对 `id`、`version` 与 `permissions` 集合必须与 `registry.json` 完全一致；
  3. 禁止覆盖随安装包内置的 `plugins-official/` 插件 ID；
  4. 最终经 `install_plugin` 走 `.staging` 暂存与 `.backup` 原子替换落盘。

## 2. 新仓库推荐目录结构

在 GitHub 创建仓库 `LLLEIHH/MiaoPic-Plugins`（默认分支 `main`）：

```text
LLLEIHH/MiaoPic-Plugins/
├── registry.json                      # 商店总索引（客户端直接拉取该文件）
├── .github/
│   └── workflows/
│       └── validate-registry.yml      # 可选：Push/PR 自动校验 JSON 与 SHA-256
└── README.md
```

## 3. `registry.json` 格式示例

```json
{
  "schemaVersion": 1,
  "updatedAt": "2027-01-01T08:00:00Z",
  "plugins": [
    {
      "id": "miaopic.library-converter",
      "name": "素材库转换器",
      "summary": "将 Eagle 素材库一键转换为 MiaoPic 托管库或索引库",
      "description": "将 Eagle 素材库一键转换为 MiaoPic 托管库或索引库，完整保留全部文件夹层级与一图多文件夹引用关系。",
      "author": "MiaoPic 官方",
      "official": true,
      "kind": "sidecar",
      "category": "import-export",
      "tags": ["Eagle", "导入", "迁移"],
      "icon": "import",
      "runtime": "native",
      "license": "GPL-3.0",
      "homepage": "https://github.com/LLLEIHH/MiaoPic-Plugins",
      "repository": "https://github.com/LLLEIHH/MiaoPic-Plugins",
      "apiVersion": "1.0",
      "minAppVersion": ">=1.0.2",
      "permissions": ["fs:read", "fs:write", "library:write"],
      "latest": {
        "version": "1.0.0",
        "publishedAt": "2027-01-01T08:00:00Z",
        "changelog": "首次上架插件商店，支持 Eagle 素材库转换为托管库与索引库",
        "packages": {
          "win-x64": {
            "url": "https://github.com/LLLEIHH/MiaoPic-Plugins/releases/download/miaopic.library-converter-v1.0.0/miaopic.library-converter-v1.0.0-win-x64.mplugin",
            "sha256": "<64位小写SHA-256>",
            "size": 1234567
          }
        }
      }
    }
  ]
}
```

字段说明：
- `kind`：当前固定为 `"sidecar"`（仅支持 Sidecar `.mplugin` 插件）。
- `category`：推荐取值 `import-export`（导入迁移）、`ai` / `metadata`（元信息 / AI）、`workflow` / `utility`（效率工具）。
- `packages`：支持平台键 `win-x64` / `win-arm64` / `macos-arm64` / `macos-x64` / `linux-x64` / `linux-arm64`；纯 Python / Node.js 跨平台脚本插件可使用 `"any"`。
- `permissions`：必须与 `.mplugin` 内部 `manifest.json` 声明的权限集合完全一致，否则客户端校验会中止安装。

## 4. 一键打包并生成 `registry.json` 的发布流程

以发布 `miaopic.library-converter` 为例：

1. 在 MiaoPic 主仓库打包 `.mplugin`：
   ```powershell
   .\scripts\package-plugin-library-converter.ps1
   ```
2. 在 `LLLEIHH/MiaoPic-Plugins` 创建 Release（例如 Tag：`miaopic.library-converter-v1.0.0`），上传 `dist\plugins\miaopic.library-converter-v1.0.0-win-x64.mplugin` 及 `.sha256`。
3. 生成或更新 `registry.json`：
   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\generate-plugin-store-registry.ps1 `
       -PackagePath .\dist\plugins\miaopic.library-converter-v1.0.0-win-x64.mplugin `
       -ReleaseTag miaopic.library-converter-v1.0.0 `
       -Platform win-x64 `
       -Category import-export `
       -Icon import `
       -Tags "Eagle,导入,迁移" `
       -Official `
       -Changelog "首次发布，支持 Eagle 素材库一键转换为 MiaoPic 托管库或索引库" `
       -OutputPath .\dist\plugins\registry.json
   ```
4. 将生成的 `registry.json` 推送到 `LLLEIHH/MiaoPic-Plugins` 的 `main` 分支根目录，打开 MiaoPic「插件管理 → 插件商店」点击刷新即可一键下载安装。
