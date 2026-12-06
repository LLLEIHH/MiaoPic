以下为参考方案，有错误的地方可以修改。

在 **Qt 6 Quick (QML) + Rust** 架构下实现“系统开 HDR 时真 HDR 显示、未开 HDR 时自动映射 SDR”，最优解是 **“Rust 统一解为线性 16-bit 浮点像素（`RGBA16F`）+ GPU Shader 按屏幕状态实时分流”**。

核心思路是把 **HDR 直出** 和 **SDR 色调映射（Tone Mapping）** 都放在 GPU 渲染阶段通过一个 Uniform 开关切换——这样用户按 `Win + Alt + B` 开关系统 HDR，或者把窗口从 HDR 主屏拖到 SDR 副屏时，画面能 **0ms 无缝切换**，无需重新解码图片。

## 一、 整体渲染与数据流管线

Plaintext

```
HDR 源文件 (EXR / HDR / 10-bit AVIF / HEIC / PNG+cICP / Ultra HDR JPG)
    │
    ▼
[Rust 核心引擎]
  ├─ 瀑布流缩略图阶段：解码 -> BT.2390 / AgX 映射 -> 8-bit sRGB WebP（保持低内存与小缓存）
  └─ 大图预览 (Lightbox)：解码并归一化为线性 scRGB RGBA16F（1.0 = SDR 参考白，>1.0 = HDR 高光）
    │
    ▼ (零拷贝上传为 QRhiTexture::RGBA16F)
[Qt 6 Quick 自定义 RHI / QSGMaterialShader]
    │
    ├── 系统当前屏幕 HDR = 开启 ──▶ 窗口使用 scRGB (HDRExtendedSrgbLinear) 交换链
    │                               Shader 直接输出：pixel * (sdrWhiteLevel / 80.0)
    │
    └── 系统当前屏幕 HDR = 关闭 ──▶ 窗口使用标准 SDR 交换链
                                    Shader 实时执行：曝光调节 -> Tone Mapping (BT.2390 / AgX) -> sRGB Gamma
```

## 二、 核心技术拆解（4 个关键环节）

### 1. 动态检测系统 HDR 状态与当前屏幕白电平

Windows 下不能只在程序启动时检测一次，必须同时监听**系统 HDR 开关切换（`WM_DISPLAYCHANGE`）**和**窗口跨屏移动（`QWindow::screenChanged`）**：

- **Qt 6 RHI 层接口**：通过 `QRhiSwapChain::isFormatSupported(QRhiSwapChain::HDRExtendedSrgbLinear)` 探测当前屏幕是否支持 Windows 推荐的 scRGB HDR 交换链，并调用 `QRhiSwapChain::hdrInfo()` 读取该显示器的 HDR 能力信息（含最大亮度与 SDR 参考白电平）。

- **Windows 原生精确兜底（Rust / Win32 DXGI）**：

  - 调用 `IDXGIOutput6::GetDesc1()` 检查当前屏幕的 `ColorSpace` 是否等于 `DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020`——这是判断 Windows 显示设置中“使用 HDR”开关是否真正开启的最准确标志。

  - 调用 `DisplayConfigGetDeviceInfo`（`DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL`）获取用户在 Windows 设置里拉动的 **“SDR 内容亮度”滑块值**（例如 200 nits 或 240 nits），换算出白电平缩放系数 `sdrScale = sdrWhiteLevelNits / 80.0`（Windows scRGB 规范规定 `1.0` 对应 80 nits）。

### 2. Rust 侧解码：统一归一化为线性 scRGB（`RGBA16F`）

不同 HDR 格式的编码标准完全不同，Rust 侧负责把它们全部抹平为同一种内存布局（Rec.709 原色 + 线性光 + 允许负值表达 BT.2020/P3 广色域 + 允许 `> 1.0` 表达高光）：

| **输入格式**                                    | **光电转换特性**                  | **Rust 解码与归一化处理**                                                                                               |
| ----------------------------------------------- | --------------------------------- | ----------------------------------------------------------------------------------------------------------------------- |
| **EXR / Radiance HDR**（3D/原画素材）           | 场景线性（Scene-referred）        | `exr` / `image` Crate 直接读出 `f16`/`f32` 线性值；若带色度头信息则乘以 `3x3` 矩阵转到 Rec.709 线性空间                 |
| **AVIF / HEIC / PNG (`cICP`)**（HDR 摄影/截图） | PQ (ST 2084) 或 HLG，BT.2020 色域 | 解析 `cICP` 标识 -> 用 PQ/HLG 逆 EOTF 转为绝对亮度（nits）-> 除以 `203.0`（ITU 参考白）-> `BT.2020 -> Rec.709` 矩阵转换 |
| **Ultra HDR JPEG**（手机/Photoshop 新标准）     | SDR 底图 + 增益图（Gain Map）     | 提取 XMP Gain Map 元数据，按 HDR 净空（Headroom）将底图与增益图合成线性 HDR 像素                                        |

