# MiaoPic v2 (Qt 6 Quick + Rust)

本目录存放从 v1 (Electron) 抽离出的**架构无关、可直接复用的核心资产**，作为 Qt 6 Quick (QML) + Rust 新架构的起点。

## 开发文档与规划

- [AGENTS.md](AGENTS.md)：v2 工程规范、技术栈锁定与架构红线
- [docs/v2-architecture.md](docs/v2-architecture.md)：薄 C++20 Shell + `miaopic-ffi` (`cdylib`) 桥接设计与目录规划
- [docs/v2-roadmap.md](docs/v2-roadmap.md)：Phase 0 ~ Phase 2 分步骤垂直切片实施计划

## 目录结构

- `crates/miaopic-core/`：纯 Rust 核心引擎（已剥离 `napi` / Node 依赖），包含 `db` / `media` / `search` / `board` / `import` / `sync` / `eagle` / `watcher` / `layout` / `color` 全部业务模块、内置 ICC 色彩配置文件（`assets/icc/`）及验证示例（`examples/`）
- `crates/installer/`：纯 Rust 自绘 Windows 安装与卸载程序（可直接复用于 Qt 6 打包产物）
- `schema.sql`：SQLite 数据库基线 Schema（`miaopic-core/src/db/migrate.rs` 通过相对路径编译期嵌入）
- `assets/imagemagick/policy.xml`：ImageMagick Tier 2 安全沙箱策略配置
- `docs/`：架构无关的核心设计文档（产品总规范、PSD 原生解码、ImageMagick Tier 2、格式边界表、第三方许可、Windows 构建链说明）
- `test-fixtures/`：真实图片 / CMYK & 16-bit PSD 测试样本

## 说明

- 仓库根目录的 `.cargo/config.toml` 已保留（Windows `clang-cl` + `llvm-lib` 工具链配置），在 `v2-qt/` 下运行 `cargo` 会自动继承生效。
- 旧版 Electron + Vue 3 工程已完整归档至 `../archive/v1-electron/`。

## 字体与开源许可

- 内置 UI 字体采用 **Noto Sans SC (思源黑体可变字体 VF)**，遵循 **SIL Open Font License 1.1** 协议，完整许可证文本见 [assets/fonts/OFL.txt](assets/fonts/OFL.txt)。
- 可使用 [scripts/subset_noto_vf.py](scripts/subset_noto_vf.py) 按需生成桌面端精简字集（`NotoSansSC-VF-Subset.ttf`）。
