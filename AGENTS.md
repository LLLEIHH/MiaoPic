# AGENTS.md — MiaoPic v2 (Qt 6 Quick + Rust) AI 开发工程规范

本文件面向参与 **MiaoPic v2** 开发的 AI 编程代理与工程师。在编写任何代码前，请先阅读本文件、[v2-architecture.md](docs/v2-architecture.md)、[v2-roadmap.md](docs/v2-roadmap.md) 与 [schema.sql](schema.sql)。

---

## 一、 技术栈与版本锁定（严禁擅自更换）

### 桌面 UI 与薄宿主层 (`v2-qt/apps/desktop-qt`)
- **UI 框架**：**Qt 6 Quick (QML)**（Qt 6.8 LTS 优先，RHI 硬件加速：Windows D3D11/D3D12、macOS Metal、Linux Vulkan）
- **QML 规范**：Qt 6 强类型绑定、`qt_add_qml_module`、`QML_ELEMENT`、`pragma ComponentBehavior: Bound`、无隐式上下文属性（严禁在 QML 中用 `setContextProperty` 注入散乱全局变量，统一走 `QML_SINGLETON` 或显式属性注入）
- **宿主语言**：**薄 C++20 Shell**（仅承担 ViewModel、模型适配 `QAbstractListModel`、`QQuickAsyncImageProvider`、自定义 `QQuickItem` 渲染节点、窗口/拖拽/剪贴板系统集成；**严禁在 C++ 中编写 SQL、图像解码、分词检索、布局算法或同步业务逻辑**）
- **构建系统**：CMake (≥ 3.24) + Ninja + MSVC（Windows 侧 Qt 官方 ABI 为 `win64_msvc2022_64`）

### Rust 核心与桥接层 (`v2-qt/crates/`)
- **`miaopic-core`**（纯 Rust `rlib`，零 UI/FFI 依赖）：复用自 v1 的全部业务模块（`db`、`media`、`color`、`search`、`layout`、`board`、`eagle`、`import`、`watcher`、`sync`）
- **`miaopic-text`**（纯 Rust `rlib`，Step 1.1b）：基于 `memmap2` + `parley` + `skrifa` + `zeno` + `etagere` 的双可变字体排版、光栅化与 `R8` 字形图集引擎（详参 [docs/v2-font-rendering.md](docs/v2-font-rendering.md)）
- **`miaopic-ffi`**（薄桥接层 `cdylib`）：采用 **稳定 C ABI + `cbindgen`** 暴露给 C++ Shell（含布局、图像、字体图集零拷贝切片与异步回调）
  - **为什么不用 `cxx-qt` 强绑整个构建**：Windows 下 `miaopic-core` 依赖 `clang-cl` + `llvm-lib`（见 [docs/BUILD.md](docs/BUILD.md)），而 Qt 6 官方包使用 MSVC `cl.exe`。薄 C++ Shell + `miaopic-ffi` 动态/静态库可将两套工具链彻底隔离，避免 `moc` + `cxx-qt-build` + `clang-cl` 混编冲突，并零滞后使用 Qt 6 原生 `QQuickItem` / `QSGNode` / `QQuickAsyncImageProvider`。
- **`installer`**（纯 Rust）：沿用自绘无边框 Windows 安装与卸载器，打包 `windeployqt` 裁剪后的运行时载荷。

---

## 二、 绝对架构红线（违反即视为 Bug）

1. **业务单一事实来源在 Rust**：
   - 数据库读写（SQLite + FTS5）、图片解码与缓存、CIELAB 主色提取、Omni-Bar 分词与检索、瀑布流坐标计算、白板持久化与撤销快照、目录监听与离线卷检测，**100% 归属 `miaopic-core`**。
   - C++ 与 QML 只能作为只读视图模型与交互转发层，绝不允许在 C++ 里直接操作 SQLite 或自行计算瀑布流排版坐标。
2. **严禁阻塞 Qt GUI 主线程**：
   - 所有耗时操作（SQLite 查询、批量导入、缩略图/预览图解码、目录扫描、布局计算）必须在 Rust `tokio` / `rayon` 线程池或 Qt 后台线程池执行；完成后通过 `QMetaObject::invokeMethod(..., Qt::QueuedConnection)` 安全切回 GUI 线程更新 Model / 触发 Signal。
3. **零 Base64 / 零冗余编解码出图**：
   - 缩略图与预览图统一通过自定义 **`QQuickAsyncImageProvider`**（`image://miaopic-thumb/<libId>/<hash>`、`image://miaopic-preview/<libId>/<assetId>`）异步加载。
   - 优先由 Rust 解码出 RGBA/RGB 像素或直读 SSD 缓存后构造 `QImage` 交给 Scene Graph 上传 GPU 纹理，杜绝 IPC 序列化或伪 HTTP 协议开销。
