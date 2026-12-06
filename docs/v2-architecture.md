# MiaoPic v2 架构与跨层桥接设计 (`docs/v2-architecture.md`)

本文档定义 **Qt 6 Quick (QML) + 薄 C++20 Shell + Rust (`miaopic-core`)** 的整体分层、目录规划、桥接协议、Windows 混合工具链隔离方案、关键性能管线及插件架构演进方案。

---

## 一、 总体分层架构

```text
┌──────────────────────────────────────────────────────────────────────┐
│  QML UI 层 (Qt 6 Quick / RHI: D3D11·D3D12 / Metal / Vulkan)          │
│  Theme.qml · MainWindow · OmniBar · MasonryView · BoardView ·        │
│  LightboxOverlay · BottomDock · AssetInspector · Modals              │
├──────────────────────────────────────────────────────────────────────┤
│  薄 C++20 Shell 层 (CMake + MSVC, 无业务逻辑)                         │
│  ├─ Controllers / ViewModels (QML_ELEMENT / QML_SINGLETON)           │
│  ├─ Models (AssetLayoutModel, FolderTreeModel, TagModel, BoardModel) │
│  ├─ Image Providers (ThumbImageProvider, PreviewImageProvider)       │
│  ├─ Custom Scene Graph Items (MasonryViewportItem / RustTextItem /   │
│  │                             BoardCanvasItem)                      │
│  ├─ RHI Rendering (GlyphAtlasManager / SGGlyphMaterial / .qsb)       │
│  └─ OS Integration (Frameless DWM, QDrag, QClipboard, FileDialog)    │
├─────────────────────── FFI 稳定边界 (miaopic-ffi) ────────────────────┤
│  Rust 桥接层 (crates/miaopic-ffi, cdylib + cbindgen)                  │
│  ├─ 全局 Tokio Runtime & AppEngine 上下文句柄                         │
│  ├─ 命令转发 (同步快速查询 / 异步任务句柄 + 线程安全回调指针)           │
│  └─ 零拷贝缓冲区暴露 (20B布局数组 / RGBA像素 / R8字形图集与顶点流)     │
├──────────────────────────────────────────────────────────────────────┤
│  Rust 核心引擎层                                                      │
│  ├─ crates/miaopic-core (rlib): db · media · color · search ·        │
│  │   layout · board · eagle · import · watcher · sync                │
│  └─ crates/miaopic-text (rlib): memmap2 · parley · skrifa · zeno ·   │
│      etagere (双 VF 排版、3 档 DPI 路由、R8 字形图集与脏矩形队列)      │
└──────────────────────────────────────────────────────────────────────┘
```

与 v1（`Vue ↔ Preload ↔ Electron IPC ↔ Main Node ↔ NAPI ↔ Rust`）相比：
- **砍掉整整两层跨进程/跨运行时序列化**；
- **砍掉 Chromium 多进程底座与自定义 HTTP 流式协议栈**；
- **Rust 核心逻辑 100% 复用**。

---

## 二、 目标目录规划 (`v2-qt/`)

