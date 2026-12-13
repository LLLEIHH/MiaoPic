# MiaoPic v3 L3 常驻动态编解码插件构建与 GPL-3.0 合规指南

> 本文档对应架构规范第 2.1、2.2、2.3、6.1、6.3 节。所有 L3 插件均以独立动态库（Windows `miaopic_codec_*.dll` / macOS `libmiaopic_codec_*.dylib` / Linux `libmiaopic_codec_*.so`）形式按需加载，主程序零体积膨胀。

## 1. 稳定 C ABI v2 与安全契约

所有 L3 插件必须包含并导出 [miaopic_codec_plugin_v2.h](../sdk/miaopic_codec_plugin_v2.h) 定义的纯 C 符号：

- **必填符号**：
  - `miaopic_codec_plugin_info()`：声明 `MIAOPIC_CODEC_ABI_V2`（值为 `2`）、名称、版本、SPDX 许可证、解码/编码扩展名列表及能力标志位 `caps_flags`。
  - `miaopic_codec_probe(...)`：零像素分配探测尺寸、像素格式（`RGBA8` / `RGBA16F` / `RGBA32F`）、HDR 类型、所需像素字节数及 ICC 字节数。
  - `miaopic_codec_decode_into(...)`：向宿主 Rust 校验字节预算并分配好的缓冲区填充像素与 ICC（严禁插件跨 CRT 堆移交堆指针给宿主释放）。
- **可选符号（ABI v2 单次流式输出）**：
  - `miaopic_codec_encode_into(rgba_ptr, rgba_len, params, out_sink)`：单次编码并通过宿主提供的 `out_sink->write_fn(ctx, data, len)` 流式写入宿主 `Vec<u8>`，彻底消除旧版两步二次重编码与跨 CRT 释放风险。支持 `params->chroma_444` 标志实现 AVIF UI 锐利图文 4:4:4 与摄影 4:2:0 自动分流，并新增 `params->has_bg_rgb` + `params->bg_rgb[3]` 供 JPEG 等不透明格式扁平化透明背景。
  - `miaopic_codec_transcode_into(src_ptr, src_len, src_ext_utf8, dst_ext_utf8, out_sink)`：单次流式无损重打包（专供 `libjxl` 实现 JPEG ⇄ JXL 15%–22% 无损缩容与逐字节还原）。
- **进程常驻不卸载**：宿主加载动态库后永不调用 `FreeLibrary` / `dlclose`，避免 `libjxl`、`SVT-AV1` 等多线程编解码库线程池 TLS 卸载死锁或异步 `QImage` UAF。
- **运行期 GPL-3.0 许可证门禁**：宿主会校验 `spdx_license`，任何声明 `AGPL-*`、`GPL-2.0-only`、`SSPL-*` 或 `Proprietary` 的动态库都会被直接拒载。

## 2. 官方 L3 动态插件矩阵（100% 兼容 GPL-3.0）