- **缓存隔离**：瀑布流缩略图**绝不存 16-bit HDR**，入库时由 Rust 直接 Tone Mapping 成 8-bit sRGB WebP；只有 Lightbox 点开大图时，才按需解码出 `RGBA16F` 纹理送入 GPU。

### 3. Qt 6 Quick 渲染架构与最大避坑点（UI 发灰问题）

在 Windows 上，`QRhiSwapChain::HDRExtendedSrgbLinear`（16-bit 浮点 scRGB）是 D3D12 合成器的首选 HDR 格式，由系统合成器自动完成到显示器原生 HDR10 的转换。

但有一个 **Qt Quick 必踩大坑**：

> 普通 QML 界面元素（`#121212` 纯中性灰背景、文字、图标、SDR 缩略图）都是按 **sRGB Gamma** 定义的；一旦整个 `QQuickWindow` 切到线性 scRGB 交换链，如果直接把未做 Gamma 线性化和白电平对齐的 QML 元素画上去，整个软件 UI 会明显发白、发灰、对比度错乱。

**推荐两种工程解法（按复杂度排序）：**

1. **方案 ：主窗口保持 SDR + Lightbox 使用独立无边框 HDR 窗口**

   - 主画廊窗口永远运行在标准 `QRhiSwapChain::SDR`，确保你的 0 饱和度中性灰 UI、字体渲染和十万级瀑布流 100% 稳定且显存占用最低。

   - 当用户在 HDR 屏幕上按空格预览 HDR 图片时，Lightbox 视图（或独立 HDR 预览视口）启用 `HDRExtendedSrgbLinear` 交换链，仅在这个视图内用自定义 Shader 处理 HDR 图像与极简悬浮栏的线性色彩对齐。

### 4. 系统未开启 HDR 时的 GPU Tone Mapping 策略

当检测到当前屏幕为 SDR 时，同一个 `RGBA16F` 纹理直接走 Fragment Shader 的 SDR 分支，无需 Rust 重新解码。针对 `MiaoPic` 的两类核心用户，建议内置两种映射算法并自动匹配：

- **摄影 / 影视 / 屏幕截图（PQ / HLG / Ultra HDR）→ 默认 `ITU-R BT.2390 (EETF)`**

  - 严格保护 SDR 中灰与暗部亮度不发生偏移，只对超过 `1.0` 的高光做平滑滚降（Roll-off），同时把超出 sRGB 的 BT.2020 负值分量做软色域压缩（Soft Gamut Clipping），避免高饱和红/绿断层。

- **3D 渲染 / 游戏原画（EXR / Radiance HDR）→ 默认 `AgX`（或 ACES Filmic）**

  - 场景线性图的高光经常高达 `10.0 ~ 100.0`，`AgX` 能在高光压缩时自然降低饱和度（模拟真实胶片/人眼观感），不会像简单 Reinhard 那样发灰，也不会像旧版 ACES 那样把高亮蓝光偏成紫色。

- **顺手附赠的专业交互**：因为已经上了 GPU Shader，在 Lightbox 底部悬浮栏遇到 HDR 图时，可以零成本多出两个小控件——**`HDR` 亮灯徽标**（点击可临时切换“模拟 SDR 预览”方便对比）和 **曝光补偿滑块（`-3 EV ~ +3 EV`）**（对看 EXR 环境贴图极有用）。

## 三、 建议补充进开发文档的验收与边界

- **数据库字段复用**：现有 `assets` 表的 `color_mode` / `bit_depth` / `icc_profile` 只需在元数据里补一个 `is_hdr`（或通过 `icc_profile` 记录 `PQ` / `HLG` / `Linear-HDR` / `GainMap`），无需大改表结构。

- **性能红线**：仅对当前 Lightbox 视口内的 1 张（或对比模式 2~4 张）HDR 图片保留 `RGBA16F` 显存纹理，翻图切走后立即释放，防止几张 8K EXR 把 12GB 显存吃满。

- **分阶段验证**：Phase 1 先跑通“Rust 解码 HDR -> GPU Shader `BT.2390/AgX` 映射到 SDR 显示”（在普通 SDR 屏上就能把 EXR/AVIF 看对）；Phase 2 再接入 `HDRExtendedSrgbLinear` 交换链与 Windows `IDXGIOutput6` 动态切换逻辑，开发风险最低。
