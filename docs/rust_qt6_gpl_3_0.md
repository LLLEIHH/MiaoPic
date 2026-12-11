# Rust + Qt6 设计师级全格式图像引擎与色彩管理架构方案（GPL-3.0 开源合规终版）

> **核心定位**：面向专业设计素材管理与高分屏看图场景，严格遵循 **GNU GPL-3.0（`GPL-3.0-only` / `GPL-3.0-or-later`）** 纯粹开源分发红线，在 **二进制体积最小、硬件占用最低、解码/渲染效率最高、支持格式最多** 四项指标间取得工程极限平衡。通过 **“三级分层合规编解码 + 两段式色彩协同 + 双轨工作空间（`sRGB8` 缩略图缓存 / `FP16` 广色域画布）+ Qt6 `QRhi` 零拷贝渲染”**，完整覆盖全格式秒开、多色域（sRGB / CMYK / Display P3 / Adobe RGB）精准还原、HDR 原生显示与 HDR→SDR 转换，以及高吞吐全格式批处理。

---

## 第一章：总体架构、“解码—色彩”边界与 GPL-3.0 合规总纲

### 1.1 核心架构设计三原则
1. **底层数据强协同（解码即归一化）**：ICC 配置文件、`cICP` 原色标记与 ISO 21496-1 增益图（Gain Map）紧耦合在图像容器格式内部，且 CMYK 油墨插值与 Alpha 反预乘存在严格的数学先后顺序。解码管线在内部直接调用底层色彩核心（`color_core`），一次性输出标准化的中间工作空间像素，彻底杜绝“事后色彩补救”造成的二次文件扫描与精度断层。
2. **显示策略松耦合（纹理与屏幕解耦）**：解码器绝不感知当前物理显示器的校准 ICC 或窗口所在屏幕。内存与显存中仅驻留与具体显示器无关的标准工作空间纹理；显示器校准、跨屏拖拽、印刷软打样（Soft Proofing）与 HDR 动态色调映射统一收敛至 Qt6 `QRhi` 着色器，通过极轻量的 `33×33×33` 3D LUT 与 Uniform 实时完成，跨屏拖拽 **0 CPU 重解码**。
3. **列表省资源、精看满色域（双轨工作空间分流）**：网格缩略图浏览与单图精看采用差异化像素管线，既压低数万张缩略图的磁盘与显存开销，又保留专业审稿所需的 16-bit 浮点广色域与高动态精度。

### 1.2 GPL-3.0 开源合规四大工程红线
1. **彻底清零 `AGPL-3.0` 与 `GPL-2.0-only` 内存级链接**：主程序及所有 `libloading` 进程内动态插件（`.dll/.so/.dylib`）严禁拉取任何 `AGPL-3.0` 传递依赖（例如弃用捆绑了 AGPL `zenjpeg` 的 `ultrahdr-rs`，改用纯 `Apache-2.0` 的 **`ultrahdr-core`** 配合 `zune-jpeg`）或无升级条款的 `GPL-2.0-only` 旧库。
2. **自由色彩配置内置，专有商业 ICC 用户空间挂载**：源码仓库与安装包仅内置明确采用 `CC0-1.0` / `GPL-3.0` / `Zlib` 自由授权的开源 CMYK ICC（如 `CGATS001Compat-v2-micro.icc` 或 `icc-profiles-free` 标准开源配置）；严禁打包分发 `GRACoL2013`、`ISOcoated_v2_eci`、`RSWOP` 等受版权限制的非自由文件，改为运行期只读扫描系统色彩目录或由用户本地导入。
3. **AGPL 外部工具严格进程级管道隔离**：针对老旧 `.eps` 格式依赖的 `Ghostscript`（`AGPL-3.0`），不打包其二进制、不链接 `libgs` 头文件与动态库；优先走纯 Rust 直提 DOS EPS 内嵌 TIFF 预览头，无预览头时仅通过标准输入输出（`stdin`/`stdout` CLI 管道）调用用户本机已安装的独立 `gs` 可执行程序。
4. **系统库豁免与视频专利解耦**：Windows WIC 与 macOS ImageIO 依据 **GPL-3.0 第 1 条“系统库豁免（System Libraries）”** 合规调用（严禁将操作系统 DLL 打包进安装程序）；针对 `.heic` 涉及的 HEVC 专利池顾虑，源码仓库提供完整 L3 `libheif`（`LGPL-3.0+`）构建脚本，官方主安装包优先走系统硬解，软解二进制作为独立可选扩展包解耦分发。

### 1.3 系统分层拓扑图

```text
+-----------------------------------------------------------------------------------------+
|                             Qt6 UI & QRhi 硬件渲染层 (GPL-3.0 / LGPL-3.0)               |
|  +-----------------------------------+   +-------------------------------------------+  |
|  | 常规 UI & 缩略图网格 (SDR 交换链)  |   | 独立精看/画板视口 (QRhi 隔离 HDR 渲染)     |  |
|  | • Zero-Chunk sRGB8 纹理图集直通    |   | • HDRExtendedSrgbLinear (scRGB / EDR)     |  |
|  | • 广色域屏全局挂载 1 张 sRGB->屏幕 |   | • Gain Map 双纹理实时合成 + 动态 ToneMap  |  |
|  |   33^3 3D LUT 防缩略图过饱和       |   | • 工作空间 -> [软打样] -> 屏幕 3D LUT     |  |
|  +-----------------------------------+   | • >8192px 自动切换 2048x2048 虚拟瓦片     |  |
|                                          +---------------------+---------------------+  |
+----------------------------------------------------------------|------------------------+
                                                                 | 纯 C ABI FFI (cbindgen)
                                                                 | ManuallyDrop 零拷贝只读移交
+----------------------------------------------------------------|------------------------+
|                        Rust 图像调度引擎 & color_core 色彩核心 (GPL-3.0)                |
|  +--------------------------+  +----------------------------+  +---------------------+  |
|  | LIFO 视口优先 & 字节预算 |  | color_core (基于 moxcms)   |  | 线性/预乘 SIMD 缩放 |  |
|  | 并发信号量 + 原子取消令牌 |  | • 轨A: 收敛烘培至 sRGB8    |  | fast_image_resize   |  |
|  +--------------------------+  | • 轨B: 转 Linear P3 FP16   |  +---------------------+  |
|  +--------------------------+  | • 内置 CC0/GPL 自由 CMYK   |  +---------------------+  |
|  | 动图流式双缓冲状态机      |  |   + 系统/用户本地 ICC 挂载 |  | 离线 HDR->SDR 管线  |  |
|  | (GIF/APNG/WebP/AVIF)     |  | • 烘培 33^3 GPU 3D LUT     |  | BT.2390/AgX+OkLCh   |  |
|  +--------------------------+  +----------------------------+  +---------------------+  |
+----------------------------------------------------------------|------------------------+
              |                          |                       |                   |
              v                          v                       v                   v
+--------------------------+ +-----------------------+ +-------------------+ +------------+
| L1: 内置纯 Rust 核心      | | L2: 系统原生硬解补位   | | L3: 常驻动态插件   | | 外部进程池  |
| (MIT/Apache-2.0/BSD/MPL) | | (GPLv3 第1条系统豁免) | | (BSD / LGPL-2.1+) | | (CLI 管道) |
| PNG/JPEG/ultrahdr-core   | | Win: WIC (.jxr 硬解)  | | AVIF/JXL/EXR/RAW  | | 本机 gs    |
| WebP/GIF/TIFF/PSD合成流  | | macOS: ImageIO        | | 裁剪版 PDFium     | | 兜底无预览 |
| resvg/hayro/工程包直提   | | (ProRAW / 系统 HEIC)  | | 可选独立 libheif  | | 纯文本 EPS |
+--------------------------+ +-----------------------+ +-------------------+ +------------+
```

