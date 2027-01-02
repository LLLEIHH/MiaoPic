# MiaoPic v3 Third-Party Notices & Open-Source Attribution

> 本文档由 `v3/scripts/generate-third-party-notices.ps1` 基于 `v3/Cargo.lock` 与 `.cargo-vendor` 自动生成，用于履行 **GNU GPL-3.0 第 7 条** 及上游 `Apache-2.0`（含 `NOTICE` 保留）、`MIT`、`BSD`、`IJG`、`Zlib`、`MPL-2.0`、`CC0-1.0`、`SIL OFL-1.1` 原始版权声明义务。

## 1. 主程序分发许可声明（GNU GPL-3.0）

- **主程序官方发布包**：完整遵循 **GNU General Public License v3.0**（见随包分发的 `LICENSE` 与 `COPYING`）。当官方二进制组合链接了 Qt 6 中仅按 `GPL-3.0-only` 发布的模块（例如 `Qt6ShaderTools`）时，组合二进制整体按 **`GPL-3.0-only`** 条款分发；MiaoPic 自研 Rust 核心 crate 源码保留 `GPL-3.0-or-later` 兼容性（全动态链接 `LGPL-3.0` Qt6 模块时可按 `GPL-3.0-or-later` 分发）。
- **GPL-3.0 合规红线**：本分发包**零** `AGPL-3.0` 与 `GPL-2.0-only` 内存级链接依赖，**零**非自由商业 ICC 文件（`GRACoL2013` / `ISOcoated_v2` / `RSWOP`），**零**微软 `WindowsCodecs.dll` 与 Ghostscript 二进制。

## 2. 框架、自由资产、系统豁免与外置扩展合规说明

| 组件 / 层级 | 许可证（SPDX） | 合规与分发边界说明 |
| :--- | :--- | :--- |
| **Qt 6 (Quick / Gui / Core / Svg / ShaderTools)** | `LGPL-3.0-only` / `GPL-3.0-only` | 动态链接最小裁剪运行时；仅保留 `qsvg.dll` 与 `qico.dll`，已裁剪全部冗余 Qt 图像格式解码插件 |
| **FFmpeg (avcodec / avformat / avutil / swscale / swresample)** | `LGPL-2.1-or-later` | 不随主安装包分发；以插件商店独立可选包 `miaopic-video-ffmpeg` 按需热加载，纯 LGPL 共享运行时（不含 GPL-2.0-only 编码器），提供全格式视频解码、硬件加速、精确逐帧与缩略图抽帧 |
| **Sonic (waywardgeek/sonic)** | `Apache-2.0` | 随独立视频插件 `miaopic-video-ffmpeg`（`miaopic_video.dll`）分发，用于 0.25x–3.0x 倍速播放时保持自然音高 |
| **CGATS001Compat-v2-micro.icc** | `CC0-1.0` | 唯一随包内置的公有领域自由 CMYK 兜底 ICC（约 8.3 KB）；商业印刷 ICC 仅在运行期只读扫描系统目录或由用户本地导入 |
| **Noto Sans SC (Variable Font)** | `OFL-1.1` | 内置开源中文字体（随包保留 `assets/fonts/OFL.txt`） |
| **L2 系统原生硬解（Windows WIC / macOS ImageIO）** | System Library Exception (GPL-3.0 §1) | 仅调用操作系统自带接口（如 `.jxr` / 系统硬解 HEIC），绝不将系统 DLL 打包进安装程序 |
| **L3 可选常驻动态插件（`codecs-l3/`）** | `GPL-3.0-or-later` / `BSD-*` / `LGPL-2.1-only` / `LGPL-3.0-or-later` | 宿主内存托管 C ABI v2，加载前执行运行期 SPDX 门禁拒绝任何 AGPL/GPL-2.0-only 动态库；`libheif` 作为独立可选专利隔离扩展包解耦提供构建脚本 |
| **L4 本机 Ghostscript（无预览纯文本 `.eps`）** | 外部独立进程（不随包分发） | 严守 FSF 独立进程边界：不打包 `gswin64c.exe` / `gsdll64.dll`，不链接 `libgs`，仅通过 `stdin/stdout` CLI 管道调用用户本机已安装程序 |

## 3. 活跃 Rust 第三方依赖清单（共 342 项，源自 `v3/Cargo.lock`）