```text
v2-qt/
├── AGENTS.md                        # v2 开发规范与工程红线
├── Cargo.toml                       # (Step 0.1 新建) Rust Workspace: miaopic-core, miaopic-ffi, installer
├── CMakeLists.txt                   # (Step 0.1 新建) 顶层 CMake，编排 Qt 6 应用与 Rust 产物链接
├── CMakePresets.json                # (Step 0.1 新建) Windows MSVC + Ninja 标准预设
├── schema.sql                       # SQLite 基线 Schema（已就位）
├── assets/
│   ├── fonts/                       # JetBrainsMono-Variable.ttf + MiSans-VF.ttf (运行期 mmap)
│   ├── icons/                       # 线性 SVG 图标（Lucide 风格）
│   └── imagemagick/policy.xml       # Tier 2 安全沙箱配置（已就位）
├── crates/
│   ├── miaopic-core/                # 纯 Rust 核心业务引擎（已就位，已剥离 napi）
│   ├── miaopic-text/                # (Step 1.1b) Rust 双 VF 排版、光栅化与 R8 字形图集引擎
│   ├── miaopic-ffi/                 # Rust -> C++ 桥接层（cdylib + cbindgen 头文件）
│   └── installer/                   # 纯 Rust 自绘 Windows 安装器（已就位）
├── apps/
│   └── desktop-qt/                  # Qt 6 Quick 桌面应用
│       ├── CMakeLists.txt
│       ├── shaders/                 # (Step 1.1b) GLSL 440 着色器 (glyph.vert / glyph.frag -> qsb)
│       ├── src/
│       │   ├── main.cpp             # 启动、DPI、字体注册、QML 引擎初始化
│       │   ├── bridge/              # 封装 miaopic-ffi 的 C++ RAII 句柄与异步派发器
│       │   ├── controllers/         # AppShellController, LibraryController, SearchController...
│       │   ├── models/              # FolderTreeModel, TagListModel, SmartFolderModel...
│       │   ├── providers/           # ThumbImageProvider, PreviewImageProvider (QQuickAsyncImageProvider)
│       │   ├── rendering/           # (Step 1.1b) GlyphAtlasManager, SGGlyphMaterial, SGGlyphNode
│       │   ├── items/               # MasonryViewportItem / RustTextItem (MText) / BoardCanvasItem
│       │   └── platform/            # Windows 无边框 DWM 阴影/热区、QDrag 拖出原图、剪贴板
│       ├── qml/
│       │   ├── theme/               # Theme.qml (纯中性灰 Token), Icons.qml, Fonts.qml
│       │   ├── components/          # 基础极简控件（Button, Input, Pill, ScrollBar, Modal, Toast）
│       │   ├── panels/              # Sidebar, OmniBar, BottomDock, AssetInspector, MultiSelectBar
│       │   ├── views/               # GalleryView, LightboxOverlay, BoardView, EmptyState
│       │   └── Main.qml             # 主窗口骨架
│       └── tests/                   # Qt Test / QuickTest 自动化测试
├── docs/                            # 架构、路线图、解码规范、构建说明
└── test-fixtures/                   # 真实媒体测试样本（已就位）
```

---

## 三、 桥接设计与 Windows 混合工具链隔离（核心决策）

### 1. 为什么选「薄 C++ Shell + `miaopic-ffi` (`cdylib`)」而非 `cxx-qt`
- **工具链现实**：`miaopic-core` 依赖 `rusqlite (bundled)` 与 `libwebp-sys`，在 Windows 下已固化为 `clang-cl` + `llvm-lib`（见仓库根目录 `.cargo/config.toml` 与 [BUILD.md](BUILD.md)）；而 Qt 6 Windows 官方二进制由 MSVC `cl.exe` 编译。
- **隔离边界**：将 `miaopic-ffi` 编译为标准 Windows **`cdylib`**（生成 `miaopic_ffi.dll` + `miaopic_ffi.dll.lib`）并通过 `cbindgen` 自动生成 `miaopic_ffi.h`（配合少量 C++ 包装类做 RAII 与 `std::string`/`QString` 转换）。
  - Rust 侧完全走 `cargo build`（继承 `.cargo/config.toml` 的 `clang-cl`），无需了解 Qt 头文件或 `moc`；
  - C++ 侧完全走 `cmake --preset windows-msvc`（标准 MSVC + Ninja + Qt 6 `automoc`/`qmlcachegen`），只链接 `miaopic_ffi.dll.lib`；
  - 两套工具链在 **C ABI 边界完全解耦**，增量编译极快（改 QML 无需重编 Rust，改 Rust 只需重编 `miaopic-ffi`）。

### 2. 跨边界数据与异步模式规范
1. **错误传递**：保留 v1 的 13 个稳定错误码（`ERR_DB_LOCKED`、`ERR_VOLUME_OFFLINE` 等），通过统一结构 `MiaoFfiResult { code, message }` 返回，严禁 Rust panic 越过 FFI 边界（入口统一 `std::panic::catch_unwind`）。
2. **结构化 DTO**：中小体量结构化请求/响应（如库信息、文件夹树、标签列表、搜索结果元数据、白板节点 Patch）可采用 **JSON UTF-8 字节串**（`serde_json` ↔ `QJsonDocument` / C++ struct），极大降低 FFI 样板代码维护量；性能热路径走**二进制零拷贝**。
3. **三大性能热路径（禁止走 JSON）**：
   - **瀑布流布局骨架**：Rust 侧维护布局句柄 `LayoutHandle`，直接暴露 `const uint8_t* ptr, size_t len`（保持 20B/项：`u32 itemIndex + f32 x, y, w, h`），C++ 直接读取并做 O(log N) 视口查询。
   - **缩略图 / 预览图像素**：`QQuickAsyncImageProvider` 后台线程调用 `miaopic_ffi_resolve_thumb` / `miaopic_ffi_decode_preview`，拿到缓存文件路径或解码后的 RGBA 缓冲，构造 `QImage` 直接返回给 Qt Scene Graph。
   - **自研双 VF 字体图集与顶点流（Step 1.1b）**：Rust 侧 `miaopic-text` 通过 `memmap2 + parley + skrifa + zeno + etagere` 生成 16B `GlyphVertex` 数组与 `R8` 图集脏矩形队列，经零拷贝 C 切片交给 C++ `SGGlyphNode` 增量上传 `QRhiTexture::R8`（详参 [v2-font-rendering.md](v2-font-rendering.md)）。