### 1.4 两段式数据流与双轨职责对照表

| 管线阶段 | 归属模块 | 轨 A：列表缩略图轨（极速与省资源优先） | 轨 B：大图精看 / 自由画板 / 导出轨（高精度与色准优先） |
| :--- | :--- | :--- | :--- |
| **第一段：源色彩提取与归一化** | Rust `image_engine` + `color_core` | 提取并持久化 `SourceColorMeta` → 极速降采样 → 统一烘培为 **`8-bit sRGB` (`Srgb8`)** → 剥离全部元数据落盘 WebP | 提取完整色彩与 HDR 元数据 → `moxcms` 转至 **`Linear Display P3` 或 `scRGB` (`RGBA16F`)**（Gain Map 图保留 `8-bit Base + Gain Map` 双流） → 线性光缩放 |
| **跨语言内存移交** | Rust C ABI ↔ Qt6 | 零拷贝只读包装为 `QImage::Format_RGBA8888_Premultiplied`（或 `Format_RGBX8888`） | 零拷贝包装为 `Format_RGBA16FPx4_Premultiplied`（单边 `>8192 px` 自动切分 `2048×2048` 虚拟瓦片） |
| **第二段：屏幕校准与动态渲染** | 显示色彩服务 + Qt6 `QRhi` Shader | SDR 交换链渲染；广色域屏未开系统级色彩管理时，网格容器全局挂载 1 张 **`sRGB → 屏幕 ICC` 3D LUT** | 独立 HDR 视口或离屏合成层；挂载 **`工作空间 → [软打样 ICC] → 屏幕 ICC` 3D LUT** + 实时 HDR Tone Mapping |

---

## 第二章：GPL-3.0 合规三级编解码路由与全格式秒开策略

### 2.1 三级编解码与外部进程隔离路由表

利用 `GPL-3.0` 与 `Apache-2.0`、`MIT`、`BSD`、`MPL-2.0`、`LGPL-2.1+`、`LGPL-3.0+` 原生兼容的优势，将纯 Rust 确定性核心置于 L1，彻底消除第三方闭源或 AGPL 依赖污染：

| 层级 | 负责格式（解码与编码） | 合规技术栈选型 | 许可证（SPDX） | 二进制体积与工程定位 |
| :--- | :--- | :--- | :--- | :--- |
| **L1：内置纯 Rust 确定性核心** | • **常规位图**：PNG, APNG, JPEG, UltraHDR, WebP(解码+无损编码), GIF, BMP, ICO, QOI<br>• **设计/印刷**：PSD/PSB(合成流), TIFF/BigTIFF, SVG, AI/PDF(快速预览), DOS-EPS(内嵌预览头)<br>• **工程容器预览**：Sketch, Figma, Affinity, Blender, C4D, KRA, ORA | • 位图：`png` + `fdeflate`, `zune-jpeg`, `jpeg-encoder`, **`ultrahdr-core`** + 自研 MPF/APP2 拆装, `image-webp`, `gif`, `tiff`<br>• 矢量与工程：`resvg`, `hayro`, 自研流式头解析器 | `MIT` / `Apache-2.0` / `Zlib` / `BSD-3-Clause` | **约 2.0–3.2 MB**（省去重复 JPEG 栈）；跨平台行为 100% 一致、内存安全、完整保留 ICC / `cICP` / Gain Map |
| **L2：系统原生硬解/硬编补位** | • **Windows 专属补位**：`.jxr`（JPEG XR / Windows HDR 截图）<br>• **macOS / Win11 硬解**：Apple ProRAW, 系统级 HEIC / AVIF 硬编硬解 | • **Windows**: WIC (`windows-rs` 绑定系统 API)<br>• **macOS**: ImageIO (`objc2` 绑定系统框架) | 系统库（适用 GPL-3.0 第 1 条豁免） | **约 0 KB**；精准填补纯 Rust 空白（如浮点 `.jxr`），复用芯片级硬件媒体引擎 |
| **L3：外置按需常驻动态插件** | • **次世代与高压缩**：AVIF(解码+有损/4:4:4编码), JXL, WebP(有损编码), JPEG(极限压缩可选)<br>• **影视与原片**：EXR, HDR, DDS, TGA, 相机 RAW(16-bit 精解)<br>• **印刷高精兜底**：含专色/CMYK 混合组的 PDF/AI<br>• **独立可选扩展**：HEIC 软解 | 独立 `.dll/.so/.dylib`（`libloading`）：<br>`dav1d`, `SVT-AV1` + `rav1e`, `libjxl`, `libwebp`, `mozjpeg`(可选), `exr`, `rawler`, **裁剪版 `PDFium`**(`v8=false, xfa=false`), 独立可选 `libheif` + `libde265` | `BSD-2-Clause` / `BSD-3-Clause` / `BSD-3-Clause-Clear` / `LGPL-2.1-only` / `LGPL-3.0-or-later` | **主程序 0 膨胀**；全部插件许可证 100% 兼容 GPL-3.0，首次触发时加载并进程内常驻 |
| **L4：跨进程 CLI 管道隔离** | • **无内嵌预览头的纯文本 `.eps` / `.ps`** | `std::process::Command` 调用户本机已安装的 `gs` / `gswin64c.exe`（常驻 `stdin/stdout` 批处理管道） | 独立外部进程（不随包分发、不链接 `libgs`） | **0 KB & 0 传染**；严守 FSF 独立程序边界，不影响主程序纯 GPL-3.0 属性 |

