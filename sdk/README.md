# MiaoPic v3 Plugin SDK

本目录包含 MiaoPic v3 官方插件开发套件（Sidecar stdio NDJSON JSON-RPC 2.0）：

- **`schema/manifest.schema.json`**：`manifest.json` 完整 JSON Schema（Draft 2020-12）
- **`python/miaopic_sdk.py`**：零依赖 Python 3.8+ 官方单文件 SDK
- **`node/`**：零依赖 Node.js 18+ ESM SDK（`miaopic-sdk.mjs`）与 TypeScript 类型声明（`miaopic-sdk.d.ts`）
- **`../crates/miaopic-plugin-sdk/`**：官方 Rust 原生插件 SDK crate
- **`tools/miaopic_plugin_cli.py`**：插件脚手架、清单校验、`.mplugin` 打包与本地 Mock RPC 调试 CLI
- **`examples/`**：三个完整可运行的示例插件
  - `examples/resolution-tagger-python/`：Python 示例（分辨率规格分析、声明式设置、自动打标、Omni-Bar `MP+` 字段）
  - `examples/aspect-inspector-node/`：Node.js 示例（调用宿主 Rust 媒体管线提取主色调与像素密度）
  - `examples/rust-starter/`：Rust 原生插件模板

完整开发文档请参阅 **[docs/plugin-development.md](../docs/plugin-development.md)**。
