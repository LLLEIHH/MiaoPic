# MiaoPic v2 分步骤实施计划 (`docs/v2-roadmap.md`)

本计划严格遵循 **垂直切片（Vertical Slice）+ 步步可验收（Definition of Done）** 原则。由于 `v2-qt/crates/miaopic-core/` 已完整复用 v1 的全部核心业务（~27.7k 行、733+ 单测），v2 的重心在于 **FFI 稳定桥接 + 薄 C++ ViewModel + 高性能 Qt 6 Quick UI**。

> **执行纪律**：每个 Step 必须通过对应的验收标准（含 `cargo clippy`、`qmllint`、编译与实测验证）后，方可进入下一步。

---

## Phase 0：混合工具链与核心性能验证（PoC）

目标：用最小代价打通 **Rust (`clang-cl`) + Qt 6 (`MSVC`)** 构建链，并验证图像出图与百万图瀑布流两大核心技术上限。

### Step 0.1：Rust Workspace + `miaopic-ffi` + Qt 6 CMake 最小骨架
- **工作内容**：
  - 建立 `v2-qt/Cargo.toml`（Workspace 成员：`crates/miaopic-core`、`crates/miaopic-ffi`、`crates/installer`）。
  - 创建 `crates/miaopic-ffi`（`cdylib`），导出初始化/销毁句柄与异步 `ping_engine`，通过 `cbindgen` 生成 `miaopic_ffi.h`，统一 `catch_unwind` 兜底与 `MiaoFfiResult` 错误码。
  - 创建 `v2-qt/CMakeLists.txt`、`CMakePresets.json` 与 `apps/desktop-qt/` 最小 Qt 6 Quick 窗口，链接 `miaopic_ffi.dll.lib`。
  - 实现 C++ `BridgeDispatcher`（异步回调经 `Qt::QueuedConnection` 安全切回 GUI 线程），在 QML 界面点击按钮触发 Rust 异步心跳并展示返回结果。
- **验收标准（DoD）**：
  - `cargo test --manifest-path v2-qt/crates/miaopic-core/Cargo.toml` 全部通过（0 clippy 警告）。
  - `cmake --preset windows-msvc && cmake --build --preset windows-msvc` 0 错误产出 `MiaoPic.exe` 与 `miaopic_ffi.dll`。
  - 启动窗口可正常调用 Rust 异步 `ping_engine`，退出无内存泄漏或崩溃。

### Step 0.2：`QQuickAsyncImageProvider` 零协议栈出图管线
- **工作内容**：
  - 在 `miaopic-ffi` 中暴露缩略图解析/生成（`resolve_thumb`）与高清预览解码（`resolve_preview`）接口，直接复用 `miaopic-core::media::Router`（Tier 1 原生 + ImageMagick Tier 2）。
  - 在 C++ 中实现 `ThumbImageProvider`（`image://miaopic-thumb/...`）与 `PreviewImageProvider`（`image://miaopic-preview/...`），支持异步线程池执行、请求取消与状态反馈（离线卷 / 损坏 / 生成中）。
  - 搭建轻量验证页加载 `v2-qt/test-fixtures/` 中的 PNG / JPG / SVG / 8-bit RGB PSD / CMYK PSD / 16-bit PSD。
- **验收标准（DoD）**：
  - 全部测试样本正确渲染且 CMYK / 16-bit 色彩准确（与 v1 基准一致）。
  - 解码期间 GUI 主线程帧率稳定，无界面卡顿。

### Step 0.3：确定性虚拟瀑布流 PoC（1 万 ~ 10 万卡压测）
- **工作内容**：
  - 在 `miaopic-ffi` 中暴露 `miaopic-core::layout::compute`，以零拷贝 `LayoutHandle` 返回 20B/项紧凑坐标数组。
  - 在 C++ 中实现 `LayoutIndex`（按 `y` 排序的 O(log N) 视口裁剪与空间命中查询）及 `MasonryViewportItem`（视口内卡片回收池，彻底摒弃 DOM 高度缩放与双层 HitLayer Hack）。
  - 用模拟 10 万条数据 + 真实缩略图压测滚动帧率、内存占用与快速拖滚动条漂移误差。