### 2.2 设计师重型源文件秒开策略（防百兆文件爆内存）
* **UltraHDR 双层图像零性能损耗拆装（`ultrahdr-core` + `zune-jpeg`）**：
  * 彻底摒弃携带 AGPL 依赖的 `ultrahdr-rs`。在 Rust 侧通过百余行流式扫描器直接解析 JPEG `APP1`（XMP GainMap 元数据）与 `APP2`（ISO 21496-1 二进制元数据及 MPF 多图偏移表），切分出主图与副图字节切片后复用内置 `zune-jpeg` 并行解码。
  * **预览期零 CPU 合成**：看图阶段直接将 8-bit SDR Base 与低分辨率 Gain Map 上传 Qt6 `QRhi` 双纹理；仅在离线转换或生成 UltraHDR 时调用纯 `Apache-2.0` 的 `ultrahdr-core`（含 AVX2/NEON SIMD 内核）配合 `jpeg-encoder`（或 L3 `mozjpeg`）封装输出。
* **PSD / PSB（防白图误判与低内存抽层）**：
  * 自研流式读取器仅解析 File Header、Color Mode Data、Image Resources（提取 ID `1039` ICC Profile 与 ID `1058`/`1059` EXIF）及末尾 **Merged Composite（最大兼容合成段，支持 Raw / RLE / ZIP）**，跳过图层树，百兆级 PSD 内存峰值降低 **80%–90%**。
  * **“未开启最大兼容性”防呆校验**：同时核对图层计数与文件头兼容标志。若图层数 `> 0` 但末尾无合成段或为纯白占位图，立即阻断白图写入缓存，回退至图层合成插件或标记工程占位角标。
* **`.eps` 老旧印刷矢量（双通道提速 + 进程隔离）**：
  * **快车道（`< 2 ms`，覆盖 80%+ 设计导出稿）**：探测前 4 字节魔数 `0xC5D0D3C6`（DOS EPS Binary Header），直接按头部偏移切片提取内嵌 TIFF/WMF 预览图交由内置 `tiff` crate 解码，完全无需唤醒外部进程。
  * **慢车道（常驻交互管道消除冷启动）**：遇到无预览头的纯 PostScript 文本 `.eps` 且检测到用户本机装有 Ghostscript 时，后台按需拉起 1–2 个常驻 `gs` 子进程，通过标准管道循环投递渲染任务输出标准 PNG/PAM 位图流，空闲 10 秒自动退出，将批量导入单张调度开销从 200 ms 压至 **15 ms 以内**。
* **AI / PDF（双层分级渲染）**：
  * 勾选了“创建 PDF 兼容文件”的现代 `.ai` 直接走内置纯 Rust **`hayro`** 光栅化；未勾选兼容选项的纯私有流 `.ai` 自动提取 XMP 内嵌缩略图。
  * 针对含复杂 CMYK 混合空间（CMYK Blending）、Knockout 挖空组或专色叠印的印刷终稿，支持切换至 L3 **裁剪版 `PDFium`**（编译期显式设置 `pdf_enable_v8=false`、`pdf_enable_xfa=false`，体积减少约 18 MB 且许可证纯净兼容 BSD/Apache-2.0）。
* **SVG、相机 RAW 与商业设计工程包**：
  * **SVG**：内置 **`resvg`**（`Apache-2.0 OR MIT`）替代残缺的 `QtSvg`，按画板当前视口 DPI 实时重光栅化。
  * **相机 RAW（CR3 / ARW / NEF / DNG / RAF）**：列表与快览直接抽离内嵌全尺寸 JPEG 预览（`< 5 ms`）；仅在“16-bit 线性原片精查”时按需唤醒 L3 `rawler`（`LGPL-2.1-only`，依据 LGPL-2.1 第 3 条合法组合进 GPL-3.0）。
  * **工程容器（Sketch / Figma / Affinity / Blender / KRA）**：通过 ZIP 中心目录偏移直接流式解压内嵌的 `preview.png` / `thumbnail.png`。

### 2.3 L3 动态插件宿主内存托管 ABI
* **宿主统一分配内存**：跨动态库直接移交堆内存所有权极易在 Windows 多 CRT 堆下崩溃。L3 插件统一暴露纯 C 两步接口：先调 `plugin_probe` 获取宽高、ICC 长度与所需像素缓冲区字节数；再由宿主 Rust 校验内存预算并分配 `Vec<u8>`，传入 `plugin_decode_into` 填充像素。
* **首次加载后进程内常驻**：`libjxl`、`SVT-AV1` 等多线程库内部持有线程池与 TLS，运行期调用 `FreeLibrary` / `dlclose` 易引发死锁或 `QImage` 异步析构野指针。插件首次按需加载后在进程生命周期内常驻（闲置代码页由 OS 虚拟内存自动换出，不占活跃物理内存）。

---

## 第三章：统一色彩管理引擎（`color_core`）与自由/本地 ICC 规范

### 3.1 源色彩探测优先级与 GPL-3.0 合规 CMYK 兜底机制
色彩核心全线采用纯 Rust 的 **`moxcms`**（`BSD-3-Clause OR Apache-2.0`，支持 ICC v2/v4 多维 CLUT A2B/B2A、四面体插值、黑点补偿及 AVX2/NEON SIMD，体积仅数百 KB），按以下顺序判定源色彩空间：
1. **文件内嵌 ICC Profile**：PNG `iCCP`、JPEG `APP2` (`ICC_PROFILE`)、TIFF Tag `34675`、PSD Resource `1039`、WebP `ICCP`、AVIF/HEIC `colr(prof)`。只要设计稿自身内嵌了 ICC（绝大多数正规印刷稿均内嵌），直接提取精确转换，**色准不受本机是否安装商业 ICC 影响**。
2. **原色与传递函数枚举（`cICP` / NCLX）** 与 **EXIF 色彩标记**（识别相机 `Uncalibrated + R03` Adobe RGB）。
3. **无标记（Untagged）三级合规兜底体系**：
   * **无标记 RGB 图像**：默认按标准 **sRGB** 解析。
   * **无标记 CMYK 图像（严禁使用 `R = 255 × (1 - C) × (1 - K)` 裸公式）**：采用**“自由内置保底 + 系统只读发现 + 用户本地导入”**三级机制：
     * **Level 1（随包内置自由配置）**：源码仓库与二进制仅内置 **`CC0-1.0` 公有领域的 `CGATS001Compat-v2-micro.icc`（约 8.3 KB）**，以及可选来自 Debian `icc-profiles-free` / Ghostscript 明确以 **`GPL-3.0` / `Zlib` 授权的开源标准网格 CMYK ICC（约 200–350 KB）**，确保纯净新装机器 100% 合规且色彩过渡平滑。
     * **Level 2（系统色彩目录自动只读索引）**：启动后在后台低优先级线程扫描操作系统与本机设计软件共享色彩目录（Windows `C:\Windows\System32\spool\drivers\color`、macOS `/Library/ColorSync/Profiles` 及 `/System/Library/ColorSync/Profiles`、Linux `/usr/share/color/icc`）。若用户本机已存在 `GRACoL2013_CRPC6`、`ISOcoated_v2`、`JapanColor2001` 或 `RSWOP.icm`，自动列入软打样与默认 CMYK 候选列表（仅运行期本地读取，绝不复制分发）。
     * **Level 3（用户空间导入器）**：在“首选项 → 色彩管理”提供“导入本地 `.icc/.icm` 配置文件”按钮，导入文件存入用户个人配置目录（`AppData` / `~/.local/share`），与开源分发包彻底物理隔离。