| Crate | Version | License (SPDX) |
| :--- | :--- | :--- |
| `ab_glyph_rasterizer` | `0.1.10` | `Apache-2.0` |
| `addr2line` | `0.27.1` | `Apache-2.0 OR MIT` |
| `adler2` | `2.0.1` | `0BSD OR MIT OR Apache-2.0` |
| `adler32` | `1.2.0` | `Zlib` |
| `allocator-api2` | `0.2.21` | `MIT OR Apache-2.0` |
| `alloc-no-stdlib` | `2.0.4` | `BSD-3-Clause` |
| `alloc-stdlib` | `0.2.4` | `BSD-3-Clause` |
| `almost-enough` | `0.4.5` | `MIT OR Apache-2.0` |
| `android_system_properties` | `0.1.7` | `MIT OR Apache-2.0` |
| `anstream` | `1.0.0` | `MIT OR Apache-2.0` |
| `anstyle` | `1.0.14` | `MIT OR Apache-2.0` |
| `anstyle-parse` | `1.0.0` | `MIT OR Apache-2.0` |
| `anstyle-query` | `1.1.5` | `MIT OR Apache-2.0` |
| `anstyle-wincon` | `3.0.11` | `MIT OR Apache-2.0` |
| `archmage` | `0.9.33` | `MIT OR Apache-2.0` |
| `archmage-macros` | `0.9.33` | `MIT OR Apache-2.0` |
| `arrayref` | `0.3.9` | `BSD-2-Clause` |
| `arrayvec` | `0.7.8` | `MIT OR Apache-2.0` |
| `assert_matches` | `1.5.0` | `MIT/Apache-2.0` |
| `atomig` | `0.4.3` | `MIT/Apache-2.0` |
| `atomig-macro` | `0.4.0` | `MIT/Apache-2.0` |
| `autocfg` | `1.5.1` | `Apache-2.0 OR MIT` |
| `avif-decode` | `3.0.0` | `BSD-3-Clause` |
| `avif-parse` | `2.1.0` | `MPL-2.0` |
| `backtrace` | `0.3.77` | `MIT OR Apache-2.0` |
| `base64` | `0.23.1` | `MIT OR Apache-2.0` |
| `bit_field` | `0.10.4` | `MIT OR Apache-2.0` |
| `bitflags` | `2.13.2` | `MIT OR Apache-2.0` |
| `bitreader` | `0.3.11` | `MIT OR Apache-2.0` |
| `bitstream-io` | `4.10.0` | `MIT/Apache-2.0` |
| `blake3` | `1.8.7` | `CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception` |
| `brotli` | `8.0.4` | `BSD-3-Clause AND MIT` |
| `brotli-decompressor` | `5.0.3` | `BSD-3-Clause/MIT` |
| `bumpalo` | `3.20.4` | `MIT OR Apache-2.0` |
| `bytecount` | `0.6.9` | `Apache-2.0/MIT` |
| `bytemuck` | `1.25.2` | `Zlib OR Apache-2.0 OR MIT` |
| `bytemuck_derive` | `1.12.1` | `Zlib OR Apache-2.0 OR MIT` |
| `byteorder` | `1.5.1` | `Unlicense OR MIT` |
| `byteorder-lite` | `0.1.0` | `Unlicense OR MIT` |
| `cbindgen` | `0.28.0` | `MPL-2.0` |
| `cc` | `1.11.3` | `MIT OR Apache-2.0` |
| `cfg-if` | `1.0.5` | `MIT OR Apache-2.0` |
| `chacha20` | `0.10.2` | `MIT OR Apache-2.0` |
| `chrono` | `0.4.46` | `MIT OR Apache-2.0` |
| `clap` | `4.6.10` | `MIT OR Apache-2.0` |
| `clap_builder` | `4.6.10` | `MIT OR Apache-2.0` |
| `clap_lex` | `1.1.2` | `MIT OR Apache-2.0` |
| `color` | `0.3.3` | `Apache-2.0 OR MIT` |
| `color_quant` | `1.1.0` | `MIT` |
| `colorchoice` | `1.0.5` | `MIT OR Apache-2.0` |
| `constant_time_eq` | `0.4.2` | `CC0-1.0 OR MIT-0 OR Apache-2.0` |
| `core-foundation-sys` | `0.8.7` | `MIT OR Apache-2.0` |
| `cpufeatures` | `0.3.1` | `MIT OR Apache-2.0` |
| `crc32fast` | `1.5.5` | `MIT OR Apache-2.0` |
| `crossbeam-deque` | `0.8.8` | `MIT OR Apache-2.0` |
| `crossbeam-epoch` | `0.9.21` | `MIT OR Apache-2.0` |
| `crossbeam-utils` | `0.8.23` | `MIT OR Apache-2.0` |
| `crunchy` | `0.2.4` | `MIT` |
| `dary_heap` | `0.3.9` | `MIT OR Apache-2.0` |
| `data-url` | `0.3.2` | `MIT OR Apache-2.0` |
| `document-features` | `0.2.12` | `MIT OR Apache-2.0` |
| `either` | `1.19.0` | `MIT OR Apache-2.0` |
| `enough` | `0.4.5` | `MIT OR Apache-2.0` |
| `enumn` | `0.1.14` | `MIT OR Apache-2.0` |
| `equivalent` | `1.0.3` | `Apache-2.0 OR MIT` |
| `errno` | `0.3.15` | `MIT OR Apache-2.0` |
| `euclid` | `0.22.14` | `MIT OR Apache-2.0` |
| `exr` | `1.74.3` | `BSD-3-Clause` |
| `fallible_collections` | `0.5.2` | `MIT OR Apache-2.0` |
| `fallible-iterator` | `0.3.0` | `MIT/Apache-2.0` |
| `fallible-streaming-iterator` | `0.1.9` | `MIT/Apache-2.0` |
| `fast_image_resize` | `6.2.0` | `MIT OR Apache-2.0` |
| `fastrand` | `2.5.0` | `Apache-2.0 OR MIT` |
| `fax` | `0.2.7` | `MIT` |
| `fdeflate` | `0.3.7` | `MIT OR Apache-2.0` |
| `fearless_simd` | `0.7.0` | `Apache-2.0 OR MIT` |
| `fearless_simd` | `1.3.0` | `Apache-2.0 OR MIT` |
| `find-msvc-tools` | `0.1.15` | `MIT OR Apache-2.0` |
| `flate2` | `1.1.11` | `MIT OR Apache-2.0` |
| `float-cmp` | `0.9.0` | `MIT` |
| `foldhash` | `0.2.0` | `Zlib` |
| `fontconfig-parser` | `0.5.8` | `MIT` |
| `fontdb` | `0.24.0` | `MIT` |
| `font-types` | `0.12.7` | `MIT OR Apache-2.0` |
| `futures-core` | `0.3.34` | `MIT OR Apache-2.0` |
| `futures-task` | `0.3.34` | `MIT OR Apache-2.0` |
| `futures-util` | `0.3.34` | `MIT OR Apache-2.0` |
| `getrandom` | `0.4.3` | `MIT OR Apache-2.0` |
| `gif` | `0.14.2` | `MIT OR Apache-2.0` |
| `gimli` | `0.34.1` | `MIT OR Apache-2.0` |
| `glifo` | `0.4.0` | `Apache-2.0 OR MIT` |
| `glob` | `0.3.4` | `MIT OR Apache-2.0` |
| `guillotiere` | `0.7.0` | `MIT/Apache-2.0` |
| `half` | `2.7.1` | `MIT OR Apache-2.0` |
| `harfrust` | `0.15.0` | `MIT` |
| `hashbrown` | `0.16.1` | `MIT OR Apache-2.0` |
| `hashbrown` | `0.17.2` | `MIT OR Apache-2.0` |
| `hashlink` | `0.12.2` | `MIT OR Apache-2.0` |
| `hayro` | `0.9.0` | `Apache-2.0 OR MIT` |
| `hayro-ccitt` | `0.5.0` | `Apache-2.0 OR MIT` |
| `hayro-cmap` | `0.1.2` | `Apache-2.0 OR MIT` |
| `hayro-font` | `0.5.0` | `Apache-2.0 OR MIT` |
| `hayro-interpret` | `0.9.0` | `Apache-2.0 OR MIT` |
| `hayro-jbig2` | `0.4.0` | `Apache-2.0 OR MIT` |
| `hayro-jpeg2000` | `0.5.0` | `Apache-2.0 OR MIT` |
| `hayro-postscript` | `0.2.0` | `Apache-2.0 OR MIT` |
| `hayro-syntax` | `0.9.0` | `Apache-2.0 OR MIT` |
| `heck` | `0.4.1` | `MIT OR Apache-2.0` |
| `heck` | `0.5.0` | `MIT OR Apache-2.0` |
| `hex` | `0.4.3` | `MIT OR Apache-2.0` |
| `iana-time-zone` | `0.1.65` | `MIT OR Apache-2.0` |
| `iana-time-zone-haiku` | `0.1.2` | `MIT OR Apache-2.0` |
| `image` | `0.25.10` | `MIT OR Apache-2.0` |
| `imagesize` | `0.15.0` | `MIT` |
| `image-webp` | `0.2.4` | `MIT OR Apache-2.0` |
| `imgref` | `1.12.3` | `CC0-1.0 OR Apache-2.0` |
| `include-flate` | `0.3.5` | `Apache-2.0` |
| `include-flate-codegen` | `0.3.5` | `Apache-2.0` |
| `include-flate-compress` | `0.3.5` | `Apache-2.0` |
| `indexmap` | `2.14.2` | `Apache-2.0 OR MIT` |
| `inotify` | `0.11.5` | `ISC` |
| `inotify-sys` | `0.1.8` | `ISC` |
| `is_terminal_polyfill` | `1.70.2` | `MIT OR Apache-2.0` |
| `itertools` | `0.14.0` | `MIT OR Apache-2.0` |
| `itoa` | `1.0.19` | `MIT OR Apache-2.0` |
| `jieba-macros` | `0.11.0` | `MIT` |
| `jieba-rs` | `0.11.0` | `MIT` |
| `jobserver` | `0.1.35` | `MIT OR Apache-2.0` |
| `jpeg-decoder` | `0.3.2` | `MIT OR Apache-2.0` |
| `jpeg-encoder` | `0.7.1` | `(MIT OR Apache-2.0) AND IJG` |
| `js-sys` | `0.3.107` | `MIT OR Apache-2.0` |
| `jxl-bitstream` | `1.1.0` | `MIT OR Apache-2.0` |
| `jxl-coding` | `1.0.1` | `MIT OR Apache-2.0` |
| `jxl-color` | `0.11.0` | `MIT OR Apache-2.0` |
| `jxl-frame` | `0.13.3` | `MIT OR Apache-2.0` |
| `jxl-grid` | `0.6.2` | `MIT OR Apache-2.0` |
| `jxl-image` | `0.13.0` | `MIT OR Apache-2.0` |
| `jxl-jbr` | `0.2.1` | `MIT OR Apache-2.0` |
| `jxl-modular` | `0.11.3` | `MIT OR Apache-2.0` |
| `jxl-oxide` | `0.12.6` | `MIT OR Apache-2.0` |
| `jxl-oxide-common` | `1.0.0` | `MIT OR Apache-2.0` |
| `jxl-render` | `0.12.4` | `MIT OR Apache-2.0` |
| `jxl-threadpool` | `1.0.0` | `MIT OR Apache-2.0` |
| `jxl-vardct` | `0.11.1` | `MIT OR Apache-2.0` |
| `kqueue` | `1.2.1` | `MIT` |
| `kqueue-sys` | `1.1.2` | `MIT` |
| `kurbo` | `0.13.1` | `Apache-2.0 OR MIT` |
| `lazy_static` | `1.5.1` | `MIT OR Apache-2.0` |
| `leb128` | `0.2.7` | `MIT OR Apache-2.0` |
| `lebe` | `0.5.3` | `BSD-3-Clause` |
| `libc` | `0.2.191` | `MIT OR Apache-2.0` |
| `libflate` | `2.3.2` | `MIT` |
| `libflate_lz77` | `2.3.0` | `MIT` |
| `libloading` | `0.8.9` | `ISC` |
| `libm` | `0.2.16` | `MIT` |
| `libsqlite3-sys` | `0.40.0` | `MIT` |
| `libwebp-sys` | `0.9.6` | `MIT` |
| `linear-srgb` | `0.6.15` | `MIT OR Apache-2.0` |
| `linebender_resource_handle` | `0.1.1` | `Apache-2.0 OR MIT` |
| `linux-raw-sys` | `0.12.1` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `litrs` | `1.0.1` | `MIT OR Apache-2.0` |
| `lock_api` | `0.4.14` | `MIT OR Apache-2.0` |
| `log` | `0.4.35` | `MIT OR Apache-2.0` |
| `magemath` | `0.1.1` | `MIT OR Apache-2.0` |
| `magetypes` | `0.9.33` | `MIT OR Apache-2.0` |
| `md5` | `0.8.1` | `Apache-2.0 OR MIT` |
| `memchr` | `2.8.3` | `Unlicense OR MIT` |
| `memmap2` | `0.9.12` | `MIT OR Apache-2.0` |
| `miniz_oxide` | `0.8.9` | `MIT OR Zlib OR Apache-2.0` |
| `miniz_oxide` | `0.9.1` | `MIT OR Zlib OR Apache-2.0` |
| `mio` | `1.2.5` | `MIT` |
| `moxcms` | `0.8.1` | `BSD-3-Clause OR Apache-2.0` |
| `multiversion` | `0.8.1` | `MIT OR Apache-2.0` |
| `multiversion-macros` | `0.8.1` | `MIT OR Apache-2.0` |
| `nasm-rs` | `0.3.2` | `MIT OR Apache-2.0` |
| `no_std_io2` | `0.9.4` | `Apache-2.0 OR MIT` |
| `notify` | `9.0.0` | `CC0-1.0` |
| `notify-types` | `2.3.1` | `MIT OR Apache-2.0` |
| `num` | `0.4.3` | `MIT OR Apache-2.0` |
| `num_enum` | `0.7.6` | `BSD-3-Clause OR MIT OR Apache-2.0` |
| `num_enum_derive` | `0.7.6` | `BSD-3-Clause OR MIT OR Apache-2.0` |
| `num-bigint` | `0.4.8` | `MIT OR Apache-2.0` |
| `num-complex` | `0.4.6` | `MIT OR Apache-2.0` |
| `num-integer` | `0.1.47` | `MIT OR Apache-2.0` |
| `num-iter` | `0.1.46` | `MIT OR Apache-2.0` |
| `num-rational` | `0.4.2` | `MIT OR Apache-2.0` |
| `num-traits` | `0.2.19` | `MIT OR Apache-2.0` |
| `objc2-core-foundation` | `0.3.2` | `Zlib OR Apache-2.0 OR MIT` |
| `objc2-core-services` | `0.3.2` | `Zlib OR Apache-2.0 OR MIT` |
| `object` | `0.40.0` | `Apache-2.0 OR MIT` |
| `once_cell` | `1.21.4` | `MIT OR Apache-2.0` |
| `once_cell_polyfill` | `1.70.2` | `MIT OR Apache-2.0` |
| `parking_lot` | `0.12.5` | `MIT OR Apache-2.0` |
| `parking_lot_core` | `0.9.12` | `MIT OR Apache-2.0` |
| `paste` | `1.0.15` | `MIT OR Apache-2.0` |
| `peniko` | `0.6.1` | `Apache-2.0 OR MIT` |
| `phf` | `0.13.1` | `MIT` |
| `phf_generator` | `0.13.1` | `MIT` |
| `phf_macros` | `0.13.1` | `MIT` |
| `phf_shared` | `0.13.1` | `MIT` |
| `pico-args` | `0.5.0` | `MIT` |
| `pic-scale` | `0.7.15` | `BSD-3-Clause OR Apache-2.0` |
| `pin-project-lite` | `0.2.18` | `Apache-2.0 OR MIT` |
| `pkg-config` | `0.3.34` | `MIT OR Apache-2.0` |
| `png` | `0.18.1` | `MIT OR Apache-2.0` |
| `polycool` | `0.4.0` | `MIT OR Apache-2.0` |
| `proc-macro2` | `1.0.107` | `MIT OR Apache-2.0` |
| `proc-macro-crate` | `3.5.0` | `MIT OR Apache-2.0` |
| `proc-macro-error3` | `3.1.1` | `MIT OR Apache-2.0` |
| `proc-macro-error-attr3` | `3.1.1` | `MIT OR Apache-2.0` |
| `psd` | `0.3.5` | `MIT/Apache-2.0` |
| `pxfm` | `0.1.30` | `BSD-3-Clause OR Apache-2.0` |
| `quick-error` | `2.0.1` | `MIT/Apache-2.0` |
| `quote` | `1.0.47` | `MIT OR Apache-2.0` |
| `rand` | `0.10.4` | `MIT OR Apache-2.0` |
| `rand_core` | `0.10.1` | `MIT OR Apache-2.0` |
| `rav1d` | `1.1.0` | `BSD-2-Clause` |
| `raw-cpuid` | `11.6.0` | `MIT` |
| `rawler` | `0.8.0` | `LGPL-2.1` |
| `rayon` | `1.12.0` | `MIT OR Apache-2.0` |
| `rayon-core` | `1.13.0` | `MIT OR Apache-2.0` |
| `read-fonts` | `0.41.0` | `MIT OR Apache-2.0` |
| `read-fonts` | `0.46.0` | `MIT OR Apache-2.0` |
| `redox_syscall` | `0.5.18` | `MIT` |
| `r-efi` | `6.0.0` | `MIT OR Apache-2.0 OR LGPL-2.1-or-later` |
| `resvg` | `0.50.0` | `Apache-2.0 OR MIT` |
| `rgb` | `0.8.53` | `MIT` |
| `rle-decode-fast` | `1.0.3` | `MIT OR Apache-2.0` |
| `roxmltree` | `0.20.0` | `MIT OR Apache-2.0` |
| `roxmltree` | `0.21.2` | `MIT OR Apache-2.0` |
| `rsqlite-vfs` | `0.2.0` | `MIT` |
| `rusqlite` | `0.43.0` | `MIT` |
| `rustc_version` | `0.4.1` | `MIT OR Apache-2.0` |
| `rustc-demangle` | `0.1.28` | `MIT/Apache-2.0` |
| `rustc-hash` | `2.1.3` | `Apache-2.0 OR MIT` |
| `rustix` | `1.1.6` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `rustversion` | `1.0.23` | `MIT OR Apache-2.0` |
| `safe_unaligned_simd` | `0.2.5` | `MIT OR Apache-2.0` |
| `same-file` | `1.0.6` | `Unlicense/MIT` |
| `scopeguard` | `1.2.0` | `MIT OR Apache-2.0` |
| `semver` | `1.0.28` | `MIT OR Apache-2.0` |
| `serde` | `1.0.229` | `MIT OR Apache-2.0` |
| `serde_core` | `1.0.229` | `MIT OR Apache-2.0` |
| `serde_derive` | `1.0.229` | `MIT OR Apache-2.0` |
| `serde_json` | `1.0.154` | `MIT OR Apache-2.0` |
| `serde_spanned` | `0.6.9` | `MIT OR Apache-2.0` |
| `shlex` | `2.0.1` | `MIT OR Apache-2.0` |
| `simd-adler32` | `0.3.10` | `MIT` |
| `simplecss` | `0.2.2` | `Apache-2.0 OR MIT` |
| `siphasher` | `1.0.4` | `MIT OR Apache-2.0` |
| `skrifa` | `0.44.0` | `MIT OR Apache-2.0` |
| `skrifa` | `0.49.0` | `MIT OR Apache-2.0` |
| `slab` | `0.4.12` | `MIT` |
| `slotmap` | `1.1.1` | `Zlib` |
| `smallvec` | `1.16.6` | `MIT OR Apache-2.0` |
| `sqlite-wasm-rs` | `0.6.3` | `MIT` |
| `stable_deref_trait` | `1.2.1` | `MIT OR Apache-2.0` |
| `strict-num` | `0.1.1` | `MIT` |
| `strsim` | `0.11.1` | `MIT` |
| `strum` | `0.26.3` | `MIT` |
| `strum_macros` | `0.26.4` | `MIT` |
| `svgtypes` | `0.16.2` | `Apache-2.0 OR MIT` |
| `syn` | `2.0.119` | `MIT OR Apache-2.0` |
| `syn` | `3.0.10` | `MIT OR Apache-2.0` |
| `synstructure` | `0.14.0` | `MIT` |
| `target-features` | `0.1.6` | `MIT OR Apache-2.0` |
| `tempfile` | `3.27.0` | `MIT OR Apache-2.0` |
| `thiserror` | `1.0.69` | `MIT OR Apache-2.0` |
| `thiserror` | `2.0.21` | `MIT OR Apache-2.0` |
| `thiserror-impl` | `1.0.69` | `MIT OR Apache-2.0` |
| `thiserror-impl` | `2.0.21` | `MIT OR Apache-2.0` |
| `tiff` | `0.11.3` | `MIT` |
| `tiny-skia` | `0.12.0` | `BSD-3-Clause` |
| `tiny-skia-path` | `0.12.0` | `BSD-3-Clause` |
| `tinyvec` | `1.13.3` | `Zlib OR Apache-2.0 OR MIT` |
| `to_method` | `1.1.0` | `CC0-1.0` |
| `tokio` | `1.54.1` | `MIT` |
| `tokio-macros` | `2.7.2` | `MIT` |
| `toml` | `0.8.23` | `MIT OR Apache-2.0` |
| `toml_datetime` | `0.6.11` | `MIT OR Apache-2.0` |
| `toml_datetime` | `1.1.3+spec-1.1.0` | `MIT OR Apache-2.0` |
| `toml_edit` | `0.22.27` | `MIT OR Apache-2.0` |
| `toml_edit` | `0.25.21+spec-1.1.0` | `MIT OR Apache-2.0` |
| `toml_parser` | `1.1.7+spec-1.1.0` | `MIT OR Apache-2.0` |
| `toml_write` | `0.1.2` | `MIT OR Apache-2.0` |
| `tracing` | `0.1.44` | `MIT` |
| `tracing-core` | `0.1.36` | `MIT` |
| `ulid` | `3.0.0` | `MIT` |
| `ultrahdr-core` | `0.6.0` | `Apache-2.0` |
| `unicode-bidi` | `0.3.18` | `MIT OR Apache-2.0` |
| `unicode-ident` | `1.0.27` | `(MIT OR Apache-2.0) AND Unicode-3.0` |
| `unicode-script` | `0.5.9` | `MIT OR Apache-2.0` |
| `unicode-vo` | `0.1.0` | `MIT/Apache-2.0` |
| `usvg` | `0.50.0` | `Apache-2.0 OR MIT` |
| `utf8parse` | `0.2.2` | `Apache-2.0 OR MIT` |
| `uuid` | `1.29.3` | `Apache-2.0 OR MIT` |
| `vcpkg` | `0.2.15` | `MIT/Apache-2.0` |
| `vello_common` | `0.3.0` | `Apache-2.0 OR MIT` |
| `vello_cpu` | `0.3.0` | `Apache-2.0 OR MIT` |
| `version_check` | `0.9.5` | `MIT/Apache-2.0` |
| `walkdir` | `2.5.1` | `Unlicense/MIT` |
| `wasi` | `0.11.1+wasi-snapshot-preview1` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `wasm-bindgen` | `0.2.130` | `MIT OR Apache-2.0` |
| `wasm-bindgen-macro` | `0.2.130` | `MIT OR Apache-2.0` |
| `wasm-bindgen-macro-support` | `0.2.130` | `MIT OR Apache-2.0` |
| `wasm-bindgen-shared` | `0.2.130` | `MIT OR Apache-2.0` |
| `webp` | `0.3.1` | `MIT OR Apache-2.0` |
| `web-time` | `1.1.0` | `MIT OR Apache-2.0` |
| `weezl` | `0.1.12` | `MIT OR Apache-2.0` |
| `whereat` | `0.1.5` | `MIT OR Apache-2.0` |
| `winapi-util` | `0.1.11` | `Unlicense OR MIT` |
| `winarm-cpufeatures` | `0.1.2` | `MIT OR Apache-2.0` |
| `windows-core` | `0.62.2` | `MIT OR Apache-2.0` |
| `windows-implement` | `0.60.2` | `MIT OR Apache-2.0` |
| `windows-interface` | `0.59.3` | `MIT OR Apache-2.0` |
| `windows-link` | `0.2.1` | `MIT OR Apache-2.0` |
| `windows-result` | `0.4.1` | `MIT OR Apache-2.0` |
| `windows-strings` | `0.5.1` | `MIT OR Apache-2.0` |
| `windows-sys` | `0.61.2` | `MIT OR Apache-2.0` |
| `winnow` | `0.7.15` | `MIT` |
| `winnow` | `1.0.5` | `MIT` |
| `xmlwriter` | `0.1.0` | `MIT` |
| `xxhash-rust` | `0.8.21` | `BSL-1.0` |
| `yoke` | `0.8.4` | `Unicode-3.0` |
| `yoke-derive` | `0.8.4` | `Unicode-3.0` |
| `yuv` | `0.8.21` | `BSD-3-Clause OR Apache-2.0` |
| `zencodec` | `0.1.26` | `Apache-2.0 OR MIT` |
| `zenpixels` | `0.2.16` | `Apache-2.0 OR MIT` |
| `zerocopy` | `0.7.35` | `BSD-2-Clause OR Apache-2.0 OR MIT` |
| `zerocopy` | `0.8.64` | `BSD-2-Clause OR Apache-2.0 OR MIT` |
| `zerocopy-derive` | `0.7.35` | `BSD-2-Clause OR Apache-2.0 OR MIT` |
| `zerocopy-derive` | `0.8.64` | `BSD-2-Clause OR Apache-2.0 OR MIT` |
| `zerofrom` | `0.1.8` | `Unicode-3.0` |
| `zerofrom-derive` | `0.1.8` | `Unicode-3.0` |
| `zlib-rs` | `0.6.8` | `Zlib` |
| `zmij` | `1.0.23` | `MIT` |
| `zstd` | `0.14.4` | `BSD-3-Clause` |
| `zstd-safe` | `8.3.0` | `BSD-3-Clause` |
| `zstd-sys` | `2.1.3+zstd.1.5.7` | `BSD-3-Clause AND BSD-2-Clause` |
| `zune-core` | `0.5.3` | `MIT OR Apache-2.0 OR Zlib` |
| `zune-inflate` | `0.2.54` | `MIT OR Apache-2.0 OR Zlib` |
| `zune-jpeg` | `0.5.15` | `MIT OR Apache-2.0 OR Zlib` |