4. **事件推送（异步回调）**：
   - 批量导入进度（100ms 节流）、目录监听 `watch:changed`、缩略图就绪 `thumb:ready` 通过 Rust 注册的 C 函数指针回调给 C++ `BridgeDispatcher`，后者统一用 `QMetaObject::invokeMethod(..., Qt::QueuedConnection)` 转发为 Qt Signal。

---

## 四、 关键 UI 子系统在 Qt 6 Quick 中的落地策略

| 子系统 | Qt 6 Quick 实现方案 | 相比 Electron 的关键改进 |
| :--- | :--- | :--- |
| **虚拟瀑布流** | `Flickable`（虚拟滚动条）+ 视口裁剪模型（基于 Rust 20B 骨架）+ 卡片回收池（或自定义 `QQuickItem` 挂载可见项） | 摆脱 Chromium 16.77M px 上限与双层 HitLayer Hack，原生 120fps |
| **出图管线** | `ThumbImageProvider` + `PreviewImageProvider`（继承 `QQuickAsyncImageProvider`，内置取消与 LRU） | 零 HTTP 协议栈与 IPC 拷贝；`asset-thumb` 秒开 + 异步无缝替换高清 `QImage` |
| **Omni-Bar** | 分离「已提交胶囊 `Repeater`」与「活跃 `TextInput`」，严格处理 Windows 中文 IME 组合态（`preeditText`），空格幂等提交、退格回退末胶囊 | 避免富文本焦点丢失；词法仍与 `miaopic-core::search` 严格对齐 |
| **自由白板** | 自定义 `QQuickItem` + Qt Scene Graph (`QSGTransformNode` / `QSGImageNode` / Shader 点阵网格背景) + LOD 纹理 | 告别 DOM 合成层爆炸，上千节点缩放/拖拽达到 PureRef 级流畅度 |
| **Lightbox** | 独立全屏 `Item` 覆盖层 + GPU 变换矩阵（Zoom-to-Cursor、4 态底色、镜像、胶片条）+ `QDrag` 拖出真实原图 | 0ms 缩略图占位 + 后台 `QImage` 预载 `N±1`，切图零白屏 |
| **字体渲染** | `MText`（`RustTextItem` + `miaopic-text` 双 VF 引擎 + `QRhiTexture::R8` 图集 + `qsb` 轻度 Gamma 着色器）；IME 输入框保留原生 `TextInput` | 绕过 Windows GDI/ClearType 彩边；`JetBrains Mono VF + MiSans VF` 暗底 `wght` 光学补偿，100%/125%/150%/200% 全锐利 |
| **Windows 无边框** | Win32 `SetWindowSubclass` + `WM_NCCALCSIZE` + DWM 阴影与系统贴靠（Snap Layout），自定义纯中性灰标题栏 | 彻底告别 `titleBarOverlay` 闪烁与 Chromium GPU 缓存崩溃 |

---

## 五、 Phase 2 插件架构演进方向（脱离 Node 后的选型）

由于 v2 不再内置 Electron/Node.js，Phase 2 插件运行时推荐采用 **Sidecar 独立进程 + stdio JSON-RPC**（与已验证成功的 ImageMagick Tier 2 调度器一脉相承）：
- **优势**：语言无关（官方或社区插件可用 Rust / Go / Python / 编译好的单文件 JS 编写）、天然进程级崩溃隔离与超时强杀（`KillOnDrop` + Windows Job Object）、无运行时体积负担；
- **权限与安全**：宿主继续沿用 `manifest.json` 权限矩阵，所有库数据读写均通过 JSON-RPC 请求宿主转发给 `miaopic-core`，插件绝不碰 `library.db`。

---

## 六、 打包与分发（Windows）

1. `cargo build --release -p miaopic-ffi` → 产出 `miaopic_ffi.dll`
2. `cmake --build --preset windows-msvc-release` → 产出 `MiaoPic.exe`
3. `windeployqt --qmldir apps/desktop-qt/qml --no-translations --no-opengl-sw` → 收集并裁剪最小 Qt 6 运行时（预计总载荷 30~45 MB）
4. 复用 `v2-qt/crates/installer/` 打包为单文件自解压安装器 `MiaoPic-Setup-win-x64.exe`。