| 插件库名 | 覆盖格式与能力位 | 上游核心库 | SPDX 许可证 | 构建与分发策略 |
| :--- | :--- | :--- | :--- | :--- |
| `miaopic_codec_reference` | `.tga`（编/解）、`.dds`（RGBA8 + DX10 RGBA16F HDR） | 仓库内置 Rust `cdylib` | `GPL-3.0-or-later` | **仅限开发与集成测试夹具**：运行 `v3/scripts/build-l3-plugins.ps1 -Target reference` 输出至 `v3/codecs-l3-dev/`，严禁随生产安装包打包进入 `codecs-l3/` |
| `miaopic_codec_avif` | `.avif` 解码 + 双路编码（`ENCODE_AVIF_420` + `ENCODE_AVIF_444`） | `dav1d`（解）+ `SVT-AV1`（4:2:0 摄影）+ `rav1e`（4:4:4 UI 锐字） | `BSD-2-Clause AND BSD-3-Clause-Clear` | 当 `params->chroma_444 == 1` 时路由至 `rav1e` 4:4:4 防止红字渗色；否则走 `SVT-AV1` 4:2:0 极速编码 |
| `miaopic_codec_jxl` | `.jxl` 解/编 + `TRANSCODE_JPEG_JXL` 无损重打包 | `libjxl` | `BSD-3-Clause` | 启用 `JxlEncoderAddJPEGFrame` / `JxlDecoderSetJPEGBuffer` 实现存量 JPEG 无损缩减 15%–22% 且逐字节可逆 |
| `miaopic_codec_webp_mozjpeg` | `.webp` 有损高速编码 + `.jpg` 极限压缩（可选） | `libwebp` + `mozjpeg` | `BSD-3-Clause AND IJG` | `libwebp` 启用 `sharp_yuv`；`mozjpeg` 仅作为可选极限压图编码器 |
| `miaopic_codec_raw_exr` | 相机 RAW 16-bit 线性原片（`RAW_LINEAR_16BIT`）+ OpenEXR 高级压缩（DWAA/B44） | `rawler` + `exr` | `LGPL-2.1-only AND BSD-3-Clause` | `rawler` 依 LGPL-2.1 第 3 条合法组合进 GPL-3.0；LightBox 勾选线性原片精查时按需加载 |
| `miaopic_codec_pdfium` | 复杂 CMYK 混合/专色/Knockout 印刷 PDF 与 `.ai`（`PDF_HIGH_PRECISION`） | **裁剪版 `PDFium`** | `BSD-3-Clause AND Apache-2.0` | **必须关闭 V8 与 XFA**（`pdf_enable_v8=false`, `pdf_enable_xfa=false`），体积缩减约 18 MB 且消除 JS 攻击面 |
| `miaopic_codec_heif_opt` | `.heic` / `.heif` 软解（`HEIF_DECODE`） | `libheif` + `libde265` | `LGPL-3.0-or-later` | **专利池解耦独立分发**：主安装包优先走 Windows WIC / macOS ImageIO 系统硬解；本插件仅作为独立可选扩展包提供源码构建脚本 |

## 3. 关键外部 C/C++ 核心裁剪编译参数

### 3.1 裁剪版 `PDFium`（必须禁用 V8 与 XFA）

```gn
# args.gn
is_debug = false
is_component_build = false
pdf_is_standalone = true
pdf_enable_v8 = false
pdf_enable_xfa = false
pdf_use_skia = false
use_custom_libcxx = false
```

关闭 V8 与 XFA 后，PDFium 不携带任何 JavaScript 引擎或专有脚本组件，仅保留纯静态印刷排版/CMYK/专色叠印光栅化管线，静态体积可减少约 18 MB，且许可证保持纯净的 `BSD-3-Clause` / `Apache-2.0`。

### 3.2 `libjxl`（开启 JPEG 无损重构）

```cmake
cmake -S libjxl -B build-jxl -G Ninja \
  -DCMAKE_BUILD_TYPE=Release \
  -DBUILD_SHARED_LIBS=OFF \
  -DBUILD_TESTING=OFF \
  -DJPEGXL_ENABLE_TOOLS=OFF \
  -DJPEGXL_ENABLE_MANPAGES=OFF \
  -DJPEGXL_ENABLE_SJPEG=OFF \
  -DJPEGXL_ENABLE_TRANSCODE_JPEG=ON
```

### 3.3 独立可选 HEIF 软解扩展（HEVC 专利隔离）

为规避 HEVC/H.265 专利池分发风险，官方主安装包**不捆绑** `libheif` / `libde265` 二进制；用户可在本地使用 `vcpkg` 或源码按需编译 `miaopic_codec_heif_opt.dll` 并放入用户目录 `%LOCALAPPDATA%\MiaoPic\codecs-l3\`：

```cmake
cmake -S libheif -B build-heif -G Ninja \
  -DCMAKE_BUILD_TYPE=Release \
  -DWITH_DE265=ON \
  -DWITH_X265=OFF \
  -DWITH_AOM_DECODER=OFF \
  -DWITH_AOM_ENCODER=OFF \
  -DWITH_DAV1D=OFF \
  -DWITH_EXAMPLES=OFF
```

## 4. 插件部署目录与发现顺序

MiaoPic 启动及刷新插件时自动扫描以下 L3 目录（仅加载符合 `miaopic_codec_*.dll` / `libmiaopic_codec_*.so` / `libmiaopic_codec_*.dylib` 命名的库）：

1. 环境变量 `MIAOPIC_L3_PLUGINS_DIR`（支持 `;` 或 `:` 分隔多目录）；
2. 主程序同级 `codecs-l3/` 目录；
3. 用户数据目录 `%LOCALAPPDATA%\MiaoPic\codecs-l3\`（与安装包解耦，便于用户自行放入独立可选插件）。