## 4. 上游 NOTICE / COPYRIGHT 原文保留（GPL-3.0 §7 / Apache-2.0 §4(d)，共 8 项）

### `euclid` 0.22.14 (MIT OR Apache-2.0)

```text
Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
<LICENSE-MIT or http://opensource.org/licenses/MIT>, at your
option. All files in the project carrying such notice may not be
copied, modified, or distributed except according to those terms.
```

### `linear-srgb` 0.6.15 (MIT OR Apache-2.0)

```text
This crate includes rational polynomial coefficients for sRGB transfer
function approximation derived from libjxl (JPEG XL reference implementation).

libjxl is Copyright (c) the JPEG XL Project Authors, licensed under the
BSD 3-Clause License. See https://github.com/libjxl/libjxl/blob/main/LICENSE
```

### `linux-raw-sys` 0.12.1 (Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT)

```text
Short version for non-lawyers:

`linux-raw-sys` is triple-licensed under Apache 2.0 with the LLVM Exception,
Apache 2.0, and MIT terms.


Longer version:

Copyrights in the `linux-raw-sys` project are retained by their contributors.
No copyright assignment is required to contribute to the `linux-raw-sys`
project.

Some files include code derived from Rust's `libstd`; see the comments in
the code for details.

Except as otherwise noted (below and/or in individual files), `linux-raw-sys`
is licensed under:

 - the Apache License, Version 2.0, with the LLVM Exception
   <LICENSE-Apache-2.0_WITH_LLVM-exception> or
   <http://llvm.org/foundation/relicensing/LICENSE.txt>
 - the Apache License, Version 2.0
   <LICENSE-APACHE> or
   <http://www.apache.org/licenses/LICENSE-2.0>,
 - or the MIT license
   <LICENSE-MIT> or
   <http://opensource.org/licenses/MIT>,

at your option.
```

