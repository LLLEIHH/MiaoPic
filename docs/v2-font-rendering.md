# MiaoPic v2 自研字体渲染架构规范 (`docs/v2-font-rendering.md`)

> **目标**：在 Windows 平台上彻底绕过 GDI / ClearType 渲染管线，全界面统一采用 **`MiSansVF.ttf`（中英/数字一体化可变字体）** + 系统符号末级兜底，基于 Rust **`memmap2` + `parley` + `skrifa` + `zeno` + `etagere`** 构建零 C 依赖的跨平台排版与光栅化引擎，经 `miaopic-ffi`（`cdylib` + 零拷贝 C ABI）桥接至 Qt 6 Scene Graph (RHI) 单通道 `R8` 纹理图集渲染。全面适配 1080P 100%、2K 125%、4K 150% 分数缩放与 200% 视网膜屏，以 2～8 MB 增量内存实现媲美 macOS 的锐利文字与零缺字渲染。

---

## 一、总体架构与 MiaoPic v2 桥接对齐

严格遵循 [AGENTS.md](../AGENTS.md) 与 [v2-architecture.md](v2-architecture.md) 的混合工具链隔离策略：**不引入 `cxx-qt`**，将纯 Rust 文本引擎独立为 `v2-qt/crates/miaopic-text/`，经 `miaopic-ffi` (`cdylib` + `cbindgen`) 以零拷贝二进制切片暴露给薄 C++20 Shell 的 Scene Graph 节点。

```text
+----------------------------------------------------------------------+
|                         QML UI 层 (主线程)                            |
|  MText { text: "尺寸 1920×1080 · 150%"; fontSize: 13; ... }          |
|  (注：Omni-Bar / 备注等需原生中文 IME 组合态的输入框仍用 Qt TextInput) |
+----------------------------------+-----------------------------------+
                                   | QQuickItem 属性绑定 + effectiveDevicePixelRatio()
                                   v
+----------------------------------------------------------------------+
|  Rust 字体排版与光栅化引擎 (crates/miaopic-text -> miaopic-ffi)        |
|  1. 双 VF 零拷贝加载: memmap2::Mmap 按需映射 JetBrainsMono + MiSans    |
|  2. DPI & 主题策略 (RenderProfile): 3 档自动路由 + VF wght 光学补偿    |
|  3. 文本布局 (parley + HarfRust): 双 VF 回退、0.94 视觉缩放、0.15em    |
|     盘古之白、连字开关（默认关，命令/代码按需开）、物理像素对齐         |
|  4. 轮廓与光栅化 (skrifa + zeno): 精确 wght 轴、HintingInstance LRU、  |
|     纯 8-bit 灰度覆盖率位图（无 ClearType 彩边）                       |
|  5. 动态图集分配 (etagere + LRU): R8 像素缓冲 + DirtyRect 脏矩形队列   |
+----------------------------------+-----------------------------------+
                                   | 零拷贝 C ABI (&[MiaoFfiGlyphVertex], &[DirtyRect], R8 ptr)
                                   v
+----------------------------------------------------------------------+
|  Qt 6 Scene Graph 渲染层 (apps/desktop-qt/src/rendering + items)      |
|  1. RustTextItem (QML_ELEMENT: MText) 监测 DPR 变更与全局物理像素对齐  |
|  2. GlyphAtlasManager: 全局共享 QRhiTexture::R8 + 脏矩形增量上传       |
|  3. SGGlyphNode + SGGlyphMaterialShader (qt_add_shaders / qsb)        |
|  4. 静态 Nearest 采样（动画期切 Linear）+ 轻度 Gamma 预乘 Alpha 混合   |
+----------------------------------------------------------------------+
```

---

## 二、双可变字体栈与中英混排调校

### 2.1 字体资产与零拷贝内存映射
- **英文 / 数字 / 符号首选**：`v2-qt/assets/fonts/JetBrainsMono-Variable.ttf`（SIL OFL 1.1，~250 KB），天然等宽，保障画廊尺寸、文件大小、时间戳、列数等数值列齐整无跳动。
- **中文 / 全角标点回退**：`v2-qt/assets/fonts/MiSans-VF.ttf`（免费商用，无级 `wght` 轴，~10 MB）。
- **严禁 `include_bytes!`**：`MiSans-VF.ttf` 必须随应用打包至 `assets/fonts/`，在 Rust 侧经 `memmap2::Mmap` 只读内存映射包装为 `parley::fontique::Blob`，操作系统仅将命中汉字页调入物理内存（常驻约 1～2 MB）。
- **可编辑控件边界**：`Omni-Bar`、`TagEditor`、`NoteEditor` 等需系统中文 IME（`preeditText`、候选框定位）的输入控件继续使用 Qt 原生 `TextInput`/`TextEdit`（由 `FontLoader` 注册同目录字体文件）；所有只读/展示性 UI 文本统一使用 `MText`。