### 3.2 缩放与 ICC 转换的双轨科学顺序
源图像的非线性传递曲线（TRC）及 CMYK 油墨响应封装在源 ICC 内部，**严禁在执行源 ICC 转换前套用固定 Gamma 公式做“伪线性化”**，否则会破坏 CMYK 四维插值输入导致严重偏色。两条轨道分别执行严格数学顺序：

* **轨 A（列表缩略图 `sRGB8` 极速烘培轨 — 先缩放、后转色域）**：
  * 先降采样至缩略图尺寸，再对小图跑 `moxcms`，将色彩计算像素量压缩 **95% 以上**。
  * **带透明通道（Alpha）四步防黑边流程**：① 保持原始非预乘像素（Straight Alpha）→ ② SIMD 预乘（`RGB × A`）阻断全透明区域脏色渗入边缘 → ③ `fast_image_resize` 缩放至目标物理像素分桶 → ④ 对小图反预乘还原 Straight Alpha（耗时 `< 0.1 ms`），再经 `moxcms` 精确转换至 `sRGB8`。
* **轨 B（单图精看 / 画板 / 高保真导出轨 — 先转线性光、后线性缩放）**：
  * ① 在 Straight Alpha 状态下，使用 `moxcms` 一步将源图（含 CMYK、Adobe RGB、Display P3、16-bit）转换至**真实线性光目标工作空间（`Linear Display P3` 或 `scRGB` 的 `f16`/`f32`）** → ② 在线性光空间执行 `fast_image_resize` 缩放（消除细线文字黑边与印刷半调网点摩尔纹）→ ③ 执行 Alpha 预乘后零拷贝交由 Qt6 上传 GPU。

### 3.3 全格式向 `8-bit sRGB` 缩略图收敛的五类烘培规则

| 源文件色彩类型 | 缩略图烘培至 `sRGB8` 详细链路 | 核心色彩防坑要点 |
| :--- | :--- | :--- |
| **原生 8-bit sRGB / 无标记 RGB** | **色彩零计算直通**：跳过 `moxcms`，仅做缩放与 WebP 编码 | 覆盖多数网页与 UI 素材，CPU 开销最低 |
| **广色域 RGB（Display P3 / Adobe RGB / Rec.2020）** | 缩放 → **OkLCh 彩度软膝压缩**（或感知意图映射） → `moxcms` 输出 `sRGB8` | 矩阵型 P3/Adobe RGB ICC 默认相对比色会硬裁切高饱和霓虹色；先在 OkLCh 锁定色相柔和压缩超界彩度，保留高饱和层次 |
| **印刷 CMYK（PSD / TIFF / AI / JPEG）** | 油墨空间缩放 → `moxcms`（源 ICC 或三级合规兜底 ICC → `sRGB8`，开启**四面体插值 + 黑点补偿 BPC**） | 开启 `black_point_compensation` 将油墨深灰黑平顺映射至显示器零黑，防止印刷稿缩略图发灰发雾 |
| **Gain Map 双层 HDR（UltraHDR / Apple HEIC）** | 直接提取内嵌 **8-bit SDR Base 层** → 缩放 → **校验 Base 层 ICC 并转 `sRGB8`** | **高频易错点**：手机 HDR 照片的内嵌 SDR Base 层常为 **Display P3** 色域；提取后必须补做一次 `P3 → sRGB8`，否则人物肤色发灰偏暗 |
| **单层浮点 / PQ / HLG HDR（EXR / AVIF / Win11 JXR）** | 线性浮点降采样 → BT.2390 / AgX 色调映射 → OkLCh 色域收敛 → sRGB 编码 + **1 LSB TPDF 抖动** | 浮点高动态压入 8-bit 前注入三角概率分布抖动（TPDF），彻底消除天空与暗部柔光色带 |

### 3.4 缩略图落盘规范与“0 毫秒白屏渐进升维”
1. **Zero-Chunk 净荷落盘**：落盘 WebP 缩略图彻底剥离 `iCCP`、`EXIF`、`XMP` 块（省去单张数百 KB 至 1.5 MB 的冗余 ICC 头），加载端默认按隐式 `sRGB8` 解码直出预乘 `RGBA8888`，QML 网格全程维持 `RGBA8` 纹理图集，显存比 `RGBA16F` 节省 50%。
2. **高分屏物理像素分桶与 UI 红边防发虚分流**：
   * 设常规网格桶（长边 `360 px`）与大卡片预览桶（长边 `720 px`）两档物理像素桶，对齐 QML `Image.sourceSize`。
   * 摄影与插画走有损 WebP（`quality = 82`）；检测到 SVG、ICO 或低色彩数透明 UI 切图时，自动切至 **无损 WebP**（或启用 `sharp_yuv`），规避 `YUV 4:2:0` 造成的锐利红字边缘发虚。
3. **带色彩版本号的缓存键**：采用 `blake3(asset_id + mtime + file_size + bucket_px + "COLOR_PIPE_V1")`，并在 SQLite 持久化 `SourceColorMeta`（驱动网格卡片渲染 `CMYK`、`HDR`、`P3`、`16-bit` 标签）。
4. **双击渐进升维与原始色值吸管**：双击精看第 0 毫秒直接铺满内存 `sRGB8` 缩略图；若 `needs_wide_pipeline == true`，后台线程异步完成轨 B 的 `RGBA16F` 解码后无感替换纹理。画布吸管支持按归一化坐标 `(u, v)` 单点回查 CMYK 源文件真实 `C/M/Y/K` 油墨百分比。

### 3.5 `color_core` 核心实现结构（Rust）

