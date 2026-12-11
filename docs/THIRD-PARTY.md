# 第三方资源与 GPL-3.0 合规声明

本项目严格遵循 **GNU General Public License v3.0（GPL-3.0）** 开源分发。
本文件记录**随源码仓库与安装包分发的第三方资产与核心依赖**及其授权依据，配合根目录 [deny.toml](../deny.toml) 与 [audit-gpl3-licenses.ps1](../scripts/audit-gpl3-licenses.ps1) 进行持续合规审计。

---

## 1. ICC 色彩配置文件（自由内置 + 本地只读挂载）

### CGATS001Compat-v2-micro.icc（唯一内置默认兜底）

| 项 | 内容 |
|---|---|
| 路径 | `v3/crates/miaopic-core/assets/icc/CGATS001Compat-v2-micro.icc` |
| 大小 | 8,464 字节（8.3 KB） |
| 来源 | [saucecontrol/Compact-ICC-Profiles](https://github.com/saucecontrol/Compact-ICC-Profiles) |
| 授权 | **CC0-1.0（Public Domain）** |

**合规边界**：
* 源码仓库与安装包**不再随包分发** `GRACoL2013_CRPC6.icc`（其授权包含 `"may not be altered, or sold"` 非自由条款，与 GPL-3.0 衍生修改自由冲突）、`ISOcoated_v2_eci` 或 `RSWOP.icm`。
* 有内嵌 ICC 的印刷/设计文件优先使用文件自身内嵌 ICC，色准完全不受内置兜底影响。
* 对于无标记 CMYK 文件，采用**三级合规兜底**：
  1. **Level 1**：内置 `CC0-1.0` 自由配置 `CGATS001Compat-v2-micro.icc`；
  2. **Level 2**：运行期后台只读扫描本机操作系统色彩目录（Windows `C:\Windows\System32\spool\drivers\color`、macOS `/Library/ColorSync/Profiles`、Linux `/usr/share/color/icc`），自动发现已安装的 `RSWOP` / `GRACoL` / `ISOcoated` 等配置文件（仅本地读取，绝不复制分发）；
  3. **Level 3**：用户可在「偏好设置 → 色彩管理」中导入本地 `.icc/.icm` 至个人配置目录（与开源安装包彻底物理隔离）。

---

## 2. 字体资产

* **Noto Sans SC Variable (`NotoSansSC-VariableFont_wght.ttf`)**：SIL Open Font License 1.1（`OFL-1.1`），见 `v3/assets/fonts/OFL.txt`。运行期按需映射加载。

---

## 3. 核心 Rust / C++ 依赖许可证摘要

以下核心依赖均 100% 兼容 GNU GPL-3.0（已通过 `v3/deny.toml` 白名单约束，彻底清零 `AGPL-3.0`、`GPL-2.0-only` 与已移除的 `lcms2`）：

| 组件 | 用途 | SPDX 许可证 |
|---|---|---|
| Qt 6 (`Core` / `Gui` / `Quick` / `ShaderTools`) | 桌面 UI、QRhi 渲染与着色器编译 | `GPL-3.0-only` / `LGPL-3.0-only` |
| `moxcms` | 纯 Rust ICC v2/v4 色彩管理、CMYK/广色域/OkLCh 与 33³ 3D LUT | `BSD-3-Clause OR Apache-2.0` |
| `png` / `fdeflate` / `zune-jpeg` / `tiff` / `gif` / `image` | L1 纯 Rust 位图解码 | `MIT OR Apache-2.0` / `Zlib` |
| `fast_image_resize` | SIMD 高质量重采样与 Alpha 预乘 | `MIT OR Apache-2.0` |
| `resvg` | 纯 Rust SVG 光栅化 | `Apache-2.0 OR MIT` |
| `webp` (`libwebp-sys`) | WebP 缩略图编码 | `BSD-3-Clause` |
| `rusqlite` (bundled SQLite) | 本地素材库与缩略图索引 | `MIT` + Public Domain (`SQLite`) |
| `blake3` / `rayon` / `tokio` / `parking_lot` | 哈希、并行调度与异步运行时 | `CC0-1.0 OR Apache-2.0` / `MIT OR Apache-2.0` |
| Windows WIC (`windowscodecs.dll`) / DXGI / GDI ICM | `.jxr` 硬件补位、HDR 监测与显示器 ICC 读取 | OS 系统库（GPL-3.0 第 1 条豁免，绝不随包分发） |

完整随包版权保留文本见 [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md)。