4. **确定性虚拟瀑布流铁律**：
   - 卡片逻辑坐标 `(itemIndex, x, y, w, h)` 仍严格由 `miaopic-core::layout` 一次性输出 20B/项紧凑结构（共享内存只读视图，零拷贝给 C++）。
   - 卡片底栏锁死固定像素高度；缺失宽高比的素材按 `1:1` 锁死占位；滚动画廊期间禁止任何基于图片加载完成后的反向布局回测。
   - 视口裁剪与命中测试在 C++ 侧基于逻辑坐标二分/空间索引完成（复刻 v1 `LayoutIndex`），只实例化或挂载视口及缓冲区内的可见卡片。
5. **0 饱和度纯中性灰视觉铁律**：
   - 暗黑主题所有背景灰阶严格限定为纯中性灰 Token（`#121212` 主画布 / `#181818` 侧栏与顶栏 / `#202020` 卡片与悬浮容器 / `#242424` 悬停与浮层 / `#2E2E2E` 细描边），**严禁引入偏蓝/偏紫冷灰**（杜绝 `slate` / `zinc` 色偏），确保不影响设计师校色。
   - 所有颜色、圆角、字号、间距必须集中在 `Theme.qml` 单例中定义，禁止在业务 QML 文件中散落硬编码色值。
6. **字体渲染与 Windows 高分屏一致性**：
   - 全局主字体统一为 **`MiSansVF.ttf`**，放置于 `v2-qt/assets/fonts/`，运行期经 `memmap2` 零拷贝按需映射（**严禁 `include_bytes!` 全量编入二进制**），并附带系统符号字体末级兜底杜绝生僻符号缺字。
   - 展示性 UI 文本统一采用自研 **`MText`**（Rust `parley + skrifa + zeno + etagere` → Qt 6 Scene Graph `QRhiTexture::R8` + 静态 `Nearest` 采样 + `wght` 轴暗色光学补偿，详参 [docs/v2-font-rendering.md](docs/v2-font-rendering.md)），彻底绕过 Windows GDI/ClearType 彩边；需中文 IME 组合态的可编辑输入框（`Omni-Bar` / 标签 / 备注）保留原生 Qt `TextInput`/`TextEdit` 并统一注册 `MiSans VF` 杜绝宋体回退。
   - 保持 `Qt::HighDpiScaleFactorRoundingPolicy::PassThrough`，所有自定义绘制与坐标严格按 `effectiveDevicePixelRatio()` 做物理像素对齐，支持 100%/125%/150%/200% 多屏异构 DPI 拖动热切换。
7. **数据库写权限唯一独占**：
   - 第三方插件（无论 Sidecar RPC 还是嵌入式运行时）绝不可直接读写 `library.db`，所有变更必须经宿主权限校验后交由 `miaopic-core` 单写入口执行。
8. **单文件复杂度与零警告控制**：
   - 单个 `.rs` / `.cpp` / `.h` / `.qml` 文件原则上不超过 **400 行**，超限时按职责拆分。
   - Rust 侧维持 `#![deny(clippy::all)]`；C++ 侧开启 `/W4`；QML 侧开启 `qmllint` 静态检查。

---

## 三、 核心状态机与生命周期约束（继承自 v1）

1. **素材库打开 / 切换 / 关闭**：
   - 打开前必须经 `miaopic-core::db::sync_safety` 检查 `.miaopic-lock`，冲突返回 `ERR_DB_LOCKED` 交由 QML 弹窗决策（只读 / 强制接管）。
   - 切换或退出应用（`QCoreApplication::aboutToQuit`）必须按序执行：取消导入与预热令牌 → 停止 `notify` 目录监听 → `PRAGMA wal_checkpoint(TRUNCATE)` → 释放 `.miaopic-lock` → 清空 C++ ViewModel 与图像缓存。
2. **离线卷保护**：
   - 索引根目录不可达时仅标记 `is_offline = 1` 并向 QML 返回离线状态，**绝不删除元数据**；支持一键 Relocate Root。
3. **批量导入取消语义**：
   - 通过 `Arc<AtomicBool>` 取消未处理文件，**已提交批次（每 200 条）绝不回滚**；进度回调节流 100ms 推送到 QML。
4. **删除安全语义**：
   - 主画廊默认仅执行软删除（`trash`，`is_trashed = 1`），回收站内二次确认才允许 `index_only` / `permanent`。

---

## 四、 Git 提交约束

- **禁止自动提交**：完成代码、配置或文档修改并通过构建/测试验证后，**不要自动执行 `git add` 或 `git commit`**，也**不要执行 `git push`**。
- **仅按需提交**：仅在用户明确要求提交时，才执行暂存与提交操作；提交前确认仅包含本次任务相关的精确文件，不使用 `git add -A` 或 `git add .`。
- **交付说明**：完成修改后，只需向用户汇报修改的文件清单与验证结果，保留工作区未提交状态供用户自行审阅或决定何时提交。