```rust
use std::path::PathBuf;
use moxcms::{
    BarycentricWeightScale, ColorProfile, InterpolationMethod, Layout,
    RenderingIntent, TransformOptions,
};

/// 静态编译嵌入 CC0-1.0 公有领域微型 CMYK 配置（100% 符合 GPL-3.0 分发要求）
static BUILTIN_FREE_CMYK_ICC: &[u8] = include_bytes!("../assets/icc/CGATS001Compat-v2-micro.icc");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkingSpace {
    Srgb8,               // 轨 A：列表缩略图缓存 & 通用网页导出
    LinearDisplayP3Fp16, // 轨 B：精看视口 / 自由画板 / 软打样统一线性中间态
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColorModel {
    Rgb,
    Cmyk,
    Gray,
    Lab,
}

#[derive(Debug, Clone)]
pub struct SourceColorMeta {
    pub model: ColorModel,
    pub profile_name: String,
    pub bit_depth: u8,
    pub is_hdr: bool,
    pub has_gain_map: bool,
    pub needs_wide_pipeline: bool,
}

pub struct ColorCore {
    srgb_profile: ColorProfile,
    linear_p3_profile: ColorProfile,
    default_cmyk_profile: ColorProfile, // 默认内置 CC0 配置；支持运行期挂载系统/用户本地 ICC
    discovered_system_iccs: Vec<(String, PathBuf)>,
}

impl ColorCore {
    pub fn new() -> Result<Self, moxcms::CmsError> {
        Ok(Self {
            srgb_profile: ColorProfile::new_srgb(),
            linear_p3_profile: ColorProfile::new_display_p3(), // 实际管线配置为线性 TRC 变体
            default_cmyk_profile: ColorProfile::new_from_slice(BUILTIN_FREE_CMYK_ICC)?,
            discovered_system_iccs: Self::scan_os_color_directories(),
        })
    }

    /// 只读扫描操作系统本地色彩目录（不随安装包分发专有文件，严守 GPL-3.0 边界）
    fn scan_os_color_directories() -> Vec<(String, PathBuf)> {
        let mut dirs = Vec::new();
        #[cfg(target_os = "windows")]
        dirs.push(PathBuf::from(r"C:\Windows\System32\spool\drivers\color"));
        #[cfg(target_os = "macos")]
        {
            dirs.push(PathBuf::from("/Library/ColorSync/Profiles"));
            dirs.push(PathBuf::from("/System/Library/ColorSync/Profiles"));
        }
        #[cfg(target_os = "linux")]
        {
            dirs.push(PathBuf::from("/usr/share/color/icc"));
            dirs.push(PathBuf::from("/usr/local/share/color/icc"));
        }

        let mut found = Vec::new();
        for dir in dirs {
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                        if ext.eq_ignore_ascii_case("icc") || ext.eq_ignore_ascii_case("icm") {
                            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                                found.push((stem.to_string(), path));
                            }
                        }
                    }
                }
            }
        }
        found
    }

    /// 允许用户在首选项中切换使用本机已有的印刷 ICC（如本机安装的 GRACoL / ISOcoated）
    pub fn set_user_local_cmyk_fallback(&mut self, local_icc_path: &std::path::Path) -> Result<(), String> {
        let bytes = std::fs::read(local_icc_path).map_err(|e| e.to_string())?;
        let prof = ColorProfile::new_from_slice(&bytes).map_err(|e| format!("{:?}", e))?;
        self.default_cmyk_profile = prof;
        Ok(())
    }

    /// 将缩小后的非预乘像素块转换为 8-bit sRGB RGBA/RGBX（供缩略图落盘）
    pub fn convert_to_srgb8(
        &self,
        src_pixels: &[u8],
        src_model: ColorModel,
        raw_icc: Option<&[u8]>,
    ) -> Result<Vec<u8>, moxcms::CmsError> {
        let src_prof = match (src_model, raw_icc) {
            (_, Some(bytes)) => ColorProfile::new_from_slice(bytes)
                .unwrap_or_else(|_| self.fallback_for(src_model)),
            (ColorModel::Cmyk, None) => self.default_cmyk_profile.clone(),
            _ => return Ok(src_pixels.to_vec()),
        };

        let opts = TransformOptions {
            rendering_intent: RenderingIntent::Perceptual,
            allow_use_cicp_transfer: true,
            barycentric_weight_scale: BarycentricWeightScale::High,
            interpolation_method: InterpolationMethod::Tetrahedral,
            black_point_compensation: true,
            ..Default::default()
        };

        let transform = src_prof.create_transform_8bit(
            Layout::Rgba,
            &self.srgb_profile,
            Layout::Rgba,
            opts,
        )?;

        let mut dst = vec![0u8; src_pixels.len()];
        transform.transform(src_pixels, &mut dst)?;
        Ok(dst)
    }

    /// 烘培 33x33x33 GPU 3D LUT（供屏幕校准与印刷 CMYK 软打样实时采样）
    pub fn build_3d_lut_33(
        &self,
        src_space: WorkingSpace,
        screen_icc: &[u8],
        soft_proof_icc: Option<&[u8]>,
        proof_intent: RenderingIntent,
    ) -> Result<Vec<f32>, moxcms::CmsError> {
        let src_prof = match src_space {
            WorkingSpace::Srgb8 => &self.srgb_profile,
            WorkingSpace::LinearDisplayP3Fp16 => &self.linear_p3_profile,
        };
        let dst_prof = ColorProfile::new_from_slice(screen_icc)?;

        let mut grid_in = Vec::with_capacity(33 * 33 * 33 * 3);
        for b in 0..33 {
            for g in 0..33 {
                for r in 0..33 {
                    grid_in.push(r as f32 / 32.0);
                    grid_in.push(g as f32 / 32.0);
                    grid_in.push(b as f32 / 32.0);
                }
            }
        }

        let mut rgb_mid = vec![0.0f32; grid_in.len()];
        if let Some(proof_bytes) = soft_proof_icc {
            let proof_prof = ColorProfile::new_from_slice(proof_bytes)?;
            let mut cmyk_buf = vec![0.0f32; 33 * 33 * 33 * 4];
            let t_to_cmyk = src_prof.create_transform_f32(
                Layout::Rgb,
                &proof_prof,
                Layout::Rgba,
                TransformOptions {
                    rendering_intent: proof_intent,
                    interpolation_method: InterpolationMethod::Tetrahedral,
                    black_point_compensation: true,
                    ..Default::default()
                },
            )?;
            t_to_cmyk.transform(&grid_in, &mut cmyk_buf)?;

            let t_to_screen = proof_prof.create_transform_f32(
                Layout::Rgba,
                &dst_prof,
                Layout::Rgb,
                TransformOptions {
                    rendering_intent: RenderingIntent::RelativeColorimetric,
                    interpolation_method: InterpolationMethod::Tetrahedral,
                    ..Default::default()
                },
            )?;
            t_to_screen.transform(&cmyk_buf, &mut rgb_mid)?;
        } else {
            let t_direct = src_prof.create_transform_f32(
                Layout::Rgb,
                &dst_prof,
                Layout::Rgb,
                TransformOptions {
                    rendering_intent: RenderingIntent::RelativeColorimetric,
                    interpolation_method: InterpolationMethod::Tetrahedral,
                    black_point_compensation: true,
                    ..Default::default()
                },
            )?;
            t_direct.transform(&grid_in, &mut rgb_mid)?;
        }

        let mut rgba_out = Vec::with_capacity(33 * 33 * 33 * 4);
        for chunk in rgb_mid.chunks_exact(3) {
            rgba_out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 1.0]);
        }
        Ok(rgba_out)
    }

    fn fallback_for(&self, model: ColorModel) -> ColorProfile {
        match model {
            ColorModel::Cmyk => self.default_cmyk_profile.clone(),
            _ => self.srgb_profile.clone(),
        }
    }
}
```