- **验收标准（DoD）**：
  - 10 万卡连续滚动稳定满帧（60/120fps），往返滚动位置误差 = 0px。
  - 记录冷启动耗时与常驻内存基线，作为后续优化参照。

---

## Phase 1：MVP 核心闭环（对齐 v1 全部核心能力）

目标：复刻并超越 v1 的核心使用闭环：**极简暗黑视觉 → 导入与监听 → 组织整理 → 指令检索 → 看图流转 → 自由白板 → 同步安全与打包发布**。

### Step 1.1：0 饱和度中性灰视觉系统、Windows 无边框窗口与悬浮骨架
- **工作内容**：
  - 落地 `Theme.qml`（纯中性灰 Token：`#121212` / `#181818` / `#202020` / `#242424` / `#2E2E2E`）与基础字体加载器。
  - 实现 Windows 原生无边框窗口（Win32 `SetWindowSubclass` + `WM_NCCALCSIZE` + DWM 阴影 + Snap Layout + 拖拽标题栏）。
  - 落地基础 QML 极简组件库（Button、IconButton、Pill、ScrollBar、Tooltip、Modal、Toast）。
  - 落地主界面布局：像素级可拖拽折叠左侧栏（`180~360px` 持久化）、顶部 Omni-Bar 外壳、底部三段式自动隐身悬浮 Dock（1.6s 自动隐身 + Pin + Alt 呼出）、右侧按需滑出悬浮检查器（快捷键 `I`，不挤压画廊）。
- **验收标准（DoD）**：
  - 全项目零色偏灰阶；多屏异构 DPI 缩放清晰无模糊；`qmllint` 0 错误。

### Step 1.1b：Rust 双可变字体引擎与 Qt 6 RHI 硬件加速字体渲染（`MText`）
> 详细技术规格见 [docs/v2-font-rendering.md](v2-font-rendering.md)。安排在 Step 1.1 完成后、Step 1.2 之前落地，以便后续文件夹树、卡片底栏、检查器、Lightbox 与白板文本标注从一开始就构建在统一的 `MText` 之上，避免后期大规模替换。
- **工作内容**：
  - 新增纯 Rust 文本引擎 crate `v2-qt/crates/miaopic-text/`（`memmap2` + `parley` + `skrifa` + `zeno` + `etagere`）：
    - 零拷贝 `mmap` 加载 `v2-qt/assets/fonts/JetBrainsMono-Variable.ttf`（英文/数字等宽首选）与 `MiSans-VF.ttf`（中文回退），严禁 `include_bytes!`；
    - 实现 3 档自动 DPI 策略（`LowDpi` / `Fractional` / `HiDpi`）+ 暗色/浅色主题 VF `wght` 轴光学补偿 + 3 档用户预设（`Auto` / `Crisp` / `Smooth`）；
    - 实现中英混排精调（`0.94` 视觉缩放比、基线对齐、`0.15em` 盘古之白、连字按需开关）与差异化亚像素分桶（汉字 1 分桶、拉丁分数缩放 2 分桶）；
    - 实现 `SkrifaRasterizer`（复用 `Command`/`Scratch` + `HintingInstance` LRU 缓存）与 `GlyphAtlas`（`R8` 单通道 + 1px padding + 多屏共存缓存键 + 脏矩形队列）。
  - 在 `miaopic-ffi` 中以零拷贝 C ABI 暴露文本布局、图集脏矩形与顶点缓冲切片（不引入 `cxx-qt`，保持工具链隔离）。
  - 在 `apps/desktop-qt/` 中接入 `qt_add_shaders`（`qsb` 编译 `shaders/glyph.vert` & `glyph.frag`），实现 `GlyphAtlasManager`（全局共享 `QRhiTexture::R8` 增量局部上传）、`SGGlyphMaterial`（静态 `Nearest` / 动画 `Linear` + 轻度 Gamma 预乘 Alpha）与 `RustTextItem`（导出为 QML `MText`）。
  - 将 Step 1.1 组件库与主外壳静态展示文本（侧栏、标题栏、Dock、检查器、卡片标题/参数、Modal/Toast）切换为 `MText`；保留 `Omni-Bar` 等可编辑输入框使用原生 Qt `TextInput` 以确保 Windows 中文 IME 完整可用。