### 2.2 四项中英混排精调
1. **视觉缩放比与基线对齐**：在 `parley` 分段排版中校准中英视觉高度（默认 `0.94` 视觉缩放比 + 可配置微调基线偏移），使中英文与数字视觉中心齐平。
2. **双 VF 独立字重校准 + 深浅主题 `wght` 光学补偿**：
   - `JetBrains Mono` 与 `MiSans VF` 支持各自独立基础 `wght` 偏置（如 `MiSans` 默认 `-15` 对齐视觉灰度）。
   - **暗黑 0 饱和度中性灰补偿**：MiaoPic 默认暗黑主题（`#121212` 底色浅字）自动下调 `wght` 轴 `-20 ~ -25`（如 `400 → 375/380`），从矢量轮廓源头消除暗底白字光晕发粗；低分屏（100%）自动补偿 `+20 ~ +30` 增强细笔画实体感。
   - **量化步进**：`wght` 按步长 `5` 或 `10` 量化进入 `GlyphCacheKey`，防止图集缓存膨胀。
3. **盘古之白（中英自动间距）**：Rust 分段阶段检测 CJK ↔ Latin/Digit 脚本边界自动插入 `0.15em` 视觉间距，不改动原始字符串。
4. **OpenType 连字开关**：普通 UI 默认关闭 `calt`/`liga`，仅在命令行提示、检索语法说明或显式 `enableLigatures: true` 时开启。

---

## 三、Rust 依赖与模块职责 (`crates/miaopic-text`)

| Crate | 职责 |
| :--- | :--- |
| `memmap2` (`0.9`) | 只读内存映射 `MiSans-VF.ttf` 与 `JetBrainsMono-Variable.ttf` |
| `parley` (`0.11`, `default-features = false`, `features = ["std", "complex-scripts"]`) | 文本布局、HarfRust 塑形、`fontique` 双 VF 回退栈 |
| `skrifa` (`0.31`) | Google Fontations 核心：解析 VF `wght` 轴坐标、提取轮廓与轻度 Y 轴 Hinting |
| `zeno` (`0.3`) | 纯 Rust 零 C 依赖 2D 轮廓光栅化器，产出 8-bit R8 覆盖率位图 |
| `etagere` | 2D 纹理图集装箱分配器 + LRU 淘汰与脏矩形队列 |

### 模块划分（单文件 ≤ 400 行）
- `crates/miaopic-text/src/profile.rs`：3 档 `RenderProfile` 自动路由（`LowDpi` / `Fractional` / `HiDpi`）与用户预设（`Auto` / `Crisp` / `Smooth`）。
- `crates/miaopic-text/src/font_engine.rs`：`DualVfEngine`（`mmap` 双 VF 加载、`FontContext` / `LayoutContext` 与 `FontPairingConfig`）。
- `crates/miaopic-text/src/layout.rs`：中英分段缩放、盘古之白、物理像素坐标量化（汉字 1 分桶、拉丁分数缩放 2 分桶 `0.0 / 0.5`）。
- `crates/miaopic-text/src/rasterizer.rs`：`SkrifaRasterizer`（复用 `Vec<Command>` / `zeno::Scratch` + `HintingInstance` 小容量 LRU 缓存）。
- `crates/miaopic-text/src/atlas.rs`：`GlyphAtlas`（`etagere` + 1px padding 防渗色 + 多屏/多字重共存 `GlyphCacheKey` + `DirtyRect` 队列）。

---

## 四、多分辨率与多屏 DPI 自动适配策略

保持 Qt 6 `Qt::HighDpiScaleFactorRoundingPolicy::PassThrough`，在 `updatePaintNode()` 中实时监测 `window()->effectiveDevicePixelRatio()`：

| 档位 | 条件 | Hinting | 水平分桶 | VF `wght` 偏移（暗色默认） | 起步图集尺寸 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **低分屏 (`LowDpi`)** | `DPR <= 1.05`（1080P/2K 100%） | `SlightY`（锁死 1px 横笔画） | 统一 1 分桶 | 暗色 `0` / 浅色 `+20` | `1024×1024`（1 MB） |
| **分数缩放 (`Fractional`)** | `1.05 < DPR < 1.95`（125%/150%/175%） | `physical_px < 18` 用 `SlightY`，否则 `None` | 拉丁 2 分桶 / 汉字 1 分桶 | 暗色 `-20` / 浅色 `+10` | `2048×2048`（4 MB） |
| **视网膜 (`HiDpi`)** | `DPR >= 1.95`（4K/5K 200%+） | `None`（纯矢量曲线） | 统一 1 分桶 | 暗色 `-25` / 浅色 `0` | `2048×2048`（4 MB） |

- **物理像素顶点换算**：先在物理像素空间完成 `snapped_x_phys + bearing_x`、`snapped_y_phys - bearing_y` 整数运算，最后统一 `/ dpr` 输出逻辑顶点给 `QSGGeometry`，与 Qt 窗口 `dpr` 矩阵相乘后精确落回整数物理像素。
- **采样模式**：静态 UI 文本强制 `QSGTexture::Nearest`，动画缩放/旋转期间临时切 `Linear`。
- **着色器协同**：Vulkan 风格 GLSL 440（`shaders/glyph.vert` + `shaders/glyph.frag`），经 Qt 6 `qt_add_shaders`（`qsb`）编译为 `.qsb`，在片段着色器中仅做克制轻度 Gamma 修正（`mix(0.90, 1.12, luma) * gammaScale`）并输出预乘 Alpha。
- **跨屏热切换无闪烁**：`GlyphCacheKey` 包含 `(font_id, glyph_id, physical_size_px, weight_wght, subpixel_bin_x, hinting_mode)`，主副屏字形共存于同一张全局 R8 图集，跨屏拖动零清空、零闪烁。