---

## 第四章：Qt6 `QRhi` 广色域、软打样与 HDR/SDR 实时渲染

> **GPL-3.0 专属优势**：采用 GPL-3.0 开源授权后，工程可合法使用 Qt6 开源版下的 **`QtShaderTools`（`qsb` 离线/运行期着色器烘培工具链）** 及全部 Qt Quick 模块，无需受限于商业闭源下的 LGPL 动态替换约束。

### 4.1 规避全局 `scRGB` 陷阱：UI 与 HDR 画布渲染层隔离
对整个 Qt Quick 主窗口全局开启 `QSG_RHI_HDR=scrgb`（`QRhiSwapChain::HDRExtendedSrgbLinear`）会导致常规 QML 非线性 sRGB 控件灰阶严重泛白、桌面 SDR 亮度锁死在 80 nits，且透明圆角无边框窗口在部分驱动下与 HDR 交换链冲突。采用以下分层隔离：
1. **首选架构（SDR 主界面 + 独立原生 HDR 看图视口）**：主窗口（侧边栏、搜索框、毛玻璃面板、`sRGB8` 缩略图网格）保持标准 **SDR 交换链**；单图精看视口、预览灯箱或自由画板挂载独立原生子表面（独立 `QQuickWindow` 或嵌入 `QRhiWidget`），仅在 `is_hdr == true` 且屏幕支持 HDR 时激活 `HDRExtendedSrgbLinear`。
2. **备选架构（同窗口离屏线性补偿合成）**：全屏同窗悬浮毛玻璃 HUD 时，将 QML UI 树绑定至离屏 `ShaderEffectSource`（SDR `RGBA8`），在合成 Shader 中对 UI 纹理执行 `sRGB → Linear` 解码并乘以 `sdrWhiteLevel / 80.0` 亮度对齐系数后与 HDR 画布混合。

### 4.2 跨平台屏幕色域闭环与 `sRGB8` 网格防过饱和
* **Windows / Linux（未开启系统全桌面自动色彩管理时）**：
  * 监听窗口启动、`QWindow::screenChanged` 及系统显示变更事件（如 `WM_DISPLAYCHANGE`），抓取当前显示器校准 ICC（`GetICMProfileW` / X11 `_ICC_PROFILE` / Wayland `wp_color_management_v1`）。
  * **防止 `sRGB8` 缩略图在广色域屏过饱和**：在 QML 缩略图网格容器全局挂载 **1 张 `WorkingSpace::Srgb8 → 当前屏幕 ICC` 的 3D LUT**。全库数万张 `sRGB8` 缩略图在 98% Display P3 或 Adobe RGB 专业屏上即可精准还原标准 sRGB 色彩；跨屏拖拽时仅切换该 140 KB LUT。
* **macOS（Metal + ColorSync / EDR）与已开启 Windows ACM 环境**：
  * 对 `sRGB8` 纹理直接标记 `QColorSpace::SRgb` 并旁路软件侧 3D LUT（防双重校准）；对精看画布标记 `Linear Display P3` / `Extended sRGB`，交由系统硬件合成器低功耗多屏映射。

### 4.3 事件驱动 Headroom 与单趟（Single-Pass）片元着色器
不在每帧轮询 `swapChain->hdrInfo()`，仅在跨屏或系统显示事件触发时读取一次 `headroom = maxLuminance / sdrWhiteLevel`（SDR 屏固定为 `1.0`）并缓存进 Uniform。单趟 Shader 一次采样完成 **反预乘 → Gain Map 动态合成 → HDR→SDR 实时色调映射 → 3D LUT 屏幕校准/软打样 → 恢复预乘**：

```glsl
#version 440

layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform CanvasParams {
    int u_input_mode;         // 0 = sRGB8, 1 = GainMap 双纹理, 2 = Linear P3 / scRGB FP16
    float u_display_headroom; // 当前屏幕可用 Headroom（SDR 屏为 1.0，HDR 屏如 3.5）
    float u_img_gain_max;     // Gain Map 记录的最大 log2 增益
    float u_img_gain_min;     // Gain Map 记录的最小 log2 增益
    float u_exposure_ev;      // 设计师检视曝光补偿滑块（默认 0.0）
    int u_tonemap_op;         // 0 = ITU-R BT.2390 (摄影默认), 1 = AgX Neutral (CG/设计稿防偏色)
    int u_enable_3dlut;       // 1 = 启用屏幕校准 / 软打样 3D LUT, 0 = 系统托管旁路
};

layout(binding = 1) uniform sampler2D u_base_tex;     // sRGB8 / SDR Base / RGBA16F 主纹理
layout(binding = 2) uniform sampler2D u_gainmap_tex;  // ISO 21496-1 低分辨率增益图
layout(binding = 3) uniform sampler3D u_display_lut;  // 33x33x33 校准与软打样 3D LUT

vec3 srgb_to_linear(vec3 c) {
    bvec3 cutoff = lessThanEqual(c, vec3(0.04045));
    vec3 lower = c / 12.92;
    vec3 higher = pow((c + 0.055) / 1.055, vec3(2.4));
    return mix(higher, lower, cutoff);
}

vec3 linear_to_srgb(vec3 c) {
    bvec3 cutoff = lessThanEqual(c, vec3(0.0031308));
    vec3 lower = c * 12.92;
    vec3 higher = 1.055 * pow(max(c, vec3(0.0)), vec3(1.0 / 2.4)) - 0.055;
    return mix(higher, lower, cutoff);
}

vec3 apply_headroom_rolloff(vec3 linear_rgb, float headroom) {
    float peak = max(max(linear_rgb.r, linear_rgb.g), linear_rgb.b);
    float knee = headroom * 0.75;
    if (peak <= knee) return linear_rgb;
    float compressed = knee + (headroom - knee) * tanh((peak - knee) / max(headroom - knee, 1e-4));
    return linear_rgb * (compressed / max(peak, 1e-5));
}

void main() {
    vec4 texel = texture(u_base_tex, v_uv);
    vec3 rgb = (texel.a > 1e-5) ? (texel.rgb / texel.a) : vec3(0.0);

    if (u_input_mode == 1) {
        // Gain Map HDR：SDR 屏 (headroom <= 1.0) 时 weight = 0，100% 原样呈现 SDR Base
        vec3 base_lin = srgb_to_linear(rgb);
        float weight = clamp(log2(max(u_display_headroom, 1.0)) / max(u_img_gain_max, 1e-4), 0.0, 1.0);
        if (weight > 0.0) {
            float g = texture(u_gainmap_tex, v_uv).r;
            float log_boost = mix(u_img_gain_min, u_img_gain_max, g) * weight;
            rgb = base_lin * exp2(log_boost + u_exposure_ev);
        } else {
            rgb = base_lin * exp2(u_exposure_ev);
        }
    } else if (u_input_mode == 2) {
        rgb = rgb * exp2(u_exposure_ev);
        rgb = apply_headroom_rolloff(rgb, max(u_display_headroom, 1.0));
    }

    if (u_enable_3dlut == 1) {
        vec3 lut_in = clamp(rgb, 0.0, 1.0);
        vec3 lut_coord = (lut_in * 32.0 + 0.5) / 33.0; // 半纹素中心校准
        rgb = texture(u_display_lut, lut_coord).rgb;
    } else if (u_input_mode == 1 && u_display_headroom <= 1.0) {
        rgb = linear_to_srgb(rgb);
    }

    fragColor = vec4(rgb * texel.a, texel.a);
}
```