- **验收标准（DoD）**：
  - `cargo test -p miaopic-text` 与 `miaopic-ffi` 字体单测全过（覆盖 3 档 DPR 路由、`wght` 量化、中英混排对齐、图集分配与脏矩形，0 clippy 警告）；
  - 4K 150% / 2K 125% / 1080P 100% 下文字锐利无 ClearType 彩边、跨屏拖动热切换零闪烁，全局 R8 图集常驻内存 ≤ 4 MB（150%/200%）/ ≤ 1 MB（100%）；
  - `cmake --build`（MSVC `/W4`）、`all_qmllint`（0 错误/警告）、`ctest` 与 Windows 原生冒烟测试全通过。

### Step 1.2：素材库生命周期、Eagle 导入、批量导入与离线卷保护
- **工作内容**：
  - 接入 `miaopic-core::db::sync_safety`：打开库检查 `.miaopic-lock`，冲突弹出 `LibraryLockModal`（只读 / 强制接管）；空闲 60s 与退出时自动执行 `wal_checkpoint(TRUNCATE)` 并安全释放锁。
  - 接入 Eagle 库索引导入、通用文件/文件夹拖拽与选择导入（托管/索引双模式）、`Ctrl+V` 剪贴板位图粘贴入库、100ms 节流进度条与 `AtomicBool` 取消。
  - 接入 `miaopic-core::watcher` 多槽目录监听与合批推送、离线卷横幅提示（`OfflineBanner`）与一键 Relocate Root。
- **验收标准（DoD）**：
  - 真实导入 Eagle 素材库（`*.library`）跑通并正常展示全部缩略图与文件夹树；取消导入保留已提交批次；异常锁冲突弹窗与只读模式生效。

### Step 1.3：多级文件夹、标签、星标、备注、框选与回收站
- **工作内容**：
  - 左侧栏实现 `FolderTreeModel`（多级展开、拖拽一图多分组、计数过滤回收站）与 `TagFilter`（多标签 AND/OR 组合筛选 + 未打标视图）。
  - 右侧检查器实现 1~5 星标、`TagEditor`（大小写不敏感复用）、`NoteEditor`（300ms 防抖落盘 + 同步 FTS5）、8 色主色调色卡、可选择复制的元数据字段。
  - 瀑布流实现橡皮筋框选（直接查询 C++ `LayoutIndex`）与 `MultiSelectBar`（多选 ≥ 2 时自动隐藏 Dock）；实现回收站视图（软删除 / 一键恢复 / 二次确认永久移除）。
- **验收标准（DoD）**：
  - 全部 CRUD 操作后计数与列表严格一致；重启应用后星标/标签/备注/多分组全部持久化。

### Step 1.4：Omni-Bar 指令检索与智能文件夹
- **工作内容**：
  - 接入 `miaopic-core::search`（jieba 中文分词 + FTS5 + `W/H/R/S/F/T/*/C/D` + `A/` / `./` / `B/` + 引号转义）。
  - 实现 `OmniBar.qml`：严格分离「已提交胶囊列表」与「活跃 `TextInput`」，重点打磨 **Windows 中文 IME 组合态（`preeditText`）**、空格幂等提交、退格回退胶囊与键入实时提示。
  - 左侧栏接入智能文件夹（保存当前查询为智能文件夹、改名、删除、实时计数）。
- **验收标准（DoD）**：
  - 中英文混合输入与指令胶囊转换无焦点丢失或重复提交；色彩 `C=`、尺寸 `W+`、中文短语分词检索与 v1 测试用例结果完全一致。