### `rand` 0.10.4 (MIT OR Apache-2.0)

```text
Copyrights in the Rand project are retained by their contributors. No
copyright assignment is required to contribute to the Rand project.

For full authorship information, see the version control history.

Except as otherwise noted (below and/or in individual files), Rand is
licensed under the Apache License, Version 2.0 <LICENSE-APACHE> or
<http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
<LICENSE-MIT> or <http://opensource.org/licenses/MIT>, at your option.

The Rand project includes code from the Rust project
published under these same licenses.
```

### `rand_core` 0.10.1 (MIT OR Apache-2.0)

```text
Copyrights in the Rand project are retained by their contributors. No
copyright assignment is required to contribute to the Rand project.

For full authorship information, see the version control history.

Except as otherwise noted (below and/or in individual files), Rand is
licensed under the Apache License, Version 2.0 <LICENSE-APACHE> or
<http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
<LICENSE-MIT> or <http://opensource.org/licenses/MIT>, at your option.
```

### `rustix` 1.1.6 (Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT)

```text
Short version for non-lawyers:

`rustix` is triple-licensed under Apache 2.0 with the LLVM Exception,
Apache 2.0, and MIT terms.


Longer version:

Copyrights in the `rustix` project are retained by their contributors.
No copyright assignment is required to contribute to the `rustix`
project.

Some files include code derived from Rust's `libstd`; see the comments in
the code for details.

Except as otherwise noted (below and/or in individual files), `rustix`
is licensed under:

 - the Apache License, Version 2.0, with the LLVM Exception
   <LICENSE-Apache-2.0_WITH_LLVM-exception> or
   <http://llvm.org/foundation/relicensing/LICENSE.txt>
 - the Apache License, Version 2.0
   <LICENSE-APACHE> or
   <http://www.apache.org/licenses/LICENSE-2.0>,
 - or the MIT license
   <LICENSE-MIT> or
   <http://opensource.org/licenses/MIT>,

at your option.
```

### `unicode-bidi` 0.3.18 (MIT OR Apache-2.0)

```text
This project is copyright 2015, The Servo Project Developers (given in the
file AUTHORS).

Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
http://www.apache.org/licenses/LICENSE-2.0> or the MIT license <LICENSE-MIT or
http://opensource.org/licenses/MIT>, at your option. All files in the project
carrying such notice may not be copied, modified, or distributed except
according to those terms.
```

### `webp` 0.3.1 (MIT OR Apache-2.0)

```text
Copyright 2020 Jared Forth.

Except as otherwise noted (below and/or in individual files), webp is
licensed under the Apache License, Version 2.0 <LICENSE-APACHE> or
<http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
<LICENSE-MIT> or <http://opensource.org/licenses/MIT>, at your option.
```