---

## 第五章：零拷贝 FFI、超大图虚拟瓦片与硬件资源护栏

### 5.1 消除 Stacked Borrows UB 的 Rust → Qt6 零拷贝桥接
使用 `ManuallyDrop` 直接拆解 `Vec<u8>` 三元组，向 Qt6 传递只读 `const uchar*` 并用 `checked_mul` 防御畸形图片头引发的 `qsizetype` 整数溢出：

```rust
use std::ffi::c_void;
use std::mem::ManuallyDrop;

#[repr(C)]
pub enum BridgePixelFormat {
    Rgba8888Premul = 0, // QImage::Format_RGBA8888_Premultiplied (4 bytes/px)
    Rgbx8888 = 1,       // QImage::Format_RGBX8888 (4 bytes/px)
    Rgba16FpPremul = 2, // QImage::Format_RGBA16FPx4_Premultiplied (8 bytes/px)
}

struct RustVecAllocation {
    ptr: *mut u8,
    len: usize,
    cap: usize,
}

#[repr(C)]
pub struct ZeroCopyQImage {
    pub data: *const u8,       // 绑定 Qt6 const uchar* 重载，修改时自动 CoW
    pub width: i32,
    pub height: i32,
    pub bytes_per_line: isize, // 对齐 64 位 Qt6 qsizetype
    pub format: BridgePixelFormat,
    pub cleanup_token: *mut c_void,
}

pub fn export_vec_to_qt(
    buf: Vec<u8>,
    width: i32,
    height: i32,
    format: BridgePixelFormat,
) -> Option<ZeroCopyQImage> {
    if width <= 0 || height <= 0 {
        return None;
    }
    let bpp: isize = match format {
        BridgePixelFormat::Rgba8888Premul | BridgePixelFormat::Rgbx8888 => 4,
        BridgePixelFormat::Rgba16FpPremul => 8,
    };
    let bytes_per_line = (width as isize).checked_mul(bpp)?;
    let min_bytes = (bytes_per_line as usize).checked_mul(height as usize)?;
    if buf.len() < min_bytes {
        return None;
    }

    let mut manual = ManuallyDrop::new(buf);
    let ptr = manual.as_mut_ptr();
    let len = manual.len();
    let cap = manual.capacity();

    let alloc = Box::new(RustVecAllocation { ptr, len, cap });
    Some(ZeroCopyQImage {
        data: ptr as *const u8,
        width,
        height,
        bytes_per_line,
        format,
        cleanup_token: Box::into_raw(alloc) as *mut c_void,
    })
}

#[no_mangle]
pub unsafe extern "C" fn rust_release_qimage_buffer(token: *mut c_void) {
    if !token.is_null() {
        let alloc = Box::from_raw(token as *mut RustVecAllocation);
        drop(Vec::from_raw_parts(alloc.ptr, alloc.len, alloc.cap));
    }
}
```

### 5.2 超大长图（单边 `> 8192 px`）自动视口虚拟瓦片
针对电商详情长图、网页长截图与条漫（如 `1920 × 32000`），规避显卡 2D 纹理单边 **`16384 px`** 硬上限：探测到单边 `> 8192 px` 或总像素 `> 6400 万` 时，自动生成 **1 张 `2048 px` 全局低清鸟瞰底图**，并将原图划分为 **`2048 × 2048` 视口虚拟瓦片**，仅对当前可视区域命中的瓦片做局部解码、色彩转换与上传，移出视口的瓦片按显存预算（如 `256 MB`）执行 LRU 淘汰。

### 5.3 动图流式双缓冲与四大内存/并发护栏
* **动图流式双缓冲 ABI**：对 GIF、APNG、动图 WebP 与动图 AVIF 暴露流式帧迭代器（`anim_open` / `anim_next_frame` / `anim_close`），内存仅保留前序参考帧与当前合成帧两块缓冲区。
* **LIFO 视口优先队列 + 逐行原子取消**：快速滚轮翻页时优先响应当前停留在视口内的卡片；通过 `Arc<AtomicBool>` 在解码扫描行与 `moxcms` 分块循环中高频轮询，滚出视口立即中断任务。
* **文件头预检防解压炸弹**：只读前 `64 KB` 预检像素总量，拦截畸形超大 Progressive JPEG 全量内存分配，强制转入分块降采样护栏。
* **交互与批处理双模并发控制**：前台看图并发限制为 `min(物理核数, 4)`；后台批量转码采用**在途像素字节预算信号量（如全局上限 `512 MB`）**，防止同时解多张 8K 16-bit PSD 撑爆内存。

---

## 第六章：离线 HDR→SDR 导出与全格式转换流水线

### 6.1 免重编码无损快车道（Zero-Decode Fast-Path）
* **无损旋转与元数据清洗**：EXIF 方向矫正、90° 倍数旋转或隐私元数据擦除直接执行 JPEG DCT 系数变换或 PNG/WebP Chunk 流式重写，0 画质损耗。
* **JPEG ⇄ JXL 无损重打包**：通过 L3 `libjxl`（`BSD-3-Clause`）将存量 JPEG 无损缩减约 **15%–22%** 体积，且支持逐字节 100% 还原原 JPEG。

### 6.2 离线 HDR→SDR 高精度 CPU 导出六步管线
1. **原生 SDR 优先直出**：自带 ISO 21496-1 / Apple Gain Map 且未调曝光时，无损剥离直出内嵌 SDR Base 层。
2. **稳健分位数测光**：单层 PQ / HLG / EXR 解码为线性 `RGBA32F`，以 **ITU-R BT.2408 参考白（203 nits）** 结合全图 **`99.8%` 亮度分位数**确定映射上限，防止单颗高光噪点拉黑全图。
3. **同源色调映射**：执行与 GPU 预览数学一致的 **BT.2390 EETF** 或 **AgX** 算法，确保“预览所见即导出所得”。
4. **OkLCh 保色相色域收敛 + `moxcms` 目标空间映射**：沿 OkLCh 彩度轴平滑收敛 Rec.2020 / P3 超界像素后，经 `moxcms` 输出目标色域（`sRGB`、`Display P3` 或印刷 `CMYK`）。
5. **1 LSB TPDF 防断层抖动量化**：量化至 8-bit 前注入三角概率分布抖动，消除暗部与天空渐变断层。
6. **HDR 元数据强制清洗**：嵌入目标 SDR ICC，**强制剥离** `cICP`（PQ/HLG）、`mDCv`、`cLLi` 及旧 Gain Map `APP2`/XMP 块，防止导出图被浏览器误判为 HDR 过曝。