### Step 1.5：沉浸式大图预览（Lightbox）与桌面流转
- **工作内容**：
  - 实现 `LightboxOverlay.qml`：`Space` 0ms 缩略图秒开 + `PreviewImageProvider` 后台解码无缝替换、`N±1` 双向预加载与连按防抖、Zoom-to-Cursor 光标缩放、适应/100% 切换、锁定缩放、`B` 4 态底色循环、`H` 镜像、可选胶片条与自动隐身三段底栏。
  - 实现桌面流转（原生 Qt 实现）：`Ctrl+C` 复制位图到系统剪贴板（非原生格式走 Rust 预览兜底）、`QDrag` 拖出真实原图路径给 PS/Figma/浏览器、系统默认软件打开与资源管理器定位。
  - 退出 Lightbox 时同步滚动瀑布流定位到当前查看素材。
- **验收标准（DoD）**：
  - 连续快速翻图无白屏与内存暴涨；拖出原图与复制位图到 Photoshop / 微信 / 浏览器均正常可用。

### Step 1.6：自由白板（Moodboard）Scene Graph 硬件加速画布
- **工作内容**：
  - 接入 `miaopic-core::board` 全部能力（扁平节点、Frame 小画板局部坐标、文字注释同步 `board_text_fts`、Fractional Indexing、`B/` 白板作用域检索、`.mboard` 导出）。
  - 实现基于 Qt Scene Graph 的 `BoardCanvasItem`：中键/空格平移、Zoom-to-Cursor 缩放、GLSL/RHI 着色器点阵/网格背景、框选与节点拖拽（60fps 内存更新 + `pointerup`/300ms 脏节点单事务落库）、跨小画板对齐与 PureRef 四种规格化、Patch 撤销/重做栈。
- **验收标准（DoD）**：
  - 同屏数百张高清节点拖拽/缩放保持 60/120fps；删除画廊素材时提示反向白板引用并安全降级占位。

### Step 1.7：Windows 生产打包与自绘安装器整合
- **工作内容**：
  - 编写一键发布脚本：`cargo build --release -p miaopic-ffi` → `cmake --build --preset windows-msvc-release` → `windeployqt` 最小运行时裁剪 + 打包 `assets/fonts/` 双可变字体（`JetBrainsMono-Variable.ttf` / `MiSans-VF.ttf`，不打进二进制供运行期 `mmap`）→ 调用 `v2-qt/crates/installer` 打包为单文件 `MiaoPic-Setup-win-x64.exe`。
  - 回归验证清洁环境（无 Qt SDK、无开发环境变量）下的安装、启动、运行与卸载。
- **验收标准（DoD）**：
  - 安装包体积控制在预期范围（目标 ≤ 45 MB），免管理员权限安装与卸载干净无残留。

---

## Phase 2：生态扩展与多端同步

### Step 2.1：Sidecar 进程隔离插件体系
- 落地脱离 Node.js 的 Sidecar + stdio JSON-RPC 插件宿主（复用 `manifest.json` 权限矩阵、超时熔断、`KillOnDrop` + Windows Job Object 崩溃隔离）。
- 迁移/适配官方示例插件（EXIF/AI 元数据检查器、ImageMagick Tier 2 管理面板），在检查器与多选菜单中接入插件入口。

### Step 2.2：多库切换与增量同步 UI 闭环
- 接入 `miaopic-core::sync`（OpLog + CAS + OpenDAL），在 QML 中落地多库切换器（`LibrarySwitcher`）与同步配置/状态弹窗（`SyncModal`）。

### Step 2.3：跨平台适配与高级特性（按需排期）
- macOS (Metal) / Linux (Vulkan) 构建预设与打包适配；
- Qt 6 `QColorSpace` 广色域（Display P3 / HDR）显示支持；
- 自动化 UI 回归测试套件（`Qt Quick Test`）补齐。
