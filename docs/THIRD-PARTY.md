# 第三方资源与授权

本项目为 GPL-3.0 开源项目。本文件记录**随仓库分发的第三方文件**及其授权依据，
以便合规审计。

---

## 1. ICC 色彩配置文件

### GRACoL2013_CRPC6.icc（默认内置）

| 项 | 内容 |
|---|---|
| 路径 | `crates/core-engine/assets/icc/GRACoL2013_CRPC6.icc` |
| 大小 | 3,462,308 字节（3.30 MB） |
| 来源 | [ICC 官方注册库](https://registry.color.org/profile-registry/GRACoL2013_CRPC6) |
| 提供方 | IDEAlliance |
| 版权 | X-Rite, Inc |
| Profile ID | `978f11fd9202f7de7acf16acc355750a`（可与官方页面核对） |

**授权原文**（registry.color.org 页面）：

> This profile is made available by IDEAlliance, with permission of X-Rite, Inc.,
> and may be used, embedded, exchanged, and shared **without restriction**.
> It may not be altered, or sold without written permission of IDEAlliance.

**合规判断**：

| 行为 | 是否允许 | 说明 |
|---|---|---|
| 打包进开源安装包分发 | ✅ | "shared without restriction" |
| 嵌入到生成的 WebP / 导出文件 | ✅ | "embedded" |
| 修改 / 裁剪以减小体积 | ❌ | "may not be altered" —— 因此**不做任何瘦身** |
| 单独销售 | ❌ | 本项目免费开源，不涉及 |

**为什么选它**：

- 对应 ISO 15339-2 / CGATS.21-2 的 CRPC6，是北美商业印刷的实际标准
- 含 A2B0 / A2B1 / A2B2 三种渲染意图（精简替代品只有 A2B0）
- `OutputClass` + `CmykData` + `Lab` PCS，ICC v4

---

### CGATS001Compat-v2-micro.icc（轻量备选，未启用）

| 项 | 内容 |
|---|---|
| 路径 | `crates/core-engine/assets/icc/CGATS001Compat-v2-micro.icc` |
| 大小 | 8,464 字节（8.3 KB） |
| 来源 | [saucecontrol/Compact-ICC-Profiles](https://github.com/saucecontrol/Compact-ICC-Profiles) |
| 授权 | **CC0 1.0 公共领域** |

**当前状态**：保留在仓库中但**未编译进二进制**（未被 `include_bytes!` 引用）。

用途：若未来需要缩减分发包体积，可把 `media/psd/icc.rs` 的
`BUILTIN_CMYK_ICC` 指向此文件即可切换，无需其它改动。

**与 GRACoL 的实测差异**（同一 CMYK 输入转 sRGB）：

| 样本 | CGATS001 (8KB) | GRACoL (3.3MB) | 最大通道差 |
|---|---|---|---|
| 纸白 | `[255,255,255]` | `[255,255,255]` | 0 |
| 肤色 | `[243,203,182]` | `[241,204,181]` | 2 |
| 50% 黑 | `[147,149,151]` | `[148,149,148]` | 3 |
| 100% 黄 | `[255,242,0]` | `[255,240,0]` | 2 |
| 100% 青 | `[0,174,239]` | `[0,165,229]` | 10 |
| 100% 黑 | `[35,31,32]` | `[22,23,19]` | 13 |

平均最大通道差 7.2。常见色彩（肤色/灰阶/纸白）几乎无差异，
高饱和区域有可见差异 —— 这是 6 点 4D LUT 与完整 CLUT 的固有差距。

---

## 2. 为什么不使用系统自带的 CMYK profile

Windows 系统自带 `C:\Windows\System32\spool\drivers\color\RSWOP.icm`
（U.S. Web Coated SWOP v2），但：

- 它是 Adobe / 微软随系统分发的文件，**直接复制进 GPL 仓库有版权风险**
- 各版本 Windows 的 profile 内容可能不同，不利于结果可复现

因此代码采用**运行时查找**：若 `MIAOPIC_CMYK_ICC` 环境变量或系统路径存在
可用 profile，会优先使用；否则回退到内置的 GRACoL。
详见 `crates/core-engine/src/media/psd/icc.rs` 的查找优先级说明。

---

## 3. 其它第三方依赖

Rust 与 npm 依赖的授权信息由各自的包管理器维护，未在此重复列举。
所有依赖均通过 `Cargo.toml` / `package.json` 声明，可随时用
`cargo tree` / `pnpm list` 审计。

**特别说明**：

- `webp`（libwebp-sys）：BSD 3-Clause
- `lcms2`（Little CMS）：MIT
- `rusqlite`（SQLite）：Public Domain
- `resvg` / `psd` / `image`：MIT / Apache-2.0 / Zlib 等宽松许可

均与 GPL-3.0 兼容。