### 6.3 目标编码器分层与 UI 稿防发虚分流
* **L1 内置极速编码**：PNG（`png` + `fdeflate`，压缩快 3–4 倍）、JPEG（`jpeg-encoder`）、UltraHDR 双层合成（`ultrahdr-core` + MPF 封装）、无损 WebP、TIFF。
* **L3 专业编码插件分流**：有损 WebP（`libwebp`）、极限压缩 JPEG（可选 `mozjpeg`）；导出 AVIF 时做双路分流——摄影与渲染图走 **`SVT-AV1`（YUV 4:2:0 极速压缩）**，含细小红字与锐利图标的 UI 稿自动切至 **`rav1e` / `libaom` 的 YUV 4:4:4 通道**，杜绝彩字边缘渗色发虚。

---

## 第七章：双端极致瘦身、GPL-3.0 自动化门禁与落地路线

### 7.1 Cargo 混合编译优化（最小体积 + 满血 SIMD）

```toml
[profile.release]
opt-level = "z"         # 容器解析、FFI 胶水与任务调度追求最小机器码体积
lto = "fat"             # 跨 crate 全局死代码消除
codegen-units = 1
panic = "abort"         # 移除栈展开表，缩减数百 KB 至上 MB
strip = "symbols"       # 剥离调试与符号表

# 仅对像素编解码、色彩矩阵、矢量光栅化与缩放核心单独开启最高 SIMD 自动向量化
[profile.release.package.png]
opt-level = 3
[profile.release.package.fdeflate]
opt-level = 3
[profile.release.package.zune-jpeg]
opt-level = 3
[profile.release.package.jpeg-encoder]
opt-level = 3
[profile.release.package.ultrahdr-core]
opt-level = 3
[profile.release.package.image-webp]
opt-level = 3
[profile.release.package.tiff]
opt-level = 3
[profile.release.package.fast_image_resize]
opt-level = 3
[profile.release.package.moxcms]
opt-level = 3
[profile.release.package.resvg]
opt-level = 3
[profile.release.package.hayro]
opt-level = 3
```

### 7.2 GPL-3.0 持续集成门禁（`deny.toml`）与开源分发清单
在仓库根目录配置 `cargo-deny`，在 CI 阶段自动阻断任何意外引入的 `AGPL-3.0`、`GPL-2.0-only` 或专有商业许可证传递依赖：

```toml
# deny.toml — 严守纯 GPL-3.0 开源分发边界的自动化审查配置
[licenses]
confidence-threshold = 0.85
allow = [
    "GPL-3.0-only",
    "GPL-3.0-or-later",
    "LGPL-3.0-only",
    "LGPL-3.0-or-later",
    "LGPL-2.1-only",       # 依据 LGPL-2.1 第 3 条合法向 GPL-3.0 组合
    "LGPL-2.1-or-later",
    "GPL-2.0-or-later",    # 仅放行带 or-later 升级条款的包；严禁放行 GPL-2.0-only
    "Apache-2.0",          # 与 GPL-3.0 官方兼容
    "MIT",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "BSD-3-Clause-Clear",  # SVT-AV1 / libaom 采用，FSF 认证兼容 GPL-3.0
    "ISC",
    "Zlib",
    "MPL-2.0",
    "Unicode-3.0",
    "CC0-1.0",             # 内置自由 CMYK ICC 采用
]
```

**发版打包合规三件套**：
1. 根目录放置完整 `COPYING` / `LICENSE`（GNU GPL-3.0 正文），若组合了 Qt6 `GPL-3.0-only` 模块则统一按 `GPL-3.0-only` 声明分发，若全动态链接 `LGPL-3.0` Qt6 模块则主程序可声明为 `GPL-3.0-or-later`。
2. 随安装包附带自动生成的 `THIRD_PARTY_NOTICES.md`，完整保留 `Apache-2.0`（含 `NOTICE` 文件）、`MIT`、`BSD` 及内置自由 ICC 的原始版权声明（满足 GPL-3.0 第 7 条附加通知保留义务）。
3. 清理 Qt 自带 `plugins/imageformats/` 冗余插件，并确认安装包内未混入微软 `WindowsCodecs.dll`、未混入 Ghostscript 二进制及任何非自由商业 `.icc` 文件。

### 7.3 四阶段工程落地路线图

| 阶段 | 里程碑目标 | 关键交付物 |
| :--- | :--- | :--- |
| **Phase 1：GPL-3.0 合规底座与 `sRGB8` 缩略图管线** | 跑通许可证门禁、零拷贝看图与高色准列表 | 配置 `cargo-deny` 门禁；完成 `color_core`（内置 `CC0` 自由 CMYK ICC + 系统色彩目录只读扫描 + 本地 ICC 导入）、L1 核心位图解码、无 UB 零拷贝 `QImage` FFI、Zero-Chunk WebP `sRGB8` 缩略图落盘及网格全局 3D LUT 校准。 |
| **Phase 2：广色域 `FP16` 画布、软打样与超大图瓦片** | 覆盖设计矢量/工程格式与印刷审稿 | 接入 `resvg`、`hayro`、DOS-EPS 内嵌预览头极速提取及工程包 `preview.png` 直取；实现双击异步 `Linear Display P3 FP16` 升维、`>8192 px` 视口虚拟瓦片、CMYK 软打样 3D LUT 切换、原始色值吸管及常驻 `gs` 外部 CLI 管道兜底。 |
| **Phase 3：HDR 隔离视口、L2 系统补位与离线 HDR→SDR** | 打通跨平台真 HDR 显示与高保真 SDR 交付 | 实现看图视口 `HDRExtendedSrgbLinear` 隔离渲染、`ultrahdr-core` + `zune-jpeg` 双纹理合成、Windows WIC `.jxr` 硬解补位、事件驱动 `hdrInfo()` 缓存，以及 BT.2390/AgX + OkLCh + TPDF 抖动离线 HDR→SDR 导出流水线。 |
| **Phase 4：L3 常驻插件生态与全格式批处理引擎** | 补齐次世代/影视/原片格式与防 OOM 转码 | 封装宿主分配内存的 L3 插件 C ABI，接入 `dav1d` / `SVT-AV1`+`rav1e`(4:4:4) / `libjxl` / `libwebp` / `exr` / `rawler` / 裁剪版 `PDFium`（及可选独立 `libheif` 扩展包），上线无损直通快车道与字节预算并发批处理转码器。 |